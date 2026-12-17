use std::net::UdpSocket;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::color::Rgb;
use crate::error::LedError;
use crate::led::LedProvider;

/// Default WLED HTTP JSON API port.
pub const DEFAULT_WLED_HTTP_PORT: u16 = 80;

/// Default WLED UDP Realtime (WARLS / DRGB / DNRGB) port.
pub const DEFAULT_WLED_UDP_PORT: u16 = 21324;

/// Maximum LEDs per single DRGB UDP packet as specified by WLED.
const DRGB_MAX_LEDS: usize = 490;

/// Maximum LEDs per single DNRGB UDP packet as specified by WLED.
const DNRGB_MAX_LEDS: usize = 489;

const PROTOCOL_DRGB: u8 = 2;
const PROTOCOL_DNRGB: u8 = 4;

/// Communication protocol used to drive a WLED ESP32 controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WledTransport {
    /// Low-latency WLED UDP Realtime streaming (`DRGB` / `DNRGB` on port 21324).
    /// Best for responsive shift-lights and high-frequency smooth gradients on ESP32.
    #[default]
    Udp,
    /// WLED HTTP JSON API (`POST /json/state` on port 80).
    /// Controls a configured WLED segment directly without requiring LED count knowledge.
    Http,
}

/// Configuration for a WLED ESP32 LED controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WledConfig {
    /// Hostname or IP address of the ESP32 running WLED (e.g. `"192.168.1.50"` or `"wled.local"`).
    pub host: String,
    /// Protocol to use (`udp` for realtime streaming or `http` for JSON API).
    pub transport: WledTransport,
    /// Optional port override. Defaults to `21324` for UDP and `80` for HTTP.
    pub port: Option<u16>,
    /// Number of LEDs in the strip (used in UDP realtime mode).
    pub led_count: u16,
    /// Target WLED segment index (used in HTTP JSON API mode).
    pub segment_id: u8,
    /// Brightness (`0..=255`).
    pub brightness: u8,
    /// Transition duration in tenths of a second for HTTP JSON API (`0` = instant).
    pub transition_ds: u8,
    /// Seconds before WLED exits UDP realtime mode if no packets arrive (`1..=255`, `255` = indefinite).
    pub udp_timeout_secs: u8,
    /// HTTP request timeout in milliseconds.
    pub http_timeout_ms: u64,
}

impl Default for WledConfig {
    fn default() -> Self {
        Self {
            host: "192.168.1.50".to_string(),
            transport: WledTransport::Udp,
            port: None,
            led_count: 60,
            segment_id: 0,
            brightness: 255,
            transition_ds: 0,
            udp_timeout_secs: 2,
            http_timeout_ms: 500,
        }
    }
}

impl WledConfig {
    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(match self.transport {
            WledTransport::Udp => DEFAULT_WLED_UDP_PORT,
            WledTransport::Http => DEFAULT_WLED_HTTP_PORT,
        })
    }

    pub fn http_state_url(&self) -> String {
        format!("http://{}:{}/json/state", self.host, self.effective_port())
    }

    pub fn udp_target_addr(&self) -> String {
        format!("{}:{}", self.host, self.effective_port())
    }
}

#[derive(Debug, Serialize)]
struct WledStatePayload {
    on: bool,
    bri: u8,
    tt: u8,
    seg: [WledSegmentPayload; 1],
}

#[derive(Debug, Serialize)]
struct WledSegmentPayload {
    id: u8,
    fx: u8,
    col: [[u8; 3]; 1],
}

enum TransportClient {
    Udp { socket: UdpSocket, target: String },
    Http { agent: ureq::Agent, url: String },
}

/// Controls an ESP32 LED strip running WLED via UDP Realtime or HTTP JSON API.
pub struct WledProvider {
    config: WledConfig,
    client: TransportClient,
    display_name: String,
}

impl WledProvider {
    pub fn new(config: WledConfig) -> Result<Self, LedError> {
        if config.host.trim().is_empty() {
            return Err(LedError::Communication(
                "WLED host must not be empty".to_string(),
            ));
        }

        let (client, display_name) = match config.transport {
            WledTransport::Udp => {
                let socket = UdpSocket::bind("0.0.0.0:0")?;
                let target = config.udp_target_addr();
                let label = format!("WLED UDP ({target}, {} LEDs)", config.led_count);
                (TransportClient::Udp { socket, target }, label)
            }
            WledTransport::Http => {
                let timeout = Duration::from_millis(config.http_timeout_ms.max(50));
                let agent = ureq::Agent::config_builder()
                    .timeout_global(Some(timeout))
                    .build()
                    .into();
                let url = config.http_state_url();
                let label = format!("WLED HTTP ({url}, segment {})", config.segment_id);
                (TransportClient::Http { agent, url }, label)
            }
        };

        Ok(Self {
            config,
            client,
            display_name,
        })
    }

    /// Encodes a solid color frame into one or more WLED UDP realtime packets.
    ///
    /// Uses `DRGB` (protocol 2) for strips up to 490 LEDs and automatically switches
    /// to chunked `DNRGB` (protocol 4) for larger strips.
    pub fn encode_udp_packets(color: Rgb, led_count: u16, timeout_secs: u8) -> Vec<Vec<u8>> {
        let count = usize::from(led_count.max(1));
        let frame = vec![color; count];
        Self::encode_udp_frame(&frame, timeout_secs)
    }

    /// Encodes an arbitrary per-LED RGB frame into one or more WLED UDP realtime packets.
    pub fn encode_udp_frame(frame: &[Rgb], timeout_secs: u8) -> Vec<Vec<u8>> {
        let count = frame.len();
        if count == 0 {
            return Vec::new();
        }

        if count <= DRGB_MAX_LEDS {
            let mut packet = Vec::with_capacity(2 + count * 3);
            packet.push(PROTOCOL_DRGB);
            packet.push(timeout_secs);
            for pixel in frame {
                packet.extend_from_slice(&pixel.as_array());
            }
            return vec![packet];
        }

        let mut packets = Vec::new();
        let mut start = 0usize;
        while start < count {
            let chunk = &frame[start..(start + DNRGB_MAX_LEDS).min(count)];
            let mut packet = Vec::with_capacity(4 + chunk.len() * 3);
            packet.push(PROTOCOL_DNRGB);
            packet.push(timeout_secs);
            let start_u16 = start as u16;
            packet.extend_from_slice(&start_u16.to_be_bytes());
            for pixel in chunk {
                packet.extend_from_slice(&pixel.as_array());
            }
            packets.push(packet);
            start += chunk.len();
        }
        packets
    }

    /// Builds the JSON payload sent to WLED's `/json/state` endpoint.
    pub fn build_http_payload(&self, color: Rgb) -> serde_json::Value {
        let payload = WledStatePayload {
            on: true,
            bri: self.config.brightness,
            tt: self.config.transition_ds,
            seg: [WledSegmentPayload {
                id: self.config.segment_id,
                fx: 0, // Solid color effect
                col: [color.as_array()],
            }],
        };
        serde_json::to_value(payload).expect("WledStatePayload serialization is infallible")
    }
}

impl LedProvider for WledProvider {
    fn name(&self) -> &str {
        &self.display_name
    }

    fn addressable_led_count(&self) -> Option<usize> {
        match self.config.transport {
            WledTransport::Udp => Some(usize::from(self.config.led_count.max(1))),
            WledTransport::Http => None,
        }
    }

    fn set_frame(&mut self, frame: &[Rgb]) -> Result<(), LedError> {
        match &self.client {
            TransportClient::Udp { socket, target } => {
                let scaled: Vec<Rgb> = frame
                    .iter()
                    .map(|c| c.scale_brightness(self.config.brightness))
                    .collect();
                let packets = Self::encode_udp_frame(&scaled, self.config.udp_timeout_secs);
                for packet in packets {
                    socket.send_to(&packet, target)?;
                }
                Ok(())
            }
            TransportClient::Http { .. } => {
                let color = frame
                    .iter()
                    .copied()
                    .rfind(|&c| c != Rgb::OFF)
                    .unwrap_or(Rgb::OFF);
                self.set_color(color)
            }
        }
    }

    fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
        match &self.client {
            TransportClient::Udp { socket, target } => {
                let scaled = color.scale_brightness(self.config.brightness);
                let packets = Self::encode_udp_packets(
                    scaled,
                    self.config.led_count,
                    self.config.udp_timeout_secs,
                );
                for packet in packets {
                    socket.send_to(&packet, target)?;
                }
                Ok(())
            }
            TransportClient::Http { agent, url } => {
                let payload = self.build_http_payload(color);
                let body = serde_json::to_string(&payload)
                    .map_err(|e| LedError::Communication(e.to_string()))?;

                agent
                    .post(url)
                    .header("Content-Type", "application/json")
                    .send(body)
                    .map_err(|e| LedError::Communication(format!("WLED HTTP POST failed: {e}")))?;

                Ok(())
            }
        }
    }

    fn keepalive_interval(&self) -> Option<Duration> {
        match self.config.transport {
            WledTransport::Udp => {
                let timeout = self.config.udp_timeout_secs;
                if timeout == 0 || timeout == u8::MAX {
                    None
                } else {
                    let half_ms = (u64::from(timeout) * 1_000) / 2;
                    Some(Duration::from_millis(half_ms.max(250)))
                }
            }
            WledTransport::Http => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn encodes_drgb_packet_for_standard_strip() {
        let packets = WledProvider::encode_udp_packets(Rgb::new(255, 10, 20), 4, 2);
        assert_eq!(packets.len(), 1);
        assert_eq!(
            packets[0],
            vec![
                PROTOCOL_DRGB,
                2,
                255,
                10,
                20,
                255,
                10,
                20,
                255,
                10,
                20,
                255,
                10,
                20
            ]
        );
    }

    #[test]
    fn splits_large_strips_into_dnrgb_packets() {
        let packets = WledProvider::encode_udp_packets(Rgb::RED, 600, 3);
        assert_eq!(packets.len(), 2);

        // First packet: offset 0, 489 LEDs
        assert_eq!(packets[0][0], PROTOCOL_DNRGB);
        assert_eq!(packets[0][1], 3);
        assert_eq!(&packets[0][2..4], &0_u16.to_be_bytes());
        assert_eq!(packets[0].len(), 4 + 489 * 3);

        // Second packet: offset 489, remaining 111 LEDs
        assert_eq!(packets[1][0], PROTOCOL_DNRGB);
        assert_eq!(packets[1][1], 3);
        assert_eq!(&packets[1][2..4], &489_u16.to_be_bytes());
        assert_eq!(packets[1].len(), 4 + 111 * 3);
    }

    #[test]
    fn sends_real_udp_drgb_packet_to_loopback() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let port = receiver.local_addr().unwrap().port();

        let cfg = WledConfig {
            host: "127.0.0.1".to_string(),
            transport: WledTransport::Udp,
            port: Some(port),
            led_count: 3,
            brightness: 255,
            udp_timeout_secs: 2,
            ..WledConfig::default()
        };

        let mut provider = WledProvider::new(cfg).unwrap();
        assert_eq!(provider.keepalive_interval(), Some(Duration::from_secs(1)));

        provider.set_color(Rgb::BLUE).unwrap();

        let mut buf = [0u8; 64];
        let (len, _) = receiver.recv_from(&mut buf).unwrap();
        assert_eq!(
            &buf[..len],
            &[PROTOCOL_DRGB, 2, 0, 0, 255, 0, 0, 255, 0, 0, 255]
        );
    }

    #[test]
    fn sends_real_http_json_state_request_to_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&raw[..hdr_end]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw.len() >= hdr_end + 4 + content_len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&raw).into_owned();

            let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"success\":true}";
            stream.write_all(resp.as_bytes()).unwrap();
            req
        });

        let cfg = WledConfig {
            host: "127.0.0.1".to_string(),
            transport: WledTransport::Http,
            port: Some(port),
            segment_id: 1,
            brightness: 200,
            transition_ds: 0,
            http_timeout_ms: 1_000,
            ..WledConfig::default()
        };

        let mut provider = WledProvider::new(cfg).unwrap();
        assert_eq!(provider.keepalive_interval(), None);

        provider.set_color(Rgb::YELLOW).unwrap();

        let raw_request = server.join().unwrap();
        assert!(raw_request.starts_with("POST /json/state HTTP/1.1"));

        let body = raw_request
            .split("\r\n\r\n")
            .nth(1)
            .expect("HTTP request should have a body");
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["on"], true);
        assert_eq!(parsed["bri"], 200);
        assert_eq!(parsed["tt"], 0);
        assert_eq!(parsed["seg"][0]["id"], 1);
        assert_eq!(parsed["seg"][0]["fx"], 0);
        assert_eq!(parsed["seg"][0]["col"][0], serde_json::json!([255, 255, 0]));
    }
}
