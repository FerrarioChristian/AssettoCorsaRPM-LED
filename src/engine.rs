use std::thread;
use std::time::Duration;

use crate::color::Rgb;
use crate::error::AppError;
use crate::led::LedProvider;
use crate::mapper::{MappedRpm, RpmMapper};
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Default polling interval matching the original `time.sleep(0.02)` loop.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Result of a single telemetry-to-LED tick.
#[derive(Debug, Clone)]
pub struct TickReport {
    pub sample: TelemetrySample,
    pub mapped: MappedRpm,
    pub led_updated: bool,
    pub car_changed: bool,
}

/// Core orchestrator reading telemetry, resolving the RPM color, and deduplicating LED updates.
pub struct RpmLedEngine<T, L> {
    telemetry: T,
    led: L,
    mapper: RpmMapper,
    poll_interval: Duration,
    last_color: Option<Rgb>,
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
            last_color: None,
            last_car: None,
        }
    }

    /// Executes a single read -> map -> conditional LED update cycle.
    pub fn tick(&mut self) -> Result<TickReport, AppError> {
        let sample = self.telemetry.read_sample()?;
        let mapped = self.mapper.map_rpm(sample.rpm, sample.max_rpm);

        let current_car = (sample.car_model.clone(), mapped.effective_max_rpm);
        let car_changed = self.last_car.as_ref() != Some(&current_car);
        if car_changed {
            self.last_car = Some(current_car);
        }

        let led_updated = if self.last_color != Some(mapped.color) {
            self.led.set_color(mapped.color)?;
            self.last_color = Some(mapped.color);
            true
        } else {
            false
        };

        Ok(TickReport {
            sample,
            mapped,
            led_updated,
            car_changed,
        })
    }

    /// Runs the polling loop indefinitely until an error occurs.
    pub fn run_forever(&mut self) -> Result<(), AppError> {
        println!(
            "Starting RPM LED monitor (telemetry: {}, led: {}, poll: {:?})",
            self.telemetry.name(),
            self.led.name(),
            self.poll_interval
        );

        loop {
            let report = self.tick()?;
            if report.car_changed {
                let car = report.sample.car_model.as_deref().unwrap_or("unknown");
                println!(
                    "Car active: {} (rev limiter: {} RPM)",
                    car, report.mapped.effective_max_rpm
                );
            }
            if report.led_updated {
                println!(
                    "RPM: {:>5}/{} ({:>5.1}%, {:<11}) -> {}",
                    report.sample.rpm,
                    report.mapped.effective_max_rpm,
                    report.mapped.rpm_ratio * 100.0,
                    report.mapped.zone_label,
                    report.mapped.color
                );
            }
            thread::sleep(self.poll_interval);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{LedError, TelemetryError};
    use std::collections::VecDeque;

    struct MockTelemetry(VecDeque<(u32, Option<u32>, Option<&'static str>)>);

    impl TelemetryProvider for MockTelemetry {
        fn name(&self) -> &str {
            "mock"
        }

        fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
            let (rpm, max_rpm, car) = self.0.pop_front().unwrap_or((0, Some(7_000), None));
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

    #[derive(Default)]
    struct RecordingLed {
        sent: Vec<Rgb>,
    }

    impl LedProvider for RecordingLed {
        fn name(&self) -> &str {
            "recording"
        }

        fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
            self.sent.push(color);
            Ok(())
        }
    }

    #[test]
    fn deduplicates_colors_and_detects_car_limiter_changes() {
        let telemetry = MockTelemetry(VecDeque::from([
            (3_000, Some(7_000), Some("car_a")),
            (4_500, Some(7_000), Some("car_a")),
            (6_000, Some(7_000), Some("car_a")), // 85.7% -> yellow-green
            (6_950, Some(7_000), Some("car_a")), // 99.3% -> purple
            (7_000, Some(10_000), Some("car_b")), // car switch! 70% -> green
        ]));
        let led = RecordingLed::default();
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            RpmMapper::default(),
            DEFAULT_POLL_INTERVAL,
        );

        let reports: Vec<TickReport> = (0..5).map(|_| engine.tick().unwrap()).collect();

        assert_eq!(
            reports.iter().map(|r| r.led_updated).collect::<Vec<_>>(),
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
}
