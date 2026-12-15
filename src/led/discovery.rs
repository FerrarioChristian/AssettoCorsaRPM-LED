use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};

use crate::error::LedError;

/// mDNS service type advertised by ESP32 devices running WLED.
pub const WLED_MDNS_SERVICE_TYPE: &str = "_wled._tcp.local.";

/// A WLED ESP32 device discovered on the local network via mDNS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredWled {
    pub name: String,
    pub hostname: String,
    pub ip: IpAddr,
    pub port: u16,
}

impl DiscoveredWled {
    /// Returns the preferred host string to store in `WledConfig::host` (the IPv4/IPv6 address).
    pub fn host_string(&self) -> String {
        self.ip.to_string()
    }
}

/// Scans the local network for ESP32 devices advertising `_wled._tcp.local.` via mDNS
/// for up to `timeout` duration.
pub fn discover_wled_devices(timeout: Duration) -> Result<Vec<DiscoveredWled>, LedError> {
    let daemon = ServiceDaemon::new()
        .map_err(|e| LedError::Communication(format!("failed to start mDNS daemon: {e}")))?;
    let receiver = daemon
        .browse(WLED_MDNS_SERVICE_TYPE)
        .map_err(|e| LedError::Communication(format!("failed to browse mDNS services: {e}")))?;

    let deadline = Instant::now() + timeout;
    let mut found: BTreeMap<IpAddr, DiscoveredWled> = BTreeMap::new();

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }

        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                // Prefer IPv4 addresses since ESP32 WLED UDP/HTTP typically binds IPv4.
                let selected_ip = info
                    .get_addresses()
                    .iter()
                    .copied()
                    .find(|ip| ip.is_ipv4())
                    .or_else(|| info.get_addresses().iter().copied().next());

                if let Some(ip) = selected_ip {
                    let display_name = info
                        .get_fullname()
                        .strip_suffix(&format!(".{WLED_MDNS_SERVICE_TYPE}"))
                        .unwrap_or(info.get_fullname())
                        .to_string();
                    let hostname = info.get_hostname().trim_end_matches('.').to_string();

                    found.entry(ip).or_insert(DiscoveredWled {
                        name: display_name,
                        hostname,
                        ip,
                        port: info.get_port(),
                    });
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let _ = daemon.stop_browse(WLED_MDNS_SERVICE_TYPE);
    let _ = daemon.shutdown();

    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn formats_discovered_device_host_string() {
        let dev = DiscoveredWled {
            name: "wled-rig".to_string(),
            hostname: "wled-rig.local".to_string(),
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
            port: 80,
        };
        assert_eq!(dev.host_string(), "192.168.1.77");
    }
}
