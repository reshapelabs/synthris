use crate::OrganismProfile;
use crate::profiles::{GrowthModelSpec, TemperatureCardinalProfile};
use crate::request::{PhasePreset, TimeSpec};
use anyhow::{Result, ensure};
use std::ops::RangeInclusive;

#[derive(Debug, Clone, Copy)]
pub struct GrowthInput<'a> {
    pub temperature_c: f32,
    pub phase: PhasePreset,
    pub age_h: f32,
    pub temp_cardinal: &'a TemperatureCardinalProfile,
    pub temp_opt_offset_c: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct GrowthState {
    pub radius_px: f32,
    pub biomass_norm: f32,
    pub viability_norm: f32,
    pub roughness_norm: f32,
}

impl OrganismProfile {
    /// Sample a typical colony's radius increase at equally spaced times.
    /// Progress must increase from at least 0 to less than 1. The window uses
    /// mean onset and no temperature jitter. Steps round up to whole seconds.
    pub fn growth_window(
        &self,
        temperature_c: f32,
        phase: PhasePreset,
        progress: RangeInclusive<f32>,
        frame_count: usize,
    ) -> Result<TimeSpec> {
        let (start, end) = progress.into_inner();
        ensure!(temperature_c.is_finite(), "temperature must be finite");
        ensure!(
            0.0 <= start && start < end && end < 1.0,
            "expected 0 <= start < end < 1"
        );
        ensure!(
            frame_count >= 2,
            "growth window requires at least two frames"
        );

        // Search the renderer's curve directly so timing follows model changes.
        let onset_h = self.seeding_model.onset.mean_min / 60.0;
        let progress_at = |seconds: u32| {
            let input = GrowthInput {
                temperature_c,
                phase,
                age_h: (seconds as f32 / 3600.0 - onset_h).max(0.0),
                temp_cardinal: &self.temperature_cardinal,
                temp_opt_offset_c: 0.0,
            };
            gompertz_state_v1(&self.growth_model, &input).biomass_norm
        };
        ensure!(progress_at(u32::MAX) >= end, "growth target is unreachable");
        let first_second = |target: f32| {
            let (mut lo, mut hi) = (0u32, u32::MAX);
            while lo < hi {
                let mid = lo.midpoint(hi);
                if progress_at(mid) < target {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            u64::from(lo)
        };

        let start_after_seconds = first_second(start);
        let intervals = (frame_count - 1) as u64;
        let span = first_second(end) - start_after_seconds;
        ensure!(
            intervals <= span,
            "too many frames for whole-second growth steps"
        );
        let step_seconds = span.div_ceil(intervals);
        Ok(TimeSpec {
            start_after_seconds,
            duration_seconds: intervals * step_seconds,
            step_seconds,
        })
    }
}

pub fn gompertz_state_v1(params: &GrowthModelSpec, input: &GrowthInput<'_>) -> GrowthState {
    let phi = cardinal_phi_with_opt_offset(
        input.temperature_c,
        input.temp_cardinal,
        input.temp_opt_offset_c,
    );

    let age_scale = match input.phase {
        PhasePreset::Early => params.phase_early_scale,
        PhasePreset::Mid => params.phase_mid_scale,
        PhasePreset::Late => params.phase_late_scale,
    }
    .max(0.01);

    let mu = params.mu_max_ref_h.max(0.0001) * phi;
    let lag_h = params.lag_ref_h.max(0.01) / phi.max(0.05);
    let r0 = params.r0_px.max(0.1);
    let rmax = params.rmax_ref_px.max(r0 + 1.0)
        * (params.rmax_temp_floor + (1.0 - params.rmax_temp_floor) * phi);

    let t = (input.age_h * age_scale - lag_h).max(0.0);
    let n0 = 10f32.powf(params.n0_log10);
    let nmax = 10f32.powf(params.nmax_log10).max(n0 + 1.0);

    let exp_term = (-mu * t).exp();
    let nt = nmax / (1.0 + ((nmax - n0) / n0) * exp_term);
    let progress = ((nt - n0) / (nmax - n0)).clamp(0.0, 1.0);
    let radius_px = r0 + (rmax - r0) * progress;

    // Heuristic state channels derived from growth progress and age.
    let biomass_norm = progress;
    let viability_norm = (1.0 - 0.35 * progress.powf(1.7)).clamp(0.25, 1.0);
    let roughness_norm = (0.2 + 0.8 * progress.powf(0.9)).clamp(0.0, 1.0);

    GrowthState {
        radius_px,
        biomass_norm,
        viability_norm,
        roughness_norm,
    }
}

pub fn inferred_rmax(
    params: &GrowthModelSpec,
    card: &TemperatureCardinalProfile,
    temp_c: f32,
) -> f32 {
    let phi = cardinal_phi(temp_c, card);
    (params.rmax_ref_px * (params.rmax_temp_floor + (1.0 - params.rmax_temp_floor) * phi)).max(1.0)
}

pub fn cardinal_phi(temp_c: f32, card: &TemperatureCardinalProfile) -> f32 {
    cardinal_phi_with_opt_offset(temp_c, card, 0.0)
}

pub fn cardinal_phi_with_opt_offset(
    temp_c: f32,
    card: &TemperatureCardinalProfile,
    opt_offset_c: f32,
) -> f32 {
    if temp_c <= card.t_min_c || temp_c >= card.t_max_c {
        return 0.02;
    }

    let eps = 0.01_f32;
    let t_opt = (card.t_opt_c + opt_offset_c).clamp(card.t_min_c + eps, card.t_max_c - eps);

    if temp_c <= t_opt {
        let denom = (t_opt - card.t_min_c).max(0.01);
        ((temp_c - card.t_min_c) / denom)
            .clamp(0.0, 1.0)
            .powf(card.alpha.max(0.1))
            .clamp(0.02, 1.0)
    } else {
        let denom = (card.t_max_c - t_opt).max(0.01);
        ((card.t_max_c - temp_c) / denom)
            .clamp(0.0, 1.0)
            .powf(card.beta.max(0.1))
            .clamp(0.02, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_window_tracks_the_rendered_radius() {
        let db = crate::ProfileDb::load(&Default::default()).unwrap();
        for profile in db.organisms.values() {
            for (phase, temperature_c) in [
                (PhasePreset::Early, 15.0),
                (PhasePreset::Mid, 30.0),
                (PhasePreset::Late, 37.0),
            ] {
                let time = profile
                    .growth_window(temperature_c, phase, 0.1..=0.85, 7)
                    .unwrap();
                assert_eq!(time.duration_seconds, 6 * time.step_seconds);
                let model = &profile.growth_model;
                let max = inferred_rmax(model, &profile.temperature_cardinal, temperature_c);
                for (elapsed, expected) in [(0, 0.1), (time.duration_seconds, 0.85)] {
                    let input = GrowthInput {
                        temperature_c,
                        phase,
                        age_h: (time.start_after_seconds + elapsed) as f32 / 3600.0
                            - profile.seeding_model.onset.mean_min / 60.0,
                        temp_cardinal: &profile.temperature_cardinal,
                        temp_opt_offset_c: 0.0,
                    };
                    let radius = gompertz_state_v1(model, &input).radius_px;
                    let fraction = (radius - model.r0_px) / (max - model.r0_px);
                    assert!((fraction - expected).abs() < 0.001);
                }
            }
        }
    }

    #[test]
    fn growth_window_rejects_invalid_requests() {
        let db = crate::ProfileDb::load(&Default::default()).unwrap();
        let profile = db.organism("zenth").unwrap();
        for (start, end, count) in [
            (-0.1, 0.9, 2),
            (0.7, 0.5, 2),
            (0.1, 1.0, 2),
            (0.1, 0.9, 1),
            (0.1, 0.9, usize::MAX),
        ] {
            assert!(
                profile
                    .growth_window(22.0, PhasePreset::Mid, start..=end, count)
                    .is_err()
            );
        }
    }

    fn test_cardinal() -> TemperatureCardinalProfile {
        TemperatureCardinalProfile {
            t_min_c: 4.0,
            t_opt_c: 30.0,
            t_max_c: 44.0,
            alpha: 1.2,
            beta: 1.5,
        }
    }

    fn test_params() -> GrowthModelSpec {
        GrowthModelSpec {
            kind: Default::default(),
            mu_max_ref_h: 0.8,
            lag_ref_h: 2.5,
            n0_log10: 1.0,
            nmax_log10: 8.0,
            r0_px: 2.0,
            rmax_ref_px: 40.0,
            phase_early_scale: 0.8,
            phase_mid_scale: 1.0,
            phase_late_scale: 1.2,
            rmax_temp_floor: 0.6,
        }
    }

    #[test]
    fn gompertz_state_grows_with_age() {
        let card = test_cardinal();
        let params = test_params();
        let s0 = gompertz_state_v1(
            &params,
            &GrowthInput {
                temperature_c: 30.0,
                phase: PhasePreset::Mid,
                age_h: 0.0,
                temp_cardinal: &card,
                temp_opt_offset_c: 0.0,
            },
        );
        let s1 = gompertz_state_v1(
            &params,
            &GrowthInput {
                temperature_c: 30.0,
                phase: PhasePreset::Mid,
                age_h: 24.0,
                temp_cardinal: &card,
                temp_opt_offset_c: 0.0,
            },
        );

        assert!(s1.radius_px > s0.radius_px);
        assert!(s1.biomass_norm >= s0.biomass_norm);
        assert!((0.0..=1.0).contains(&s1.roughness_norm));
    }

    #[test]
    fn cardinal_phi_peaks_at_optimum() {
        let card = test_cardinal();
        let phi_cold = cardinal_phi(8.0, &card);
        let phi_opt = cardinal_phi(30.0, &card);
        let phi_hot = cardinal_phi(42.0, &card);

        assert!(phi_opt >= phi_cold);
        assert!(phi_opt >= phi_hot);
        assert!((0.02..=1.0).contains(&phi_opt));
    }

    #[test]
    fn phi_shifted_by_colony_temp_opt_offset() {
        let card = test_cardinal();
        let at_28_no_shift = cardinal_phi_with_opt_offset(28.0, &card, 0.0);
        let at_28_shifted = cardinal_phi_with_opt_offset(28.0, &card, -2.0);
        assert!(at_28_shifted > at_28_no_shift);
    }
}
