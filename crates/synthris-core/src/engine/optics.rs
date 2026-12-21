use super::growth::GrowthState;
use super::seeding::ColonySeed;
use super::shape::GeometrySample;
use crate::{
    IlluminationMode, IlluminationProfile, LookPreset, OpacityClass, OpticalMaterialProfile,
    OrganismProfile, PhenotypeKind, SimulationRequest,
};
use image::Rgb;

pub(super) struct Optics {
    illumination: IlluminationProfile,
    material: OpticalMaterialProfile,
    opacity: crate::OpacityScaleParams,
}

pub(super) struct ColonyOptics {
    growth_state: GrowthState,
    colony_kappa_scale: f32,
    kappa: f32,
    base_thickness: f32,
}

impl Optics {
    pub fn new(organism: &OrganismProfile, illumination: &IlluminationProfile) -> Self {
        // Older organism profiles store material opacity under seeding_model.
        let legacy = &organism.seeding_model;
        Self {
            illumination: illumination.clone(),
            material: organism.optical_material.clone(),
            opacity: crate::OpacityScaleParams {
                translucent: legacy.opacity_scale_translucent,
                standard: legacy.opacity_scale_standard,
                dense: legacy.opacity_scale_dense,
            },
        }
    }

    pub fn for_colony(
        &self,
        request: &SimulationRequest,
        seed: &ColonySeed,
        growth_state: GrowthState,
        radius_ratio: f32,
        field: f32,
    ) -> ColonyOptics {
        let params = &self.illumination.optics_model;
        // Material opacity affects both views. The transmission factor applies only to backlighting.
        let (material_scale, class_scale) = match request.opacity_class {
            OpacityClass::Translucent => (self.opacity.translucent, params.opacity.translucent),
            OpacityClass::Standard => (self.opacity.standard, params.opacity.standard),
            OpacityClass::Dense => (self.opacity.dense, params.opacity.dense),
        };
        let colony_kappa_scale = material_scale * seed.kappa_jitter * (1.0 - 0.055 * field);
        let look_scale = match request.look {
            LookPreset::Clean => params.look.clean,
            LookPreset::Realistic => params.look.realistic,
            LookPreset::Gritty => params.look.gritty,
        };

        let phenotype_kappa = match seed.morphology.phenotype {
            PhenotypeKind::SmoothRound => 1.0,
            PhenotypeKind::RoughIrregular => 1.12,
            PhenotypeKind::MucoidSpread => 0.88,
        };

        let kappa = self.material.kappa_ref.max(0.01)
            * class_scale
            * look_scale
            * colony_kappa_scale
            * phenotype_kappa
            * (0.7 + 0.6 * growth_state.biomass_norm);

        let base_thickness = radius_ratio
            .clamp(0.0, 1.5)
            .powf(self.material.thickness_exp.max(0.2));

        ColonyOptics {
            growth_state,
            colony_kappa_scale,
            kappa,
            base_thickness,
        }
    }

    pub fn shade(
        &self,
        mut pixel: Rgb<u8>,
        input: &ColonyOptics,
        shape: &GeometrySample,
    ) -> Rgb<u8> {
        let background = pixel;
        match self.illumination.mode {
            IlluminationMode::Backlit => self.apply_backlit(&mut pixel, input, shape),
            IlluminationMode::Frontlit => self.apply_frontlit(&mut pixel, input, shape),
        }
        for channel in 0..3 {
            pixel[channel] = blend(background[channel], pixel[channel], shape.coverage);
        }
        pixel
    }

    fn apply_backlit(&self, pixel: &mut Rgb<u8>, input: &ColonyOptics, shape: &GeometrySample) {
        let constants = &self.illumination.optics_model.backlit;
        let thickness = input.base_thickness
            * shape.thickness.clamp(0.0, 1.5)
            * (0.75 + 0.5 * input.growth_state.biomass_norm);

        let absorb = self
            .illumination
            .backlit_absorbance
            .max(constants.min_absorbance);
        let edge_multiplier =
            constants.attenuation_edge_base + constants.attenuation_edge_gain * shape.edge_weight;

        let viability = input.growth_state.viability_norm.clamp(0.2, 1.0);
        let translucency = self
            .material
            .translucency
            .clamp(constants.translucency_min, constants.translucency_max)
            * (0.7 + 0.4 * viability);
        // Translucency reduces optical depth without brightening the background at the rim.
        let attenuation =
            (-input.kappa * thickness * absorb * edge_multiplier / translucency.max(0.01)).exp();

        for channel in 0..3 {
            let bg = pixel.0[channel] as f32;
            let tint = self.illumination.colony_rgb[channel] as f32
                * (1.0 - attenuation)
                * constants.tint_strength
                * (0.6 + 0.5 * input.growth_state.biomass_norm);
            let value = bg * attenuation + tint;
            pixel.0[channel] = value.clamp(0.0, 255.0) as u8;
        }

        self.apply_pigment(pixel, input, shape, 0.61);
    }

    fn apply_frontlit(&self, pixel: &mut Rgb<u8>, input: &ColonyOptics, shape: &GeometrySample) {
        let constants = &self.illumination.optics_model.frontlit;
        let contrast = self
            .illumination
            .frontlit_contrast
            .max(constants.min_contrast)
            * (0.95 + 0.05 * input.growth_state.roughness_norm);

        for channel in 0..3 {
            let target = self.illumination.colony_rgb[channel] as f32
                * (constants.target_edge_base + constants.target_edge_gain * shape.edge_weight)
                * contrast
                * (1.0 + shape.relief);
            pixel.0[channel] = blend(
                pixel.0[channel],
                target.clamp(0.0, 255.0) as u8,
                constants.blend_alpha * (0.75 + 0.25 * shape.thickness) * input.colony_kappa_scale,
            );
        }

        self.apply_pigment(pixel, input, shape, 0.45);
    }

    fn apply_pigment(
        &self,
        pixel: &mut Rgb<u8>,
        input: &ColonyOptics,
        shape: &GeometrySample,
        mode_scale: f32,
    ) {
        let thickness_visibility = shape.thickness.clamp(0.0, 1.0);
        let growth_visibility = (0.35 + 0.65 * input.growth_state.biomass_norm).clamp(0.0, 1.0);
        let alpha = (self.material.pigment_strength
            * mode_scale
            * (0.45 + 0.55 * thickness_visibility)
            * growth_visibility)
            .clamp(0.0, 1.0);

        for channel in 0..3 {
            pixel.0[channel] = blend(pixel.0[channel], self.material.pigment_rgb[channel], alpha);
        }
    }
}

fn blend(base: u8, overlay: u8, alpha: f32) -> u8 {
    let a = alpha.clamp(0.0, 1.0);
    ((base as f32 * (1.0 - a)) + (overlay as f32 * a)) as u8
}
