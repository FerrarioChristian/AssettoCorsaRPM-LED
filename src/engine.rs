use std::thread;
use std::time::Duration;

use crate::color::Rgb;
use crate::error::AppError;
use crate::led::LedProvider;
use crate::mapper::RpmMapper;
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Default polling interval matching the original `time.sleep(0.02)` loop.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Result of a single telemetry-to-LED tick.
#[derive(Debug, Clone)]
pub struct TickReport {
    pub sample: TelemetrySample,
    pub color: Rgb,
    pub led_updated: bool,
}

/// Core orchestrator reading telemetry, resolving the RPM color, and deduplicating LED updates.
pub struct RpmLedEngine<T, L> {
    telemetry: T,
    led: L,
    mapper: RpmMapper,
    poll_interval: Duration,
    last_state: Option<usize>,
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
            last_state: None,
        }
    }

    /// Executes a single read -> map -> conditional LED update cycle.
    pub fn tick(&mut self) -> Result<TickReport, AppError> {
        let sample = self.telemetry.read_sample()?;
        let band = self.mapper.map_rpm(sample.rpm);

        let led_updated = if self.last_state != Some(band.state_id) {
            self.led.set_color(band.color)?;
            self.last_state = Some(band.state_id);
            true
        } else {
            false
        };

        Ok(TickReport {
            sample,
            color: band.color,
            led_updated,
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
            if report.led_updated {
                println!("RPM: {:>5} -> {}", report.sample.rpm, report.color);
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

    struct MockTelemetry(VecDeque<u32>);

    impl TelemetryProvider for MockTelemetry {
        fn name(&self) -> &str {
            "mock"
        }

        fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
            let rpm = self.0.pop_front().unwrap_or(0);
            Ok(TelemetrySample {
                packet_id: 1,
                rpm,
                gear: 2,
                speed_kmh: 100.0,
                throttle: 1.0,
                brake: 0.0,
                pit_limiter_on: false,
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
    fn deduplicates_consecutive_identical_states() {
        let telemetry = MockTelemetry(VecDeque::from([3000, 4500, 5999, 6100, 6250, 7100, 7200, 5000]));
        let led = RecordingLed::default();
        let mut engine = RpmLedEngine::new(
            telemetry,
            led,
            RpmMapper::legacy_default(),
            DEFAULT_POLL_INTERVAL,
        );

        let mut updates = Vec::new();
        for _ in 0..8 {
            updates.push(engine.tick().unwrap().led_updated);
        }

        assert_eq!(updates, vec![true, false, false, true, false, true, false, true]);
        assert_eq!(
            engine.led.sent,
            vec![Rgb::GREEN, Rgb::YELLOW_GREEN, Rgb::PURPLE, Rgb::GREEN]
        );
    }
}
