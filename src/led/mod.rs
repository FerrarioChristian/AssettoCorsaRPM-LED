pub mod console;
pub mod discovery;
pub mod wled;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::color::Rgb;
use crate::error::LedError;
use crate::led::console::ConsoleLedProvider;
use crate::led::wled::{WledConfig, WledProvider};

/// Abstraction over any LED controller backend (WLED, console logger, Hue, OpenRGB, etc.).
pub trait LedProvider {
    fn name(&self) -> &str;

    /// Sends a solid color update to the LED controller.
    fn set_color(&mut self, color: Rgb) -> Result<(), LedError>;

    /// Number of addressable LEDs supported by this provider, or `None` for single-color devices.
    fn addressable_led_count(&self) -> Option<usize> {
        None
    }

    /// Sends a per-LED RGB frame (used for progressive shift-light bars on addressable strips).
    ///
    /// Providers that only support a single color fall back to `set_color` automatically.
    fn set_frame(&mut self, frame: &[Rgb]) -> Result<(), LedError> {
        let fallback = frame
            .iter()
            .copied()
            .rfind(|&c| c != Rgb::OFF)
            .unwrap_or(Rgb::OFF);
        self.set_color(fallback)
    }

    /// Optional interval at which the current color/frame should be re-sent even if unchanged
    /// (for example, to prevent UDP realtime streams like WLED DRGB from timing out).
    fn keepalive_interval(&self) -> Option<Duration> {
        None
    }

    /// Optional graceful shutdown hook (e.g., turning off or releasing realtime lock).
    fn shutdown(&mut self) -> Result<(), LedError> {
        Ok(())
    }
}

impl<L: LedProvider + ?Sized> LedProvider for Box<L> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
        (**self).set_color(color)
    }

    fn addressable_led_count(&self) -> Option<usize> {
        (**self).addressable_led_count()
    }

    fn set_frame(&mut self, frame: &[Rgb]) -> Result<(), LedError> {
        (**self).set_frame(frame)
    }

    fn keepalive_interval(&self) -> Option<Duration> {
        (**self).keepalive_interval()
    }

    fn shutdown(&mut self) -> Result<(), LedError> {
        (**self).shutdown()
    }
}

/// Serializable provider configuration.
///
/// New LED backends (e.g. OpenRGB, Philips Hue, Serial/Arduino, MQTT, Zled)
/// can be plugged in by adding a new variant here and implementing [`LedProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum LedConfig {
    Console,
    Wled(WledConfig),
}

impl Default for LedConfig {
    fn default() -> Self {
        Self::Wled(WledConfig::default())
    }
}

/// Instantiates the configured [`LedProvider`].
pub fn build_provider(config: &LedConfig) -> Result<Box<dyn LedProvider>, LedError> {
    match config {
        LedConfig::Console => Ok(Box::new(ConsoleLedProvider::new())),
        LedConfig::Wled(wled_cfg) => Ok(Box::new(WledProvider::new(wled_cfg.clone())?)),
    }
}
