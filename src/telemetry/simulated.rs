use crate::error::TelemetryError;
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Deterministic simulated telemetry source that sweeps RPM up and down
/// for local development and testing without Assetto Corsa running.
pub struct SimulatedTelemetry {
    packet_id: i32,
    rpm: u32,
    min_rpm: u32,
    max_rpm: u32,
    step: u32,
    ascending: bool,
}

impl SimulatedTelemetry {
    pub fn new(min_rpm: u32, max_rpm: u32, step: u32) -> Self {
        Self {
            packet_id: 0,
            rpm: min_rpm,
            min_rpm,
            max_rpm,
            step: step.max(1),
            ascending: true,
        }
    }
}

impl Default for SimulatedTelemetry {
    fn default() -> Self {
        Self::new(2_500, 7_300, 75)
    }
}

impl TelemetryProvider for SimulatedTelemetry {
    fn name(&self) -> &str {
        "Simulated Telemetry"
    }

    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        self.packet_id = self.packet_id.wrapping_add(1);
        let current_rpm = self.rpm;

        if self.ascending {
            if self.rpm.saturating_add(self.step) >= self.max_rpm {
                self.rpm = self.max_rpm;
                self.ascending = false;
            } else {
                self.rpm += self.step;
            }
        } else if self.rpm <= self.min_rpm.saturating_add(self.step) {
            self.rpm = self.min_rpm;
            self.ascending = true;
        } else {
            self.rpm -= self.step;
        }

        Ok(TelemetrySample {
            packet_id: self.packet_id,
            rpm: current_rpm,
            gear: 3,
            speed_kmh: (current_rpm as f32) * 0.025,
            throttle: if self.ascending { 1.0 } else { 0.0 },
            brake: if self.ascending { 0.0 } else { 0.5 },
            pit_limiter_on: false,
        })
    }
}
