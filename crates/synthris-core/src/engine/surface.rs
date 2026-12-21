use image::{Rgb, RgbImage};

use super::models::ModelBundle;
use super::seeding::ColonySeed;
use super::shape::{GeometryInput, GeometrySample};
use crate::{BackgroundMode, LookPreset, Roi, SimulationRequest};

struct Dome {
    x: i32,
    y: i32,
    extent: i32,
    geometry: GeometryInput,
    kappa: f32,
    radius_ratio: f32,
}

impl Dome {
    fn shade(
        &self,
        base: Rgb<u8>,
        sample: &GeometrySample,
        request: &SimulationRequest,
        models: &ModelBundle,
    ) -> Rgb<u8> {
        let mut color = base;
        models.optics.shade(
            &mut color,
            sample,
            self.geometry.growth_state,
            self.geometry.morphology.phenotype,
            request.opacity_class,
            request.look,
            self.kappa,
            self.radius_ratio,
        );
        color
    }
}

// Combine the silhouettes once. A smooth union of the dome heights rounds the
// saddle between neighbors without accumulating opacity through the plate.
fn merge(
    parts: &[(&Dome, GeometrySample)],
    base: Rgb<u8>,
    request: &SimulationRequest,
    models: &ModelBundle,
) -> (Rgb<u8>, f32) {
    if let [(dome, sample)] = parts {
        return (dome.shade(base, sample, request, models), sample.coverage);
    }

    let mut uncovered = 1.0;
    let mut remaining = 1.0;
    for (_, s) in parts {
        uncovered *= 1.0 - s.coverage;
        remaining *= 1.0 - s.edge_weight.powi(2) * s.coverage;
    }
    let coverage = 1.0 - uncovered;
    let height = (1.0 - remaining).sqrt();
    let mut rgb = [0.0; 3];
    let mut total = 0.0;
    for (dome, s) in parts {
        // Let the thicker interior dominate a neighboring translucent fringe.
        let weight = s.coverage * s.edge_weight.max(0.01).powi(3);
        let rise = (height - s.edge_weight).max(0.0);
        let surface = GeometrySample {
            coverage,
            edge_weight: s.edge_weight + rise,
            thickness: s.thickness + rise * (0.5 + 0.5 * dome.geometry.growth_state.biomass_norm),
            relief: s.relief * (1.0 - rise),
        };
        let color = dome.shade(base, &surface, request, models);
        for c in 0..3 {
            rgb[c] += color[c] as f32 * weight;
        }
        total += weight;
    }
    (Rgb(rgb.map(|v| (v / total).round() as u8)), coverage)
}

#[derive(Default)]
pub(super) struct SurfaceStats {
    pub occupied: u32,
    pub sums: [u64; 3],
}

// Use the fitted plate coordinates so letterboxing does not shift the optical falloff.
// The reference exposure is about two thirds of the way from center to rim.
fn field_position(request: &SimulationRequest, roi: &Roi, x: i32, y: i32) -> f32 {
    if request.background_mode == BackgroundMode::Blankfield || request.look == LookPreset::Clean {
        return 0.0;
    }
    let (cx, cy, radius) = match *roi {
        Roi::Circle { x, y, radius } => (x as f32, y as f32, radius as f32),
        _ => {
            let (left, top, w, h) = roi.bounds();
            let (rx, ry) = (w as f32 * 0.5, h as f32 * 0.5);
            (left as f32 + rx, top as f32 + ry, rx.hypot(ry))
        }
    };
    let r = (x as f32 - cx).hypot(y as f32 - cy) / radius.max(1.0);
    r.min(1.0).powi(2) - 0.4
}

pub(super) fn paint(
    img: &mut RgbImage,
    request: &SimulationRequest,
    roi: &Roi,
    seeds: &[ColonySeed],
    models: &ModelBundle,
    time_h: f32,
    mut stats: Option<&mut SurfaceStats>,
) -> Vec<crate::ColonyAnnotation> {
    let (w, h) = img.dimensions();
    let temperature = request.temperature.constant_c;
    let max_radius = models.growth.inferred_rmax(temperature);
    let mut annotations = Vec::with_capacity(seeds.len());
    let mut domes = Vec::with_capacity(seeds.len());
    let mut rows = vec![Vec::new(); h as usize];
    for colony in seeds {
        let age_h = (time_h - colony.onset_h).max(0.0);
        let growth_state =
            models
                .growth
                .eval_state(age_h, temperature, request.phase, colony.temp_opt_offset_c);
        let radius_px = growth_state.radius_px;
        if radius_px <= 0.05 {
            continue;
        }
        let (x, y) = (colony.x, colony.y);
        annotations.push(crate::ColonyAnnotation {
            x,
            y,
            radius_px,
            phenotype_idx: 0,
        });

        // The highlight axis is slightly below the frame center.
        let cx = w as f32 * 0.5 - x as f32;
        let cy = h as f32 * 0.56 - y as f32;
        let norm = cx.hypot(cy).max(w.min(h) as f32 * 0.065);
        let field = field_position(request, roi, x, y);
        // The apparent contour contracts slightly toward the edge of the dish.
        let mut morphology = colony.morphology;
        morphology.spread_bias *= 1.0 - 0.125 * field;
        let geometry = GeometryInput {
            light: [cx / norm, cy / norm],
            field,
            dx: 0.0,
            dy: 0.0,
            radius_px,
            age_h,
            growth_state,
            morphology,
        };
        let extent = models.geometry.extent(&geometry);
        for row in (y - extent).max(0)..=(y + extent).min(h as i32 - 1) {
            rows[row as usize].push(domes.len());
        }
        domes.push(Dome {
            x,
            y,
            extent,
            geometry,
            kappa: colony.kappa_scale * (1.0 - 0.055 * field),
            radius_ratio: radius_px / max_radius,
        });
    }

    // Keep only one scanline of overlapping samples, even at native camera resolution.
    let mut columns = vec![Vec::new(); w as usize];
    let mut touched = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        for &idx in row {
            let d = &domes[idx];
            for x in (d.x - d.extent).max(0)..=(d.x + d.extent).min(w as i32 - 1) {
                if !roi.contains(x, y as i32) {
                    continue;
                }
                let Some(sample) = models.geometry.sample(&GeometryInput {
                    dx: (x - d.x) as f32,
                    dy: (y as i32 - d.y) as f32,
                    ..d.geometry
                }) else {
                    continue;
                };
                if sample.coverage <= 0.0 {
                    continue;
                }
                let parts = &mut columns[x as usize];
                if parts.is_empty() {
                    touched.push(x);
                }
                parts.push((d, sample));
            }
        }
        for x in touched.drain(..) {
            let parts = &mut columns[x as usize];
            let pixel = img.get_pixel_mut(x as u32, y as u32);
            let (color, coverage) = merge(parts, *pixel, request, models);
            *pixel = color;
            if coverage >= 0.5
                && let Some(s) = stats.as_deref_mut()
            {
                s.occupied += 1;
                for c in 0..3 {
                    s.sums[c] += pixel[c] as u64;
                }
            }
            parts.clear();
        }
    }
    annotations
}
