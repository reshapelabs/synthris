//! Synthetic radial placement for 90 mm Petri images.
use super::rng::Lcg;
use crate::{PlatingMode, Roi, SpiralGeometry};
use anyhow::{Result, bail};
use spiral_plate::{
    Interpolation, Profile,
    wasp::{CALIBRATION_REVISION, DIAMETERS_MM, StandardLog},
};

const INNER: f64 = DIAMETERS_MM[0] / 2.0;
const OUTER: f64 = DIAMETERS_MM[DIAMETERS_MM.len() - 1] / 2.0;

#[derive(Debug)]
pub struct Layout {
    pub geometry: SpiralGeometry,
    profile: Profile,
    total: f64,
}

impl Layout {
    pub fn new(mode: PlatingMode, roi: &Roi, width: u32, height: u32) -> Result<Option<Self>> {
        let PlatingMode::WaspStandardLog { volume_ul } = mode else {
            return Ok(None);
        };
        let setting = match volume_ul {
            50 => StandardLog::Ul50,
            100 => StandardLog::Ul100,
            200 => StandardLog::Ul200,
            _ => bail!("WASP standard log requires 50, 100 or 200 µL"),
        };
        // Map the fitted circle (or the inscribed blankfield circle) to 90 mm.
        let (x, y, radius) = match *roi {
            Roi::Circle { x, y, radius } => (x, y, radius),
            Roi::Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            } if w == width && h == height => (width / 2, height / 2, width.min(height) / 2),
            _ => bail!("WASP placement requires a circular plate or blankfield"),
        };
        let pixels_per_mm = f64::from(radius) / 45.;
        let edge = (OUTER * pixels_per_mm).round() as u32;
        if radius < 4
            || x < edge
            || y < edge
            || x.saturating_add(edge) >= width
            || y.saturating_add(edge) >= height
        {
            bail!("WASP grid does not fit the output canvas");
        }
        let profile = setting.profile(Interpolation::Pchip)?;
        Ok(Some(Self {
            geometry: SpiralGeometry {
                center_px: [f64::from(x), f64::from(y)],
                pixels_per_mm,
                source: setting.source().into(),
                calibration_revision: CALIBRATION_REVISION,
            },
            total: profile.cumulative_ul(OUTER)?,
            profile,
        }))
    }

    pub fn sample(&self, rng: &mut Lcg) -> Option<(i32, i32)> {
        // Invert the cumulative profile without duplicating the interpolation.
        let target = f64::from(rng.next_f32()) * self.total;
        let (mut lo, mut hi) = (INNER, OUTER);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.profile.cumulative_ul(mid).expect("radius inside grid") < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let [cx, cy] = self.geometry.center_px;
        let scale = self.geometry.pixels_per_mm;
        let (sin, cos) = (f64::from(rng.next_f32()) * std::f64::consts::TAU).sin_cos();
        let x = (cx + cos * lo * scale).round();
        let y = (cy + sin * lo * scale).round();
        // Keep the emitted integer coordinates inside the calibrated annulus.
        let r = (x - cx).hypot(y - cy) / scale;
        (INNER..=OUTER).contains(&r).then_some((x as i32, y as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_samples_follow_each_profile_at_ring_boundaries() {
        let roi = Roi::Circle {
            x: 1000,
            y: 1200,
            radius: 900,
        };
        for volume_ul in [50, 100, 200] {
            let mode = PlatingMode::WaspStandardLog { volume_ul };
            let layout = Layout::new(mode, &roi, 2200, 2200).unwrap().unwrap();
            assert_eq!(layout.geometry.center_px, [1000., 1200.]);
            assert_eq!(layout.geometry.pixels_per_mm, 20.);
            let mut rng = Lcg::new(21);
            let mut counts = [0; 7];
            let mut quadrants = [0; 4];
            let mut accepted = 0;
            for _ in 0..10000 {
                let Some((x, y)) = layout.sample(&mut rng) else {
                    continue;
                };
                let r = f64::from(x - 1000).hypot(f64::from(y - 1200)) / 20.;
                assert!((INNER..=OUTER).contains(&r));
                accepted += 1;
                quadrants[2 * usize::from(x > 1000) + usize::from(y > 1200)] += 1;
                for (n, d) in counts.iter_mut().zip(DIAMETERS_MM) {
                    if r <= d / 2. {
                        *n += 1;
                    }
                }
            }
            assert!(accepted > 9800);
            for (n, d) in counts.into_iter().zip(DIAMETERS_MM) {
                let expected = layout.profile.cumulative_ul(d / 2.).unwrap() / layout.total;
                assert!((f64::from(n) / f64::from(accepted) - expected).abs() < 0.02);
            }
            for n in quadrants {
                assert!((f64::from(n) / f64::from(accepted) - 0.25).abs() < 0.02);
            }
        }
    }

    #[test]
    fn rejects_unknown_volume_and_clipped_grid() {
        let roi = Roi::Circle {
            x: 100,
            y: 100,
            radius: 90,
        };
        let layout = |volume_ul, width| {
            Layout::new(PlatingMode::WaspStandardLog { volume_ul }, &roi, width, 200)
        };
        assert!(layout(75, 200).is_err());
        assert!(layout(50, 150).is_err());
    }
}
