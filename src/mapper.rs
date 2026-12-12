use crate::color::Rgb;

/// Represents a discrete RPM band resolved by [`RpmMapper`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpmBand {
    pub state_id: usize,
    pub color: Rgb,
}

/// Maps raw engine RPM to an LED color band.
///
/// Mirrors the original hardcoded bands from `main.py`:
/// - `< 6000`        -> Green `(0, 255, 0)`
/// - `6000..6300`    -> Yellow-Green `(140, 255, 0)`
/// - `6300..6400`    -> Lime-Yellow `(200, 255, 0)`
/// - `6400..6600`    -> Yellow `(255, 255, 0)`
/// - `6600..7000`    -> Red `(255, 0, 0)`
/// - `>= 7000`       -> Purple `(128, 0, 128)` (rev limiter)
#[derive(Debug, Clone)]
pub struct RpmMapper {
    thresholds: Vec<(u32, Rgb)>,
}

impl RpmMapper {
    pub fn legacy_default() -> Self {
        Self {
            thresholds: vec![
                (0, Rgb::GREEN),
                (6_000, Rgb::YELLOW_GREEN),
                (6_300, Rgb::LIME_YELLOW),
                (6_400, Rgb::YELLOW),
                (6_600, Rgb::RED),
                (7_000, Rgb::PURPLE),
            ],
        }
    }

    pub fn map_rpm(&self, rpm: u32) -> RpmBand {
        let mut active_idx = 0;
        for (idx, (min_rpm, _)) in self.thresholds.iter().enumerate() {
            if rpm >= *min_rpm {
                active_idx = idx;
            } else {
                break;
            }
        }

        RpmBand {
            state_id: active_idx,
            color: self.thresholds[active_idx].1,
        }
    }
}

impl Default for RpmMapper {
    fn default() -> Self {
        Self::legacy_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_original_python_thresholds() {
        let mapper = RpmMapper::legacy_default();

        assert_eq!(mapper.map_rpm(0), RpmBand { state_id: 0, color: Rgb::GREEN });
        assert_eq!(mapper.map_rpm(5_999), RpmBand { state_id: 0, color: Rgb::GREEN });
        assert_eq!(mapper.map_rpm(6_000), RpmBand { state_id: 1, color: Rgb::YELLOW_GREEN });
        assert_eq!(mapper.map_rpm(6_299), RpmBand { state_id: 1, color: Rgb::YELLOW_GREEN });
        assert_eq!(mapper.map_rpm(6_300), RpmBand { state_id: 2, color: Rgb::LIME_YELLOW });
        assert_eq!(mapper.map_rpm(6_399), RpmBand { state_id: 2, color: Rgb::LIME_YELLOW });
        assert_eq!(mapper.map_rpm(6_400), RpmBand { state_id: 3, color: Rgb::YELLOW });
        assert_eq!(mapper.map_rpm(6_599), RpmBand { state_id: 3, color: Rgb::YELLOW });
        assert_eq!(mapper.map_rpm(6_600), RpmBand { state_id: 4, color: Rgb::RED });
        assert_eq!(mapper.map_rpm(6_999), RpmBand { state_id: 4, color: Rgb::RED });
        assert_eq!(mapper.map_rpm(7_000), RpmBand { state_id: 5, color: Rgb::PURPLE });
        assert_eq!(mapper.map_rpm(9_500), RpmBand { state_id: 5, color: Rgb::PURPLE });
    }
}
