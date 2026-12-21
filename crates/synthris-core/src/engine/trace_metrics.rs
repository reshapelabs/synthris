use super::{GrowthTraceSample, percentile_sorted, surface::SurfaceStats};
use crate::ColonyAnnotation;

pub(super) fn compute_trace_sample(
    elapsed_seconds: u64,
    seeded_colonies: u32,
    roi_pixels: u32,
    annotations: Vec<ColonyAnnotation>,
    stats: SurfaceStats,
) -> GrowthTraceSample {
    let mut radii: Vec<_> = annotations.into_iter().map(|a| a.radius_px).collect();
    let occupied_pixels = stats.occupied;
    radii.sort_by(f32::total_cmp);
    let visible_colonies = radii.len() as u32;
    let radius_sum: f32 = radii.iter().sum();
    let mean_radius_px = if visible_colonies == 0 {
        0.0
    } else {
        radius_sum / visible_colonies as f32
    };
    let variance_radius_px = if visible_colonies == 0 {
        0.0
    } else {
        radii
            .iter()
            .map(|radius| {
                let delta = radius - mean_radius_px;
                delta * delta
            })
            .sum::<f32>()
            / visible_colonies as f32
    };
    let [mean_colony_r, mean_colony_g, mean_colony_b] = stats
        .sums
        .map(|sum| sum as f32 / occupied_pixels.max(1) as f32);

    GrowthTraceSample {
        elapsed_seconds,
        seeded_colonies,
        visible_colonies,
        occupied_pixels,
        roi_pixels,
        occupied_area_pct_of_roi: if roi_pixels == 0 {
            0.0
        } else {
            occupied_pixels as f32 * 100.0 / roi_pixels as f32
        },
        mean_colony_r,
        mean_colony_g,
        mean_colony_b,
        mean_radius_px,
        median_radius_px: percentile_sorted(&radii, 0.5),
        p90_radius_px: percentile_sorted(&radii, 0.9),
        stddev_radius_px: variance_radius_px.sqrt(),
        max_radius_px: radii.last().copied().unwrap_or(0.0),
    }
}
