use anyhow::{Context, Result, bail};
use synthris_core::{IlluminationMode, ImageSize, PlateBaseline, Roi};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlateType {
    PetriDish,
    OmniTray,
    SingleWell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WellFamily {
    W6,
    W24,
    W96,
}

#[derive(Debug, Clone)]
pub struct PlateBaselineAsset {
    pub id: &'static str,
    pub plate_type: PlateType,
    pub well_family: Option<WellFamily>,
    pub source_size: ImageSize,
    pub frontlit_image_jpeg: &'static [u8],
    pub backlit_image_jpeg: &'static [u8],
    pub growth_area: Roi,
}

impl PlateBaselineAsset {
    pub fn decode(self, illumination_mode: IlluminationMode) -> Result<PlateBaseline> {
        self.source_size.validate()?;
        let image_bytes = match illumination_mode {
            IlluminationMode::Frontlit => self.frontlit_image_jpeg,
            IlluminationMode::Backlit => self.backlit_image_jpeg,
        };
        let mut image = image::load_from_memory(image_bytes)
            .with_context(|| format!("failed decoding plate baseline asset '{}'", self.id))?
            .to_rgb8();
        if image.width() != self.source_size.width || image.height() != self.source_size.height {
            bail!(
                "plate baseline asset '{}' declared {}x{} but decoded {}x{}",
                self.id,
                self.source_size.width,
                self.source_size.height,
                image.width(),
                image.height()
            );
        }
        if self.id == PETRIDISH_1.id {
            // Match the empty agar to the reference exposures while keeping black and white fixed.
            let (source, target) = match illumination_mode {
                IlluminationMode::Frontlit => ([121, 127, 112], [106, 115, 103]),
                IlluminationMode::Backlit => ([231, 222, 212], [213, 215, 208]),
            };
            let curves: [[u8; 256]; 3] = std::array::from_fn(|c| {
                std::array::from_fn(|v| {
                    let (a, b) = (source[c], target[c]);
                    if v <= a {
                        ((v * b + a / 2) / a) as u8
                    } else {
                        (b + (v - a) * (255 - b) / (255 - a)) as u8
                    }
                })
            });
            for pixel in image.pixels_mut() {
                for c in 0..3 {
                    pixel[c] = curves[c][pixel[c] as usize];
                }
            }
        }
        PlateBaseline::new(image, self.growth_area)
    }
}

pub const PETRIDISH_1: PlateBaselineAsset = PlateBaselineAsset {
    id: "petridish-1",
    plate_type: PlateType::PetriDish,
    well_family: None,
    source_size: ImageSize {
        width: 3434,
        height: 3434,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/petridish-1.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/petridish-1.jpeg"),
    growth_area: Roi::Circle {
        x: 1750,
        y: 1750,
        radius: 1264,
    },
};

pub const SIXWELL_1: PlateBaselineAsset = PlateBaselineAsset {
    id: "6well-1",
    plate_type: PlateType::SingleWell,
    well_family: Some(WellFamily::W6),
    source_size: ImageSize {
        width: 3496,
        height: 3496,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/6well-1.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/6well-1.jpeg"),
    growth_area: Roi::Circle {
        x: 1730,
        y: 1694,
        radius: 1025,
    },
};

pub const SIXWELL_2: PlateBaselineAsset = PlateBaselineAsset {
    id: "6well-2",
    plate_type: PlateType::SingleWell,
    well_family: Some(WellFamily::W6),
    source_size: ImageSize {
        width: 2800,
        height: 2800,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/6well-2.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/6well-2.jpeg"),
    growth_area: Roi::Circle {
        x: 1377,
        y: 1374,
        radius: 1220,
    },
};

pub const NINETYSIXWELL_1: PlateBaselineAsset = PlateBaselineAsset {
    id: "96well-1",
    plate_type: PlateType::SingleWell,
    well_family: Some(WellFamily::W96),
    source_size: ImageSize {
        width: 618,
        height: 618,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/96well-1.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/96well-1.jpeg"),
    growth_area: Roi::Circle {
        x: 305,
        y: 287,
        radius: 230,
    },
};

pub const TWENTYFOURWELL_1: PlateBaselineAsset = PlateBaselineAsset {
    id: "24well-1",
    plate_type: PlateType::SingleWell,
    well_family: Some(WellFamily::W24),
    source_size: ImageSize {
        width: 2202,
        height: 2202,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/24well-1.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/24well-1.jpeg"),
    growth_area: Roi::Circle {
        x: 1190,
        y: 916,
        radius: 558,
    },
};

pub const TWENTYFOURWELL_2: PlateBaselineAsset = PlateBaselineAsset {
    id: "24well-2",
    plate_type: PlateType::SingleWell,
    well_family: Some(WellFamily::W24),
    source_size: ImageSize {
        width: 2202,
        height: 2202,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/24well-2.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/24well-2.jpeg"),
    growth_area: Roi::Circle {
        x: 1091,
        y: 914,
        radius: 558,
    },
};

pub const OMNITRAY_1: PlateBaselineAsset = PlateBaselineAsset {
    id: "omnitray-1",
    plate_type: PlateType::OmniTray,
    well_family: None,
    source_size: ImageSize {
        width: 3270,
        height: 4362,
    },
    frontlit_image_jpeg: include_bytes!("../assets/top/omnitray-1.jpeg"),
    backlit_image_jpeg: include_bytes!("../assets/bottom/omnitray-1.jpeg"),
    growth_area: Roi::Rect {
        x: 582,
        y: 444,
        width: 2170,
        height: 3426,
    },
};

pub const BUILTIN_PLATE_BASELINES: &[PlateBaselineAsset] =
    &[
        PETRIDISH_1,
        SIXWELL_1,
        SIXWELL_2,
        NINETYSIXWELL_1,
        TWENTYFOURWELL_1,
        TWENTYFOURWELL_2,
        OMNITRAY_1,
    ];

pub fn builtin_plate_baseline_by_id(id: &str) -> Option<PlateBaselineAsset> {
    BUILTIN_PLATE_BASELINES
        .iter()
        .cloned()
        .find(|asset| asset.id == id)
}

#[cfg(test)]
mod tests {
    use super::{BUILTIN_PLATE_BASELINES, PlateType, WellFamily, builtin_plate_baseline_by_id};
    use synthris_core::IlluminationMode;

    #[test]
    fn builtin_assets_decode_for_both_illumination_modes() {
        for asset in BUILTIN_PLATE_BASELINES {
            let frontlit = asset
                .clone()
                .decode(IlluminationMode::Frontlit)
                .expect("frontlit decodes");
            let backlit = asset
                .clone()
                .decode(IlluminationMode::Backlit)
                .expect("backlit decodes");
            assert_eq!(frontlit.source_size(), asset.source_size);
            assert_eq!(backlit.source_size(), asset.source_size);
        }
    }

    #[test]
    fn resolves_canonical_ids() {
        let asset = builtin_plate_baseline_by_id("petridish-1").expect("asset");
        assert_eq!(asset.id, "petridish-1");
        assert_eq!(asset.plate_type, PlateType::PetriDish);
        assert_eq!(asset.well_family, None);
    }

    #[test]
    fn single_well_assets_are_tagged_by_family() {
        let six = builtin_plate_baseline_by_id("6well-1").expect("asset");
        assert_eq!(six.plate_type, PlateType::SingleWell);
        assert_eq!(six.well_family, Some(WellFamily::W6));
        let ninety_six = builtin_plate_baseline_by_id("96well-1").expect("asset");
        assert_eq!(ninety_six.plate_type, PlateType::SingleWell);
        assert_eq!(ninety_six.well_family, Some(WellFamily::W96));
    }
}
