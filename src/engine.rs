use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::color::Rgb;
use crate::error::{AppError, TelemetryError};
use crate::led::LedProvider;
use crate::mapper::{MappedRpm, RpmMapper, StripLayout};
use crate::telemetry::{GameStatus, TelemetryProvider, TelemetrySample};

/// Default polling interval matching the original `time.sleep(0.02)` loop.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Lightweight snapshot of the engine state, suitable for rendering in a live CLI or desktop GUI.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EngineSnapshot {
    pub connected: bool,
    pub game_status: GameStatus,
    pub rpm: u32,
    pub effective_max_rpm: u32,
    pub rpm_ratio: f32,
    pub gear: i32,
    pub speed_kmh: f32,
    pub pit_limiter_on: bool,
    pub car_model: Option<String>,
    pub track: Option<String>,
    pub zone_label: String,
    pub active_color: Rgb,
}

impl EngineSnapshot {
    pub fn waiting() -> Self {
        Self {
            connected: false,
            game_status: GameStatus::Off,
            rpm: 0,
            effective_max_rpm: 0,
            rpm_ratio: 0.0,
            gear: 0,
            speed_kmh: 0.0,
            pit_limiter_on: false,
            car_model: None,
            track: None,
            zone_label: "waiting".to_string(),
            active_color: Rgb::OFF,
        }
    }
}

/// Result of a single telemetry-to-LED tick when connected to a game or simulator.
#[derive(Debug, Clone)]
pub struct TickReport {
    pub sample: TelemetrySample,
    pub mapped: MappedRpm,
    pub color_changed: bool,
    pub led_sent: bool,
    pub car_changed: bool,
}

impl TickReport {
    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            connected: true,
            game_status: self.sample.status,
            rpm: self.sample.rpm,
            effective_max_rpm: self.mapped.effective_max_rpm,
            rpm_ratio: self.mapped.rpm_ratio,
            gear: self.sample.gear,
            speed_kmh: self.sample.speed_kmh,
            pit_limiter_on: self.sample.pit_limiter_on,
            car_model: self.sample.car_model.clone(),
            track: self.sample.track.clone(),
            zone_label: self.mapped.zone_label.clone(),
            active_color: self.mapped.color,
        }
    }
}

/// Outcome of a single engine tick.
#[derive(Debug, Clone)]
pub enum EngineTick {
    /// Telemetry source is not available yet (e.g. Assetto Corsa has not been launched yet
    /// or the user exited back to Content Manager). The engine keeps polling automatically.
    WaitingForGame {
        /// `true` on the first waiting tick after startup or right after a disconnect.
        just_disconnected: bool,
    },
    /// Telemetry sample was read and processed.
    Sample(TickReport),
}

impl EngineTick {
    pub fn snapshot(&self) -> EngineSnapshot {
        match self {
            Self::WaitingForGame { .. } => EngineSnapshot::waiting(),
            Self::Sample(report) => report.snapshot(),
        }
    }
}

/// Core orchestrator reading telemetry, resolving the RPM color, deduplicating LED updates,
/// and honoring provider keepalive intervals (e.g. for WLED UDP realtime).
pub struct RpmLedEngine<T, L> {
    telemetry: T,
    led: L,
    mapper: RpmMapper,
    poll_interval: Duration,
    connected: bool,
    announced_waiting: bool,
    last_zone_index: Option<usize>,
    last_color: Option<Rgb>,
    last_frame: Option<Vec<Rgb>>,
    last_sent_at: Option<Instant>,
    last_car: Option<(Option<String>, u32)>,
}

impl<T, L> RpmLedEngine<T, L>
where
    T: TelemetryProvider,
    L: LedProvider,
{
    pub fn new(telemetry: T, led: L, mapper: RpmMapper, poll_interval: Duration) -> Self {
        Self {
            telemetry,
            led,
            mapper,
            poll_interval,
            connected: false,
            announced_waiting: false,
            last_zone_index: None,
            last_color: None,
            last_frame: None,
            last_sent_at: None,
            last_car: None,
        }
    }

    pub fn mapper(&self) -> &RpmMapper {
        &self.mapper
    }

    /// Replaces the RPM mapper at runtime (for example, when settings change in the GUI).
    /// Resets the cached color/frame so the next tick immediately reflects the updated mapping.
    pub fn set_mapper(&mut self, mapper: RpmMapper) {
        self.mapper = mapper.normalized();
        self.last_zone_index = None;
        self.last_color = None;
        self.last_frame = None;
    }

    pub fn set_poll_interval(&mut self, poll_interval: Duration) {
        self.poll_interval = poll_interval.max(Duration::from_millis(1));
    }

    pub fn led_mut(&mut self) -> &mut L {
        &mut self.led
    }

    /// Executes a single read -> map -> conditional LED update cycle at the current time.
    pub fn tick(&mut self) -> Result<EngineTick, AppError> {
        self.tick_at(Instant::now())
    }

    /// Executes a single tick using an explicit timestamp (useful for deterministic tests).
    pub fn tick_at(&mut self, now: Instant) -> Result<EngineTick, AppError> {
        let sample = match self.telemetry.read_sample() {
            Ok(sample) => sample,
            Err(TelemetryError::NotAvailable { .. }) => {
                let just_disconnected = self.connected || !self.announced_waiting;
                self.connected = false;
                self.announced_waiting = true;
                self.last_zone_index = None;
                self.last_color = None;
                self.last_frame = None;
                self.last_sent_at = None;
                self.last_car = None;
                return Ok(EngineTick::WaitingForGame { just_disconnected });
            }
            Err(err) => return Err(AppError::Telemetry(err)),
        };

        self.connected = true;
        self.announced_waiting = false;

        let effective_max = self
            .mapper
            .max_rpm_override()
            .or_else(|| sample.max_rpm.filter(|&v| v > 0))
            .unwrap_or_else(|| self.mapper.fallback_max_rpm());

        let current_car = (sample.car_model.clone(), effective_max);
        let car_changed = self.last_car.as_ref() != Some(&current_car);
        if car_changed {
            self.last_car = Some(current_car);
            self.last_zone_index = None;
        }

        let mapped = self
            .mapper
            .map_rpm_with_state(sample.rpm, sample.max_rpm, self.last_zone_index);
        self.last_zone_index = Some(mapped.zone_index);

        let color_changed = self.last_color != Some(mapped.color);
        let keepalive_due = match (self.led.keepalive_interval(), self.last_sent_at) {
            (Some(interval), Some(last)) => now.saturating_duration_since(last) >= interval,
            _ => false,
        };

        let led_sent = if self.mapper.strip_layout() != StripLayout::Solid {
            if let Some(led_count) = self.led.addressable_led_count() {
                let frame = self.mapper.render_strip(&mapped, led_count);
                let frame_changed = self.last_frame.as_ref() != Some(&frame);
                if frame_changed || keepalive_due {
                    self.led.set_frame(&frame)?;
                    self.last_frame = Some(frame);
                    self.last_color = Some(mapped.color);
                    self.last_sent_at = Some(now);
                    true
                } else {
                    false
                }
            } else if color_changed || keepalive_due {
                self.led.set_color(mapped.color)?;
                self.last_color = Some(mapped.color);
                self.last_sent_at = Some(now);
                true
            } else {
                false
            }
        } else if color_changed || keepalive_due {
            self.led.set_color(mapped.color)?;
            self.last_color = Some(mapped.color);
            self.last_frame = None;
            self.last_sent_at = Some(now);
            true
        } else {
            false
        };

        Ok(EngineTick::Sample(TickReport {
            sample,
            mapped,
            color_changed,
            led_sent,
            car_changed,
        }))
    }

    /// Runs the polling loop until `stop_flag` becomes `true`, invoking `on_tick` on each cycle.
    pub fn run_until(
        &mut self,
        stop_flag: &AtomicBool,
        mut on_tick: impl FnMut(&EngineTick),
    ) -> Result<(), AppError> {
        while !stop_flag.load(Ordering::Relaxed) {
            let tick = self.tick()?;
            on_tick(&tick);
            thread::sleep(self.poll_interval);
        }

        self.led.shutdown()?;
        Ok(())
    }

    /// Runs the polling loop indefinitely, printing connection, car, and color transitions to stdout.
    pub fn run_forever(&mut self) -> Result<(), AppError> {
        println!(
            "Starting RPM LED monitor (telemetry: {}, led: {}, poll: {:?})",
            self.telemetry.name(),
            self.led.name(),
            self.poll_interval
        );

        let never_stop = AtomicBool::new(false);
        self.run_until(&never_stop, print_cli_tick)
    }
}

/// Prints concise human-readable updates for CLI runners.
pub fn print_cli_tick(tick: &EngineTick) {
    match tick {
        EngineTick::WaitingForGame {
            just_disconnected: true,
        } => {
            println!("Waiting for Assetto Corsa session...");
        }
        EngineTick::WaitingForGame {
            just_disconnected: false,
        } => {}
        EngineTick::Sample(report) => {
            if report.car_changed {
                let car = report.sample.car_model.as_deref().unwrap_or("unknown");
                println!(
                    "Car active: {} (rev limiter: {} RPM)",
                    car, report.mapped.effective_max_rpm
                );
            }
            if report.color_changed {
                println!(
                    "RPM: {:>5}/{} ({:>5.1}%, {:<11}) -> {}",
                    report.sample.rpm,
                    report.mapped.effective_max_rpm,
                    report.mapped.rpm_ratio * 100.0,
                    report.mapped.zone_label,
                    report.mapped.color
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::LedError;
    use crate::mapper::RpmZone;
    use std::collections::VecDeque;

    enum MockStep {
        Waiting,
        Data(u32, Option<u32>, Option<&'static str>),
    }

    struct MockTelemetry(VecDeque<MockStep>);

    impl TelemetryProvider for MockTelemetry {
        fn name(&self) -> &str {
            "mock"
        }

        fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
            match self.0.pop_front().unwrap_or(MockStep::Waiting) {
                MockStep::Waiting => Err(TelemetryError::NotAvailable {
                    name: "Local\\acpmf_physics".to_string(),
                }),
                MockStep::Data(rpm, max_rpm, car) => Ok(TelemetrySample {
                    packet_id: 1,
                    rpm,
                    max_rpm,
                    gear: 3,
                    speed_kmh: 100.0,
                    throttle: 1.0,
                    brake: 0.0,
                    pit_limiter_on: false,
                    status: GameStatus::Live,
                    car_model: car.map(str::to_string),
                    track: Some("monza".into()),
                }),
            }
        }
    }

    struct RecordingLed {
        sent: Vec<Rgb>,
        keepalive: Option<Duration>,
        shutdown_called: bool,
    }

    impl RecordingLed {
        fn new(keepalive: Option<Duration>) -> Self {
            Self {
                sent: Vec::new(),
                keepalive,
                shutdown_called: false,
            }
        }
    }

    impl LedProvider for RecordingLed {
        fn name(&self) -> &str {
            "recording"
        }

        fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
            self.sent.push(color);
            Ok(())
        }

        fn keepalive_interval(&self) -> Option<Duration> {
            self.keepalive
        }

        fn shutdown(&mut self) -> Result<(), LedError> {
            self.shutdown_called = true;
            Ok(())
        }
    }

    #[test]
    fn waits_for_game_then_connects_and_reconnects_cleanly() {
        let telemetry = MockTelemetry(VecDeque::from([
            MockStep::Waiting,
            MockStep::Waiting,
            MockStep::Data(3_000, Some(7_000), Some("car_a")),
            MockStep::Waiting,
            MockStep::Data(8_500, Some(9_000), Some("car_b")),
        ]));
        let led = RecordingLed::new(None);
        let discrete_mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            discrete_mapper,
            DEFAULT_POLL_INTERVAL,
        );

        let now = Instant::now();
        assert!(matches!(
            engine.tick_at(now).unwrap(),
            EngineTick::WaitingForGame {
                just_disconnected: true
            }
        ));
        assert!(matches!(
            engine.tick_at(now).unwrap(),
            EngineTick::WaitingForGame {
                just_disconnected: false
            }
        ));

        let connected = engine.tick_at(now).unwrap();
        assert!(connected.snapshot().connected);
        assert_eq!(connected.snapshot().car_model.as_deref(), Some("car_a"));

        assert!(matches!(
            engine.tick_at(now).unwrap(),
            EngineTick::WaitingForGame {
                just_disconnected: true
            }
        ));

        let reconnected = engine.tick_at(now).unwrap();
        assert!(reconnected.snapshot().connected);
        assert_eq!(reconnected.snapshot().car_model.as_deref(), Some("car_b"));
        assert_eq!(reconnected.snapshot().effective_max_rpm, 9_000);
    }

    #[test]
    fn deduplicates_colors_and_detects_car_limiter_changes() {
        let telemetry = MockTelemetry(VecDeque::from([
            MockStep::Data(3_000, Some(7_000), Some("car_a")),
            MockStep::Data(4_500, Some(7_000), Some("car_a")),
            MockStep::Data(6_000, Some(7_000), Some("car_a")),
            MockStep::Data(6_950, Some(7_000), Some("car_a")),
            MockStep::Data(7_000, Some(10_000), Some("car_b")),
        ]));
        let led = RecordingLed::new(None);
        let discrete_mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            discrete_mapper,
            DEFAULT_POLL_INTERVAL,
        );

        let now = Instant::now();
        let reports: Vec<TickReport> = (0..5)
            .map(|_| match engine.tick_at(now).unwrap() {
                EngineTick::Sample(r) => r,
                EngineTick::WaitingForGame { .. } => panic!("expected sample"),
            })
            .collect();

        assert_eq!(
            reports.iter().map(|r| r.led_sent).collect::<Vec<_>>(),
            vec![true, false, true, true, true]
        );
        assert_eq!(
            reports.iter().map(|r| r.car_changed).collect::<Vec<_>>(),
            vec![true, false, false, false, true]
        );
        assert_eq!(
            engine.led.sent,
            vec![Rgb::GREEN, Rgb::YELLOW_GREEN, Rgb::PURPLE, Rgb::GREEN]
        );
    }

    #[test]
    fn resends_current_color_when_provider_keepalive_expires() {
        let telemetry = MockTelemetry(VecDeque::from([
            MockStep::Data(3_000, Some(7_000), Some("car_a")),
            MockStep::Data(3_100, Some(7_000), Some("car_a")),
            MockStep::Data(3_200, Some(7_000), Some("car_a")),
        ]));
        let led = RecordingLed::new(Some(Duration::from_secs(1)));
        let discrete_mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            discrete_mapper,
            DEFAULT_POLL_INTERVAL,
        );

        let t0 = Instant::now();
        let unwrap_sample = |t: EngineTick| match t {
            EngineTick::Sample(r) => r,
            _ => panic!("expected sample"),
        };

        let r0 = unwrap_sample(engine.tick_at(t0).unwrap());
        let r1 = unwrap_sample(engine.tick_at(t0 + Duration::from_millis(400)).unwrap());
        let r2 = unwrap_sample(engine.tick_at(t0 + Duration::from_millis(1_100)).unwrap());

        assert!(r0.color_changed && r0.led_sent);
        assert!(!r1.color_changed && !r1.led_sent);
        assert!(!r2.color_changed && r2.led_sent);
        assert_eq!(engine.led.sent, vec![Rgb::GREEN, Rgb::GREEN]);
    }

    #[test]
    fn hot_updating_mapper_forces_immediate_led_refresh_and_run_until_stops_cleanly() {
        let telemetry = MockTelemetry(VecDeque::from([
            MockStep::Data(3_000, Some(7_000), Some("car_a")),
            MockStep::Data(3_000, Some(7_000), Some("car_a")),
        ]));
        let led = RecordingLed::new(None);
        let discrete_mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            discrete_mapper,
            Duration::from_millis(1),
        );

        let first = engine.tick().unwrap();
        assert_eq!(first.snapshot().active_color, Rgb::GREEN);

        engine.set_mapper(RpmMapper::new(
            vec![RpmZone::new("custom", 0.0, Rgb::new(0, 128, 255))],
            7_000,
            None,
            false,
        ));

        let stop = AtomicBool::new(false);
        let mut snapshots = Vec::new();
        engine
            .run_until(&stop, |tick| {
                snapshots.push(tick.snapshot());
                stop.store(true, Ordering::Relaxed);
            })
            .unwrap();

        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].active_color, Rgb::new(0, 128, 255));
        assert!(engine.led.shutdown_called);
    }
}
