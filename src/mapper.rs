use crate::color::Rgb;

/// Default fallback rev limiter used only when the simulator does not report `maxRpm`.
pub const DEFAULT_FALLBACK_MAX_RPM: u32 = 7_000;

/// A single percentage-based RPM zone.
///
/// `min_percent` is expressed as a fraction of the car's rev limiter (`0.0..=1.0+`),
/// e.g. `0.85` means 85% of `max_rpm`.
#[derive(Debug, Clone, PartialEq)]
pub struct RpmZone {
    pub label: String,
    pub min_ratio: f32,
    pub color: Rgb,
}

impl RpmZone {
    pub fn new(label: impl Into<String>, min_ratio: f32, color: Rgb) -> Self {
        Self {
            label: label.into(),
            min_ratio,
            color,
        }
    }
}

/// Resolved color and telemetry ratio for a given RPM sample.
#[derive(Debug, Clone, PartialEq)]
pub struct MappedRpm {
    pub zone_index: usize,
    pub zone_label: String,
    pub color: Rgb,
    pub rpm_ratio: f32,
    pub effective_max_rpm: u32,
}

/// Maps engine RPM dynamically relative to the active car's rev limiter.
///
/// The default zones preserve the visual progression of the original script
/// (green -> yellow-green -> lime -> yellow -> red -> purple limiter) while
/// scaling automatically to any car's `max_rpm`.
#[derive(Debug, Clone)]
pub struct RpmMapper {
    zones: Vec<RpmZone>,
    fallback_max_rpm: u32,
    max_rpm_override: Option<u32>,
}

impl RpmMapper {
    pub fn new(zones: Vec<RpmZone>, fallback_max_rpm: u32, max_rpm_override: Option<u32>) -> Self {
        let mut sorted = if zones.is_empty() {
            Self::default_zones()
        } else {
            zones
        };
        sorted.sort_by(|a, b| a.min_ratio.total_cmp(&b.min_ratio));

        Self {
            zones: sorted,
            fallback_max_rpm: fallback_max_rpm.max(1),
            max_rpm_override: max_rpm_override.filter(|&v| v > 0),
        }
    }

    /// Default percentage-based zones scaling cleanly to any car's redline.
    pub fn default_zones() -> Vec<RpmZone> {
        vec![
            RpmZone::new("cruising", 0.00, Rgb::GREEN),
            RpmZone::new("early-shift", 0.85, Rgb::YELLOW_GREEN),
            RpmZone::new("mid-shift", 0.90, Rgb::LIME_YELLOW),
            RpmZone::new("late-shift", 0.92, Rgb::YELLOW),
            RpmZone::new("redline", 0.95, Rgb::RED),
            RpmZone::new("limiter", 0.99, Rgb::PURPLE),
        ]
    }

    pub fn zones(&self) -> &[RpmZone] {
        &self.zones
    }

    pub fn fallback_max_rpm(&self) -> u32 {
        self.fallback_max_rpm
    }

    pub fn max_rpm_override(&self) -> Option<u32> {
        self.max_rpm_override
    }

    /// Resolves the active rev limiter and maps `rpm` to its corresponding color zone.
    pub fn map_rpm(&self, rpm: u32, reported_max_rpm: Option<u32>) -> MappedRpm {
        let effective_max_rpm = self
            .max_rpm_override
            .or_else(|| reported_max_rpm.filter(|&v| v > 0))
            .unwrap_or(self.fallback_max_rpm);

        let rpm_ratio = (rpm as f32) / (effective_max_rpm as f32);

        let mut active_idx = 0;
        for (idx, zone) in self.zones.iter().enumerate() {
            if rpm_ratio >= zone.min_ratio {
                active_idx = idx;
            } else {
                break;
            }
        }

        let zone = &self.zones[active_idx];
        MappedRpm {
            zone_index: active_idx,
            zone_label: zone.label.clone(),
            color: zone.color,
            rpm_ratio,
            effective_max_rpm,
        }
    }
}

impl Default for RpmMapper {
    fn default() -> Self {
        Self::new(Self::default_zones(), DEFAULT_FALLBACK_MAX_RPM, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_zones_dynamically_for_different_cars() {
        let mapper = RpmMapper::default();

        // Low-revving street car (6,000 RPM limiter)
        assert_eq!(mapper.map_rpm(4_500, Some(6_000)).color, Rgb::GREEN);
        assert_eq!(mapper.map_rpm(5_100, Some(6_000)).color, Rgb::YELLOW_GREEN); // 85%
        assert_eq!(mapper.map_rpm(5_700, Some(6_000)).color, Rgb::RED); // 95%
        assert_eq!(mapper.map_rpm(5_950, Some(6_000)).color, Rgb::PURPLE); // >99%

        // High-revving GT3 / F1 car (12,000 RPM limiter)
        assert_eq!(mapper.map_rpm(9_500, Some(12_000)).color, Rgb::GREEN); // 79%
        assert_eq!(mapper.map_rpm(10_200, Some(12_000)).color, Rgb::YELLOW_GREEN); // 85%
        assert_eq!(mapper.map_rpm(10_800, Some(12_000)).color, Rgb::LIME_YELLOW); // 90%
        assert_eq!(mapper.map_rpm(11_040, Some(12_000)).color, Rgb::YELLOW); // 92%
        assert_eq!(mapper.map_rpm(11_400, Some(12_000)).color, Rgb::RED); // 95%
        assert_eq!(mapper.map_rpm(11_900, Some(12_000)).color, Rgb::PURPLE); // 99.1%
    }

    #[test]
    fn uses_fallback_when_simulator_reports_no_max_rpm() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None);
        let mapped = mapper.map_rpm(6_950, None);
        assert_eq!(mapped.effective_max_rpm, 7_000);
        assert_eq!(mapped.color, Rgb::PURPLE);
    }

    #[test]
    fn respects_manual_max_rpm_override() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, Some(8_000));
        let mapped = mapper.map_rpm(7_600, Some(9_500));
        assert_eq!(mapped.effective_max_rpm, 8_000);
        assert_eq!(mapped.color, Rgb::RED); // 7600 / 8000 = 95%
    }
}
