use crate::profiles::{GeometryModelSpec, PhenotypeKind};

use super::growth::GrowthState;

#[derive(Debug, Clone, Copy)]
pub struct ColonyMorphology {
    pub angle_rad: f32,
    pub anisotropy_scale: f32,
    pub wobble_phase: f32,
    pub edge_roughness: f32,
    pub spread_bias: f32,
    pub core_density: f32,
    pub phenotype: PhenotypeKind,
}

#[derive(Debug, Clone, Copy)]
pub struct GeometryInput {
    /// Squared radial position relative to the reference exposure.
    pub field: f32,
    pub light: [f32; 2],
    pub dx: f32,
    pub dy: f32,
    pub radius_px: f32,
    pub age_h: f32,
    pub growth_state: GrowthState,
    pub morphology: ColonyMorphology,
}

#[derive(Debug, Clone, Copy)]
pub struct GeometrySample {
    pub coverage: f32,
    pub edge_weight: f32,
    pub thickness: f32,
    pub relief: f32,
}

impl GeometryModelSpec {
    pub(super) fn extent(&self, input: &GeometryInput) -> i32 {
        let scale = match *self {
            Self::RadialDomeV2 { .. } => 1.0,
            Self::AnisotropicBlobV1 {
                anisotropy,
                angular_wobble,
                ..
            } => {
                let (axis, wobble) = blob_scales(anisotropy, angular_wobble, input);
                axis.max(axis.recip()) * (1.0 + wobble.abs())
            }
        };
        let radius = input.radius_px * input.morphology.spread_bias.max(0.5);
        ((radius * (1.0 + MAX_DISTORTION) + blur_radius(radius, input.field)) * scale).ceil() as i32
    }

    pub(super) fn sample(&self, input: &GeometryInput) -> Option<GeometrySample> {
        if input.radius_px <= 0.0 {
            return None;
        }
        let spread = input.morphology.spread_bias.max(0.5);
        match *self {
            Self::RadialDomeV2 {
                edge_hardness,
                thickness_power,
            } => {
                let r =
                    (input.dx * input.dx + input.dy * input.dy).sqrt() / (input.radius_px * spread);
                sample_shape(r, edge_hardness, thickness_power, input)
            }
            Self::AnisotropicBlobV1 {
                anisotropy,
                angular_wobble,
                wobble_frequency,
                edge_hardness,
                thickness_power,
            } => {
                let cos_a = input.morphology.angle_rad.cos();
                let sin_a = input.morphology.angle_rad.sin();

                let x_rot = input.dx * cos_a + input.dy * sin_a;
                let y_rot = -input.dx * sin_a + input.dy * cos_a;

                let (base_anisotropy, wobble_gain) = blob_scales(anisotropy, angular_wobble, input);
                let theta = y_rot.atan2(x_rot);
                let wobble = 1.0
                    + wobble_gain
                        * ((theta * wobble_frequency.max(1) as f32)
                            + input.morphology.wobble_phase)
                            .sin();

                let ax = input.radius_px * base_anisotropy * spread;
                let by = input.radius_px / base_anisotropy * spread;
                let r_elliptic =
                    ((x_rot / ax).powi(2) + (y_rot / by).powi(2)).sqrt() / wobble.max(0.2);

                sample_shape(r_elliptic, edge_hardness, thickness_power, input)
            }
        }
    }
}

fn blob_scales(anisotropy: f32, angular_wobble: f32, input: &GeometryInput) -> (f32, f32) {
    let phenotype_anisotropy = match input.morphology.phenotype {
        PhenotypeKind::SmoothRound => 0.8,
        PhenotypeKind::RoughIrregular => 1.25,
        PhenotypeKind::MucoidSpread => 1.0,
    };

    let base_anisotropy = (1.0
        + anisotropy * input.morphology.anisotropy_scale * phenotype_anisotropy)
        .clamp(0.65, 1.65);
    let wobble_gain = angular_wobble.clamp(0.0, 0.6)
        * (0.8 + input.morphology.edge_roughness * 0.7)
        * (0.7 + input.growth_state.roughness_norm * 0.6)
        * (0.9 + (input.age_h / 24.0).clamp(0.0, 1.0) * 0.2);

    (base_anisotropy, wobble_gain)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// Interpolate seeded lattice values in colony coordinates so texture follows growth.
fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let lattice = |i: i32, j: i32| {
        let mut h =
            seed ^ (i as u32).wrapping_mul(0x9e3779b9) ^ (j as u32).wrapping_mul(0x85ebca6b);
        h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
        h = (h ^ (h >> 15)).wrapping_mul(0x846ca68b);
        h as f32 / i32::MAX as f32 - 1.0
    };
    let i = x.floor() as i32;
    let j = y.floor() as i32;
    let u = smooth(x - i as f32);
    let v = smooth(y - j as f32);
    let row = |j| lattice(i, j) * (1.0 - u) + lattice(i + 1, j) * u;
    row(j) * (1.0 - v) + row(j + 1) * v
}

fn blur_radius(radius: f32, field: f32) -> f32 {
    (radius * 0.20).clamp(1.0, 6.0) * (1.0 + 0.4 * field)
}

const MAX_DISTORTION: f32 = 0.18;

fn sample_shape(
    normalized_radius: f32,
    edge_hardness: f32,
    thickness_power: f32,
    input: &GeometryInput,
) -> Option<GeometrySample> {
    let morphology = input.morphology;
    let growth = input.growth_state;
    let radius = input.radius_px * morphology.spread_bias.max(0.5);
    let blur = blur_radius(radius, input.field);
    if normalized_radius > 1.0 + MAX_DISTORTION + blur / radius {
        return None;
    }

    let x = input.dx / radius;
    let y = input.dy / radius;
    let seed = morphology.wobble_phase.to_bits();
    let coarse = noise(3.0 * x, 3.0 * y, seed);
    let fine = noise(12.0 * x, 12.0 * y, !seed) * smooth(radius / 16.0);
    let roughness = morphology.edge_roughness * (0.6 + 0.4 * growth.roughness_norm);
    let distortion =
        (roughness * (0.49 * coarse + 0.065 * fine)).clamp(-MAX_DISTORTION, MAX_DISTORTION);
    let boundary = 1.0 + distortion;
    let distance = (boundary - normalized_radius) * radius;
    if distance <= -blur {
        return None;
    }

    // A soft pixel footprint covers both sides of the contour.
    let coverage = smooth(0.5 + 0.5 * distance / blur);
    // Blur mixes the outer rim with material just inside the contour.
    let r = (normalized_radius / boundary).min(0.95);
    let dome = (1.0 - r * r).powf((0.5 * edge_hardness).max(0.1));
    let texture = (0.025 + 0.45 * roughness) * (0.6 * coarse + 0.4 * fine);
    let thickness = dome.powf((thickness_power * morphology.core_density).max(0.1))
        * (0.5 + 0.5 * growth.biomass_norm)
        * (1.0 + texture);

    // Reflections face the optical axis and spread out near the center.
    let gloss = match morphology.phenotype {
        PhenotypeKind::SmoothRound => 0.085,
        PhenotypeKind::RoughIrregular => 0.03,
        PhenotypeKind::MucoidSpread => 0.14,
    };
    let [lx, ly] = input.light;
    let along = x * lx + y * ly;
    let across = x * ly - y * lx;
    let slope = along - 0.48 - 0.09 * coarse;
    let highlight = smooth(1.0 - 12.0 * slope * slope - 5.0 * across * across);
    let relief = -0.02 * input.field
        + 0.106 * along
        + 0.45 * texture
        + gloss * highlight * (0.72 + 0.35 * fine);
    Some(GeometrySample {
        coverage,
        edge_weight: dome,
        thickness,
        relief,
    })
}
