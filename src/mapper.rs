use serde::{Deserialize, Serialize};

use crate::color::Rgb;

/// Default fallback rev limiter used only when the simulator does not report `maxRpm`.
pub const DEFAULT_FALLBACK_MAX_RPM: u32 = 7_000;

/// Default downward hysteresis ratio (1.5% of max RPM) to prevent rapid color flickering
/// when the engine bounces on the rev limiter or hovers near a zone boundary.
pub const DEFAULT_HYSTERESIS_RATIO: f32 = 0.02;

/// Default RPM ratio where the progressive bar starts lighting up (50% of max RPM).
pub const DEFAULT_BAR_START_RATIO: f32 = 0.50;

/// Visual layout mode for addressable LED strips (WLED UDP & GUI preview).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripLayout {
    /// Entire strip displays a single unified color.
    #[default]
    Solid,
    /// Progressive shift-light bar filling from left to right.
    LeftToRight,
    /// Symmetric F1/GT3-style bar filling from both outer edges toward the center.
    EdgesToCenter,
}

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
/// Supports solid-color strips and addressable progressive bars (`LeftToRight`, `EdgesToCenter`),
/// discrete zones or smooth RGB interpolation, and configurable downward hysteresis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RpmMapper {
    zones: Vec<RpmZone>,
    #[serde(skip_serializing_if = "is_default_fallback")]
    fallback_max_rpm: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_rpm_override: Option<u32>,
    /// Visual layout for addressable strips (`solid`, `left_to_right`, `edges_to_center`).
    strip_layout: StripLayout,
    /// RPM ratio (`0.0..=0.95`) where the progressive bar begins lighting up LEDs.
    bar_start_ratio: f32,
    /// Reverses the LED strip direction (useful if mounted right-to-left).
    reverse_strip: bool,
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
            strip_layout: StripLayout::Solid,
            bar_start_ratio: DEFAULT_BAR_START_RATIO,
            reverse_strip: false,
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
            RpmZone::new("early-shift", 0.60, Rgb::YELLOW_GREEN),
            RpmZone::new("mid-shift", 0.70, Rgb::LIME_YELLOW),
            RpmZone::new("late-shift", 0.77, Rgb::YELLOW),
            RpmZone::new("redline", 0.85, Rgb::RED),
            RpmZone::new("limiter", 0.92, Rgb::BLUE),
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

    pub fn strip_layout(&self) -> StripLayout {
        self.strip_layout
    }

    pub fn set_strip_layout(&mut self, layout: StripLayout) {
        self.strip_layout = layout;
    }

    pub fn bar_start_ratio(&self) -> f32 {
        self.bar_start_ratio
    }

    pub fn set_bar_start_ratio(&mut self, ratio: f32) {
        if ratio.is_finite() {
            self.bar_start_ratio = ratio.clamp(0.0, 0.95);
        }
    }

    pub fn reverse_strip(&self) -> bool {
        self.reverse_strip
    }

    pub fn set_reverse_strip(&mut self, reversed: bool) {
        self.reverse_strip = reversed;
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

    /// Ensures internal invariants (non-empty sorted zones, clamped ratios) after deserialization.
    pub fn normalized(mut self) -> Self {
        if self.zones.is_empty() {
            self.zones = Self::default_zones();
        }
        self.zones
            .sort_by(|a, b| a.min_ratio.total_cmp(&b.min_ratio));
        self.fallback_max_rpm = self.fallback_max_rpm.max(1);
        self.max_rpm_override = self.max_rpm_override.filter(|&v| v > 0);
        self.bar_start_ratio = if self.bar_start_ratio.is_finite() {
            self.bar_start_ratio.clamp(0.0, 0.95)
        } else {
            DEFAULT_BAR_START_RATIO
        };
        self.hysteresis_ratio = if self.hysteresis_ratio.is_finite() {
            self.hysteresis_ratio.clamp(0.0, 0.20)
        } else {
            DEFAULT_HYSTERESIS_RATIO
        };
        self
    }

    /// Resolves the color for an arbitrary RPM ratio (`0.0..=1.0+`) without hysteresis.
    pub fn color_for_ratio(&self, rpm_ratio: f32) -> Rgb {
        let mut active_idx = 0;
        for (idx, zone) in self.zones.iter().enumerate() {
            if rpm_ratio >= zone.min_ratio {
                active_idx = idx;
            } else {
                break;
            }
        }
        self.resolve_zone_color(active_idx, rpm_ratio)
    }

    fn resolve_zone_color(&self, active_idx: usize, rpm_ratio: f32) -> Rgb {
        let zone = &self.zones[active_idx];
        if self.smooth_gradient && active_idx + 2 < self.zones.len() {
            let next = &self.zones[active_idx + 1];
            let span = (next.min_ratio - zone.min_ratio).max(f32::EPSILON);
            let t = ((rpm_ratio - zone.min_ratio) / span).clamp(0.0, 1.0);
            zone.color.lerp(next.color, t)
        } else {
            zone.color
        }
    }

    /// Stateless mapping (without hysteresis memory from a previous tick).
    pub fn map_rpm(&self, rpm: u32, reported_max_rpm: Option<u32>) -> MappedRpm {
        self.map_rpm_with_state(rpm, reported_max_rpm, None)
    }

    /// Stateful mapping applying downward hysteresis relative to `previous_zone_index`.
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
                let mut held = prev;
                while held > raw_idx {
                    let drop_threshold =
                        (self.zones[held].min_ratio - self.hysteresis_ratio).max(0.0);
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
        let color = self.resolve_zone_color(active_idx, rpm_ratio);

        MappedRpm {
            zone_index: active_idx,
            zone_label: zone.label.clone(),
            color,
            rpm_ratio,
            effective_max_rpm,
        }
    }

    /// Renders a per-LED RGB frame for an addressable strip of `led_count` LEDs.
    ///
    /// - `Solid`: every LED gets `mapped.color`.
    /// - `LeftToRight`: fills LEDs progressively from `bar_start_ratio` to the limiter zone;
    ///   when hitting the top limiter zone, the entire strip turns the limiter color so the
    ///   shift point is unmistakable.
    /// - `EdgesToCenter`: fills symmetrically from both ends inward (F1/GT3 wheel style),
    ///   turning full strip color at the limiter.
    pub fn render_strip(&self, mapped: &MappedRpm, led_count: usize) -> Vec<Rgb> {
        let count = led_count.max(1);
        let at_limiter = self.zones.len() > 1 && mapped.zone_index + 1 == self.zones.len();

        if self.strip_layout == StripLayout::Solid || at_limiter {
            return vec![mapped.color; count];
        }

        let top_ratio = self
            .zones
            .last()
            .map(|z| z.min_ratio)
            .unwrap_or(1.0)
            .max(self.bar_start_ratio + 0.05);

        let progress = ((mapped.rpm_ratio - self.bar_start_ratio)
            / (top_ratio - self.bar_start_ratio))
            .clamp(0.0, 1.0);

        let mut frame = vec![Rgb::OFF; count];

        match self.strip_layout {
            StripLayout::Solid => unreachable!(),
            StripLayout::LeftToRight => {
                let lit = (progress * count as f32).round() as usize;
                for (idx, pixel) in frame.iter_mut().enumerate().take(lit.min(count)) {
                    let led_pos = (idx as f32 + 0.5) / count as f32;
                    let led_ratio =
                        self.bar_start_ratio + led_pos * (top_ratio - self.bar_start_ratio);
                    *pixel = self.color_for_ratio(led_ratio);
                }
            }
            StripLayout::EdgesToCenter => {
                let half = count.div_ceil(2);
                let lit_half = (progress * half as f32).round() as usize;
                for step in 0..lit_half.min(half) {
                    let led_pos = (step as f32 + 0.5) / half as f32;
                    let led_ratio =
                        self.bar_start_ratio + led_pos * (top_ratio - self.bar_start_ratio);
                    let col = self.color_for_ratio(led_ratio);
                    frame[step] = col;
                    frame[count - 1 - step] = col;
                }
            }
        }

        if self.reverse_strip {
            frame.reverse();
        }

        frame
    }
}

impl Default for RpmMapper {
    fn default() -> Self {
        Self::with_hysteresis(
            Self::default_zones(),
            DEFAULT_FALLBACK_MAX_RPM,
            None,
            true,
            DEFAULT_HYSTERESIS_RATIO,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_zones_dynamically_for_different_cars() {
        let mapper = RpmMapper::new(
            RpmMapper::default_zones(),
            DEFAULT_FALLBACK_MAX_RPM,
            None,
            false,
        );

        assert_eq!(mapper.map_rpm(3_000, Some(6_000)).color, Rgb::GREEN);
        assert_eq!(mapper.map_rpm(3_800, Some(6_000)).color, Rgb::YELLOW_GREEN);
        assert_eq!(mapper.map_rpm(5_200, Some(6_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(5_700, Some(6_000)).color, Rgb::BLUE);

        assert_eq!(mapper.map_rpm(6_000, Some(12_000)).color, Rgb::GREEN);
        assert_eq!(
            mapper.map_rpm(7_200, Some(12_000)).color,
            Rgb::YELLOW_GREEN
        );
        assert_eq!(mapper.map_rpm(8_400, Some(12_000)).color, Rgb::LIME_YELLOW);
        assert_eq!(mapper.map_rpm(9_300, Some(12_000)).color, Rgb::YELLOW);
        assert_eq!(mapper.map_rpm(10_500, Some(12_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(11_400, Some(12_000)).color, Rgb::BLUE);
    }

    #[test]
    fn uses_fallback_when_simulator_reports_no_max_rpm() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, None, false);
        let mapped = mapper.map_rpm(6_950, None);
        assert_eq!(mapped.effective_max_rpm, 7_000);
        assert_eq!(mapped.color, Rgb::BLUE);
    }

    #[test]
    fn respects_manual_max_rpm_override() {
        let mapper = RpmMapper::new(RpmMapper::default_zones(), 7_000, Some(8_000), false);
        let mapped = mapper.map_rpm(7_000, Some(9_500));
        assert_eq!(mapped.effective_max_rpm, 8_000);
        assert_eq!(mapped.color, Rgb::RED);
    }

    #[test]
    fn smooth_gradient_interpolates_intermediate_zones_but_keeps_limiter_crisp() {
        let zones = vec![
            RpmZone::new("low", 0.0, Rgb::GREEN),
            RpmZone::new("high", 0.8, Rgb::RED),
            RpmZone::new("limiter", 0.98, Rgb::BLUE),
        ];
        let mapper = RpmMapper::new(zones, 10_000, None, true);

        assert_eq!(
            mapper.map_rpm(4_000, Some(10_000)).color,
            Rgb::new(128, 128, 0)
        );
        assert_eq!(mapper.map_rpm(9_000, Some(10_000)).color, Rgb::RED);
        assert_eq!(mapper.map_rpm(9_900, Some(10_000)).color, Rgb::BLUE);
    }

    #[test]
    fn hysteresis_prevents_limiter_bounce_flicker() {
        let mapper =
            RpmMapper::with_hysteresis(RpmMapper::default_zones(), 10_000, None, false, 0.015);

        let hit = mapper.map_rpm_with_state(9_250, Some(10_000), Some(4));
        assert_eq!(hit.color, Rgb::BLUE);
        assert_eq!(hit.zone_index, 5);

        let bounce = mapper.map_rpm_with_state(9_100, Some(10_000), Some(hit.zone_index));
        assert_eq!(bounce.color, Rgb::BLUE);
        assert_eq!(bounce.zone_index, 5);

        let dropped = mapper.map_rpm_with_state(8_900, Some(10_000), Some(bounce.zone_index));
        assert_eq!(dropped.color, Rgb::RED);
        assert_eq!(dropped.zone_index, 4);

        let upshift = mapper.map_rpm_with_state(5_000, Some(10_000), Some(dropped.zone_index));
        assert_eq!(upshift.color, Rgb::GREEN);
        assert_eq!(upshift.zone_index, 0);
    }

    #[test]
    fn renders_progressive_left_to_right_and_edges_to_center_frames() {
        let mut mapper = RpmMapper::default();
        mapper.set_strip_layout(StripLayout::LeftToRight);
        mapper.set_bar_start_ratio(0.50);

        // Below bar start -> all off
        let low = mapper.map_rpm(4_000, Some(10_000));
        assert_eq!(mapper.render_strip(&low, 10), vec![Rgb::OFF; 10]);

        // Halfway through bar (0.50..0.92 -> 0.71) -> 5 LEDs lit on the left, right half off
        let mid = mapper.map_rpm(7_100, Some(10_000));
        let frame = mapper.render_strip(&mid, 10);
        assert_eq!(frame.iter().filter(|&&c| c != Rgb::OFF).count(), 5);
        assert_ne!(frame[0], Rgb::OFF);
        assert_eq!(frame[9], Rgb::OFF);

        // Limiter -> full strip solid BLUE
        let lim = mapper.map_rpm(9_950, Some(10_000));
        assert_eq!(mapper.render_strip(&lim, 10), vec![Rgb::BLUE; 10]);

        // EdgesToCenter -> outer edges lit symmetrically, middle off
        mapper.set_strip_layout(StripLayout::EdgesToCenter);
        let sym = mapper.render_strip(&mid, 10);
        assert_ne!(sym[0], Rgb::OFF);
        assert_ne!(sym[9], Rgb::OFF);
        assert_eq!(sym[4], Rgb::OFF);
        assert_eq!(sym[5], Rgb::OFF);
        assert_eq!(sym[0], sym[9]);
    }
}
