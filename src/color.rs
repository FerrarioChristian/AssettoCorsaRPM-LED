use std::fmt;

use serde::{Deserialize, Serialize};

/// An 8-bit RGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const GREEN: Self = Self::new(0, 255, 0);
    pub const YELLOW_GREEN: Self = Self::new(140, 255, 0);
    pub const LIME_YELLOW: Self = Self::new(200, 255, 0);
    pub const YELLOW: Self = Self::new(255, 255, 0);
    pub const RED: Self = Self::new(255, 0, 0);
    pub const BLUE: Self = Self::new(0, 0, 255);
    pub const OFF: Self = Self::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn as_array(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    /// Linearly interpolates between `self` and `other` using `t` clamped to `0.0..=1.0`.
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let lerp_ch = |a: u8, b: u8| -> u8 {
            ((a as f32) + ((b as f32) - (a as f32)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };

        Self {
            r: lerp_ch(self.r, other.r),
            g: lerp_ch(self.g, other.g),
            b: lerp_ch(self.b, other.b),
        }
    }

    /// Scales RGB channels by an 8-bit brightness factor (`0..=255`).
    pub fn scale_brightness(self, brightness: u8) -> Self {
        if brightness == u8::MAX {
            return self;
        }
        let scale = |ch: u8| -> u8 { ((u16::from(ch) * u16::from(brightness) + 127) / 255) as u8 };
        Self {
            r: scale(self.r),
            g: scale(self.g),
            b: scale(self.b),
        }
    }
}

impl From<[u8; 3]> for Rgb {
    fn from([r, g, b]: [u8; 3]) -> Self {
        Self { r, g, b }
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rgb({}, {}, {}) (#{:02X}{:02X}{:02X})",
            self.r, self.g, self.b, self.r, self.g, self.b
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_colors_linearly() {
        assert_eq!(Rgb::GREEN.lerp(Rgb::RED, 0.0), Rgb::GREEN);
        assert_eq!(Rgb::GREEN.lerp(Rgb::RED, 1.0), Rgb::RED);
        assert_eq!(Rgb::GREEN.lerp(Rgb::RED, 0.5), Rgb::new(128, 128, 0));
    }

    #[test]
    fn scales_brightness_accurately() {
        assert_eq!(
            Rgb::new(255, 128, 0).scale_brightness(255),
            Rgb::new(255, 128, 0)
        );
        assert_eq!(Rgb::new(255, 128, 0).scale_brightness(0), Rgb::OFF);
        assert_eq!(
            Rgb::new(200, 100, 50).scale_brightness(128),
            Rgb::new(100, 50, 25)
        );
    }
}
