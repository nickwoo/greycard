//! Density inversion of a film negative: the CPU reference.
//!
//! A camera scan of a film negative is a picture of transmittance:
//! high where the film is thin (the scene's shadows), low where it
//! is dense (the scene's highlights). The conversion turns that
//! transmittance into density, subtracts the film base's density
//! (which is the orange mask removal, in density space), and maps
//! the result back to linear scene light with per-channel black and
//! white points in density. It is not a plain `1 - x` flip: a plain
//! flip leaves the orange mask in the numbers and squashes the
//! bright parts of the photo, because the densest highlights are
//! crowded near zero in the scan and stay crowded near one after
//! the flip, while density inversion spreads each stop the same
//! distance apart.
//!
//! The math, per pixel, per channel:
//!
//! ```text
//! density = -log10(max(t, FLOOR))
//! d = density - base_density + (balance + exposure) * DENSITY_PER_STOP
//! scene = 10^(d / GAMMA)
//! positive = (scene - scene_black) / (scene_white - scene_black)
//! ```
//!
//! where `scene_black` and `scene_white` are `10^(black / GAMMA)`
//! and `10^(white / GAMMA)`. The positive is linear scene light:
//! a stop of scene light is [`GAMMA`] of density, so the wedge
//! test below checks a step wedge of known gamma comes back linear
//! in scene light. Black maps to 0, and values past white pass
//! through above 1.0, unclipped, so the highlights keep their room
//! for the tone tools after the stage; below black clamps at 0,
//! since scene light cannot go negative.
//!
//! The sign rule, fixed for the whole feature: density is high
//! where the scene was bright, and the positive rises with density.
//! Adding density brightens that channel in the positive, so a
//! positive balance brightens that channel and a positive exposure
//! brightens the picture. This is the opposite of the darkroom
//! printing direction, where adding filtration holds a channel
//! back.
//!
//! Worked example, base `[0.80, 0.50, 0.30]`, black 0.0, white 0.6,
//! balance and exposure zero. Clear film, `t` equal to the base:
//! density equals base density in every channel, `d` is 0, scene
//! is 1, and the positive is 0. Clear film is unexposed film, the
//! darkest scene there is, so it maps to black, not to white: the
//! film base is the brightest thing the scan can see, but it is not
//! the white point of the positive; the positive white point is the
//! densest scene content. A dense patch, `t = [0.008, 0.005, 0.003]`:
//! densities `[2.10, 2.30, 2.52]`, `d = [2.0, 2.0, 2.0]`, scene
//! `10^(2.0 / 0.6)` in every channel, past the white scene of
//! `10^(0.6 / 0.6) = 10`, so the positive is past 1.0, unclipped.
//!
//! No `1 - x` step appears here, in the engine, or in the GPU twin
//! when it lands. The GPU twin is checked against this reference,
//! never the other way.

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;

use crate::image::WorkingImage;

/// The density a scan can hold: `-log10(transmittance)` past this
/// reads as the ceiling, not as infinity. 4.0 is 10,000 to 1 in
/// transmittance.
pub const DENSITY_CEILING: f32 = 4.0;

/// The pedestal: transmittance at or below this reads as density
/// [`DENSITY_CEILING`]. It is a constant of the pipeline, not a
/// per-frame auto value, so it cannot change the picture when the
/// frame changes.
pub const FLOOR: f32 = 0.0001;

/// A negative's gamma: the density a stop of scene light holds.
/// About 0.6 for color negative film, so a stop is about 0.18 of
/// density, not 0.3. One gamma for all three channels in phase 1;
/// stock curves, which belong in density space before this step,
/// are a later phase.
pub const GAMMA: f32 = 0.6;

/// One stop, in density: `0.3 * GAMMA`, a stop of scene light at
/// this gamma. The balance and the exposure are scaled by it.
pub const DENSITY_PER_STOP: f32 = 0.3 * GAMMA;

/// The black point's default, in density, when nothing was ever
/// set: the thinnest scene content, at the base itself.
pub const DEFAULT_BLACK: f32 = 0.0;

/// The white point's default, in density, when nothing was ever
/// set: the densest scene content a normal negative holds, relative
/// to its base.
pub const DEFAULT_WHITE: f32 = 2.0;

/// The auto black point's percentile of density over the frame:
/// the 0.1th percentile.
pub const AUTO_BLACK_PERCENTILE: f32 = 0.001;

/// The auto white point's percentile of density over the frame:
/// the 99.9th percentile.
pub const AUTO_WHITE_PERCENTILE: f32 = 0.999;

/// The density histogram's low end, for the auto points: a density
/// relative to the base cannot go below `-DENSITY_CEILING`.
const HISTOGRAM_LOW: f32 = -DENSITY_CEILING;

/// The density histogram's high end, for the auto points.
const HISTOGRAM_HIGH: f32 = DENSITY_CEILING;

/// The density histogram's bin width: 0.01 of density, 800 bins
/// over the range.
const HISTOGRAM_STEP: f32 = 0.01;

/// The density histogram's bin count.
const HISTOGRAM_BINS: usize = 800;

/// What kind of film the frame is: what the conversion does with
/// the base and the black and white points. The edit crate holds
/// the same names; this one is the core's own, since
/// `greycard-core` must never depend on the edit schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmType {
    /// C-41 or ECN-2: an orange mask, removed by the base
    /// subtraction, and per-channel black and white points.
    ColorNegative,
    /// A mono negative: no orange mask, and the three channels
    /// share one black and one white point, and one base, so the
    /// output is neutral.
    BlackWhiteNegative,
    /// A positive, E-6: the op is a no-op, and the engine does not
    /// add the stage at all.
    Slide,
}

/// The Negative stage's options, resolved from the edit before the
/// stage runs. No file reads, no random numbers, no time inside the
/// op: the same image and options give the same output, bit for bit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NegativeOptions {
    /// What kind of film the frame is.
    pub film_type: FilmType,
    /// The film base, in linear working space, per channel: the
    /// sampled base, or the fallback the edit resolves when none
    /// was sampled.
    pub base: [f32; 3],
    /// The conversion exposure, in stops.
    pub exposure: f32,
    /// Filtration, in stops per channel.
    pub balance: [f32; 3],
    /// The black point, in density, per channel: the thinnest scene
    /// content. Used only when [`Self::auto_black_white`] is off.
    pub black: [f32; 3],
    /// The white point, in density, per channel: the densest scene
    /// content. Used only when [`Self::auto_black_white`] is off.
    pub white: [f32; 3],
    /// Whether the black and white points are measured from the
    /// frame's histogram rather than the stored values above.
    pub auto_black_white: bool,
    /// Whether the three channels share one black and one white
    /// point, taken as the median of the three.
    pub black_white_linked: bool,
}

impl Default for NegativeOptions {
    fn default() -> Self {
        Self {
            film_type: FilmType::ColorNegative,
            base: [1.0; 3],
            exposure: 0.0,
            balance: [0.0; 3],
            black: [DEFAULT_BLACK; 3],
            white: [DEFAULT_WHITE; 3],
            auto_black_white: false,
            black_white_linked: true,
        }
    }
}

/// What a conversion did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NegativeStats {
    /// The base used, working-space RGB.
    pub base: [f32; 3],
    /// The black point used, in density, per channel.
    pub black: [f32; 3],
    /// The white point used, in density, per channel.
    pub white: [f32; 3],
    /// Whether the black and white points were the auto ones.
    pub auto: bool,
    /// Pixels with any channel at or below the pedestal floor: too
    /// dense for the scan to read.
    pub clipped: usize,
    /// Channel samples at or below the pedestal floor.
    pub floor_channels: usize,
}

/// The density of `transmittance` relative to `base`, in stops of
/// density: `0` at the base, positive for denser film. A channel
/// brighter than the base reads negative, which is correct.
fn relative_density(transmittance: f32, base: f32) -> f32 {
    -transmittance.max(FLOOR).log10() + base.max(FLOOR).log10()
}

/// The median of three values: the shared point when the channels
/// are linked, or for black and white film.
fn median3(v: [f32; 3]) -> f32 {
    let mut v = v;
    v.sort_by(|a, b| a.partial_cmp(b).expect("a density is finite"));
    v[1]
}

/// The frame's auto black and white points, per channel: the
/// 0.1th and 99.9th percentiles of density over the frame, after
/// the base, the balance, and the exposure: `shift` is the
/// per-channel density the balance and the exposure add, so the
/// points are measured on the density the mapping reads. Measured
/// by a histogram, not by sorting the frame: one pass and three
/// small histograms, so the cost does not grow with the frame
/// beyond the pass itself. The working picture as it stands is the
/// cropped frame, so the film border is excluded when a crop is
/// set. An empty picture takes the defaults.
pub fn auto_points(image: &WorkingImage, base: [f32; 3], shift: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let n = image.width * image.height;
    if n == 0 {
        return ([DEFAULT_BLACK; 3], [DEFAULT_WHITE; 3]);
    }
    let mut histogram = [[0u32; HISTOGRAM_BINS]; 3];
    for px in image.pixels() {
        for c in 0..3 {
            let d = relative_density(px[c], base[c]) + shift[c];
            let bin = ((d - HISTOGRAM_LOW) / HISTOGRAM_STEP) as usize;
            histogram[c][bin.min(HISTOGRAM_BINS - 1)] += 1;
        }
    }
    let at = |channel: usize, percentile: f32| -> f32 {
        let want = (percentile * n as f32).ceil().max(1.0) as u32;
        let mut seen = 0u32;
        for (bin, count) in histogram[channel].iter().enumerate() {
            seen += count;
            if seen >= want {
                return HISTOGRAM_LOW + (bin as f32 + 0.5) * HISTOGRAM_STEP;
            }
        }
        HISTOGRAM_HIGH
    };
    let black = [0, 1, 2].map(|c| at(c, AUTO_BLACK_PERCENTILE));
    let white = [0, 1, 2].map(|c| at(c, AUTO_WHITE_PERCENTILE));
    (black, white)
}

/// Convert `image` in place, from a negative to a positive, and
/// say what was used and what was clipped. Pure and deterministic:
/// the same image and options give the same output, bit for bit.
/// A Slide is a no-op, and the image is left untouched. The
/// positive is linear scene light: black maps to 0, white to 1,
/// and past white passes through above 1.0, unclipped.
pub fn negative(image: &mut WorkingImage, options: &NegativeOptions) -> NegativeStats {
    // A black and white negative is neutral by construction: one
    // base, one balance, and one pair of points for all three
    // channels, so a tinted sampled base or a per-channel balance
    // cannot put a color cast on a mono conversion.
    let base = match options.film_type {
        FilmType::BlackWhiteNegative => {
            let mean = (options.base[0] + options.base[1] + options.base[2]) / 3.0;
            [mean; 3]
        }
        _ => options.base,
    };
    let balance = match options.film_type {
        FilmType::BlackWhiteNegative => {
            let mean = (options.balance[0] + options.balance[1] + options.balance[2]) / 3.0;
            [mean; 3]
        }
        _ => options.balance,
    };
    let stats =
        |black: [f32; 3], white: [f32; 3], clipped: usize, floor_channels: usize| NegativeStats {
            base,
            black,
            white,
            auto: options.auto_black_white,
            clipped,
            floor_channels,
        };
    if options.film_type == FilmType::Slide {
        return stats(options.black, options.white, 0, 0);
    }
    let shift = [0, 1, 2].map(|c| (balance[c] + options.exposure) * DENSITY_PER_STOP);
    let (mut black, mut white) = if options.auto_black_white {
        auto_points(image, base, shift)
    } else {
        (options.black, options.white)
    };
    if options.black_white_linked || options.film_type == FilmType::BlackWhiteNegative {
        let shared_black = median3(black);
        let shared_white = median3(white);
        black = [shared_black; 3];
        white = [shared_white; 3];
    }
    let base_density = base.map(|b| -b.max(FLOOR).log10());
    let scene_black: [f32; 3] = black.map(|b| 10f32.powf(b / GAMMA));
    let scene_white: [f32; 3] = white.map(|w| 10f32.powf(w / GAMMA));
    let clipped = AtomicUsize::new(0);
    let floor_channels = AtomicUsize::new(0);
    image.data.par_chunks_mut(3).for_each(|px| {
        let mut floor_here = 0;
        for c in 0..3 {
            if px[c] <= FLOOR {
                floor_here += 1;
            }
            let d = -px[c].max(FLOOR).log10() - base_density[c] + shift[c];
            let scene = 10f32.powf(d / GAMMA);
            let range = (scene_white[c] - scene_black[c]).max(0.001);
            px[c] = ((scene - scene_black[c]) / range).max(0.0);
        }
        if floor_here > 0 {
            clipped.fetch_add(1, Ordering::Relaxed);
            floor_channels.fetch_add(floor_here, Ordering::Relaxed);
        }
    });
    stats(
        black,
        white,
        clipped.load(Ordering::Relaxed),
        floor_channels.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-row image of the pixels given.
    fn image_of(pixels: &[[f32; 3]]) -> WorkingImage {
        let data: Vec<f32> = pixels.iter().flatten().copied().collect();
        WorkingImage::from_data(pixels.len(), 1, data).expect("a row of pixels")
    }

    /// Options at a base, with manual black and white points, the
    /// channels unlinked so each channel's own points are read.
    fn manual(base: [f32; 3], black: [f32; 3], white: [f32; 3]) -> NegativeOptions {
        NegativeOptions {
            base,
            black,
            white,
            black_white_linked: false,
            ..NegativeOptions::default()
        }
    }

    /// The transmittance of a density `d` above `base`: what a patch
    /// of that density scans as, computed here, not by the op.
    fn transmittance(base: f32, d: f32) -> f32 {
        base * 10f32.powf(-d)
    }

    /// The positive of a density `d` over black and white points,
    /// by the op's formula, computed here, not by the op.
    fn positive(d: f32, black: f32, white: f32) -> f32 {
        let scene = 10f32.powf(d / GAMMA);
        let scene_black = 10f32.powf(black / GAMMA);
        let scene_white = 10f32.powf(white / GAMMA);
        ((scene - scene_black) / (scene_white - scene_black)).max(0.0)
    }

    /// Two pixels the same within f32 rounding in a log: a density
    /// through `log10` and back rarely lands on 1.0 exactly.
    fn assert_close(got: [f32; 3], want: [f32; 3]) {
        for c in 0..3 {
            assert!(
                (got[c] - want[c]).abs() < 1e-5,
                "channel {c}: {got:?} is not {want:?}"
            );
        }
    }

    #[test]
    fn the_floor_is_the_density_ceiling_and_a_stop_is_gamma_times_0_3() {
        assert!((FLOOR.log10() + DENSITY_CEILING).abs() < 1e-6);
        assert_eq!(FLOOR, 0.0001);
        assert_eq!(GAMMA, 0.6);
        assert!((DENSITY_PER_STOP - 0.18).abs() < 1e-6);
    }

    #[test]
    fn clear_film_maps_to_black_not_white() {
        let base = [0.8, 0.5, 0.3];
        let mut image = image_of(&[base]);
        let stats = negative(&mut image, &manual(base, [0.0; 3], [0.6; 3]));
        assert_eq!(image.pixel(0, 0), [0.0; 3]);
        assert_eq!(stats.clipped, 0);
        assert_eq!(stats.floor_channels, 0);
        // And a dense negative maps past white, unclipped.
        let mut dense = image_of(&[[
            transmittance(base[0], 2.3),
            transmittance(base[1], 2.3),
            transmittance(base[2], 2.3),
        ]]);
        negative(&mut dense, &manual(base, [0.0; 3], [2.0; 3]));
        assert!(dense.pixel(0, 0).iter().all(|v| *v > 1.0));
    }

    #[test]
    fn a_density_maps_to_its_scene_light() {
        let base = [0.8, 0.5, 0.3];
        let pixel = [
            transmittance(base[0], 0.3),
            transmittance(base[1], 0.3),
            transmittance(base[2], 0.3),
        ];
        let mut image = image_of(&[pixel]);
        negative(&mut image, &manual(base, [0.0; 3], [0.6; 3]));
        // d is 0.3 in every channel: scene 10^0.5 over black 1 and
        // white 10.
        let want = positive(0.3, 0.0, 0.6);
        assert_close(image.pixel(0, 0), [want; 3]);
    }

    #[test]
    fn a_density_below_base_is_not_clamped_before_the_mapping() {
        // A channel brighter than the base is a negative density,
        // and it must reach the mapping: clamping it to zero first
        // would crush the brightest highlights. Below black it
        // clamps at 0, since scene light cannot go negative.
        let base = [0.8, 0.5, 0.3];
        let pixel = [
            transmittance(base[0], -0.3),
            transmittance(base[1], -0.3),
            transmittance(base[2], -0.3),
        ];
        let mut image = image_of(&[pixel]);
        negative(&mut image, &manual(base, [-0.6; 3], [0.6; 3]));
        // d is -0.3, over black -0.6 and white 0.6.
        let want = positive(-0.3, -0.6, 0.6);
        assert!(want > 0.0, "a density above black stays above 0");
        assert_close(image.pixel(0, 0), [want; 3]);
    }

    #[test]
    fn the_black_and_white_points_map_0_half_and_1() {
        let base = [0.5; 3];
        let black = [0.0; 3];
        let white = [0.6; 3];
        // Densities 0.0, 0.3, and 0.6: scene 1, 10^0.5, and 10.
        let pixels = [
            [transmittance(0.5, 0.0); 3],
            [transmittance(0.5, 0.3); 3],
            [transmittance(0.5, 0.6); 3],
        ];
        let mut image = image_of(&pixels);
        negative(&mut image, &manual(base, black, white));
        assert_eq!(image.pixel(0, 0), [0.0; 3]);
        assert!((image.pixel(1, 0)[0] - positive(0.3, 0.0, 0.6)).abs() < 1e-5);
        assert_close(image.pixel(2, 0), [1.0; 3]);
    }

    #[test]
    fn balance_plus_one_stop_brightens_that_channel_only() {
        let base = [0.5; 3];
        let mut image = image_of(&[[0.5; 3]]);
        let mut options = manual(base, [0.0; 3], [0.6; 3]);
        options.balance = [1.0, 0.0, 0.0];
        negative(&mut image, &options);
        // Red gains 0.18 of density: scene 10^0.3 over black 1 and
        // white 10.
        let want = positive(0.18, 0.0, 0.6);
        assert!((image.pixel(0, 0)[0] - want).abs() < 1e-5);
        assert_eq!(image.pixel(0, 0)[1], 0.0);
        assert_eq!(image.pixel(0, 0)[2], 0.0);
    }

    #[test]
    fn exposure_plus_one_stop_brightens_every_channel() {
        let base = [0.5; 3];
        let mut image = image_of(&[[0.5; 3]]);
        let mut options = manual(base, [0.0; 3], [0.6; 3]);
        options.exposure = 1.0;
        negative(&mut image, &options);
        let want = positive(0.18, 0.0, 0.6);
        for c in 0..3 {
            assert!((image.pixel(0, 0)[c] - want).abs() < 1e-5, "{c}");
        }
    }

    #[test]
    fn a_step_wedge_of_known_gamma_comes_back_linear_in_scene_light() {
        // A wedge of scene light from black to white in equal scene
        // steps: each patch's density is gamma times the log of its
        // scene light, as a negative of gamma 0.6 records it. The
        // conversion must hand back the scene steps themselves,
        // linear, within f32 log round-trip tolerance.
        let base = [0.5; 3];
        let black = 0.0;
        let white = 0.6;
        let scene_black = 10f32.powf(black / GAMMA);
        let scene_white = 10f32.powf(white / GAMMA);
        let steps = 11;
        let pixels: Vec<[f32; 3]> = (0..steps)
            .map(|i| {
                let scene =
                    scene_black + (scene_white - scene_black) * i as f32 / (steps - 1) as f32;
                let d = GAMMA * scene.log10();
                [transmittance(0.5, d); 3]
            })
            .collect();
        let mut image = image_of(&pixels);
        negative(&mut image, &manual(base, [black; 3], [white; 3]));
        for (i, px) in pixels.iter().enumerate() {
            let _ = px;
            let want = i as f32 / (steps - 1) as f32;
            let got = image.pixel(i, 0)[0];
            assert!((got - want).abs() < 1e-4, "step {i}: {got} is not {want}");
        }
    }

    #[test]
    fn a_frame_whose_densest_tone_is_past_white_arrives_above_one_unclipped() {
        // The densest tone sits 0.3 of density past white: its scene
        // light is past the white scene, and the positive passes it
        // through above 1.0 instead of clipping it there.
        let base = [0.5; 3];
        let black = 0.0;
        let white = 0.6;
        let pixels = [
            [transmittance(0.5, 0.0); 3],
            [transmittance(0.5, 0.3); 3],
            [transmittance(0.5, 0.9); 3],
        ];
        let mut image = image_of(&pixels);
        negative(&mut image, &manual(base, [black; 3], [white; 3]));
        let want = positive(0.9, black, white);
        assert!(want > 1.0, "the densest tone is past white: {want}");
        assert!((image.pixel(2, 0)[0] - want).abs() < 1e-5);
        assert!(image.pixel(2, 0)[0] > 1.0, "not clipped at 1");
    }

    #[test]
    fn a_pixel_at_zero_is_the_ceiling_not_nan_and_is_counted() {
        let mut image = image_of(&[[0.0, 0.0, 0.0], [2.0, 0.5, 0.25]]);
        let stats = negative(&mut image, &manual([1.0; 3], [0.0; 3], [0.6; 3]));
        // The zero pixel is density 4.0, past white, so above 1.0,
        // and finite.
        assert!(image.pixel(0, 0).iter().all(|v| *v > 1.0));
        assert!(image.pixel(0, 0).iter().all(|v| v.is_finite()));
        // The bright pixel: densities -0.301, 0.301, 0.602, the
        // first below black, clamped at 0.
        assert!((image.pixel(1, 0)[0] - 0.0).abs() < 1e-5);
        assert!(
            (image.pixel(1, 0)[1] - positive(std::f32::consts::LOG10_2, 0.0, 0.6)).abs() < 1e-4
        );
        assert!(
            (image.pixel(1, 0)[2] - positive(2.0 * std::f32::consts::LOG10_2, 0.0, 0.6)).abs()
                < 1e-4
        );
        assert_eq!(stats.clipped, 1, "one pixel at the floor");
        assert_eq!(stats.floor_channels, 3, "its three channels");
    }

    #[test]
    fn the_mapping_is_monotone_in_density() {
        let base = [0.5; 3];
        let pixels: Vec<[f32; 3]> = (0..=30)
            .map(|i| [transmittance(0.5, i as f32 * 0.1); 3])
            .collect();
        let mut image = image_of(&pixels);
        negative(&mut image, &manual(base, [0.0; 3], [2.0; 3]));
        let mut last = -1.0f32;
        for x in 0..pixels.len() {
            let v = image.pixel(x, 0)[0];
            assert!(v >= last, "density step {x}: {v} after {last}");
            last = v;
        }
        assert_eq!(image.pixel(0, 0)[0], 0.0);
        assert!(
            (image.pixel(20, 0)[0] - 1.0).abs() < 1e-5,
            "density 2.0 is white"
        );
        assert!(
            image.pixel(30, 0)[0] > 1.0,
            "past white passes through, unclipped"
        );
    }

    #[test]
    fn density_inversion_keeps_the_highlights_room_a_plain_flip_does_not() {
        // Two dense patches, 0.3 of density apart, both bright scene.
        // Density inversion spreads each stop the same distance
        // apart in scene light, so the highlights keep their room,
        // while a plain flip crowds them.
        let base = [0.5; 3];
        let sky = [transmittance(0.5, 1.0), transmittance(0.5, 1.3)];
        let mut image = image_of(&[[sky[0]; 3], [sky[1]; 3]]);
        negative(&mut image, &manual(base, [0.0; 3], [0.6; 3]));
        let density_gap = (image.pixel(1, 0)[0] - image.pixel(0, 0)[0]).abs();
        // The gap in scene light over the white scene of 10.
        let want = positive(1.3, 0.0, 0.6) - positive(1.0, 0.0, 0.6);
        assert!((density_gap - want).abs() < 1e-5, "{density_gap}");
        // The plain flip of the same two scan values.
        let plain_gap = ((1.0 - sky[1]) - (1.0 - sky[0])).abs();
        assert!(
            density_gap > plain_gap * 2.0,
            "{density_gap} vs {plain_gap}"
        );
    }

    #[test]
    fn black_and_white_is_neutral_even_off_a_tinted_base() {
        // A neutral grey through a tinted base: the shared base and
        // the shared points leave no channel standing apart.
        let base = [0.9, 0.7, 0.5];
        let mut image = image_of(&[[0.4, 0.4, 0.4]]);
        let options = NegativeOptions {
            film_type: FilmType::BlackWhiteNegative,
            base,
            black: [0.1, 0.2, 0.3],
            white: [1.7, 1.8, 1.9],
            ..NegativeOptions::default()
        };
        let stats = negative(&mut image, &options);
        let px = image.pixel(0, 0);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
        assert_eq!(stats.black, [0.2; 3], "the median of the three");
        assert_eq!(stats.white, [1.8; 3]);
        assert_eq!(stats.base, [0.7; 3], "the mean of the base");
    }

    #[test]
    fn black_and_white_shares_the_balance_too() {
        // A per-channel balance must not tint a mono conversion:
        // [1, -1, 0] shares to a mean of zero, so the pixel lands
        // where an unfiltered one does, and [1, 1, 1] shares to
        // one stop, a uniform brightening. By hand, base mean 0.7,
        // density of 0.4 is 0.39794, base density 0.15490, so d is
        // 0.24304; over black 0.2 and white 1.8, scene is
        // 10^(0.24304 / 0.6), black scene 10^(0.2 / 0.6), white
        // scene 10^(1.8 / 0.6), and the positive is their span.
        let base = [0.9, 0.7, 0.5];
        let mut image = image_of(&[[0.4, 0.4, 0.4]]);
        let options = NegativeOptions {
            film_type: FilmType::BlackWhiteNegative,
            base,
            balance: [1.0, -1.0, 0.0],
            black: [0.1, 0.2, 0.3],
            white: [1.7, 1.8, 1.9],
            ..NegativeOptions::default()
        };
        negative(&mut image, &options);
        let px = image.pixel(0, 0);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
        assert_close(px, [positive(0.24304, 0.2, 1.8); 3]);
        let mut image = image_of(&[[0.4, 0.4, 0.4]]);
        let options = NegativeOptions {
            balance: [1.0; 3],
            ..options
        };
        negative(&mut image, &options);
        let px = image.pixel(0, 0);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
        assert_close(px, [positive(0.24304 + 0.18, 0.2, 1.8); 3]);
    }

    #[test]
    fn linked_channels_share_the_median_and_unlinked_keep_theirs() {
        let base = [0.5; 3];
        let linked = NegativeOptions {
            black_white_linked: true,
            ..manual(base, [0.1, 0.2, 0.3], [1.7, 1.8, 1.9])
        };
        let mut image = image_of(&[[0.5; 3]]);
        let stats = negative(&mut image, &linked);
        assert_eq!(stats.black, [0.2; 3]);
        assert_eq!(stats.white, [1.8; 3]);
        let unlinked = NegativeOptions {
            black_white_linked: false,
            ..linked
        };
        let mut image = image_of(&[[0.5; 3]]);
        let stats = negative(&mut image, &unlinked);
        assert_eq!(stats.black, [0.1, 0.2, 0.3]);
        assert_eq!(stats.white, [1.7, 1.8, 1.9]);
    }

    #[test]
    fn the_auto_points_measure_the_frames_histogram_after_balance_and_exposure() {
        // A thousand pixels, densities spread evenly from 0 to 2
        // relative to the base: the 0.1th percentile is near 0.002
        // and the 99.9th near 1.998.
        let base = [0.5; 3];
        let pixels: Vec<[f32; 3]> = (0..1000)
            .map(|i| [transmittance(0.5, 2.0 * i as f32 / 999.0); 3])
            .collect();
        let image = image_of(&pixels);
        let (black, white) = auto_points(&image, base, [0.0; 3]);
        assert!((black[0] - 0.002).abs() < 0.02, "{black:?}");
        assert!((white[0] - 1.998).abs() < 0.02, "{white:?}");
        // And the op with auto on maps the frame's ends to 0 and 1.
        let mut image = image_of(&pixels);
        let options = NegativeOptions {
            base,
            auto_black_white: true,
            ..NegativeOptions::default()
        };
        let stats = negative(&mut image, &options);
        assert!(stats.auto);
        assert_eq!(image.pixel(0, 0)[0], 0.0, "the thinnest pixel");
        // The densest pixel sits just past the 99.9th percentile the
        // auto white measures, so it arrives just above 1.0,
        // unclipped, not at 1.0 exactly.
        assert!(image.pixel(999, 0)[0] > 1.0, "the densest pixel");
        assert!(image.pixel(999, 0)[0] < 1.05, "just past white");
        // A stop of exposure moves the measured points by the same
        // 0.18 of density, so with auto on it moves nothing visible:
        // the frame's ends still map to 0 and 1.
        let mut image = image_of(&pixels);
        let options = NegativeOptions {
            base,
            exposure: 1.0,
            auto_black_white: true,
            ..NegativeOptions::default()
        };
        let stats = negative(&mut image, &options);
        assert!((stats.black[0] - 0.182).abs() < 0.02, "{stats:?}");
        assert!((stats.white[0] - 2.178).abs() < 0.02, "{stats:?}");
        assert_eq!(image.pixel(0, 0)[0], 0.0, "the thinnest pixel");
        assert!(image.pixel(999, 0)[0] > 1.0, "the densest pixel");
        assert!(image.pixel(999, 0)[0] < 1.05, "just past white");
    }

    #[test]
    fn slide_leaves_the_picture_alone() {
        let mut image = image_of(&[[0.1, 0.5, 0.9]]);
        let options = NegativeOptions {
            film_type: FilmType::Slide,
            ..NegativeOptions::default()
        };
        let stats = negative(&mut image, &options);
        assert_eq!(image.pixel(0, 0), [0.1, 0.5, 0.9]);
        assert_eq!(stats.clipped, 0);
        assert_eq!(stats.floor_channels, 0);
    }
}
