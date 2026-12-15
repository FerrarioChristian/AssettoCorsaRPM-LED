use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::color::Rgb;
use crate::error::AppError;
use crate::led::LedProvider;
use crate::mapper::{MappedRpm, RpmMapper};
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Default polling interval matching the original `time.sleep(0.02)` loop.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Lightweight snapshot of the engine state, suitable for rendering in a live CLI or future GUI.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EngineSnapshot {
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

/// Result of a single telemetry-to-LED tick.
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

/// Core orchestrator reading telemetry, resolving the RPM color, deduplicating LED updates,
/// and honoring provider keepalive intervals (e.g. for WLED UDP realtime).
pub struct RpmLedEngine<T, L> {
    telemetry: T,
    led: L,
    mapper: RpmMapper,
    poll_interval: Duration,
    last_zone_index: Option<usize>,
    last_color: Option<Rgb>,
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
            last_zone_index: None,
            last_color: None,
            last_sent_at: None,
            last_car: None,
        }
    }

    pub fn mapper(&self) -> &RpmMapper {
        &self.mapper
    }

    /// Replaces the RPM mapper at runtime (for example, when settings change in a future GUI).
    /// Resets the cached color so the next tick immediately reflects the updated mapping.
    pub fn set_mapper(&mut self, mapper: RpmMapper) {
        self.mapper = mapper.normalized();
        self.last_zone_index = None;
        self.last_color = None;
    }

    pub fn set_poll_interval(&mut self, poll_interval: Duration) {
        self.poll_interval = poll_interval.max(Duration::from_millis(1));
    }

    /// Executes a single read -> map -> conditional LED update cycle at the current time.
    pub fn tick(&mut self) -> Result<TickReport, AppError> {
        self.tick_at(Instant::now())
    }

    /// Executes a single tick using an explicit timestamp (useful for deterministic tests).
    pub fn tick_at(&mut self, now: Instant) -> Result<TickReport, AppError> {
        let sample = self.telemetry.read_sample()?;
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

        let led_sent = if color_changed || keepalive_due {
            self.led.set_color(mapped.color)?;
            self.last_color = Some(mapped.color);
            self.last_sent_at = Some(now);
            true
        } else {
            false
        };

        Ok(TickReport {
            sample,
            mapped,
            color_changed,
            led_sent,
            car_changed,
        })
    }

    /// Runs the polling loop until `stop_flag` becomes `true`, invoking `on_tick` on each cycle.
    ///
    /// Designed so both CLI runners and future GUI background workers can share the same loop.
    pub fn run_until(
        &mut self,
        stop_flag: &AtomicBool,
        mut on_tick: impl FnMut(&TickReport),
    ) -> Result<(), AppError> {
        while !stop_flag.load(Ordering::Relaxed) {
            let report = self.tick()?;
            on_tick(&report);
            thread::sleep(self.poll_interval);
        }

        self.led.shutdown()?;
        Ok(())
    }

    /// Runs the polling loop indefinitely, printing car and color transitions to stdout.
    pub fn run_forever(&mut self) -> Result<(), AppError> {
        println!(
            "Starting RPM LED monitor (telemetry: {}, led: {}, poll: {:?})",
            self.telemetry.name(),
            self.led.name(),
            self.poll_interval
        );

        let never_stop = AtomicBool::new(false);
        self.run_until(&never_stop, |report| {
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{LedError, TelemetryError};
    use crate::mapper::RpmZone;
    use std::collections::VecDeque;

    struct MockTelemetry(VecDeque<(u32, Option<u32>, Option<&'static str>)>);

    impl TelemetryProvider for MockTelemetry {
        fn name(&self) -> &str {
            "mock"
        }

        fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
            let (rpm, max_rpm, car) = self
                .0
                .pop_front()
                .unwrap_or((3_000, Some(7_000), Some("car_a")));
            Ok(TelemetrySample {
                packet_id: 1,
                rpm,
                max_rpm,
                gear: 2,
                speed_kmh: 100.0,
                throttle: 1.0,
                brake: 0.0,
                pit_limiter_on: false,
                car_model: car.map(str::to_string),
                track: Some("monza".into()),
            })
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
    fn deduplicates_colors_and_detects_car_limiter_changes() {
        let telemetry = MockTelemetry(VecDeque::from([
            (3_000, Some(7_000), Some("car_a")),
            (4_500, Some(7_000), Some("car_a")),
            (6_000, Some(7_000), Some("car_a")),
            (6_950, Some(7_000), Some("car_a")),
            (7_000, Some(10_000), Some("car_b")),
        ]));
        let led = RecordingLed::new(None);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            RpmMapper::default(),
            DEFAULT_POLL_INTERVAL,
        );

        let now = Instant::now();
        let reports: Vec<TickReport> = (0..5).map(|_| engine.tick_at(now).unwrap()).collect();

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
            (3_000, Some(7_000), Some("car_a")),
            (3_100, Some(7_000), Some("car_a")),
            (3_200, Some(7_000), Some("car_a")),
        ]));
        let led = RecordingLed::new(Some(Duration::from_secs(1)));
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            RpmMapper::default(),
            DEFAULT_POLL_INTERVAL,
        );

        let t0 = Instant::now();
        let r0 = engine.tick_at(t0).unwrap();
        let r1 = engine.tick_at(t0 + Duration::from_millis(400)).unwrap();
        let r2 = engine.tick_at(t0 + Duration::from_millis(1_100)).unwrap();

        assert!(r0.color_changed && r0.led_sent);
        assert!(!r1.color_changed && !r1.led_sent);
        assert!(!r2.color_changed && r2.led_sent);
        assert_eq!(engine.led.sent, vec![Rgb::GREEN, Rgb::GREEN]);
    }

    #[test]
    fn hot_updating_mapper_forces_immediate_led_refresh_and_run_until_stops_cleanly() {
        let telemetry = MockTelemetry(VecDeque::from([
            (3_000, Some(7_000), Some("car_a")),
            (3_000, Some(7_000), Some("car_a")),
        ]));
        let led = RecordingLed::new(None);
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            RpmMapper::default(),
            Duration::from_millis(1),
        );

        let first = engine.tick().unwrap();
        assert_eq!(first.snapshot().active_color, Rgb::GREEN);

        // Live-update zones as a future GUI would
        engine.set_mapper(RpmMapper::new(
            vec![RpmZone::new("custom", 0.0, Rgb::new(0, 128, 255))],
            7_000,
            None,
            false,
        ));

        let stop = AtomicBool::new(false);
        let mut snapshots = Vec::new();
        engine
            .run_until(&stop, |report| {
                snapshots.push(report.snapshot());
                stop.store(true, Ordering::Relaxed);
            })
            .unwrap();

        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].active_color, Rgb::new(0, 128, 255));
        assert!(engine.led.shutdown_called);
    }
}
