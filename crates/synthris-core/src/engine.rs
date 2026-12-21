mod background;
mod codec;
mod growth;
mod optics;
mod rng;
mod seeding;
mod shape;
mod spiral;
mod surface;
mod timeline;
mod trace_metrics;

use anyhow::{Result, bail};
use image::RgbImage;
use serde::Serialize;
use std::time::{Duration, Instant};
use tracing::{debug, info_span};

use crate::plate::SimulationBackground;
use crate::profiles::{IlluminationProfile, OrganismProfile};
use crate::request::{
    ColonyAnnotation, GeneratedFrame, SimulationManifest, SimulationRequest, SpiralGeometry,
};
use crate::roi::Roi;
use background::render_background;
use codec::encode_jpeg;
use rng::Lcg;
use seeding::{ColonySeed, SeedingInput, resolve_cfu_count};
use surface::{RenderParams, SurfaceStats};
use timeline::build_elapsed_timeline;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub max_colony_radius_px: u32,
    pub default_width: u32,
    pub default_height: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_colony_radius_px: 64,
            default_width: 1024,
            default_height: 1024,
        }
    }
}

const JPEG_QUALITY_FAST_BALANCED: u8 = 82;

#[derive(Debug, Clone)]
pub struct Engine {
    config: EngineConfig,
}

pub struct FrameIterator {
    request: SimulationRequest,
    cfu_count: u32,
    spiral_geometry: Option<SpiralGeometry>,
    width: u32,
    height: u32,
    elapsed: Vec<u64>,
    next_index: usize,
    roi: Roi,
    models: RenderParams,
    colony_seeds: Vec<ColonySeed>,
    background_template: RgbImage,
    frame_img: RgbImage,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrowthTraceSample {
    pub elapsed_seconds: u64,
    pub seeded_colonies: u32,
    pub visible_colonies: u32,
    pub occupied_pixels: u32,
    pub roi_pixels: u32,
    pub occupied_area_pct_of_roi: f32,
    pub mean_colony_r: f32,
    pub mean_colony_g: f32,
    pub mean_colony_b: f32,
    pub mean_radius_px: f32,
    pub median_radius_px: f32,
    pub p90_radius_px: f32,
    pub stddev_radius_px: f32,
    pub max_radius_px: f32,
}

pub struct GrowthTraceIterator {
    frames: FrameIterator,
    roi_pixels: u32,
}

pub struct RawFrame<'a> {
    pub elapsed_seconds: u64,
    pub width: u32,
    pub height: u32,
    pub rgb_bytes: &'a [u8],
}

impl FrameIterator {
    pub fn manifest(&self) -> SimulationManifest {
        SimulationManifest {
            organism_id: self.request.organism_id.clone(),
            illumination_id: self.request.illumination_id.clone(),
            background_mode: self.request.background_mode,
            cfu_count: self.cfu_count,
            seeded_colonies: Some(self.colony_seeds.len() as u32),
            seed: Some(self.request.seed),
            plating: self.request.plating,
            spiral_geometry: self.spiral_geometry.clone(),
            centers_px: self
                .colony_seeds
                .iter()
                .map(|seed| [seed.x, seed.y])
                .collect(),
            temperature_c: self.request.temperature.constant_c,
            start_after_seconds: self.request.time.start_after_seconds,
            duration_seconds: self.request.time.duration_seconds,
            step_seconds: self.request.time.step_seconds,
            elapsed_seconds: self.elapsed.clone(),
            render_scale: self.request.render_scale,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.elapsed.len()
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn frame_dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn next_raw(&mut self) -> Option<Result<RawFrame<'_>>> {
        let (elapsed_seconds, paint_elapsed, _annotations) = self.render_next(None)?;

        debug!(
            elapsed_seconds,
            paint_ms = paint_elapsed.as_millis(),
            "frame complete (raw)"
        );

        Some(Ok(RawFrame {
            elapsed_seconds,
            width: self.width,
            height: self.height,
            rgb_bytes: self.frame_img.as_raw(),
        }))
    }

    fn render_next(
        &mut self,
        stats: Option<&mut SurfaceStats>,
    ) -> Option<(u64, Duration, Vec<ColonyAnnotation>)> {
        let elapsed_seconds = *self.elapsed.get(self.next_index)?;
        self.next_index += 1;

        let frame_span = info_span!("frame", elapsed_seconds);
        let _frame_guard = frame_span.enter();
        self.frame_img
            .as_mut()
            .copy_from_slice(self.background_template.as_raw());
        let t_h = (self.request.time.start_after_seconds + elapsed_seconds) as f32 / 3600.0;

        let paint_start = Instant::now();
        let annotations = surface::paint(
            &mut self.frame_img,
            &self.request,
            &self.roi,
            &self.colony_seeds,
            &self.models,
            t_h,
            stats,
        );
        if self.request.show_colony_ids {
            for (idx, colony) in annotations.iter().enumerate() {
                paint_id_mark(&mut self.frame_img, colony.x, colony.y, idx as u32);
            }
        }

        Some((elapsed_seconds, paint_start.elapsed(), annotations))
    }
}

impl Iterator for FrameIterator {
    type Item = Result<GeneratedFrame>;

    fn next(&mut self) -> Option<Self::Item> {
        let (elapsed_seconds, paint_elapsed, annotations) = self.render_next(None)?;

        let encode_start = Instant::now();
        let bytes = match encode_jpeg(&self.frame_img, JPEG_QUALITY_FAST_BALANCED) {
            Ok(v) => v,
            Err(err) => return Some(Err(err)),
        };
        let encode_elapsed = encode_start.elapsed();
        debug!(
            elapsed_seconds,
            paint_ms = paint_elapsed.as_millis(),
            encode_ms = encode_elapsed.as_millis(),
            "frame complete"
        );

        Some(Ok(GeneratedFrame {
            elapsed_seconds,
            image_jpeg_bytes: bytes,
            annotations,
        }))
    }
}

impl Iterator for GrowthTraceIterator {
    type Item = GrowthTraceSample;

    fn next(&mut self) -> Option<Self::Item> {
        let mut stats = SurfaceStats::default();
        let (elapsed_seconds, _, annotations) = self.frames.render_next(Some(&mut stats))?;
        Some(trace_metrics::compute_trace_sample(
            elapsed_seconds,
            self.frames.colony_seeds.len() as u32,
            self.roi_pixels,
            annotations,
            stats,
        ))
    }
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self { config }
    }

    pub fn frame_iter(
        &self,
        request: &SimulationRequest,
        organism: &OrganismProfile,
        illumination: &IlluminationProfile,
        background: &SimulationBackground,
    ) -> Result<FrameIterator> {
        if request.time.step_seconds == 0 {
            bail!("step_seconds must be > 0");
        }
        let width = request.width.max(64);
        let height = request.height.max(64);
        let scale = request.render_scale.clamp(0.05, 4.0);
        let models = RenderParams::new(organism, illumination, scale);
        let (background_template, roi) =
            render_background(width, height, background, illumination)?;
        let cfu_count = resolve_cfu_count(&request.cfu, request.seed);
        let mut rng = Lcg::new(request.seed);
        let inferred_rmax = growth::inferred_rmax(
            &models.growth,
            &models.cardinal,
            request.temperature.constant_c,
        )
        .max(8.0) as u32;
        let layout = spiral::Layout::new(request.plating, &roi, width, height)?;
        let seeding_input = SeedingInput {
            layout: layout.as_ref(),
            clustered: request.plating == crate::PlatingMode::Clustered,
            roi: &roi,
            count: cfu_count,
            max_radius_px: self.config.max_colony_radius_px.min(inferred_rmax),
            phenotypes: &organism.phenotypes,
        };
        let mut seeding = organism.seeding_model.clone();
        seeding.min_dist_floor_px = (seeding.min_dist_floor_px * scale).max(1.0);
        let colony_seeds = seeding::poisson_disc_with_delay(&seeding, &seeding_input, &mut rng);
        let elapsed =
            build_elapsed_timeline(request.time.duration_seconds, request.time.step_seconds);

        Ok(FrameIterator {
            request: request.clone(),
            cfu_count,
            spiral_geometry: layout.map(|l| l.geometry),
            width,
            height,
            elapsed,
            next_index: 0,
            roi,
            models,
            colony_seeds,
            frame_img: background_template.clone(),
            background_template,
        })
    }

    pub fn trace_iter(
        &self,
        request: &SimulationRequest,
        organism: &OrganismProfile,
        illumination: &IlluminationProfile,
        background: &SimulationBackground,
    ) -> Result<GrowthTraceIterator> {
        let frames = self.frame_iter(request, organism, illumination, background)?;
        let roi_pixels = count_roi_pixels(frames.width, frames.height, &frames.roi);
        Ok(GrowthTraceIterator { frames, roi_pixels })
    }

    pub fn render_single_frame(
        &self,
        request: &SimulationRequest,
        organism: &OrganismProfile,
        illumination: &IlluminationProfile,
        background: &SimulationBackground,
        elapsed_seconds: u64,
    ) -> Result<GeneratedFrame> {
        let mut single = request.clone();
        single.time.start_after_seconds = single
            .time
            .start_after_seconds
            .saturating_add(elapsed_seconds);
        single.time.duration_seconds = 0;
        single.time.step_seconds = single.time.step_seconds.max(1);

        let mut iter = self.frame_iter(&single, organism, illumination, background)?;
        iter.next()
            .transpose()?
            .ok_or_else(|| anyhow::anyhow!("engine produced no frame"))
    }
}

fn percentile_sorted(values: &[f32], percentile: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }

    let idx = ((values.len() - 1) as f32 * percentile.clamp(0.0, 1.0)).round() as usize;
    values[idx]
}

fn count_roi_pixels(width: u32, height: u32, roi: &Roi) -> u32 {
    let mut total = 0u32;
    for y in 0..height {
        for x in 0..width {
            if roi.contains(x as i32, y as i32) {
                total += 1;
            }
        }
    }
    total
}

fn paint_id_mark(img: &mut RgbImage, x: i32, y: i32, id: u32) {
    let r = (2 + (id % 3)) as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy > r * r {
                continue;
            }
            let px = x + dx;
            let py = y + dy;
            if px < 0 || py < 0 {
                continue;
            }
            let (w, h) = img.dimensions();
            if (px as u32) < w && (py as u32) < h {
                img.get_pixel_mut(px as u32, py as u32).0 = [245, 245, 245];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use image::RgbImage;

    use super::growth::cardinal_phi;
    use super::{Engine, EngineConfig, percentile_sorted};
    use crate::plate::{PlateBaseline, SimulationBackground};
    use crate::profiles::{
        BacklitOpticsParams, FrontlitOpticsParams, GeometryModelSpec, GrowthModelSpec,
        IlluminationProfile, LognormalDelaySpec, LookScaleParams, OpacityScaleParams,
        OpticalMaterialProfile, OpticsModelSpec, OrganismProfile, PhenotypeKind, PhenotypeProfile,
        SeedingModelSpec, TemperatureCardinalProfile,
    };
    use crate::request::{
        BackgroundMode, CfuSpec, IlluminationMode, LookPreset, OpacityClass, PhasePreset,
        SimulationRequest, TemperatureSpec, TimeSpec,
    };
    use crate::roi::Roi;

    fn test_optics_model() -> OpticsModelSpec {
        OpticsModelSpec {
            kind: Default::default(),
            backlit: BacklitOpticsParams {
                min_absorbance: 0.2,
                attenuation_edge_base: 0.5,
                attenuation_edge_gain: 0.5,
                tint_strength: 0.25,
                translucency_min: 0.2,
                translucency_max: 1.2,
            },
            frontlit: FrontlitOpticsParams {
                min_contrast: 0.2,
                target_edge_base: 0.7,
                target_edge_gain: 0.3,
                blend_alpha: 0.68,
            },
            look: LookScaleParams {
                clean: 0.9,
                realistic: 1.0,
                gritty: 1.15,
            },
            opacity: OpacityScaleParams {
                translucent: 0.8,
                standard: 1.0,
                dense: 1.3,
            },
        }
    }

    fn test_organism() -> OrganismProfile {
        OrganismProfile {
            id: "morrow".into(),
            temperature_cardinal: TemperatureCardinalProfile {
                t_min_c: 4.0,
                t_opt_c: 30.0,
                t_max_c: 44.0,
                alpha: 1.2,
                beta: 1.6,
            },
            optical_material: OpticalMaterialProfile {
                kappa_ref: 1.2,
                thickness_exp: 1.4,
                translucency: 0.9,
                pigment_rgb: [212, 190, 145],
                pigment_strength: 0.35,
            },
            growth_model: GrowthModelSpec {
                kind: Default::default(),
                mu_max_ref_h: 0.8,
                lag_ref_h: 3.0,
                n0_log10: 1.0,
                nmax_log10: 8.0,
                r0_px: 2.0,
                rmax_ref_px: 35.0,
                phase_early_scale: 0.8,
                phase_mid_scale: 1.0,
                phase_late_scale: 1.25,
                rmax_temp_floor: 0.6,
            },
            seeding_model: SeedingModelSpec {
                kind: Default::default(),
                min_dist_factor: 0.9,
                min_dist_floor_px: 8.0,
                attempts_per_colony: 600,
                onset: LognormalDelaySpec {
                    mean_min: 20.0,
                    sigma: 0.5,
                    max_h: 2.0,
                },
                kappa_jitter_low: 0.9,
                kappa_jitter_high: 1.1,
                opacity_scale_translucent: 0.8,
                opacity_scale_standard: 1.0,
                opacity_scale_dense: 1.3,
                morphology_jitter: 0.2,
                temp_opt_jitter_sigma_c: 0.0,
            },
            geometry_model: GeometryModelSpec::AnisotropicBlobV1 {
                edge_hardness: 1.0,
                thickness_power: 1.1,
                anisotropy: 0.2,
                angular_wobble: 0.07,
                wobble_frequency: 6,
            },
            phenotypes: vec![PhenotypeProfile {
                id: PhenotypeKind::SmoothRound,
                weight: 1.0,
                edge_roughness: 0.1,
                spread_bias: 1.0,
                core_density: 1.0,
            }],
        }
    }

    fn test_illumination(mode: IlluminationMode) -> IlluminationProfile {
        IlluminationProfile {
            id: match mode {
                IlluminationMode::Backlit => "backlit".into(),
                IlluminationMode::Frontlit => "frontlit".into(),
            },
            mode,
            background_rgb: [170, 165, 160],
            colony_rgb: [120, 110, 105],
            backlit_absorbance: 1.8,
            frontlit_contrast: 1.0,
            optics_model: test_optics_model(),
        }
    }

    fn test_request(background_mode: BackgroundMode) -> SimulationRequest {
        SimulationRequest {
            organism_id: "morrow".into(),
            illumination_id: "backlit".into(),
            background_mode,
            cfu: CfuSpec::Exact(20),
            plating: Default::default(),
            time: TimeSpec {
                start_after_seconds: 0,
                duration_seconds: 24 * 3600,
                step_seconds: 12 * 3600,
            },
            temperature: TemperatureSpec { constant_c: 30.0 },
            phase: PhasePreset::Mid,
            look: LookPreset::Realistic,
            opacity_class: OpacityClass::Standard,
            seed: 7,
            width: 256,
            height: 256,
            show_colony_ids: false,
            render_scale: 1.0,
        }
    }

    fn test_plate_background() -> SimulationBackground {
        let plate = PlateBaseline::new(
            RgbImage::new(256, 256),
            Roi::Rect {
                x: 0,
                y: 0,
                width: 256,
                height: 256,
            },
        )
        .expect("plate baseline");
        SimulationBackground::PlateBaseline(plate)
    }

    #[test]
    fn cardinal_phi_peaks_near_optimum() {
        let card = TemperatureCardinalProfile {
            t_min_c: 5.0,
            t_opt_c: 30.0,
            t_max_c: 45.0,
            alpha: 1.3,
            beta: 1.5,
        };
        let cold = cardinal_phi(10.0, &card);
        let opt = cardinal_phi(30.0, &card);
        let hot = cardinal_phi(40.0, &card);
        assert!(opt >= cold);
        assert!(opt >= hot);
    }

    #[test]
    fn percentile_sorted_handles_empty_and_bounds() {
        let values = [1.0, 2.0, 4.0, 8.0, 16.0];
        assert_eq!(percentile_sorted(&[], 0.5), 0.0);
        assert_eq!(percentile_sorted(&values, -1.0), 1.0);
        assert_eq!(percentile_sorted(&values, 0.5), 4.0);
        assert_eq!(percentile_sorted(&values, 1.0), 16.0);
    }

    #[test]
    fn simulation_emits_time_based_frames() {
        let engine = Engine::new(EngineConfig::default());
        let req = SimulationRequest {
            time: TimeSpec {
                start_after_seconds: 0,
                duration_seconds: 48 * 3600,
                step_seconds: 24 * 3600,
            },
            cfu: CfuSpec::Exact(50),
            ..test_request(BackgroundMode::PlateImage)
        };
        let organism = test_organism();
        let illum = test_illumination(IlluminationMode::Backlit);
        let bg = test_plate_background();
        let samples: Vec<_> = engine
            .trace_iter(&req, &organism, &illum, &bg)
            .expect("trace_iter")
            .collect();
        let elapsed: Vec<_> = samples.iter().map(|s| s.elapsed_seconds).collect();
        assert_eq!(samples.len(), 3);
        assert_eq!(elapsed, vec![0, 86_400, 172_800]);
    }

    #[test]
    fn frame_and_trace_iter_match_elapsed_and_count() {
        let engine = Engine::new(EngineConfig::default());
        let req = SimulationRequest {
            cfu: CfuSpec::Exact(25),
            time: TimeSpec {
                start_after_seconds: 0,
                duration_seconds: 8 * 3600,
                step_seconds: 2 * 3600,
            },
            ..test_request(BackgroundMode::PlateImage)
        };
        let organism = test_organism();
        let illum = test_illumination(IlluminationMode::Backlit);
        let bg = test_plate_background();

        let trace_elapsed: Vec<_> = engine
            .trace_iter(&req, &organism, &illum, &bg)
            .expect("trace_iter")
            .map(|s| s.elapsed_seconds)
            .collect();
        let mut iter = engine
            .frame_iter(&req, &organism, &illum, &bg)
            .expect("frame_iter");
        let manifest = iter.manifest();
        let mut elapsed = Vec::new();
        for frame in &mut iter {
            elapsed.push(frame.expect("frame").elapsed_seconds);
        }
        assert_eq!(elapsed, trace_elapsed);
        assert_eq!(manifest.elapsed_seconds, trace_elapsed);
    }

    #[test]
    fn radial_layout_is_repeatable_on_a_non_square_canvas() {
        let engine = Engine::new(EngineConfig::default());
        let mut req = test_request(BackgroundMode::Blankfield);
        req.plating = crate::PlatingMode::WaspStandardLog { volume_ul: 100 };
        req.width = 360;
        req.height = 180;
        let generate = || {
            engine
                .frame_iter(
                    &req,
                    &test_organism(),
                    &test_illumination(IlluminationMode::Backlit),
                    &SimulationBackground::Blankfield,
                )
                .unwrap()
                .manifest()
        };
        let manifest = generate();
        assert_eq!(manifest, generate());
        assert_eq!(manifest.seed, Some(req.seed));
        assert_eq!(manifest.plating, req.plating);
        assert_eq!(manifest.centers_px.len(), 20);
        assert_eq!(manifest.seeded_colonies, Some(20));
        let geometry = manifest.spiral_geometry.unwrap();
        assert_eq!(geometry.source, "S02402");
        assert_eq!(geometry.center_px, [180., 90.]);
        assert_eq!(geometry.pixels_per_mm, 2.);
    }

    #[test]
    fn legacy_requests_default_to_uniform_and_report_actual_placements() {
        let mut json = serde_json::to_value(test_request(BackgroundMode::Blankfield)).unwrap();
        json.as_object_mut().unwrap().remove("plating");
        let req: SimulationRequest = serde_json::from_value(json).unwrap();
        assert_eq!(req.plating, crate::PlatingMode::Uniform);
        let engine = Engine::new(EngineConfig::default());
        let mut organism = test_organism();
        organism.seeding_model.min_dist_floor_px = 500.;
        let illum = test_illumination(IlluminationMode::Backlit);
        let bg = SimulationBackground::Blankfield;
        let manifest = engine
            .frame_iter(&req, &organism, &illum, &bg)
            .unwrap()
            .manifest();
        assert_eq!(manifest.cfu_count, 20);
        assert_eq!(manifest.seeded_colonies, Some(1));
        assert_eq!(manifest.centers_px.len(), 1);
        assert!(manifest.spiral_geometry.is_none());
        let mut trace = engine.trace_iter(&req, &organism, &illum, &bg).unwrap();
        assert_eq!(trace.next().unwrap().seeded_colonies, 1);
    }

    #[test]
    fn blankfield_mode_works_without_plate_baseline() {
        let engine = Engine::new(EngineConfig::default());
        let req = test_request(BackgroundMode::Blankfield);
        let organism = test_organism();
        let illum = test_illumination(IlluminationMode::Backlit);
        let samples: Vec<_> = engine
            .trace_iter(&req, &organism, &illum, &SimulationBackground::Blankfield)
            .expect("trace_iter")
            .collect();
        assert_eq!(samples.len(), 3);
    }

    #[test]
    fn opacity_changes_the_image_without_changing_the_seeds() {
        let engine = Engine::new(EngineConfig::default());
        let background = test_plate_background();
        let mut organism = test_organism();
        organism.seeding_model.opacity_scale_dense = 1.17;
        let mut request = test_request(BackgroundMode::PlateImage);
        request.time.start_after_seconds = 180 * 3600;
        for mode in [IlluminationMode::Frontlit, IlluminationMode::Backlit] {
            let illumination = test_illumination(mode);
            let render = |opacity_class| {
                let req = SimulationRequest {
                    opacity_class,
                    ..request.clone()
                };
                let mut iter = engine
                    .frame_iter(&req, &organism, &illumination, &background)
                    .unwrap();
                let seeds = iter.colony_seeds.clone();
                let pixels = iter.next_raw().unwrap().unwrap().rgb_bytes.to_vec();
                (seeds, pixels)
            };
            let (standard, a) = render(OpacityClass::Standard);
            let (dense, b) = render(OpacityClass::Dense);
            assert!(!standard.is_empty());
            assert_eq!(standard.len(), dense.len());
            for (s, d) in standard.iter().zip(dense) {
                assert_eq!((s.x, s.y, s.kappa_jitter), (d.x, d.y, d.kappa_jitter));
            }
            assert!(a != b);
        }
    }

    #[test]
    fn coverage_blends_the_complete_colony_in_both_lighting_modes() {
        let growth = super::growth::GrowthState {
            radius_px: 20.0,
            biomass_norm: 1.0,
            viability_norm: 1.0,
            roughness_norm: 0.5,
        };
        for mode in [IlluminationMode::Frontlit, IlluminationMode::Backlit] {
            let models = super::RenderParams::new(&test_organism(), &test_illumination(mode), 1.0);
            let shade = |coverage| {
                let optics = models.optics.for_colony(
                    &test_request(BackgroundMode::Blankfield),
                    &smooth_seed(0, 0),
                    growth,
                    1.0,
                    0.0,
                );
                let shape = super::shape::GeometrySample {
                    coverage,
                    edge_weight: 0.6,
                    thickness: 0.7,
                    relief: 0.1,
                };
                models
                    .optics
                    .shade(image::Rgb([220, 210, 200]), &optics, &shape)
                    .0
            };
            let background = shade(0.0);
            let half = shade(0.5);
            let full = shade(1.0);
            assert_eq!(background, [220, 210, 200]);
            assert_ne!(background, full);
            for i in 0..3 {
                assert_eq!(half[i], background[i].midpoint(full[i]));
            }
        }
    }

    #[test]
    fn stretched_colony_keeps_its_soft_edge_beyond_the_nominal_radius() {
        use super::shape::{ColonyMorphology, GeometryInput};
        let models = super::RenderParams::new(
            &test_organism(),
            &test_illumination(IlluminationMode::Frontlit),
            1.0,
        );
        let mut input = GeometryInput {
            light: [0.0, 0.0],
            field: 0.0,
            dx: 0.0,
            dy: 0.0,
            radius_px: 25.0,
            age_h: 24.0,
            growth_state: super::growth::GrowthState {
                radius_px: 25.0,
                biomass_norm: 1.0,
                viability_norm: 1.0,
                roughness_norm: 0.5,
            },
            morphology: ColonyMorphology {
                angle_rad: 0.0,
                anisotropy_scale: 1.0,
                wobble_phase: 0.0,
                edge_roughness: 0.0,
                spread_bias: 1.0,
                core_density: 1.0,
                phenotype: PhenotypeKind::SmoothRound,
            },
        };
        let extent = models.geometry.extent(&input);
        // The smooth phenotype scales the major axis by 1 + 0.2 * 0.8.
        input.dx = 29.0;
        assert!(extent > 29);
        let edge = models.geometry.sample(&input).unwrap();
        assert!((edge.coverage - 0.5).abs() < 1e-4);
        input.dx = extent as f32;
        assert!(models.geometry.sample(&input).is_none());
    }

    fn smooth_seed(x: i32, y: i32) -> super::ColonySeed {
        super::ColonySeed {
            x,
            y,
            onset_h: 0.0,
            kappa_jitter: 1.0,
            temp_opt_offset_c: 0.0,
            morphology: super::shape::ColonyMorphology {
                angle_rad: 0.0,
                anisotropy_scale: 0.0,
                wobble_phase: 0.0,
                edge_roughness: 0.0,
                spread_bias: 1.0,
                core_density: 1.0,
                phenotype: PhenotypeKind::SmoothRound,
            },
        }
    }

    #[test]
    fn touching_colonies_merge_without_stacking_or_reordering() {
        let db = crate::ProfileDb::builtin().unwrap();
        let req = test_request(BackgroundMode::PlateImage);
        let roi = Roi::Circle {
            x: 128,
            y: 128,
            radius: 120,
        };
        for (id, agar) in [("frontlit", [106, 115, 103]), ("backlit", [213, 215, 208])] {
            let models = super::RenderParams::new(
                db.organism("morrow").unwrap(),
                db.illumination(id).unwrap(),
                1.0,
            );
            let render = |xs: &[i32]| {
                let seeds: Vec<_> = xs.iter().map(|&x| smooth_seed(x, 128)).collect();
                let mut img = RgbImage::from_pixel(256, 256, image::Rgb(agar));
                let mut stats = super::surface::SurfaceStats::default();
                let annotations = super::surface::paint(
                    &mut img,
                    &req,
                    &roi,
                    &seeds,
                    &models,
                    180.0,
                    Some(&mut stats),
                );
                assert_eq!(annotations.len(), xs.len());
                (img, stats.occupied)
            };
            let (pair, area) = render(&[101, 155]);
            let (reverse, reverse_area) = render(&[155, 101]);
            assert!(pair == reverse);
            assert_eq!(area, reverse_area);
            let (left, left_area) = render(&[101]);
            let (right, right_area) = render(&[155]);
            assert!(area > left_area && area < left_area + right_area);
            let contrast = |img: &RgbImage| img.get_pixel(128, 128)[1].abs_diff(agar[1]);
            assert!(
                contrast(&pair) > contrast(&left).max(contrast(&right)),
                "{id}"
            );
            assert!(
                contrast(&pair) < pair.get_pixel(101, 128)[1].abs_diff(agar[1]),
                "{id}"
            );
            assert_eq!(contrast(&render(&[80, 176]).0), 0);
        }
    }

    #[test]
    fn plate_position_changes_exposure_and_focus() {
        let mut req = test_request(BackgroundMode::PlateImage);
        let roi = Roi::Circle {
            x: 512,
            y: 512,
            radius: 500,
        };
        let db = crate::ProfileDb::builtin().unwrap();
        let models = super::RenderParams::new(
            db.organism("morrow").unwrap(),
            db.illumination("frontlit").unwrap(),
            1.0,
        );
        let render = |request: &SimulationRequest| {
            let seeds = [512, 932].map(|x| smooth_seed(x, 512));
            let mut img = RgbImage::from_pixel(1024, 1024, image::Rgb([106, 115, 103]));
            super::surface::paint(&mut img, request, &roi, &seeds, &models, 180.0, None);
            img
        };
        let plate = render(&req);
        assert!(plate.get_pixel(512, 512)[1] > plate.get_pixel(932, 512)[1]);
        let transition = |x| {
            (20..40)
                .filter(|dy| (118..150).contains(&plate.get_pixel(x, 512 + dy)[1]))
                .count()
        };
        assert!(transition(512) < transition(932));
        req.look = LookPreset::Clean;
        let clean = render(&req);
        assert_eq!(clean.get_pixel(512, 512), clean.get_pixel(932, 512));
    }

    #[test]
    fn clustered_placement_is_paired_and_repeatable() {
        let engine = Engine::new(EngineConfig::default());
        let mut req = test_request(BackgroundMode::Blankfield);
        req.plating = crate::PlatingMode::Clustered;
        req.cfu = CfuSpec::Exact(100);
        req.width = 1200;
        req.height = 1200;
        let generate = |mode| {
            engine
                .frame_iter(
                    &req,
                    &test_organism(),
                    &test_illumination(mode),
                    &SimulationBackground::Blankfield,
                )
                .unwrap()
                .manifest()
                .centers_px
        };
        let centers = generate(IlluminationMode::Frontlit);
        assert_eq!(centers, generate(IlluminationMode::Backlit));
        assert_eq!(centers.len(), 100);
        let neighbors = centers
            .windows(2)
            .filter(|pair| {
                let [x, y] = pair[0];
                let [u, v] = pair[1];
                (x - u).pow(2) + (y - v).pow(2) < 70 * 70
            })
            .count();
        assert!(neighbors >= 5);
    }

    #[test]
    fn mature_morrow_centers_match_reference_exposures() {
        let db = crate::ProfileDb::builtin().unwrap();
        let organism = db.organism("morrow").unwrap();
        for (id, agar, expected) in [
            ("frontlit", [106, 115, 103], [209u8, 204, 173]),
            ("backlit", [213, 215, 208], [154u8, 147, 126]),
        ] {
            let illumination = db.illumination(id).unwrap();
            let mut req = test_request(BackgroundMode::PlateImage);
            req.illumination_id = id.to_owned();
            req.time.start_after_seconds = 180 * 3600;
            req.cfu = CfuSpec::Exact(1);
            let mut bg = test_plate_background();
            if let SimulationBackground::PlateBaseline(plate) = &mut bg {
                plate.image = RgbImage::from_pixel(256, 256, image::Rgb(agar));
            }
            let engine = Engine::new(EngineConfig::default());
            let mut frames = engine
                .frame_iter(&req, organism, illumination, &bg)
                .unwrap();
            let [x, y] = frames.manifest().centers_px[0];
            let frame = frames.next_raw().unwrap().unwrap();
            let offset = (y as usize * 256 + x as usize) * 3;
            let center = &frame.rgb_bytes[offset..offset + 3];
            for (actual, target) in center.iter().zip(expected) {
                assert!(actual.abs_diff(target) < 16, "{id} {center:?}");
            }
        }
    }
}
