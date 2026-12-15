use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::led::LedConfig;
use crate::mapper::RpmMapper;

/// Minimal telemetry settings stored in `config.toml`.
///
/// Car model, track, and rev limiter are detected automatically from Assetto Corsa's
/// shared memory (`acpmf_static` + `acpmf_physics`), so users never need to configure them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    /// Polling period in milliseconds (default: 20 ms = 50 Hz).
    pub poll_interval_ms: u64,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 20,
        }
    }
}

impl TelemetryConfig {
    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.poll_interval_ms.max(1))
    }
}

/// Top-level application configuration.
///
/// Keeps only user-facing settings (LED controller IP/mode/brightness and RPM zones/colors),
/// while car & rev-limiter data are detected automatically from Assetto Corsa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub telemetry: TelemetryConfig,
    pub led: LedConfig,
    pub rpm: RpmMapper,
}

impl AppConfig {
    /// Parses configuration from a TOML string and normalizes RPM zones.
    pub fn from_toml_str(contents: &str) -> Result<Self, ConfigError> {
        let mut cfg: Self = toml::from_str(contents)?;
        cfg.rpm = cfg.rpm.normalized();
        Ok(cfg)
    }

    /// Loads configuration from disk.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let contents = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&contents)
    }

    /// Serializes the configuration to a formatted TOML string.
    pub fn to_toml_pretty(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Writes the configuration to disk as formatted TOML.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> Result<(), ConfigError> {
        let path = path.as_ref();
        let serialized = self.to_toml_pretty()?;
        fs::write(path, serialized).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;
    use crate::led::wled::{WledConfig, WledTransport};
    use crate::mapper::DEFAULT_HYSTERESIS_RATIO;

    #[test]
    fn round_trips_default_config_through_toml() {
        let original = AppConfig::default();
        let encoded = original.to_toml_pretty().unwrap();
        let decoded = AppConfig::from_toml_str(&encoded).unwrap();
        assert_eq!(original, decoded);
    }

    #[test]
    fn parses_example_config_file_in_repo_root() {
        let example = include_str!("../config.example.toml");
        let cfg = AppConfig::from_toml_str(example).expect("config.example.toml must stay valid");

        assert_eq!(cfg.telemetry.poll_interval_ms, 20);
        assert_eq!(
            cfg.led,
            LedConfig::Wled(WledConfig {
                host: "192.168.1.50".to_string(),
                transport: WledTransport::Udp,
                port: None,
                led_count: 60,
                segment_id: 0,
                brightness: 255,
                transition_ds: 0,
                udp_timeout_secs: 2,
                http_timeout_ms: 500,
            })
        );
        assert_eq!(cfg.rpm.zones().len(), 6);
        assert!((cfg.rpm.hysteresis_ratio() - DEFAULT_HYSTERESIS_RATIO).abs() < f32::EPSILON);
        assert_eq!(cfg.rpm.zones().last().unwrap().color, Rgb::PURPLE);
    }
}
