use crate::color::Rgb;
use crate::error::LedError;
use crate::led::LedProvider;

/// Simple stdout LED provider useful for debugging, dry runs, and testing.
#[derive(Debug, Default)]
pub struct ConsoleLedProvider {
    last_color: Option<Rgb>,
}

impl ConsoleLedProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_color(&self) -> Option<Rgb> {
        self.last_color
    }
}

impl LedProvider for ConsoleLedProvider {
    fn name(&self) -> &str {
        "Console (stdout)"
    }

    fn set_color(&mut self, color: Rgb) -> Result<(), LedError> {
        self.last_color = Some(color);
        println!("[LED] -> {color}");
        Ok(())
    }
}
