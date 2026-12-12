pub mod console;

use crate::color::Rgb;
use crate::error::LedError;

/// Abstraction over any LED controller backend (WLED, console logger, Hue, OpenRGB, etc.).
pub trait LedProvider {
    fn name(&self) -> &str;
    fn set_color(&mut self, color: Rgb) -> Result<(), LedError>;
}

impl<L: LedProvider + ?Sized> LedProvider for Box<L> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
        (**self).set_color(color)
    }
}
