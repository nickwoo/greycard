//! Words for a step of the history: what one edit changed from the
//! one before it, as a row of the panel says it.

use crate::mask::{Component, Mask};
use crate::{Adjustment, Edit, Look, Snapshot};

/// What `after` changed from `before`, in a few words: the one thing
/// when one thing moved ("Exposure +0.50"), the sections' names when
/// several did, and a snapshot's name when `after` is one and more
/// than one section moved to get there.
pub fn describe(before: &Edit, after: &Edit, snapshots: &[Snapshot]) -> String {
    let changes = changes(before, after);
    match changes.as_slice() {
        [] => "No change".to_string(),
        [one] => one.clone(),
        many => match snapshots.iter().find(|s| s.edit == *after) {
            Some(s) => snapshot_label(&s.name),
            None => many.join(", "),
        },
    }
}

/// What a row of the history says for the step from `before` to
/// `after`: the words it was recorded with when it has any (see
/// [`crate::Step::label`]), and otherwise what [`describe`] makes of
/// the difference. A label that is blank reads as none.
pub fn describe_step(
    before: &Edit,
    after: &Edit,
    label: Option<&str>,
    snapshots: &[Snapshot],
) -> String {
    match label.map(str::trim) {
        Some(label) if !label.is_empty() => label.to_string(),
        _ => describe(before, after, snapshots),
    }
}

/// How many characters a row of the history panel shows at a scale
/// of one before it elides the rest (the hover's status line has it
/// whole): a line of small type in the left column, measured.
pub const ROW_CHARS: usize = 36;

// The words a named step is recorded with. Short, to fit
// [`ROW_CHARS`]: the kind of step first, in as few characters as say
// it, and the preset's, snapshot's or frame's name after, so a name of
// sixteen characters survives whole.

/// The Light section's Auto: the light sliders set from the picture.
pub const AUTO_LIGHT: &str = "Auto";

/// A preset laid over the frame on its own.
pub fn preset_label(name: &str) -> String {
    format!("Preset: {name}")
}

/// A preset laid over a selected set of `frames`, on each frame of
/// it that took it, the one on screen too: "Preset ×3: Faded film".
pub fn preset_over_set_label(frames: usize, name: &str) -> String {
    format!("Preset ×{frames}: {name}")
}

/// A sync onto a frame, from the frame named `from` (its file name).
pub fn sync_label(from: &str) -> String {
    format!("Sync from {from}")
}

/// Settings pasted onto a frame, copied from the frame named `from`
/// (its file name): a sync with the editor's clipboard between.
pub fn paste_label(from: &str) -> String {
    format!("Paste from {from}")
}

/// A People mask's person on a frame, found there as the one picked on
/// the frame named `from` (its file name): "use this person on all".
pub fn person_label(from: &str) -> String {
    format!("Person from {from}")
}

/// A profile from another editor imported as a frame's state, named
/// for the editor: "Imported from RawTherapee".
pub fn import_label(from: &str) -> String {
    format!("Imported from {from}")
}

/// A snapshot restored.
pub fn snapshot_label(name: &str) -> String {
    format!("Snapshot: {name}")
}

/// The first state of a version made as a copy of another: "From
/// Warm", or "From the original" for a copy of version 0, whose name
/// is the file's.
pub fn version_from_label(source: Option<&str>) -> String {
    match source.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => format!("From {name}"),
        None => "From the original".to_string(),
    }
}

/// The first state of a version made from the default edit rather
/// than a copy of one ("New version from the original").
pub fn version_from_defaults_label() -> String {
    "From the defaults".to_string()
}

/// A file exported from a state ([`crate::Exported`]), by its name,
/// extension and all, with the export preset's after it when the
/// sheet was one: "IMG_0001.jpg · Web". No "Exported" before it: the
/// row's own mark says it is an export, a record and not a change,
/// and the words it would cost are the preset's. When it was written
/// goes beside it, and the hover says the rest.
pub fn export_label(file: &str, preset: Option<&str>) -> String {
    match preset.map(str::trim).filter(|p| !p.is_empty()) {
        Some(preset) => format!("{file} · {preset}"),
        None => file.to_string(),
    }
}

/// How many characters an export's row shows at a scale of one before
/// it elides the rest: [`ROW_CHARS`] less the export's mark before the
/// words and the time after them, measured on the panel.
pub const EXPORT_ROW_CHARS: usize = 22;

/// One entry per section that differs, in the panel's order, each
/// as specific as a single moved control allows.
fn changes(b: &Edit, a: &Edit) -> Vec<String> {
    let mut out = Vec::new();
    if b.white_balance != a.white_balance {
        out.push(white_balance(b, a));
    }
    out.extend(look(&b.look(), &a.look(), ""));
    if b.display_curve != a.display_curve {
        out.push(format!("Display curve: {}", a.display_curve.name()));
    }
    if b.bw != a.bw {
        out.push(black_and_white(b, a));
    }
    if b.negative != a.negative {
        let mut rest = b.negative.clone();
        rest.enabled = a.negative.enabled;
        out.push(if rest == a.negative {
            switched("Negative", a.negative.enabled)
        } else {
            "Negative".to_string()
        });
    }
    if b.noise != a.noise {
        out.push(noise(b, a));
    }
    if b.lens != a.lens {
        out.push("Lens".to_string());
    }
    if b.detail != a.detail {
        out.push(detail(&b.detail, &a.detail));
    }
    if b.sharpen != a.sharpen {
        out.push(match (b.sharpen.enabled, a.sharpen.enabled) {
            (x, y) if x != y => switched("Sharpen", y),
            _ => "Sharpen".to_string(),
        });
    }
    if b.output_sharpen != a.output_sharpen {
        let (x, y) = (&b.output_sharpen, &a.output_sharpen);
        let rest_same = x.radius == y.radius && x.threshold == y.threshold;
        out.push(
            if x.enabled != y.enabled && x.amount == y.amount && rest_same {
                switched("Output sharpen", y.enabled)
            } else if x.amount != y.amount && x.enabled == y.enabled && rest_same {
                format!("Output sharpen {:.0}%", y.amount * 100.0)
            } else {
                "Output sharpen".to_string()
            },
        );
    }
    if b.geometry != a.geometry {
        out.push(geometry(b, a));
    }
    if b.vignette != a.vignette {
        let (x, y) = (&b.vignette, &a.vignette);
        let shape_same = x.midpoint == y.midpoint
            && x.feather == y.feather
            && x.roundness == y.roundness
            && x.place == y.place;
        out.push(
            if x.enabled != y.enabled && x.amount == y.amount && shape_same {
                switched("Vignette", y.enabled)
            } else if x.amount != y.amount && x.enabled == y.enabled && shape_same {
                format!("Vignette {:+.2}", y.amount)
            } else {
                "Vignette".to_string()
            },
        );
    }
    if b.grain != a.grain {
        out.push(if b.grain.enabled != a.grain.enabled {
            switched("Grain", a.grain.enabled)
        } else {
            "Grain".to_string()
        });
    }
    if b.demosaic != a.demosaic {
        out.push("Demosaic".to_string());
    }
    if b.highlight_fill.is_some() != a.highlight_fill.is_some() {
        out.push(switched("Highlight fill", a.highlight_fill.is_some()));
    } else if b.highlight_fill != a.highlight_fill {
        out.push("Highlight fill".to_string());
    }
    if b.camera.profile == a.camera.profile && b.camera.tone_curve != a.camera.tone_curve {
        out.push(switched("Profile tone curve", a.camera.tone_curve));
    } else if b.camera != a.camera {
        out.push(match &a.camera.profile {
            crate::camera::ProfileChoice::Embedded => "Camera profile embedded".to_string(),
            crate::camera::ProfileChoice::Named(name) => format!("Camera profile {name}"),
        });
    }
    if b.look_lut != a.look_lut {
        // The table when it changed, otherwise the strength, which is
        // the only other thing in the section.
        out.push(if b.look_lut.lut == a.look_lut.lut {
            format!("Look strength {:.0}%", a.look_lut.strength * 100.0)
        } else {
            match &a.look_lut.lut {
                crate::look::LutChoice::None => "Look none".to_string(),
                crate::look::LutChoice::Named(name) => format!("Look {name}"),
            }
        });
    }
    out.extend(adjustments(b, a));
    if b.retouch != a.retouch {
        out.push(retouch(b, a));
    }
    out
}

fn switched(name: &str, on: bool) -> String {
    format!("{name} {}", if on { "on" } else { "off" })
}

fn white_balance(b: &Edit, a: &Edit) -> String {
    use crate::WhiteBalance::{AsShot, Custom, Offset};
    match (&b.white_balance, &a.white_balance) {
        (_, AsShot) => "White balance as shot".to_string(),
        // A picture's offset, in the words of a mask's.
        (
            Offset {
                mired: m0,
                tint: d0,
            },
            Offset {
                mired: m1,
                tint: d1,
            },
        ) if m0 == m1 && d0 != d1 => format!("Tint {:+.3}", unsigned_zero(*d1, 1e3)),
        // A tint alone, the first move from As shot: the tint's row.
        (_, Offset { mired, tint }) if *mired == 0.0 => {
            format!("Tint {:+.3}", unsigned_zero(*tint, 1e3))
        }
        (_, Offset { mired, .. }) => {
            format!("White balance {:+.0} mired", unsigned_zero(*mired, 1.0))
        }
        (
            Custom {
                temperature: t0,
                tint: d0,
            },
            Custom {
                temperature: t1,
                tint: d1,
            },
        ) if t0 == t1 && d0 != d1 => {
            format!("Tint {:+.3}", d1)
        }
        (_, Custom { temperature, .. }) => format!("White balance {temperature:.0} K"),
    }
}

fn noise(b: &Edit, a: &Edit) -> String {
    let (x, y) = (&b.noise, &a.noise);
    let rest_same = |skip: &str| {
        (skip == "enabled" || x.enabled == y.enabled)
            && (skip == "profiled" || x.profiled == y.profiled)
            && (skip == "strength" || x.strength == y.strength)
            && (skip == "learned" || x.learned == y.learned)
            && (skip == "learned_strength" || x.learned_strength == y.learned_strength)
            && (skip == "learned_chroma_strength"
                || x.learned_chroma_strength == y.learned_chroma_strength)
    };
    // The panel's mode row moves both denoisers in one step: from the
    // profiled to a learned tier, or back.
    let mode_moved = x.profiled != y.profiled
        && x.learned != y.learned
        && x.enabled == y.enabled
        && x.strength == y.strength
        && x.learned_strength == y.learned_strength
        && x.learned_chroma_strength == y.learned_chroma_strength;
    if x.enabled != y.enabled && rest_same("enabled") {
        switched("Noise", y.enabled)
    } else if mode_moved && y.learned.tier().is_some() {
        format!("Learned denoise {}", y.learned.name())
    } else if x.profiled != y.profiled && (mode_moved || rest_same("profiled")) {
        switched("Denoise", y.profiled)
    } else if x.strength != y.strength && rest_same("strength") {
        format!("Denoise {:.1}", y.strength)
    } else if x.learned != y.learned && rest_same("learned") {
        format!("Learned denoise {}", y.learned.name())
    } else if x.learned_strength != y.learned_strength && rest_same("learned_strength") {
        format!("Learned denoise {:.0}%", y.learned_strength * 100.0)
    } else if x.learned_chroma_strength != y.learned_chroma_strength
        && rest_same("learned_chroma_strength")
    {
        format!(
            "Learned denoise {} {:.0}%",
            crate::LEARNED_CHROMA.to_lowercase(),
            y.learned_chroma_strength * 100.0
        )
    } else {
        "Noise".to_string()
    }
}

/// The Detail control that moved, the global's or a mask's.
fn detail(x: &crate::Detail, y: &crate::Detail) -> String {
    let moved = [
        x.enabled != y.enabled,
        x.texture != y.texture,
        x.clarity != y.clarity,
        x.dehaze != y.dehaze,
        x.structure != y.structure,
        x.sharpen != y.sharpen,
        x.output_sharpen != y.output_sharpen
            || x.output_sharpen_radius != y.output_sharpen_radius
            || x.output_sharpen_threshold != y.output_sharpen_threshold,
    ];
    if moved.iter().filter(|&&m| m).count() != 1 {
        return "Detail".to_string();
    }
    if moved[0] {
        switched("Detail", y.enabled)
    } else if moved[1] {
        format!("Texture {:+.0}", y.texture * 100.0)
    } else if moved[2] {
        format!("Clarity {:+.0}", y.clarity * 100.0)
    } else if moved[4] {
        format!("{} {:+.0}", crate::STRUCTURE, y.structure * 100.0)
    } else if moved[5] {
        format!("Sharpen {:+.0}", y.sharpen * 100.0)
    } else if moved[6] && x.output_sharpen != y.output_sharpen {
        format!("Output sharpen {:+.0}", y.output_sharpen * 100.0)
    } else if moved[6] {
        // Its Radius or Threshold, as the picture's own row says them.
        "Output sharpen".to_string()
    } else {
        format!("Dehaze {:+.0}", y.dehaze * 100.0)
    }
}

fn geometry(b: &Edit, a: &Edit) -> String {
    let (x, y) = (&b.geometry, &a.geometry);
    let mut moved = Vec::new();
    if x.turns != y.turns {
        moved.push("Rotate".to_string());
    }
    if x.flip != y.flip {
        moved.push("Flip".to_string());
    }
    if x.angle != y.angle {
        moved.push(format!("Straighten {:+.1}°", y.angle));
    }
    if x.vertical != y.vertical
        || x.horizontal != y.horizontal
        || x.stretch != y.stretch
        || x.shear != y.shear
    {
        moved.push("Perspective".to_string());
    }
    // A turn, a straighten or a perspective refits the crop, so a
    // crop that moved with one of those is that one's doing.
    if moved.is_empty()
        && (x.crop != y.crop
            || x.aspect != y.aspect
            || x.portrait != y.portrait
            || x.past_edge != y.past_edge)
    {
        moved.push("Crop".to_string());
    }
    match moved.as_slice() {
        [one] => one.clone(),
        _ => "Geometry".to_string(),
    }
}

/// The look's sections that differ, each named with `prefix` before
/// it (an adjustment's name and a colon, or nothing for the global).
fn look(b: &Look, a: &Look, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    if b.light != a.light {
        out.push(format!("{prefix}{}", light(b, a)));
    }
    if b.curves != a.curves {
        out.push(format!("{prefix}{}", curves(b, a)));
    }
    if b.mixer != a.mixer {
        out.push(format!(
            "{prefix}{}",
            if b.mixer.enabled != a.mixer.enabled {
                switched("Color mixer", a.mixer.enabled)
            } else {
                "Color mixer".to_string()
            }
        ));
    }
    if b.color != a.color {
        out.push(format!("{prefix}{}", color(b, a)));
    }
    if b.grading != a.grading {
        out.push(format!("{prefix}{}", grading(&b.grading, &a.grading)));
    }
    if b.tint != a.tint {
        out.push(format!("{prefix}{}", tint(&b.tint, &a.tint)));
    }
    if b.white_balance != a.white_balance {
        out.push(format!(
            "{prefix}{}",
            local_white(&b.white_balance, &a.white_balance)
        ));
    }
    if b.detail != a.detail {
        out.push(format!("{prefix}{}", detail(&b.detail, &a.detail)));
    }
    if b.grain != a.grain {
        out.push(format!(
            "{prefix}{}",
            if b.grain.enabled != a.grain.enabled {
                switched("Grain", a.grain.enabled)
            } else {
                format!("Grain {:+.0}", a.grain.amount * 100.0)
            }
        ));
    }
    out
}

/// `v`, or zero where it rounds to zero at `scale` places, so a small
/// negative offset reads +0 and not -0.
fn unsigned_zero(v: f64, scale: f64) -> f64 {
    if (v * scale).round() == 0.0 { 0.0 } else { v }
}

/// A mask's white balance that moved, in the global's words.
fn local_white(b: &crate::LocalWhite, a: &crate::LocalWhite) -> String {
    use crate::LocalWhite::{Absolute, Kept, KeptRelative, Off, Relative};
    let on = |w: &crate::LocalWhite| matches!(w, Absolute { .. } | Relative { .. });
    match (b, a) {
        // The light forgotten: the mask follows the global again.
        (_, Off) => "White balance reset".to_string(),
        // Follow global, the switch beside the sliders, by its label.
        _ if *b != Off && on(b) == on(a) && b.is_relative() != a.is_relative() => {
            switched("Follow global", a.is_relative())
        }
        (_, Kept { .. } | KeptRelative { .. }) => "White balance off".to_string(),
        (Off | Kept { .. } | KeptRelative { .. }, _) => "White balance on".to_string(),
        (
            Relative {
                mired: m0,
                tint: d0,
            },
            Relative {
                mired: m1,
                tint: d1,
            },
        ) if m0 == m1 && d0 != d1 => format!("Tint {:+.3}", unsigned_zero(*d1, 1e3)),
        (_, Relative { mired, tint }) if *mired == 0.0 && *tint != 0.0 => {
            format!("Tint {:+.3}", unsigned_zero(*tint, 1e3))
        }
        (_, Relative { mired, .. }) => {
            format!("White balance {:+.0} mired", unsigned_zero(*mired, 1.0))
        }
        (
            Absolute {
                temperature: t0,
                tint: d0,
            },
            Absolute {
                temperature: t1,
                tint: d1,
            },
        ) if t0 == t1 && d0 != d1 => format!("Tint {d1:+.3}"),
        (_, Absolute { temperature, .. }) => format!("White balance {temperature:.0} K"),
    }
}

/// Color grading: its switch, the balance, or the one wheel that
/// moved, by name, with its hue or its strength when only that did.
fn grading(b: &crate::Grading, a: &crate::Grading) -> String {
    use crate::grading::Range;
    if b.enabled != a.enabled {
        return switched("Color grading", a.enabled);
    }
    let moved: Vec<Range> = Range::ALL
        .into_iter()
        .filter(|&r| b.wheel(r) != a.wheel(r))
        .collect();
    match (moved.as_slice(), b.balance != a.balance) {
        ([], true) => format!("Color grading balance {:+.0}", a.balance * 100.0),
        ([r], false) => {
            let (x, y) = (b.wheel(*r), a.wheel(*r));
            let name = r.name().to_lowercase();
            if x.saturation == y.saturation {
                format!("Color grading {name} {:.0}°", y.hue)
            } else if x.hue == y.hue {
                format!("Color grading {name} {:.0}%", y.saturation * 100.0)
            } else {
                format!("Color grading {name}")
            }
        }
        _ => "Color grading".to_string(),
    }
}

/// The tint that moved. "Color tint", not "Tint": the white
/// balance's Duv already answers to that name.
fn tint(b: &crate::Tint, a: &crate::Tint) -> String {
    // The switch, as every section's reads. Then Reset, which puts the
    // hue and the amount back to nothing: only when there was a tint,
    // since picking a hue with the amount still at nothing is the
    // ordinary way round and resets nothing.
    if b.enabled != a.enabled {
        switched("Color tint", a.enabled)
    } else if a.amount <= 0.0 && a.hue == 0.0 && b.amount > 0.0 {
        "Color tint reset".to_string()
    } else if b.hue != a.hue && b.amount == a.amount {
        format!("Color tint {:.0}°", a.hue)
    } else if b.amount != a.amount && b.hue == a.hue {
        format!("Color tint {:.0}%", a.amount * 100.0)
    } else {
        "Color tint".to_string()
    }
}

fn light(b: &Look, a: &Look) -> String {
    let (x, y) = (&b.light, &a.light);
    let (tx, ty) = (&x.tone, &y.tone);
    let mut moved: Vec<String> = Vec::new();
    if x.enabled != y.enabled {
        moved.push(switched("Light", y.enabled));
    }
    if x.exposure != y.exposure {
        moved.push(format!("Exposure {:+.2}", y.exposure));
    }
    for (name, was, is) in [
        ("Contrast", tx.contrast, ty.contrast),
        ("Highlights", tx.highlights, ty.highlights),
        ("Midtones", tx.midtones, ty.midtones),
        ("Shadows", tx.shadows, ty.shadows),
        ("Whites", tx.whites, ty.whites),
        ("Blacks", tx.blacks, ty.blacks),
    ] {
        if was != is {
            moved.push(if name == "Contrast" {
                format!("{name} {is:.2}")
            } else {
                format!("{name} {is:+.2}")
            });
        }
    }
    match moved.as_slice() {
        [one] => one.clone(),
        _ => "Light".to_string(),
    }
}

/// The curve control that moved: the switch, one of the parametric
/// curve's amounts (shown as the panel shows them, ±100) or splits,
/// or, for the point curves, the section.
fn curves(b: &Look, a: &Look) -> String {
    let (x, y) = (&b.curves, &a.curves);
    let (px, py) = (&x.parametric, &y.parametric);
    let mut moved: Vec<String> = Vec::new();
    if x.enabled != y.enabled {
        moved.push(switched("Curves", y.enabled));
    }
    for (name, was, is) in [
        ("Curve highlights", px.highlights, py.highlights),
        ("Curve lights", px.lights, py.lights),
        ("Curve darks", px.darks, py.darks),
        ("Curve shadows", px.shadows, py.shadows),
    ] {
        if was != is {
            moved.push(format!("{name} {:+.0}", is * 100.0));
        }
    }
    for (name, was, is) in [
        ("Shadow split", px.splits[0], py.splits[0]),
        ("Midtone split", px.splits[1], py.splits[1]),
        ("Highlight split", px.splits[2], py.splits[2]),
    ] {
        if was != is {
            moved.push(format!("{name} {:.0}%", is * 100.0));
        }
    }
    let points = |c: &crate::Curves| {
        (
            c.rgb.clone(),
            c.red.clone(),
            c.green.clone(),
            c.blue.clone(),
            c.red_green.clone(),
            c.blue_yellow.clone(),
        )
    };
    if points(x) != points(y) {
        moved.push("Curves".to_string());
    }
    match moved.as_slice() {
        [one] => one.clone(),
        _ => "Curves".to_string(),
    }
}

fn color(b: &Look, a: &Look) -> String {
    let (x, y) = (&b.color, &a.color);
    let mut moved: Vec<String> = Vec::new();
    if x.enabled != y.enabled {
        moved.push(switched("Color", y.enabled));
    }
    for (name, was, is) in [
        ("Vibrance", x.vibrance, y.vibrance),
        ("Saturation", x.saturation, y.saturation),
    ] {
        if was != is {
            moved.push(format!("{name} {is:+.2}"));
        }
    }
    match moved.as_slice() {
        [one] => one.clone(),
        _ => "Color".to_string(),
    }
}

/// Black and white: its switch, the filter its weights are, the
/// strength, or a band's weight when one moved.
fn black_and_white(b: &Edit, a: &Edit) -> String {
    let (x, y) = (&b.bw, &a.bw);
    if x.enabled != y.enabled && x.weights == y.weights && x.strength == y.strength {
        return switched("Black and white", y.enabled);
    }
    if x.strength != y.strength && x.weights == y.weights && x.enabled == y.enabled {
        return format!("Black and white strength {:.2}x", y.strength);
    }
    let moved: Vec<usize> = (0..crate::mixer::BANDS)
        .filter(|&i| x.weights[i] != y.weights[i])
        .collect();
    match (y.filter(), moved.as_slice()) {
        (Some(f), _) if f != crate::bw::Filter::None => format!("{} filter", f.name()),
        (_, [i]) if x.enabled == y.enabled => format!(
            "Black and white {} {:+.2}",
            crate::mixer::Band::ALL[*i].name().to_lowercase(),
            y.weights[*i]
        ),
        _ => "Black and white".to_string(),
    }
}

fn adjustments(b: &Edit, a: &Edit) -> Vec<String> {
    if b.adjustments == a.adjustments {
        return Vec::new();
    }
    let find = |edit: &Edit, id: u64| edit.adjustments.iter().find(|x| x.id == id).cloned();
    let added: Vec<_> = a
        .adjustments
        .iter()
        .filter(|x| find(b, x.id).is_none())
        .collect();
    let removed: Vec<_> = b
        .adjustments
        .iter()
        .filter(|x| find(a, x.id).is_none())
        .collect();
    let changed: Vec<_> = a
        .adjustments
        .iter()
        .filter_map(|y| find(b, y.id).filter(|x| x != y).map(|x| (x, y)))
        .collect();
    match (added.as_slice(), removed.as_slice(), changed.as_slice()) {
        ([one], [], []) => vec![format!("{} added", one.name)],
        ([], [one], []) => vec![format!("{} removed", one.name)],
        ([], [], [(x, y)]) => {
            if x.opacity != y.opacity
                && **y
                    == (Adjustment {
                        opacity: y.opacity,
                        ..x.clone()
                    })
            {
                vec![format!("{}: Opacity", y.name)]
            } else if x.enabled != y.enabled
                && x.mask == y.mask
                && x.look == y.look
                && x.name == y.name
                && x.opacity == y.opacity
            {
                vec![switched(&y.name, y.enabled)]
            } else if x.name != y.name
                && x.mask == y.mask
                && x.look == y.look
                && x.opacity == y.opacity
            {
                vec![format!("{} renamed {}", x.name, y.name)]
            } else if x.mask != y.mask && x.look == y.look && x.opacity == y.opacity {
                vec![mask(&y.name, &x.mask, &y.mask)]
            } else if x.look != y.look && x.mask == y.mask && x.opacity == y.opacity {
                let parts = look(&x.look, &y.look, &format!("{}: ", y.name));
                if parts.len() == 1 {
                    parts
                } else {
                    vec![format!("{}: Light", y.name)]
                }
            } else {
                vec![y.name.clone()]
            }
        }
        _ => vec!["Masks".to_string()],
    }
}

fn mask(name: &str, x: &Mask, y: &Mask) -> String {
    // One shape switched, the rest of the mask as it was: name the
    // shape and which way the switch went.
    let switched_shape = || {
        let mut it = x
            .components
            .iter()
            .zip(&y.components)
            .filter(|(a, b)| a != b);
        let (a, b) = it.next()?;
        if it.next().is_some() || a.enabled == b.enabled {
            return None;
        }
        (Component {
            enabled: b.enabled,
            ..a.clone()
        } == *b)
            .then(|| switched(b.shape.name(), b.enabled))
    };
    if x.refine != y.refine && x.invert == y.invert && x.components == y.components {
        format!("{name}: Refine edge")
    } else if x.invert != y.invert && x.components == y.components {
        format!("{name} mask inverted")
    } else if x.components.len() == y.components.len()
        && x.invert == y.invert
        && let Some(s) = switched_shape()
    {
        format!("{name} {s}")
    } else if y.components.len() > x.components.len() {
        format!(
            "{name} {} added",
            y.components
                .last()
                .map(|c| c.shape.name())
                .unwrap_or("shape")
        )
    } else if y.components.len() < x.components.len() {
        format!("{name} shape removed")
    } else {
        format!("{name} mask")
    }
}

fn retouch(b: &Edit, a: &Edit) -> String {
    let (x, y) = (&b.retouch, &a.retouch);
    if x.enabled != y.enabled && x.patches == y.patches {
        return switched("Retouch", y.enabled);
    }
    let has = |patches: &[crate::retouch::Patch], id: u64| patches.iter().any(|p| p.id == id);
    let added: Vec<_> = y
        .patches
        .iter()
        .filter(|p| !has(&x.patches, p.id))
        .collect();
    let removed: Vec<_> = x
        .patches
        .iter()
        .filter(|p| !has(&y.patches, p.id))
        .collect();
    // A repair that was there and changed in the same step: one added
    // beside it is not the whole of the step, so the step is not named
    // by it alone.
    let changed = y
        .patches
        .iter()
        .any(|p| x.patches.iter().any(|q| q.id == p.id && q != p));
    match (added.as_slice(), removed.as_slice()) {
        ([one], []) if !changed => one.name(),
        ([], [one]) => format!("{} removed", one.name()),
        ([], []) => {
            let moved: Vec<_> = y
                .patches
                .iter()
                .filter_map(|p| Some((x.patches.iter().find(|q| q.id == p.id && *q != p)?, p)))
                .collect();
            match moved.as_slice() {
                // A seed moved on and nothing else: another variation.
                [(was, one)]
                    if **was
                        == crate::retouch::Patch {
                            seed: was.seed,
                            ..(*one).clone()
                        } =>
                {
                    format!("{} varied", one.name())
                }
                // What makes a Fill changed and nothing else.
                [(was, one)]
                    if **was
                        == crate::retouch::Patch {
                            remove: was.remove,
                            fast: was.fast,
                            ..(*one).clone()
                        } =>
                {
                    format!(
                        "{} {} to {}",
                        one.method.name(),
                        one.id,
                        one.fill_choice().name()
                    )
                }
                [(_, one)] => format!("{} moved", one.name()),
                _ => "Retouch".to_string(),
            }
        }
        _ => "Retouch".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WhiteBalance;
    use crate::mask::Shape;
    use crate::retouch::{Method, Patch};

    fn snap(name: &str, edit: &Edit) -> Snapshot {
        Snapshot::new(name, 0, edit.clone())
    }

    /// The tone curve's switch is named on its own when the profile
    /// stays; a profile chosen is named by the profile, the switch with
    /// it or not.
    #[test]
    fn the_profiles_tone_curve_switch_is_named() {
        use crate::camera::ProfileChoice;
        let mut base = Edit::default();
        base.camera.choose(ProfileChoice::Named("Natural".into()));
        let mut on = base.clone();
        on.camera.tone_curve = true;
        assert_eq!(describe(&base, &on, &[]), "Profile tone curve on");
        assert_eq!(describe(&on, &base, &[]), "Profile tone curve off");
        let mut other = on.clone();
        other.camera.choose(ProfileChoice::Named("Vivid".into()));
        assert_eq!(describe(&on, &other, &[]), "Camera profile Vivid");
    }

    #[test]
    fn one_moved_control_is_named_with_its_value() {
        let base = Edit::default();
        let mut e = base.clone();
        e.light.exposure = 0.5;
        assert_eq!(describe(&base, &e, &[]), "Exposure +0.50");
        let mut e = base.clone();
        e.light.tone.blacks = -0.1;
        assert_eq!(describe(&base, &e, &[]), "Blacks -0.10");
        let mut e = base.clone();
        e.light.tone.contrast = 1.2;
        assert_eq!(describe(&base, &e, &[]), "Contrast 1.20");
        let mut e = base.clone();
        e.white_balance = WhiteBalance::Custom {
            temperature: 3200.0,
            tint: 0.0,
        };
        assert_eq!(describe(&base, &e, &[]), "White balance 3200 K");
        let mut f = e.clone();
        f.white_balance = WhiteBalance::Custom {
            temperature: 3200.0,
            tint: 0.004,
        };
        assert_eq!(describe(&e, &f, &[]), "Tint +0.004");
        assert_eq!(describe(&f, &base, &[]), "White balance as shot");
        // A picture's offset: in mired, and a tint alone as the tint.
        let mut warm = base.clone();
        warm.white_balance = WhiteBalance::Offset {
            mired: 25.0,
            tint: 0.0,
        };
        assert_eq!(describe(&base, &warm, &[]), "White balance +25 mired");
        let mut green = base.clone();
        green.white_balance = WhiteBalance::Offset {
            mired: 0.0,
            tint: 0.004,
        };
        assert_eq!(describe(&base, &green, &[]), "Tint +0.004");
        let mut e = base.clone();
        e.noise.strength = 2.5;
        assert_eq!(describe(&base, &e, &[]), "Denoise 2.5");
        let mut e = base.clone();
        e.noise.learned_chroma_strength = 0.4;
        assert_eq!(describe(&base, &e, &[]), "Learned denoise chroma 40%");
        assert_eq!(describe(&e, &base, &[]), "Learned denoise chroma 100%");
        // The mode row: profiled to a learned tier and back, one step.
        let mut profiled = base.clone();
        profiled.noise.profiled = true;
        let mut learned = base.clone();
        learned.noise.learned = crate::Learned::Balanced;
        assert_eq!(
            describe(&profiled, &learned, &[]),
            "Learned denoise balanced"
        );
        assert_eq!(
            describe(&learned, &profiled, &[]),
            describe(&base, &profiled, &[])
        );
        let mut e = base.clone();
        e.detail.texture = 0.5;
        assert_eq!(describe(&base, &e, &[]), "Texture +50");
        let mut f = e.clone();
        f.detail.clarity = -0.25;
        assert_eq!(describe(&e, &f, &[]), "Clarity -25");
        let mut g = f.clone();
        g.detail.structure = 0.4;
        assert_eq!(describe(&f, &g, &[]), "Structure +40");
        f.detail.enabled = false;
        assert_eq!(describe(&e, &f, &[]), "Detail");
        assert_eq!(describe(&f, &e, &[]), "Detail");
        let mut g = f.clone();
        g.detail.enabled = true;
        assert_eq!(describe(&f, &g, &[]), "Detail on");
        let mut h = g.clone();
        h.detail.dehaze = 0.5;
        assert_eq!(describe(&g, &h, &[]), "Dehaze +50");
        h.detail.texture = 0.0;
        assert_eq!(describe(&g, &h, &[]), "Detail");
        let mut e = base.clone();
        e.sharpen.enabled = false;
        assert_eq!(describe(&base, &e, &[]), "Sharpen off");
        let mut e = base.clone();
        e.sharpen.iterations = 30;
        assert_eq!(describe(&base, &e, &[]), "Sharpen");
        let mut e = base.clone();
        e.geometry.angle = 1.25;
        assert_eq!(describe(&base, &e, &[]), "Straighten +1.2°");
        let mut e = base.clone();
        e.geometry.turns = 1;
        assert_eq!(describe(&base, &e, &[]), "Rotate");
        // A straighten refits the crop; the step is the straighten.
        let mut e = base.clone();
        e.geometry.angle = -0.5;
        e.geometry.crop = Some(crate::geometry::Crop {
            x: 0.1,
            y: 0.1,
            w: 0.8,
            h: 0.8,
        });
        assert_eq!(describe(&base, &e, &[]), "Straighten -0.5°");
        let mut e = base.clone();
        e.vignette.amount = -1.0;
        assert_eq!(describe(&base, &e, &[]), "Vignette -1.00");
        // Where it acts is named as its shape is: the section's name.
        let mut e = base.clone();
        e.vignette.place = crate::vignette::Place::Display;
        assert_eq!(describe(&base, &e, &[]), "Vignette");
        let mut e = base.clone();
        e.grain.enabled = !e.grain.enabled;
        assert!(describe(&base, &e, &[]).starts_with("Grain o"));
        let mut e = base.clone();
        e.output_sharpen.amount = 0.6;
        assert_eq!(describe(&base, &e, &[]), "Output sharpen 60%");
        let mut e = base.clone();
        e.output_sharpen.enabled = false;
        assert_eq!(describe(&base, &e, &[]), "Output sharpen off");
        let mut e = base.clone();
        e.output_sharpen.radius = 2.0;
        assert_eq!(describe(&base, &e, &[]), "Output sharpen");
        let mut e = base.clone();
        e.mixer.saturation[0] = 0.3;
        assert_eq!(describe(&base, &e, &[]), "Color mixer");
        let mut e = base.clone();
        e.color.vibrance = 0.2;
        assert_eq!(describe(&base, &e, &[]), "Vibrance +0.20");
        let mut e = base.clone();
        e.color.saturation = -0.1;
        assert_eq!(describe(&base, &e, &[]), "Saturation -0.10");
        let mut e = base.clone();
        e.color.enabled = false;
        assert_eq!(describe(&base, &e, &[]), "Color off");
        let mut e = base.clone();
        e.tint.amount = 0.5;
        assert_eq!(describe(&base, &e, &[]), "Color tint 50%");
        let mut e = base.clone();
        e.tint = crate::Tint::new(210.0, 0.5);
        let mut back = e.clone();
        back.tint.hue = 40.0;
        assert_eq!(describe(&e, &back, &[]), "Color tint 40°");
        // Reset: the hue and the amount back to nothing.
        let mut reset = e.clone();
        reset.tint = crate::Tint::OFF;
        assert_eq!(describe(&e, &reset, &[]), "Color tint reset");
        // The switch, which leaves the hue and the amount where they
        // were, reads as every section's switch does.
        let mut off = e.clone();
        off.tint.enabled = false;
        assert_eq!(describe(&e, &off, &[]), "Color tint off");
        assert_eq!(describe(&off, &e, &[]), "Color tint on");
        // An amount dragged to nothing is the amount, not a reset.
        back.tint.amount = 0.0;
        assert_eq!(describe(&e, &back, &[]), "Color tint");
        let mut drained = e.clone();
        drained.tint.amount = 0.0;
        assert_eq!(describe(&e, &drained, &[]), "Color tint 0%");
        // A hue picked before the amount is moved turns nothing off:
        // the amount was at nothing already.
        let mut picked = base.clone();
        picked.tint.hue = 130.0;
        assert_eq!(describe(&base, &picked, &[]), "Color tint 130°");
        let mut undone = picked.clone();
        undone.tint.hue = 0.0;
        assert_eq!(describe(&picked, &undone, &[]), "Color tint 0°");
        // A grading wheel is named, with what moved on it.
        let mut e = base.clone();
        e.grading.midtones.saturation = 0.25;
        assert_eq!(describe(&base, &e, &[]), "Color grading midtones 25%");
        let mut turned = e.clone();
        turned.grading.midtones.hue = 40.0;
        assert_eq!(describe(&e, &turned, &[]), "Color grading midtones 40°");
        let mut both = base.clone();
        both.grading.shadows = crate::grading::Wheel {
            hue: 200.0,
            saturation: 0.3,
        };
        assert_eq!(describe(&base, &both, &[]), "Color grading shadows");
        let mut balanced = base.clone();
        balanced.grading.balance = -0.2;
        assert_eq!(describe(&base, &balanced, &[]), "Color grading balance -20");
        let mut two = both.clone();
        two.grading.highlights.saturation = 0.1;
        assert_eq!(describe(&base, &two, &[]), "Color grading");
        let mut off = base.clone();
        off.grading.enabled = false;
        assert_eq!(describe(&base, &off, &[]), "Color grading off");
        // And a mask's own tint is named after the mask.
        let mut e = base.clone();
        e.adjustments.push(Adjustment {
            id: 1,
            name: "Sky".into(),
            ..Adjustment::default()
        });
        e.adjustments[0].look.tint.hue = 210.0;
        let mut after = e.clone();
        after.adjustments[0].look.tint.amount = 0.4;
        assert_eq!(describe(&e, &after, &[]), "Sky: Color tint 40%");
        let mut switched_off = after.clone();
        switched_off.adjustments[0].look.tint.enabled = false;
        assert_eq!(describe(&after, &switched_off, &[]), "Sky: Color tint off");
        assert_eq!(describe(&switched_off, &after, &[]), "Sky: Color tint on");
        // And its white balance, in the global's words.
        let mut warm = after.clone();
        warm.adjustments[0].look.white_balance = crate::LocalWhite::Absolute {
            temperature: 5500.0,
            tint: 0.0,
        };
        assert_eq!(describe(&after, &warm, &[]), "Sky: White balance on");
        let mut warmer = warm.clone();
        warmer.adjustments[0].look.white_balance = crate::LocalWhite::Absolute {
            temperature: 3200.0,
            tint: 0.0,
        };
        assert_eq!(describe(&warm, &warmer, &[]), "Sky: White balance 3200 K");
        let mut tinted = warmer.clone();
        tinted.adjustments[0].look.white_balance = crate::LocalWhite::Absolute {
            temperature: 3200.0,
            tint: -0.002,
        };
        assert_eq!(describe(&warmer, &tinted, &[]), "Sky: Tint -0.002");
        let mut off = tinted.clone();
        off.adjustments[0].look.white_balance = crate::LocalWhite::Kept {
            temperature: 3200.0,
            tint: -0.002,
        };
        assert_eq!(describe(&tinted, &off, &[]), "Sky: White balance off");
        assert_eq!(describe(&off, &tinted, &[]), "Sky: White balance on");
        assert_eq!(describe(&tinted, &after, &[]), "Sky: White balance reset");
        assert_eq!(describe(&off, &after, &[]), "Sky: White balance reset");
        // Follow global, by its label, and an offset with its sign.
        let mut follows = tinted.clone();
        follows.adjustments[0].look.white_balance = crate::LocalWhite::Relative {
            mired: -60.0,
            tint: 0.0,
        };
        assert_eq!(describe(&tinted, &follows, &[]), "Sky: Follow global on");
        assert_eq!(describe(&follows, &tinted, &[]), "Sky: Follow global off");
        let mut more = follows.clone();
        more.adjustments[0].look.white_balance = crate::LocalWhite::Relative {
            mired: 25.0,
            tint: 0.0,
        };
        assert_eq!(
            describe(&follows, &more, &[]),
            "Sky: White balance +25 mired"
        );
        let mut nearly = more.clone();
        nearly.adjustments[0].look.white_balance = crate::LocalWhite::Relative {
            mired: -0.3,
            tint: 0.0,
        };
        assert_eq!(describe(&more, &nearly, &[]), "Sky: White balance +0 mired");
        // A tint alone, from none, is the tint's row.
        let mut green = follows.clone();
        green.adjustments[0].look.white_balance = crate::LocalWhite::Relative {
            mired: 0.0,
            tint: 0.004,
        };
        assert_eq!(describe(&follows, &green, &[]), "Sky: Tint +0.004");
        let mut kept = more.clone();
        kept.adjustments[0].look.white_balance = crate::LocalWhite::KeptRelative {
            mired: 25.0,
            tint: 0.0,
        };
        assert_eq!(describe(&more, &kept, &[]), "Sky: White balance off");
        assert_eq!(describe(&kept, &more, &[]), "Sky: White balance on");
        // And its Detail, in the global's words.
        let mut smooth = after.clone();
        smooth.adjustments[0].look.detail.texture = -0.5;
        assert_eq!(describe(&after, &smooth, &[]), "Sky: Texture -50");
        let mut clear = smooth.clone();
        clear.adjustments[0].look.detail.clarity = 0.3;
        assert_eq!(describe(&smooth, &clear, &[]), "Sky: Clarity +30");
        let mut wide = clear.clone();
        wide.adjustments[0].look.detail.structure = -0.5;
        assert_eq!(describe(&clear, &wide, &[]), "Sky: Structure -50");
        let mut soft = wide.clone();
        soft.adjustments[0].look.detail.sharpen = -1.0;
        assert_eq!(describe(&wide, &soft, &[]), "Sky: Sharpen -100");
        let mut crisp = soft.clone();
        crisp.adjustments[0].look.detail.output_sharpen = 0.4;
        assert_eq!(describe(&soft, &crisp, &[]), "Sky: Output sharpen +40");
        let mut wide_radius = crisp.clone();
        wide_radius.adjustments[0].look.detail.output_sharpen_radius = Some(3.0);
        assert_eq!(describe(&crisp, &wide_radius, &[]), "Sky: Output sharpen");
        let mut kneed = wide_radius.clone();
        kneed.adjustments[0].look.detail.output_sharpen_threshold = Some(0.0);
        assert_eq!(describe(&wide_radius, &kneed, &[]), "Sky: Output sharpen");
        let mut more = kneed.clone();
        more.adjustments[0].look.detail.output_sharpen = 1.8;
        assert_eq!(describe(&kneed, &more, &[]), "Sky: Output sharpen +180");
        let mut hazed = clear.clone();
        hazed.adjustments[0].look.detail.dehaze = 0.25;
        assert_eq!(describe(&clear, &hazed, &[]), "Sky: Dehaze +25");
        let mut detail_off = hazed.clone();
        detail_off.adjustments[0].look.detail.enabled = false;
        assert_eq!(describe(&hazed, &detail_off, &[]), "Sky: Detail off");
        assert_eq!(describe(&detail_off, &hazed, &[]), "Sky: Detail on");
        // And its Grain, in the global's words with its Amount.
        let mut grained = hazed.clone();
        grained.adjustments[0].look.grain.amount = -1.0;
        assert_eq!(describe(&hazed, &grained, &[]), "Sky: Grain -100");
        let mut grain_off = grained.clone();
        grain_off.adjustments[0].look.grain.enabled = false;
        assert_eq!(describe(&grained, &grain_off, &[]), "Sky: Grain off");
        assert_eq!(describe(&grain_off, &grained, &[]), "Sky: Grain on");
        let mut e = base.clone();
        e.bw.enabled = true;
        assert_eq!(describe(&base, &e, &[]), "Black and white on");
        let mut e = base.clone();
        e.bw = crate::BlackWhite::with_filter(crate::bw::Filter::Red, true);
        assert_eq!(describe(&base, &e, &[]), "Red filter");
        let mut e = base.clone();
        e.bw.weights[4] = -0.5;
        assert_eq!(describe(&base, &e, &[]), "Black and white aqua -0.50");
        let mut e = base.clone();
        e.bw.strength = 2.0;
        assert_eq!(describe(&base, &e, &[]), "Black and white strength 2.00x");
        assert_eq!(describe(&base, &base, &[]), "No change");
    }

    /// The highlight fill's switch is named as the other switches are,
    /// on or off; a step from one version to another by its name alone.
    #[test]
    fn the_highlight_fill_is_named_as_a_switch() {
        let base = Edit::default();
        let mut on = base.clone();
        on.highlight_fill = Some("hl-1".into());
        assert_eq!(describe(&base, &on, &[]), "Highlight fill on");
        assert_eq!(describe(&on, &base, &[]), "Highlight fill off");
        let mut newer = on.clone();
        newer.highlight_fill = Some("hl-9".into());
        assert_eq!(describe(&on, &newer, &[]), "Highlight fill");
    }

    #[test]
    fn midtones_is_named_with_its_value_like_its_neighbors() {
        let base = Edit::default();
        let mut e = base.clone();
        e.light.tone.midtones = 0.5;
        assert_eq!(describe(&base, &e, &[]), "Midtones +0.50");
        let mut down = base.clone();
        down.light.tone.midtones = -1.25;
        assert_eq!(describe(&base, &down, &[]), "Midtones -1.25");
    }

    #[test]
    fn several_sections_are_listed_in_the_panels_order() {
        let base = Edit::default();
        let mut e = base.clone();
        e.grain.amount = 0.5;
        e.light.exposure = 1.0;
        e.light.tone.whites = 0.2;
        e.curves.enabled = false;
        assert_eq!(describe(&base, &e, &[]), "Light, Curves off, Grain");
        // The same step to a snapshot's state is the snapshot's.
        assert_eq!(
            describe(&base, &e, &[snap("Evening", &e)]),
            "Snapshot: Evening"
        );
        // Unless one control did it, which is more to the point.
        let mut one = base.clone();
        one.light.exposure = 1.0;
        assert_eq!(
            describe(&base, &one, &[snap("Bright", &one)]),
            "Exposure +1.00"
        );
    }

    #[test]
    fn the_parametric_curves_controls_are_named_with_their_values() {
        let base = Edit::default();
        let mut e = base.clone();
        e.curves.parametric.lights = -0.35;
        assert_eq!(describe(&base, &e, &[]), "Curve lights -35");
        let mut e = base.clone();
        e.curves.parametric.splits[2] = 0.8;
        assert_eq!(describe(&base, &e, &[]), "Highlight split 80%");
        // A point moved is the section, as are two controls at once.
        let mut e = base.clone();
        e.curves.rgb = vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]];
        assert_eq!(describe(&base, &e, &[]), "Curves");
        let mut e = base.clone();
        e.curves.parametric.shadows = 0.2;
        e.curves.parametric.darks = 0.2;
        assert_eq!(describe(&base, &e, &[]), "Curves");
        // In an adjustment, with its name.
        let mut e = base.clone();
        let mut look = Look::default();
        look.curves.parametric.highlights = 0.5;
        e.adjustments.push(Adjustment {
            id: 1,
            name: "Sky".into(),
            look,
            ..Default::default()
        });
        let mut after = e.clone();
        after.adjustments[0].look.curves.parametric.highlights = 0.6;
        assert_eq!(describe(&e, &after, &[]), "Sky: Curve highlights +60");
    }

    /// A look step says what the section became: the table when the
    /// table changed, the strength when only it moved.
    #[test]
    fn a_look_step_names_the_table_or_the_strength() {
        use crate::look::{LookLut, LutChoice};
        let base = Edit::default();
        let mut chosen = base.clone();
        chosen.look_lut = LookLut {
            lut: LutChoice::Named("Test Look".into()),
            strength: 1.0,
        };
        assert_eq!(describe(&base, &chosen, &[]), "Look Test Look");
        assert_eq!(describe(&chosen, &base, &[]), "Look none");
        let mut weaker = chosen.clone();
        weaker.look_lut.strength = 0.4;
        assert_eq!(describe(&chosen, &weaker, &[]), "Look strength 40%");
        // The table changing outranks a strength that moved with it.
        let mut other = weaker.clone();
        other.look_lut.lut = LutChoice::Named("Other".into());
        other.look_lut.strength = 0.9;
        assert_eq!(describe(&weaker, &other, &[]), "Look Other");
        // And no change is no step.
        assert_ne!(describe(&chosen, &chosen.clone(), &[]), "Look none");
    }

    #[test]
    fn adjustments_and_patches_are_named_by_what_came_or_went() {
        let base = Edit::default();
        let mut e = base.clone();
        let mut look = Look::default();
        look.light.exposure = -1.0;
        e.adjustments.push(Adjustment {
            id: 1,
            name: "Linear 1".into(),
            mask: Mask {
                components: vec![Component {
                    shape: Shape::Linear {
                        from: [0.0, 0.0],
                        to: [1.0, 1.0],
                    },
                    ..Default::default()
                }],
                invert: false,
                ..Default::default()
            },
            look,
            ..Default::default()
        });
        assert_eq!(describe(&base, &e, &[]), "Linear 1 added");
        assert_eq!(describe(&e, &base, &[]), "Linear 1 removed");
        let mut f = e.clone();
        f.adjustments[0].look.light.exposure = -0.5;
        assert_eq!(describe(&e, &f, &[]), "Linear 1: Exposure -0.50");
        let mut f = e.clone();
        f.adjustments[0].mask.invert = true;
        assert_eq!(describe(&e, &f, &[]), "Linear 1 mask inverted");
        let mut r = e.clone();
        r.adjustments[0].mask.refine = 0.4;
        assert_eq!(describe(&e, &r, &[]), "Linear 1: Refine edge");
        let mut o = e.clone();
        o.adjustments[0].opacity = 0.7;
        assert_eq!(describe(&e, &o, &[]), "Linear 1: Opacity");
        o.adjustments[0].look.light.exposure = -0.5;
        assert_eq!(describe(&e, &o, &[]), "Linear 1", "and the look with it");
        let mut o = e.clone();
        o.adjustments[0].opacity = 0.7;
        o.adjustments[0].enabled = false;
        assert_eq!(describe(&e, &o, &[]), "Linear 1", "and the switch with it");
        o.adjustments[0].enabled = true;
        o.adjustments[0].name = "Sky".into();
        assert_eq!(describe(&e, &o, &[]), "Sky", "and the name with it");
        let mut f = e.clone();
        f.adjustments[0].enabled = false;
        assert_eq!(describe(&e, &f, &[]), "Linear 1 off");
        // A shape's own switch is named for the shape, not the mask.
        let mut f = e.clone();
        f.adjustments[0].mask.components[0].enabled = false;
        assert_eq!(describe(&e, &f, &[]), "Linear 1 Linear off");
        assert_eq!(describe(&f, &e, &[]), "Linear 1 Linear on");
        // A shape switched and something else moved with it is just
        // the mask.
        let mut g = f.clone();
        g.adjustments[0].mask.components[0].invert = true;
        assert_eq!(describe(&e, &g, &[]), "Linear 1 mask");
        let mut f = e.clone();
        f.adjustments[0].name = "Sky".into();
        assert_eq!(describe(&e, &f, &[]), "Linear 1 renamed Sky");

        let mut p = base.clone();
        p.retouch.patches.push(Patch {
            id: 3,
            method: Method::Heal,
            points: vec![[0.5, 0.5]],
            radius: 0.02,
            feather: 0.5,
            opacity: 1.0,
            source: None,
            ..Default::default()
        });
        assert_eq!(describe(&base, &p, &[]), "Heal 3");
        assert_eq!(describe(&p, &base, &[]), "Heal 3 removed");
        let mut q = p.clone();
        q.retouch.patches[0].radius = 0.05;
        assert_eq!(describe(&p, &q, &[]), "Heal 3 moved");
        // A seed moved on alone is another variation.
        let mut v = p.clone();
        v.retouch.patches[0].method = Method::Fill;
        let mut w = v.clone();
        w.retouch.patches[0].seed = 1;
        assert_eq!(describe(&v, &w, &[]), "Fill 3 varied");
        w.retouch.patches[0].radius = 0.05;
        assert_eq!(describe(&v, &w, &[]), "Fill 3 moved");
        // What makes it changed alone is named.
        let mut f = v.clone();
        f.retouch.patches[0].set_fill_choice(crate::retouch::FillChoice::Fast);
        assert_eq!(describe(&v, &f, &[]), "Fill 3 to Fast");
        assert_eq!(describe(&base, &f, &[]), "Fill 3 (Fast)");
        let mut b = f.clone();
        b.retouch.patches[0].set_fill_choice(crate::retouch::FillChoice::Best);
        assert_eq!(describe(&f, &b, &[]), "Fill 3 to Best");
        // A Fill grown and another added in one step (a Generate) is
        // named as the whole retouch, not by the new one alone.
        let mut grown = v.clone();
        grown.retouch.patches[0].more.push(crate::retouch::Stroke {
            points: vec![[0.55, 0.5]],
            radius: 0.02,
        });
        assert_eq!(describe(&v, &grown, &[]), "Fill 3 moved");
        grown.retouch.patches.push(Patch {
            id: 4,
            method: Method::Fill,
            points: vec![[0.2, 0.2]],
            ..Default::default()
        });
        assert_eq!(describe(&v, &grown, &[]), "Retouch");
    }

    #[test]
    fn a_step_with_words_is_named_by_them_and_one_without_as_before() {
        let base = Edit::default();
        let mut after = base.clone();
        after.light.exposure = 0.5;
        after.color.saturation = 0.2;
        let label = preset_label("Faded film");
        assert_eq!(
            describe_step(&base, &after, Some(&label), &[]),
            "Preset: Faded film"
        );
        assert_eq!(
            describe_step(&base, &after, None, &[]),
            describe(&base, &after, &[])
        );
        // Blank words are none.
        assert_eq!(
            describe_step(&base, &after, Some("  "), &[]),
            describe(&base, &after, &[])
        );
        // A name of sixteen characters survives whole in a row, even
        // over a set in the hundreds; a camera's file name does too.
        let name = "Kodachrome 64 Su";
        assert_eq!(name.chars().count(), 16);
        for words in [
            preset_label(name),
            preset_over_set_label(250, name),
            sync_label("5M0A3021.CR3"),
            paste_label("5M0A3021.CR3"),
            snapshot_label(name),
        ] {
            assert!(words.chars().count() <= ROW_CHARS, "{words}");
        }
        assert_eq!(
            preset_over_set_label(3, "Faded film"),
            "Preset ×3: Faded film"
        );
        assert_eq!(paste_label("IMG_0001.CR3"), "Paste from IMG_0001.CR3");
    }

    fn exported(file: &str, preset: Option<&str>, at: u64) -> crate::Exported {
        crate::Exported {
            file: file.into(),
            preset: preset.map(str::to_string),
            at,
            fingerprint: None,
            bytes: None,
            hash: None,
        }
    }

    #[test]
    fn an_export_is_named_by_its_file_and_its_preset() {
        assert_eq!(export_label("IMG_0001.jpg", None), "IMG_0001.jpg");
        assert_eq!(
            export_label("IMG_0001.jpg", Some("Web")),
            "IMG_0001.jpg · Web"
        );
        // A blank preset is none.
        assert_eq!(export_label("IMG_0001.jpg", Some(" ")), "IMG_0001.jpg");
        // The row names the file, not the folder it went to.
        let e = exported("/out/web/5M0A3021.jpg", Some("Web"), 0);
        assert_eq!(e.file_name(), "5M0A3021.jpg");
        assert_eq!(e.label(), "5M0A3021.jpg · Web");
        // A camera's name, its extension and a preset of a short word
        // fit an export's row whole, the preset too, in any format.
        for file in ["5M0A3021.jpg", "DSCF1234.png", "IMG_0001.tiff"] {
            for preset in ["Web", "Print", "Client"] {
                let words = export_label(file, Some(preset));
                assert!(words.chars().count() <= EXPORT_ROW_CHARS, "{words}");
            }
        }
        const { assert!(EXPORT_ROW_CHARS < ROW_CHARS) };
    }

    /// An export rides on the state it was sent out from: a row of its
    /// own above that state's, a click on which goes to that state;
    /// no state of its own, so one undo is one change undone, and the
    /// record goes to the redo and back with its state.
    #[test]
    fn an_export_row_goes_back_to_the_state_it_was_sent_from() {
        use crate::{Row, Sidecar};
        let base = Edit::default();
        let mut sent = base.clone();
        sent.light.exposure = 0.5;
        let mut moved = sent.clone();
        moved.color.saturation = 0.3;

        let mut sidecar = Sidecar::default();
        assert!(sidecar.record(sent.clone()));
        // The panel moved on while the file was written: the record
        // lands on the state that was rendered, not the current one.
        assert!(sidecar.record(moved.clone()));
        assert!(sidecar.record_export(&sent, exported("/o/IMG_0001.jpg", Some("Web"), 10)));
        assert_eq!(sidecar.states(), 3, "no state for the export");
        assert!(sidecar.current_exports.is_empty());
        assert_eq!(sidecar.exports(1).len(), 1);
        assert_eq!(
            sidecar.rows(),
            vec![
                Row::State(2),
                Row::Exported {
                    state: 1,
                    export: 0
                },
                Row::State(1),
                Row::State(0),
            ]
        );
        assert_eq!(sidecar.row_of_state(2), Some(0));
        assert_eq!(sidecar.row_of_state(1), Some(2));
        // The export's row goes where its state's does.
        assert_eq!(sidecar.state_at_row(1), Some(1));
        assert_eq!(sidecar.state_at_row(4), None);
        assert_eq!(sidecar.state_at_row(-1), None);
        // The state rows are named as they were.
        assert_eq!(sidecar.describe(2).as_deref(), Some("Saturation +0.30"));
        assert_eq!(sidecar.describe(1).as_deref(), Some("Exposure +0.50"));

        // Clicked: the state that was sent out.
        assert!(sidecar.go_to(sidecar.state_at_row(1).unwrap()));
        assert_eq!(sidecar.current, sent);
        assert_eq!(sidecar.current_exports.len(), 1);
        assert_eq!(sidecar.redo.len(), 1);
        // Forward and back: the record stays with its state.
        assert!(sidecar.redo());
        assert_eq!(sidecar.current, moved);
        assert_eq!(sidecar.exports(1).len(), 1);
        // One undo is one change: the saturation, not the export.
        assert!(sidecar.undo());
        assert_eq!(sidecar.current, sent);
        assert!(sidecar.undo());
        assert_eq!(sidecar.current, base);
        assert_eq!(sidecar.exports(1).len(), 1, "on the redo stack");
        assert!(sidecar.redo());
        assert_eq!(sidecar.current_exports.len(), 1);

        // A second export of the same state sits above the first.
        assert!(sidecar.record_export(&sent, exported("/o/IMG_0001-1.jpg", None, 20)));
        let rows = sidecar.rows();
        assert_eq!(
            &rows[1..3],
            &[
                Row::Exported {
                    state: 1,
                    export: 1
                },
                Row::Exported {
                    state: 1,
                    export: 0
                },
            ]
        );

        // A state undone and then replaced takes its records with it,
        // and an edit that is no state here any more records nothing.
        assert!(sidecar.undo());
        let mut other = base.clone();
        other.light.exposure = -1.0;
        assert!(sidecar.record(other));
        assert!(sidecar.rows().iter().all(|r| matches!(r, Row::State(_))));
        assert!(!sidecar.record_export(&sent, exported("/o/late.jpg", None, 30)));
        assert!(sidecar.rows().iter().all(|r| matches!(r, Row::State(_))));
    }
}
