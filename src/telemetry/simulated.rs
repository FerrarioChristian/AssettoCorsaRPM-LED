use crate::error::TelemetryError;
use crate::telemetry::{GameStatus, TelemetryProvider, TelemetrySample};

/// Deterministic simulated telemetry source that sweeps RPM up and down
/// across a configured car rev limiter for local development and testing.
pub struct SimulatedTelemetry {
    packet_id: i32,
    rpm: u32,
    min_rpm: u32,
    max_rpm: u32,
    step: u32,
    ascending: bool,
    car_model: String,
    track: String,
}

impl SimulatedTelemetry {
    pub fn new(car_model: impl Into<String>, min_rpm: u32, max_rpm: u32, step: u32) -> Self {
        Self {
            packet_id: 0,
            rpm: min_rpm,
            min_rpm,
            max_rpm,
            step: step.max(1),
            ascending: true,
            car_model: car_model.into(),
            track: "monza".to_string(),
        }
    }
}

impl Default for SimulatedTelemetry {
    fn default() -> Self {
        Self::new("ks_ferrari_488_gt3", 2_500, 8_200, 80)
    }
}

impl TelemetryProvider for SimulatedTelemetry {
    fn name(&self) -> &str {
        "Simulated Telemetry"
    }

    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        self.packet_id = self.packet_id.wrapping_add(1);
        let current_rpm = self.rpm;
        let peak_rpm = self.max_rpm.saturating_add(150);

        if self.ascending {
            if self.rpm.saturating_add(self.step) >= peak_rpm {
                self.rpm = peak_rpm;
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
            max_rpm: Some(self.max_rpm),
            gear: 4,
            speed_kmh: (current_rpm as f32) * 0.025,
            throttle: if self.ascending { 1.0 } else { 0.0 },
            brake: if self.ascending { 0.0 } else { 0.5 },
            pit_limiter_on: false,
            status: GameStatus::Live,
            car_model: Some(self.car_model.clone()),
            track: Some(self.track.clone()),
        })
    }
}
