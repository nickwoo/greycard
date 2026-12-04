//! The edit a raw tool's result starts from (issue 208): the file a
//! raw-first tool (PureRAW, Photo AI) wrote for a raw handed to it by
//! Edit in starts from the raw's edit as it was at the hand-over, less
//! what the tool has done.
//!
//! What the file can tell: a PureRAW 6 DNG is demosaiced (LinearRaw),
//! names the tool in Software, and sets Adobe's noise reduction and
//! sharpening to 0, so Noise and Sharpen are done, and off here
//! whatever the raw had. What it cannot tell is whether the tool
//! corrected the lens: eight DNGs of one frame, made with PureRAW's
//! optical corrections on and off, differ only in their date and
//! digests. So the user says it of the app (`corrects_lens`, on by
//! default, PureRAW's own default), and it decides the rest:
//!
//! - on: the Lens section off, and the crop, the straightening, the
//!   keystone, the masks, the retouching, and the vignette, which sits
//!   on the frame as shown, left behind; a quarter turn or a mirror,
//!   which move the whole frame, still come along.
//!   The tool has moved the geometry they were placed on, by about half
//!   a percent at the corners for six PureRAW conversions measured,
//!   and a wrong guess would spoil a picture without a word; a paste
//!   brings them over by hand, where the user sees the result;
//! - off: the geometry has not moved, so the raw's Lens, crop, masks,
//!   retouching, and vignette come along.
//!
//! Either way the rest of the look comes along: white balance, light,
//! the display curve, the negative's conversion into a positive (the
//! tool demosaics but does not invert, so a negative handed to it
//! comes back a negative still to convert), color, the curves, the mixer, black and white,
//! grading, tint, the look table, the camera profile (the DNG keeps the
//! camera's model and matrices, so the raw's DCP still fits), detail,
//! grain, and output sharpening, and the exposure lift the camera's
//! setting asks for (a Fujifilm DR200 or DR400 frame).

use crate::{Edit, Section};

/// Whether a tool's result takes a section of the raw's edit.
enum Takes {
    Always,
    /// When the tool left the lens alone: what is placed on the frame's
    /// geometry.
    Uncorrected,
    /// Done by the tool, or nothing to a file that is demosaiced.
    Never,
}

/// What of the raw's edit a result takes. No wildcard: a section added is
/// decided here.
fn takes(s: Section) -> Takes {
    match s {
        Section::WhiteBalance
        | Section::Light
        | Section::DisplayCurve
        | Section::Negative
        | Section::Color
        | Section::Curves
        | Section::Mixer
        | Section::BlackWhite
        | Section::Grading
        | Section::Tint
        | Section::Look
        | Section::Camera
        | Section::Detail
        | Section::Grain
        | Section::OutputSharpen => Takes::Always,
        Section::Lens | Section::Vignette | Section::Crop | Section::Adjustments => {
            Takes::Uncorrected
        }
        Section::Noise | Section::Sharpen | Section::Demosaic => Takes::Never,
    }
}

/// The edit the file a tool wrote for a raw starts from: `start`, the
/// file's own start (`Sidecar::start_of`), with the raw's edit `sent`,
/// as it was at the hand-over, laid on it as the module says, the
/// rendering it was made under kept so the look reads as it did. Both as
/// shown under the frame's turn, which the caller gives the file too.
pub fn tool_result(sent: &Edit, start: Edit, corrects_lens: bool) -> Edit {
    let mut out = start;
    out.process = sent.process;
    // The stops the camera's exposure is lifted by, a fact of the frame
    // in no section: the tool's file holds the same samples.
    out.lift = sent.lift;
    for &s in Section::ALL {
        match takes(s) {
            Takes::Always => s.copy(sent, &mut out),
            Takes::Uncorrected if !corrects_lens => s.copy(sent, &mut out),
            Takes::Uncorrected | Takes::Never => {}
        }
    }
    if corrects_lens {
        out.lens.enabled = false;
        // A quarter turn and a mirror move the whole frame, which the
        // tool's correction does not change: they come along.
        out.geometry.turns = sent.geometry.turns;
        out.geometry.flip = sent.geometry.flip;
    } else {
        // The whole geometry, not only what a paste's Crop carries, and
        // the repairs placed on it, under the turn they were placed in.
        out.geometry = sent.geometry.clone();
        out.retouch = sent.retouch.clone();
        out.placed_under = sent.placed_under;
    }
    // Done by the tool, whatever the raw had.
    out.noise.enabled = false;
    out.noise.learned = crate::sections::Learned::Off;
    out.sharpen.enabled = false;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raw's edit with every section moved from its default.
    fn sent() -> Edit {
        let mut e = Edit {
            process: 1,
            ..Edit::default()
        };
        e.light.exposure = 0.7;
        e.negative = crate::Negative::on(crate::FilmType::ColorNegative);
        e.negative.base = [0.72, 0.41, 0.26];
        e.negative.base_source = crate::BaseSource::Sampled;
        e.color.vibrance = 12.0;
        e.detail.clarity = 20.0;
        e.grain.amount = 30.0;
        e.noise.enabled = true;
        e.noise.learned = crate::sections::Learned::Best;
        e.sharpen.enabled = true;
        e.lens.enabled = true;
        e.vignette.amount = -25.0;
        e.geometry.crop = Some(crate::geometry::Crop {
            x: 0.1,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        });
        e.geometry.angle = 2.0;
        e.geometry.turns = 1;
        e.adjustments.push(crate::Adjustment::default());
        e.placed_under = 1;
        e.lift = Some(2.0);
        e.camera.profile = crate::camera::ProfileChoice::Named("Cobalt Neutral".into());
        e
    }

    /// The tool corrected the lens (the default): the look comes along,
    /// the frame's geometry and what is placed on it do not, and Noise,
    /// Sharpen and Lens are off.
    #[test]
    fn a_corrected_result_takes_the_look_and_leaves_the_geometry() {
        let sent = sent();
        let start = Edit::default();
        let out = tool_result(&sent, start.clone(), true);
        assert_eq!(out.process, 1);
        assert_eq!(out.lift, Some(2.0));
        assert_eq!(out.light.exposure, 0.7);
        assert_eq!(out.negative, sent.negative, "the conversion comes along");
        assert_eq!(out.color.vibrance, 12.0);
        assert_eq!(out.detail.clarity, 20.0);
        assert_eq!(out.grain.amount, 30.0);
        assert_eq!(out.camera.profile, sent.camera.profile);
        assert!(!out.noise.enabled);
        assert_eq!(out.noise.learned, crate::sections::Learned::Off);
        assert!(!out.sharpen.enabled);
        assert!(!out.lens.enabled);
        assert_eq!(out.vignette, start.vignette);
        assert_eq!(out.geometry.crop, None);
        assert_eq!(out.geometry.angle, 0.0);
        assert_eq!(out.geometry.turns, 1, "a quarter turn comes along");
        assert!(out.adjustments.is_empty());
        assert_eq!(out.retouch, start.retouch);
        assert_eq!(out.placed_under, 0);
    }

    /// The tool left the lens alone: the geometry has not moved, so the
    /// raw's lens, crop, masks, vignette and retouching come along; Noise
    /// and Sharpen are off all the same.
    #[test]
    fn an_uncorrected_result_takes_the_geometry_too() {
        let sent = sent();
        let out = tool_result(&sent, Edit::default(), false);
        assert!(out.lens.enabled);
        assert_eq!(out.negative, sent.negative, "the conversion comes along");
        assert_eq!(out.vignette, sent.vignette);
        assert_eq!(out.geometry, sent.geometry);
        assert_eq!(out.adjustments.len(), 1);
        assert_eq!(out.lift, Some(2.0));
        assert_eq!(out.placed_under, 1);
        assert!(!out.noise.enabled);
        assert!(!out.sharpen.enabled);
    }

    /// Off whatever the file's own start says: a start with the
    /// denoiser and the sharpening on still comes out with both off.
    #[test]
    fn noise_and_sharpen_are_off_whatever_the_start() {
        let mut start = Edit::default();
        start.noise.enabled = true;
        start.sharpen.enabled = true;
        let out = tool_result(&Edit::default(), start, true);
        assert!(!out.noise.enabled && !out.sharpen.enabled);
    }
}
