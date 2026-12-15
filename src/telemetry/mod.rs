pub mod assetto_corsa;
pub mod simulated;

use serde::{Deserialize, Serialize};

use crate::error::TelemetryError;

/// Session status reported by Assetto Corsa's `SPageFileGraphic` (`Local\acpmf_graphics`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameStatus {
    Off,
    Replay,
    #[default]
    Live,
    Pause,
    Unknown(i32),
}

impl GameStatus {
    pub fn from_ac_code(code: i32) -> Self {
        match code {
            0 => Self::Off,
            1 => Self::Replay,
            2 => Self::Live,
            3 => Self::Pause,
            other => Self::Unknown(other),
        }
    }
}

/// A single telemetry snapshot read from a racing simulator.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySample {
    pub packet_id: i32,
    pub rpm: u32,
    /// Dynamic or car-specific rev limiter reported by the simulator, if available.
    pub max_rpm: Option<u32>,
    pub gear: i32,
    pub speed_kmh: f32,
    pub throttle: f32,
    pub brake: f32,
    pub pit_limiter_on: bool,
    pub status: GameStatus,
    pub car_model: Option<String>,
    pub track: Option<String>,
}

/// Source of live engine telemetry.
///
/// Implementing this trait allows plugging in Assetto Corsa shared memory,
/// a simulator/mock source for testing, or other sim racing titles in the future.
pub trait TelemetryProvider {
    fn name(&self) -> &str;
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError>;
}

impl<T: TelemetryProvider + ?Sized> TelemetryProvider for Box<T> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        (**self).read_sample()
    }
}
