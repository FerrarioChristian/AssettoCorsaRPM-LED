use serde::{Deserialize, Serialize};

use crate::color::Rgb;

/// Default fallback rev limiter used only when the simulator does not report `maxRpm`.
pub const DEFAULT_FALLBACK_MAX_RPM: u32 = 7_000;

/// Default downward hysteresis ratio (1.5% of max RPM) to prevent rapid color flickering
/// when the engine bounces on the rev limiter or hovers near a zone boundary.
pub const DEFAULT_HYSTERESIS_RATIO: f32 = 0.015;

/// A single percentage-based RPM zone.
///
/// `min_ratio` is expressed as a fraction of the car's rev limiter (`0.0..=1.0+`),
/// e.g. `0.85` means 85% of `max_rpm`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
/// Supports both discrete zones (classic shift-light steps) and optional smooth
/// RGB interpolation between adjacent zones, with configurable downward hysteresis
/// to prevent rev-limiter bounce flickering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RpmMapper {
    zones: Vec<RpmZone>,
    #[serde(skip_serializing_if = "is_default_fallback")]
    fallback_max_rpm: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_rpm_override: Option<u32>,
    /// When enabled, smoothly interpolates colors between zones up to the final
    /// zone (keeping the top limiter zone crisp so hitting the rev limiter stands out).
    smooth_gradient: bool,
    /// Downward margin (fraction of `max_rpm`, e.g. `0.015` = 1.5%) required before
    /// dropping back to a lower zone. Upshifting into higher zones stays instantaneous.
    hysteresis_ratio: f32,
}

fn is_default_fallback(v: &u32) -> bool {
    *v == DEFAULT_FALLBACK_MAX_RPM
}

impl RpmMapper {
    pub fn new(
        zones: Vec<RpmZone>,
        fallback_max_rpm: u32,
        max_rpm_override: Option<u32>,
        smooth_gradient: bool,
    ) -> Self {
        Self::with_hysteresis(
            zones,
            fallback_max_rpm,
            max_rpm_override,
            smooth_gradient,
            DEFAULT_HYSTERESIS_RATIO,
        )
    }

    pub fn with_hysteresis(
        zones: Vec<RpmZone>,
        fallback_max_rpm: u32,
        max_rpm_override: Option<u32>,
        smooth_gradient: bool,
        hysteresis_ratio: f32,
    ) -> Self {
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
            smooth_gradient,
            hysteresis_ratio: if hysteresis_ratio.is_finite() {
                hysteresis_ratio.clamp(0.0, 0.20)
            } else {
                DEFAULT_HYSTERESIS_RATIO
            },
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

    pub fn zones_mut(&mut self) -> &mut Vec<RpmZone> {
        &mut self.zones
    }

    pub fn fallback_max_rpm(&self) -> u32 {
        self.fallback_max_rpm
    }

    pub fn max_rpm_override(&self) -> Option<u32> {
        self.max_rpm_override
    }

    pub fn smooth_gradient(&self) -> bool {
        self.smooth_gradient
    }

    pub fn set_smooth_gradient(&mut self, enabled: bool) {
        self.smooth_gradient = enabled;
    }

    pub fn hysteresis_ratio(&self) -> f32 {
        self.hysteresis_ratio
    }

    pub fn set_hysteresis_ratio(&mut self, ratio: f32) {
        if ratio.is_finite() {
            self.hysteresis_ratio = ratio.clamp(0.0, 0.20);
        }
    }

    /// Ensures internal invariants (non-empty sorted zones, non-zero fallback) after deserialization.
    pub fn normalized(self) -> Self {
        Self::with_hysteresis(
            self.zones,
            self.fallback_max_rpm,
            self.max_rpm_override,
            self.smooth_gradient,
            self.hysteresis_ratio,
        )
    }

    /// Stateless mapping (without hysteresis memory from a previous tick).
    pub fn map_rpm(&self, rpm: u32, reported_max_rpm: Option<u32>) -> MappedRpm {
        self.map_rpm_with_state(rpm, reported_max_rpm, None)
    }

    /// Stateful mapping applying downward hysteresis relative to `previous_zone_index`.
    ///
    /// Moving UP into a higher zone happens immediately as soon as `rpm_ratio >= zone.min_ratio`.
    /// Dropping DOWN out of the current zone requires `rpm_ratio < zone.min_ratio - hysteresis_ratio`,
    /// eliminating rapid red/purple flickering when the engine bounces on the rev limiter.
    pub fn map_rpm_with_state(
        &self,
        rpm: u32,
        reported_max_rpm: Option<u32>,
        previous_zone_index: Option<usize>,
    ) -> MappedRpm {
        let effective_max_rpm = self
            .max_rpm_override
            .or_else(|| reported_max_rpm.filter(|&v| v > 0))
            .unwrap_or(self.fallback_max_rpm);

        let rpm_ratio = (rpm as f32) / (effective_max_rpm as f32);

        let mut raw_idx = 0;
        for (idx, zone) in self.zones.iter().enumerate() {
            if rpm_ratio >= zone.min_ratio {
                raw_idx = idx;
            } else {
                break;
            }
        }

        let active_idx = match previous_zone_index.filter(|&prev| prev < self.zones.len()) {
            Some(prev) if raw_idx < prev => {
                // Only drop down past zones whose (min_ratio - hysteresis) we have fallen below.
                let mut held = prev;
                while held > raw_idx {
                    let drop_threshold = (self.zones[held].min_ratio - self.hysteresis_ratio).max(0.0);
                    if rpm_ratio < drop_threshold {
                        held -= 1;
                    } else {
                        break;
                    }
                }
                held
            }
            _ => raw_idx,
        };

        let zone = &self.zones[active_idx];
        let color = if self.smooth_gradient && active_idx + 2 < self.zones.len() {
            let next = &self.zones[active_idx + 1];
            let span = (next.min_ratio - zone.min_ratio).max(f32::EPSILON);
            let t = ((rpm_ratio - zone.min_ratio) / span).clamp(0.0, 1.0);
            zone.color.lerp(next.color, t)
        } else {
            zone.color
        };

        MappedRpm {
            zone_index: active_idx,
            zone_label: zone.label.clone(),
            color,
            rpm_ratio,
            effective_max_rpm,
        }
    }
}

impl Default for RpmMapper {
    fn default() -> Self {
        Self::with_hysteresis(
            Self::default_zones(),
            DEFAULT_FALLBACK_MAX_RPM,
            None,
            false,
            DEFAULT_HYSTERESIS_RATIO,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_zones_dynamically_for_different_cars() {
        let mapper = RpmMapper::default();

        assert_eq!(mapper.map_rpm(4_500, Some(6_000)).color, Rgb::GREEN);
        assert_eq!(mapper.map_rpm(5_100, Some(6_000)).color, Rgb::YELLOW_GREEN);
        assert_eq!(mapper.map_rpm(5_700, Some(6_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(5_950, Some(6_000)).color, Rgb::PURPLE);

        assert_eq!(mapper.map_rpm(9_500, Some(12_000)).color, Rgb::GREEN);
        assert_eq!(mapper.map_rpm(10_200, Some(12_000)).color, Rgb::YELLOW_GREEN);
        assert_eq!(mapper.map_rpm(10_800, Some(12_000)).color, Rgb::LIME_YELLOW);
        assert_eq!(mapper.map_rpm(11_040, Some(12_000)).color, Rgb::YELLOW);
        assert_eq!(mapper.map_rpm(11_400, Some(12_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(11_900, Some(12_000)).color, Rgb::PURPLE);
    }

    #[test]
    fn uses_fallback_when_simulator_reports_no_max_rpm() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mapped = mapper.map_rpm(6_950, None);
        assert_eq!(mapped.effective_max_rpm, 7_000);
        assert_eq!(mapped.color, Rgb::PURPLE);
    }

    #[test]
    fn respects_manual_max_rpm_override() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, Some(8_000), false);
        let mapped = mapper.map_rpm(7_600, Some(9_500));
        assert_eq!(mapped.effective_max_rpm, 8_000);
        assert_eq!(mapped.color, Rgb::RED);
    }

    #[test]
    fn smooth_gradient_interpolates_intermediate_zones_but_keeps_limiter_crisp() {
        let zones = vec![
            RpmZone::new("low", 0.0, Rgb::GREEN),
            RpmZone::new("high", 0.8, Rgb::RED),
            RpmZone::new("limiter", 0.98, Rgb::PURPLE),
        ];
        let mapper = RpmMapper::new(zones, 10_000, None, true);

        assert_eq!(mapper.map_rpm(4_000, Some(10_000)).color, Rgb::new(128, 128, 0));
        assert_eq!(mapper.map_rpm(9_000, Some(10_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(9_900, Some(10_000)).color, Rgb::PURPLE);
    }

    #[test]
    fn hysteresis_prevents_limiter_bounce_flicker() {
        // Limiter starts at 99% (9900 RPM on a 10,000 RPM car), hysteresis = 1.5% -> drops below 97.5% (9750 RPM)
        let mapper = RpmMapper::with_hysteresis(
            RpmMapper::default_zones(),
            10_000,
            None,
            false,
            0.015,
        );

        // Hit limiter immediately at 99.2%
        let hit = mapper.map_rpm_with_state(9_920, Some(10_000), Some(4));
        assert_eq!(hit.color, Rgb::PURPLE);
        assert_eq!(hit.zone_index, 5);

        // Engine bounces down to 98.0% on rev cut -> stays solid PURPLE (no red flicker!)
        let bounce = mapper.map_rpm_with_state(9_800, Some(10_000), Some(hit.zone_index));
        assert_eq!(bounce.color, Rgb::PURPLE);
        assert_eq!(bounce.zone_index, 5);

        // Actual upshift drops RPM to 96.0% (< 97.5%) -> cleanly drops to RED
        let dropped = mapper.map_rpm_with_state(9_600, Some(10_000), Some(bounce.zone_index));
        assert_eq!(dropped.color, Rgb::RED);
        assert_eq!(dropped.zone_index, 4);

        // Big upshift drops RPM to 75.0% -> drops all the way to GREEN
        let upshift = mapper.map_rpm_with_state(7_500, Some(10_000), Some(dropped.zone_index));
        assert_eq!(upshift.color, Rgb::GREEN);
        assert_eq!(upshift.zone_index, 0);
    }
}
