//! The census of a state's fields and variants at schema 10, and what
//! a reader fills for each field when its key is absent (§724).
//!
//! A state leaves out what is at its default, so a changed default
//! re-renders every state an earlier build wrote while its id stays,
//! and a field added later at its default changes no golden: a build
//! at 10 reads the file, ignores the key, and on a write drops the field
//! from every state it keeps. A variant added later is as bad: one read
//! through a `#[serde(other)]` catch-all at 10 is the catch-all there,
//! and is written back as it. `defaults-at-10.json` holds the defaults
//! as serde writes them, so a section left out whole at its default (an
//! output sharpen, a mask's detail and grain) and a variant's fields
//! were never in it. Here:
//!
//! - [`tree`] is a state's JSON as serde writes it, but with every field
//!   in, at its default too. Each struct, a wire a value is converted
//!   to included, is taken apart whole by [`take!`] (no `..`), each
//!   tagged enum by a `match` with no `_` arm, and each enum a state
//!   holds is named by [`variants!`], an exhaustive `match` that lists
//!   its variants: a field or a variant added does not compile until it
//!   is entered here.
//! - [`edits`] hold every field away from its default somewhere, and
//!   every list, option, and variant with fields filled, so what serde
//!   writes of them names every field of the tree (held by
//!   `the_tree_is_what_serde_writes_with_every_field_in`).
//! - For each field of each, its key is taken out of the state as
//!   written and the state read back: what the reader filled is that
//!   field's default, with every other field the read moved
//!   ([`filled_now`]). `filled-at-10.txt` holds each by path, and each
//!   enum's variants: its keys are the census at 10, complete when
//!   schema 10 was cut. A line `path ~ value` pins how a reader takes a
//!   key no build leaves out (a hand-edited file's), not a default.
//!
//! To land a field or a variant after 10, in order (each step's test
//! names the next):
//!
//! 1. Enter it where the compiler stops: the field's name in its type's
//!    `take!` list (or, in a tagged enum's variant, its binding and its
//!    entry), or the variant's arm in its `variants!`.
//! 2. Set the field away from its default in [`edits`] (for a variant
//!    with fields, hold one there), so serde writes it.
//! 3. Give it its feature level in `levels.rs`, and its line in
//!    [`LATER`]: `(path, level, default)` as the test prints them.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use super::{SHAPE, canonical, full_value};
use crate::brush::Stroke;
use crate::geometry::{Aspect, Crop};
use crate::mask::{Component, LandscapeGroup, Mask, Person, Pick, Route, Shape, Signature};
use crate::negative::{BaseSource, FilmType, Negative};
use crate::retouch::{self, Patch, Retouch};
use crate::sections::{WhiteMode, WhiteOffset, WhiteWire};
use crate::{
    Adjustment, BlackWhite, Camera, Color, Curves, Demosaic, Detail, DisplayCurve, Edit, Grading,
    Learned, Lens, LensChoice, Light, LocalGrain, LocalWhite, Look, LookLut, Mixer, Noise,
    OutputSharpen, Parametric, Sharpen, Tint, Tone, VERSION, Vignette, WhiteBalance,
    camera::ProfileChoice, grading::Wheel, grain::Grain, levels::NEGATIVE_LEVEL, look::LutChoice,
};

/// The fields and variants added since schema 10, each with the
/// feature level a state that holds it raises its file's write floor
/// to, and what a reader fills for it as [`filled_now`] prints it (a
/// variant's is `variant`). One line each; its level is the one
/// `levels.rs` hands it, never another. A section added whole takes one
/// line, and its own fields none.
pub(crate) const LATER: &[(&str, u32, &str)] = &[
    ("grain.roughness", 11, "0.5"),
    (
        "adjustments[].mask.components[].shape{depth}.far",
        12,
        "(unread)",
    ),
    (
        "adjustments[].mask.components[].shape{depth}.far_feather",
        12,
        "(unread)",
    ),
    (
        "adjustments[].mask.components[].shape{depth}.kind",
        12,
        "(unread)",
    ),
    (
        "adjustments[].mask.components[].shape{depth}.near",
        12,
        "(unread)",
    ),
    (
        "adjustments[].mask.components[].shape{depth}.near_feather",
        12,
        "(unread)",
    ),
    ("enum Shape::Depth {..}", 12, "variant"),
    ("lift", 13, "null"),
    ("geometry.stretch", 15, "0.0"),
    ("geometry.shear", 16, "0.0"),
    ("own_render", 17, "null"),
    ("geometry.past_edge", 18, "false"),
    // The Negative section, added whole: a reader fills it as the
    // section off, and its own fields take no lines. Its variants
    // take one line each, as a section's fields would.
    ("negative", NEGATIVE_LEVEL, "{}"),
    ("enum FilmType::ColorNegative", NEGATIVE_LEVEL, "variant"),
    (
        "enum FilmType::BlackWhiteNegative",
        NEGATIVE_LEVEL,
        "variant",
    ),
    ("enum FilmType::Slide", NEGATIVE_LEVEL, "variant"),
    ("enum FilmType::Unknown", NEGATIVE_LEVEL, "variant"),
    ("enum BaseSource::Sampled", NEGATIVE_LEVEL, "variant"),
    ("enum BaseSource::Manual", NEGATIVE_LEVEL, "variant"),
    ("enum BaseSource::Fallback", NEGATIVE_LEVEL, "variant"),
    ("enum BaseSource::Unknown", NEGATIVE_LEVEL, "variant"),
];

/// What a reader fills at 10, and the variants at 10: with their paths
/// the census of a state at 10.
const FILLED: &str = include_str!("../../fixtures/filled-at-10.txt");

/// The values whose keys are taken from their tag: a tagged or a
/// converted enum's object, by its path as `strip` names it, and the
/// key its variant is read by. A field of one is named under its
/// variant (`shape{radial}.feather`), since two variants may give one
/// key two defaults.
const TAGGED: [(&str, &str); 4] = [
    ("white_balance", "mode"),
    ("geometry.aspect", "kind"),
    ("adjustments[].look.white_balance", "mode"),
    (SHAPE, "kind"),
];

/// A value with no fields of its own: a number, a string, a list of
/// them. One with an object in it is a struct to take apart here.
fn leaf<T: Serialize>(t: &T) -> Value {
    let v = full_value(t);
    assert!(
        !has_object(&v),
        "{v} is taken as a leaf of a state, but it has fields: take its type apart in census.rs"
    );
    // A string is a `String`'s, or an enum's: one written as a leaf
    // would have no census of its variants.
    let ty = std::any::type_name::<T>();
    assert!(
        !has_string(&v)
            || ty == "alloc::string::String"
            || ty == "core::option::Option<alloc::string::String>",
        "{v} ({ty}) is taken as a leaf of a state, but it is written as a string and is not a \
         String: an enum's variants need their census. Name it with `variants!` and write it \
         with `en_of` in census.rs"
    );
    v
}

fn has_string(v: &Value) -> bool {
    match v {
        Value::String(_) => true,
        Value::Array(a) => a.iter().any(has_string),
        _ => false,
    }
}

fn has_object(v: &Value) -> bool {
    match v {
        Value::Object(_) => true,
        Value::Array(a) => a.iter().any(has_object),
        _ => false,
    }
}

fn obj<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn list_of<T>(f: fn(&T) -> Value) -> impl Fn(&Vec<T>) -> Value {
    move |items| Value::Array(items.iter().map(f).collect())
}

fn opt_of<T>(f: fn(&T) -> Value) -> impl Fn(&Option<T>) -> Value {
    move |o| o.as_ref().map_or(Value::Null, f)
}

/// A struct taken apart whole, with no `..`: each field by its name,
/// its key `as` another where serde renames it, and its value a leaf
/// or what the function after `=>` makes of it; the fields after
/// `never` are not written.
macro_rules! take {
    (@key $f:ident) => { stringify!($f) };
    (@key $f:ident $k:literal) => { $k };
    (@val $f:ident) => { leaf($f) };
    (@val $f:ident $h:expr) => { ($h)($f) };
    ($v:expr, $T:path { $($f:ident $(as $k:literal)? $(=> $h:expr)?),* $(,)? }
        $(never { $($n:ident),* })?) => {{
        // A field missing here does not compile, and rustc suggests a
        // `..`: never add one, it takes the take-apart away.
        let $T { $($f,)* $($($n: _,)*)? } = $v;
        obj([$((take!(@key $f $($k)?), take!(@val $f $($h)?))),*])
    }};
}

/// An enum a state holds: its name, its variants, and the variant of
/// a value.
struct Enum<T> {
    ty: &'static str,
    name: fn(&T) -> &'static str,
    all: &'static [&'static str],
}

/// An enum's variants, by an exhaustive `match` with no `_` arm: a
/// variant added does not compile until it is listed. A variant with
/// fields is named with them (`Database(..)`, `Radial {..}`), and an
/// edit must hold it.
macro_rules! variants {
    ($ty:literal, $T:ty { $($p:pat => $n:literal),+ $(,)? }) => {{
        fn name(v: &$T) -> &'static str {
            match v {
                $($p => $n),+
            }
        }
        Enum {
            ty: $ty,
            name,
            all: &[$($n),+],
        }
    }};
}

thread_local! {
    /// Each enum [`tree`] has met, with its variants.
    static ENUMS: std::cell::RefCell<BTreeMap<&'static str, &'static [&'static str]>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
    /// Each variant [`tree`] has met, as `Enum::Variant`.
    static SEEN: std::cell::RefCell<BTreeSet<String>> =
        const { std::cell::RefCell::new(BTreeSet::new()) };
}

/// `v`'s variant noted, as its enum's.
fn note<T>(e: Enum<T>, v: &T) {
    ENUMS.with(|m| m.borrow_mut().insert(e.ty, e.all));
    SEEN.with(|s| s.borrow_mut().insert(format!("{}::{}", e.ty, (e.name)(v))));
}

/// An enum written as a string or a one-key object: noted, and as
/// serde writes it.
fn en_of<T: Serialize>(e: fn() -> Enum<T>) -> impl Fn(&T) -> Value {
    move |v| {
        note(e(), v);
        full_value(v)
    }
}

fn display_curve_enum() -> Enum<DisplayCurve> {
    variants!("DisplayCurve", DisplayCurve {
        DisplayCurve::Channels => "Channels",
        DisplayCurve::Agx => "Agx",
    })
}

fn learned_enum() -> Enum<Learned> {
    variants!("Learned", Learned {
        Learned::Off => "Off",
        Learned::Fast => "Fast",
        Learned::Balanced => "Balanced",
        Learned::Best => "Best",
    })
}

fn film_type_enum() -> Enum<FilmType> {
    variants!("FilmType", FilmType {
        FilmType::ColorNegative => "ColorNegative",
        FilmType::BlackWhiteNegative => "BlackWhiteNegative",
        FilmType::Slide => "Slide",
        FilmType::Unknown => "Unknown",
    })
}

fn base_source_enum() -> Enum<BaseSource> {
    variants!("BaseSource", BaseSource {
        BaseSource::Sampled => "Sampled",
        BaseSource::Manual => "Manual",
        BaseSource::Fallback => "Fallback",
        BaseSource::Unknown => "Unknown",
    })
}

fn demosaic_enum() -> Enum<Demosaic> {
    variants!("Demosaic", Demosaic {
        Demosaic::AmazeVng4 => "AmazeVng4",
        Demosaic::RcdVng4 => "RcdVng4",
        Demosaic::Amaze => "Amaze",
        Demosaic::Rcd => "Rcd",
        Demosaic::Vng4 => "Vng4",
        Demosaic::Bilinear => "Bilinear",
        Demosaic::Markesteijn1 => "Markesteijn1",
        Demosaic::Markesteijn3 => "Markesteijn3",
    })
}

fn grain_kind_enum() -> Enum<crate::grain::Kind> {
    use crate::grain::Kind;
    variants!("grain::Kind", Kind {
        Kind::Cubic => "Cubic",
        Kind::Tabular => "Tabular",
    })
}

fn place_enum() -> Enum<crate::vignette::Place> {
    use crate::vignette::Place;
    variants!("vignette::Place", Place {
        Place::Scene => "Scene",
        Place::Display => "Display",
        Place::Unknown => "Unknown",
    })
}

fn lens_choice_enum() -> Enum<LensChoice> {
    variants!("LensChoice", LensChoice {
        LensChoice::FromFile => "FromFile",
        LensChoice::Database(_) => "Database(..)",
        LensChoice::Lcp(_) => "Lcp(..)",
    })
}

fn lut_choice_enum() -> Enum<LutChoice> {
    variants!("LutChoice", LutChoice {
        LutChoice::None => "None",
        LutChoice::Named(_) => "Named(..)",
    })
}

fn profile_choice_enum() -> Enum<ProfileChoice> {
    variants!("ProfileChoice", ProfileChoice {
        ProfileChoice::Embedded => "Embedded",
        ProfileChoice::Named(_) => "Named(..)",
    })
}

fn mask_mode_enum() -> Enum<crate::mask::Mode> {
    use crate::mask::Mode;
    variants!("mask::Mode", Mode {
        Mode::Add => "Add",
        Mode::Subtract => "Subtract",
        Mode::Intersect => "Intersect",
    })
}

fn op_enum() -> Enum<crate::brush::Op> {
    use crate::brush::Op;
    variants!("brush::Op", Op {
        Op::Add => "Add",
        Op::Subtract => "Subtract",
        Op::Erase => "Erase",
        Op::Lift => "Lift",
    })
}

fn method_enum() -> Enum<retouch::Method> {
    use retouch::Method;
    variants!("retouch::Method", Method {
        Method::Heal => "Heal",
        Method::Clone => "Clone",
        Method::Fill => "Fill",
    })
}

fn route_enum() -> Enum<Route> {
    variants!("Route", Route {
        Route::Whole => "Whole",
        Route::Eye => "Eye",
        Route::Mouth => "Mouth",
        Route::Other(_) => "Other(..)",
    })
}

fn landscape_group_enum() -> Enum<LandscapeGroup> {
    variants!("LandscapeGroup", LandscapeGroup {
        LandscapeGroup::Water => "Water",
        LandscapeGroup::Foliage => "Foliage",
        LandscapeGroup::Mountain => "Mountain",
        LandscapeGroup::Building => "Building",
        LandscapeGroup::Other(_) => "Other(..)",
    })
}

fn white_balance_enum() -> Enum<WhiteBalance> {
    variants!("WhiteBalance", WhiteBalance {
        WhiteBalance::AsShot => "AsShot",
        WhiteBalance::Custom { .. } => "Custom {..}",
        WhiteBalance::Offset { .. } => "Offset {..}",
    })
}

fn white_mode_enum() -> Enum<WhiteMode> {
    variants!("WhiteMode", WhiteMode {
        WhiteMode::AsShot => "AsShot",
        WhiteMode::Custom => "Custom",
        WhiteMode::Unknown => "Unknown",
    })
}

fn local_white_enum() -> Enum<LocalWhite> {
    variants!("LocalWhite", LocalWhite {
        LocalWhite::Absolute { .. } => "Absolute {..}",
        LocalWhite::Relative { .. } => "Relative {..}",
        LocalWhite::Kept { .. } => "Kept {..}",
        LocalWhite::KeptRelative { .. } => "KeptRelative {..}",
        LocalWhite::Off => "Off",
    })
}

fn local_mode_enum() -> Enum<crate::white::Mode> {
    use crate::white::Mode;
    variants!("white::Mode", Mode {
        Mode::Absolute => "Absolute",
        Mode::Relative => "Relative",
        Mode::Off => "Off",
        Mode::KeptRelative => "KeptRelative",
        Mode::Unknown => "Unknown",
    })
}

fn aspect_enum() -> Enum<Aspect> {
    variants!("Aspect", Aspect {
        Aspect::Free => "Free",
        Aspect::Original => "Original",
        Aspect::Ratio { .. } => "Ratio {..}",
    })
}

fn shape_enum() -> Enum<Shape> {
    variants!("Shape", Shape {
        Shape::Linear { .. } => "Linear {..}",
        Shape::Radial { .. } => "Radial {..}",
        Shape::Brush { .. } => "Brush {..}",
        Shape::Subject {} => "Subject",
        Shape::Background {} => "Background",
        Shape::Sky { .. } => "Sky {..}",
        Shape::Landscape { .. } => "Landscape {..}",
        Shape::Object { .. } => "Object {..}",
        Shape::Part { .. } => "Part {..}",
        Shape::Luminance { .. } => "Luminance {..}",
        Shape::Color { .. } => "Color {..}",
        Shape::Depth { .. } => "Depth {..}",
        Shape::Unknown => "Unknown",
    })
}

/// `edit` as serde writes it, with every field in: at its default too.
pub(crate) fn tree(edit: &Edit) -> Value {
    take!(edit, Edit {
        version,
        process,
        frame_pending,
        light => light_tree,
        display_curve => en_of(display_curve_enum),
        white_balance => white_balance_tree,
        noise => noise_tree,
        detail => detail_tree,
        sharpen => sharpen_tree,
        output_sharpen => output_sharpen_tree,
        curves => curves_tree,
        mixer => mixer_tree,
        color => color_tree,
        bw => bw_tree,
        negative => negative_tree,
        grading => grading_tree,
        tint => tint_tree,
        look_lut as "look" => look_lut_tree,
        lens => lens_tree,
        geometry => geometry_tree,
        vignette => vignette_tree,
        grain => grain_tree,
        demosaic => en_of(demosaic_enum),
        highlight_fill,
        camera => camera_tree,
        adjustments => list_of(adjustment_tree),
        retouch => retouch_tree,
        lift,
        own_render,
        placed_under,
    } never { unturned })
}

fn light_tree(l: &Light) -> Value {
    take!(l, Light {
        enabled,
        exposure,
        tone => tone_tree,
        baseline,
    })
}

fn tone_tree(t: &Tone) -> Value {
    take!(
        t,
        Tone {
            contrast,
            highlights,
            midtones,
            shadows,
            whites,
            blacks,
        }
    )
}

/// A white balance as its wire, taken apart.
fn white_balance_tree(w: &WhiteBalance) -> Value {
    note(white_balance_enum(), w);
    let wire = WhiteWire::from(w.clone());
    take!(&wire, WhiteWire {
        mode => en_of(white_mode_enum),
        temperature,
        tint,
        offset => opt_of(white_offset_tree),
    })
}

fn white_offset_tree(o: &WhiteOffset) -> Value {
    take!(o, WhiteOffset { mired, tint })
}

fn noise_tree(n: &Noise) -> Value {
    take!(n, Noise {
        enabled,
        profiled,
        strength,
        learned => en_of(learned_enum),
        learned_strength,
        learned_chroma_strength,
    })
}

fn detail_tree(d: &Detail) -> Value {
    take!(
        d,
        Detail {
            enabled,
            texture,
            clarity,
            structure,
            dehaze,
            sharpen,
            output_sharpen,
            output_sharpen_radius,
            output_sharpen_threshold,
        }
    )
}

fn sharpen_tree(s: &Sharpen) -> Value {
    take!(
        s,
        Sharpen {
            enabled,
            auto_radius,
            radius,
            iterations,
            auto_threshold,
            threshold,
        }
    )
}

fn output_sharpen_tree(o: &OutputSharpen) -> Value {
    take!(
        o,
        OutputSharpen {
            enabled,
            amount,
            radius,
            threshold,
        }
    )
}

fn curves_tree(c: &Curves) -> Value {
    take!(c, Curves {
        enabled,
        parametric => parametric_tree,
        rgb,
        red,
        green,
        blue,
        red_green,
        blue_yellow,
    })
}

fn parametric_tree(p: &Parametric) -> Value {
    take!(
        p,
        Parametric {
            highlights,
            lights,
            darks,
            shadows,
            splits,
        }
    )
}

fn mixer_tree(m: &Mixer) -> Value {
    take!(
        m,
        Mixer {
            enabled,
            hue,
            saturation,
            luminance,
        }
    )
}

fn color_tree(c: &Color) -> Value {
    take!(
        c,
        Color {
            enabled,
            saturation,
            vibrance,
        }
    )
}

fn bw_tree(b: &BlackWhite) -> Value {
    take!(
        b,
        BlackWhite {
            enabled,
            weights,
            strength,
        }
    )
}

/// A Negative section, taken apart whole.
fn negative_tree(n: &Negative) -> Value {
    take!(
        n,
        Negative {
            enabled,
            film_type => en_of(film_type_enum),
            base,
            base_source => en_of(base_source_enum),
            exposure,
            balance,
            black,
            white,
            auto_black_white,
            black_white_linked,
        }
    )
}

fn grading_tree(g: &Grading) -> Value {
    take!(g, Grading {
        enabled,
        shadows => wheel_tree,
        midtones => wheel_tree,
        highlights => wheel_tree,
        balance,
    })
}

fn wheel_tree(w: &Wheel) -> Value {
    take!(w, Wheel { hue, saturation })
}

fn tint_tree(t: &Tint) -> Value {
    take!(
        t,
        Tint {
            enabled,
            hue,
            amount,
        }
    )
}

fn look_lut_tree(l: &LookLut) -> Value {
    take!(l, LookLut {
        lut => en_of(lut_choice_enum),
        strength,
    })
}

fn lens_tree(l: &Lens) -> Value {
    take!(l, Lens {
        enabled,
        profile,
        chosen => en_of(lens_choice_enum),
        distortion,
        chromatic_aberration,
        vignetting,
        manual,
        ca_red,
        ca_blue,
        auto_scale,
        scale,
        defringe,
        defringe_radius,
        defringe_threshold,
        defringe_purple_center,
        defringe_purple_width,
        defringe_purple_amount,
        defringe_green_center,
        defringe_green_width,
        defringe_green_amount,
    })
}

fn geometry_tree(g: &crate::Geometry) -> Value {
    take!(g, crate::Geometry {
        turns,
        flip,
        angle,
        vertical,
        horizontal,
        stretch,
        shear,
        crop => opt_of(crop_tree),
        aspect => aspect_tree,
        portrait,
        past_edge,
    } never { decided })
}

fn crop_tree(c: &Crop) -> Value {
    take!(c, Crop { x, y, w, h })
}

fn aspect_tree(a: &Aspect) -> Value {
    note(aspect_enum(), a);
    match a {
        Aspect::Free | Aspect::Original => full_value(a),
        Aspect::Ratio { w, h } => tagged(a, [("w", leaf(w)), ("h", leaf(h))]),
    }
}

/// A variant of an internally tagged enum: its fields, and its tag as
/// serde writes it.
fn tagged<T: Serialize, const N: usize>(t: &T, fields: [(&str, Value); N]) -> Value {
    let mut v = obj(fields);
    v["kind"] = full_value(t)["kind"].clone();
    v
}

fn vignette_tree(v: &Vignette) -> Value {
    take!(v, Vignette {
        enabled,
        amount,
        midpoint,
        feather,
        roundness,
        place => en_of(place_enum),
    })
}

fn grain_tree(g: &Grain) -> Value {
    take!(g, Grain {
        enabled,
        amount,
        size,
        roughness,
        kind => en_of(grain_kind_enum),
    })
}

fn camera_tree(c: &Camera) -> Value {
    take!(c, Camera {
        profile => en_of(profile_choice_enum),
        look_table,
        tone_curve,
    })
}

fn adjustment_tree(a: &Adjustment) -> Value {
    take!(a, Adjustment {
        id,
        name,
        enabled,
        mask => mask_tree,
        look => look_tree,
        opacity,
    })
}

fn look_tree(l: &Look) -> Value {
    take!(l, Look {
        light => light_tree,
        curves => curves_tree,
        mixer => mixer_tree,
        color => color_tree,
        grading => grading_tree,
        tint => tint_tree,
        white_balance => local_white_tree,
        detail => detail_tree,
        grain => local_grain_tree,
    })
}

/// A mask's white as its wire, taken apart.
fn local_white_tree(w: &LocalWhite) -> Value {
    note(local_white_enum(), w);
    let wire = crate::white::Wire::from(*w);
    take!(&wire, crate::white::Wire {
        mode => en_of(local_mode_enum),
        temperature,
        mired,
        tint,
    })
}

fn local_grain_tree(g: &LocalGrain) -> Value {
    take!(g, LocalGrain { enabled, amount })
}

fn mask_tree(m: &Mask) -> Value {
    take!(m, Mask {
        components => known_components,
        invert,
        refine,
    })
}

/// A mask's shapes, as written: one this build does not know is not
/// written back.
fn known_components(components: &[Component]) -> Value {
    let known: Vec<Component> = components
        .iter()
        .filter(|c| c.shape != Shape::Unknown)
        .cloned()
        .collect();
    list_of(component_tree)(&known)
}

fn component_tree(c: &Component) -> Value {
    take!(c, Component {
        shape => shape_tree,
        mode => en_of(mask_mode_enum),
        invert,
        enabled,
    })
}

fn shape_tree(s: &Shape) -> Value {
    note(shape_enum(), s);
    match s {
        Shape::Linear { from, to } => tagged(s, [("from", leaf(from)), ("to", leaf(to))]),
        Shape::Radial {
            center,
            radius,
            angle,
            feather,
        } => tagged(
            s,
            [
                ("center", leaf(center)),
                ("radius", leaf(radius)),
                ("angle", leaf(angle)),
                ("feather", leaf(feather)),
            ],
        ),
        Shape::Brush { strokes } => tagged(s, [("strokes", list_of(stroke_tree)(strokes))]),
        Shape::Subject {} | Shape::Background {} => tagged(s, []),
        Shape::Sky { picks } => tagged(s, [("picks", list_of(pick_tree)(picks))]),
        Shape::Landscape { group } => tagged(s, [("group", en_of(landscape_group_enum)(group))]),
        Shape::Object { picks, boxes } => tagged(
            s,
            [("picks", list_of(pick_tree)(picks)), ("boxes", leaf(boxes))],
        ),
        Shape::Part {
            phrase,
            route: r,
            person,
        } => tagged(
            s,
            [
                ("phrase", leaf(phrase)),
                ("route", en_of(route_enum)(r)),
                ("person", opt_of(person_tree)(person)),
            ],
        ),
        Shape::Luminance {
            low,
            high,
            low_feather,
            high_feather,
        } => tagged(
            s,
            [
                ("low", leaf(low)),
                ("high", leaf(high)),
                ("low_feather", leaf(low_feather)),
                ("high_feather", leaf(high_feather)),
            ],
        ),
        Shape::Color {
            hue,
            width,
            hue_feather,
            chroma,
            chroma_feather,
        } => tagged(
            s,
            [
                ("hue", leaf(hue)),
                ("width", leaf(width)),
                ("hue_feather", leaf(hue_feather)),
                ("chroma", leaf(chroma)),
                ("chroma_feather", leaf(chroma_feather)),
            ],
        ),
        Shape::Depth {
            near,
            far,
            near_feather,
            far_feather,
        } => tagged(
            s,
            [
                ("near", leaf(near)),
                ("far", leaf(far)),
                ("near_feather", leaf(near_feather)),
                ("far_feather", leaf(far_feather)),
            ],
        ),
        // Left out of the mask before it is written (`known_components`).
        Shape::Unknown => unreachable!("an unknown shape is never written"),
    }
}

fn stroke_tree(s: &Stroke) -> Value {
    take!(s, Stroke {
        points,
        radius,
        feather,
        flow,
        op => en_of(op_enum),
    })
}

fn pick_tree(p: &Pick) -> Value {
    take!(p, Pick { pos, positive })
}

fn person_tree(p: &Person) -> Value {
    take!(p, Person {
        signature => signature_tree,
        at,
        picture,
    })
}

fn signature_tree(s: &Signature) -> Value {
    take!(s, Signature { kind, values })
}

fn retouch_tree(r: &Retouch) -> Value {
    take!(r, Retouch {
        enabled,
        patches => list_of(patch_tree),
    })
}

fn patch_tree(p: &Patch) -> Value {
    take!(p, Patch {
        id,
        method => en_of(method_enum),
        points,
        radius,
        feather,
        opacity,
        source,
        seed,
        remove,
        fast,
        more => list_of(more_tree),
    })
}

fn more_tree(s: &retouch::Stroke) -> Value {
    take!(s, retouch::Stroke { points, radius })
}

/// The golden edits and two more that hold, away from its default,
/// each field no golden edit does: between them every field of the
/// tree is one serde writes, every list and option is filled, and every
/// variant with fields is there.
pub(crate) fn edits() -> Vec<(&'static str, Edit)> {
    let mut out = super::tests::golden_edits();
    let mut e = crate::sidecar::placed_tests::everything();
    e.frame_pending = true;
    e.display_curve = DisplayCurve::Agx;
    e.light.baseline = Some(0.4);
    e.light.tone.midtones = 0.2;
    e.noise.learned_chroma_strength = 0.6;
    e.detail.structure = 0.3;
    e.detail.sharpen = 0.2;
    e.detail.output_sharpen = 0.4;
    e.detail.output_sharpen_radius = Some(1.5);
    e.detail.output_sharpen_threshold = Some(0.2);
    e.output_sharpen = OutputSharpen {
        enabled: false,
        amount: 0.7,
        radius: 1.2,
        threshold: 0.3,
    };
    e.tint.enabled = false;
    e.vignette.place = crate::vignette::Place::Display;
    e.grain.roughness = 0.8;
    e.lens.chosen = LensChoice::Database("A lens".into());
    e.look_lut.lut = LutChoice::Named("A look".into());
    e.highlight_fill = Some("hl-1".into());
    e.lift = Some(2.0);
    e.own_render = Some(false);
    e.geometry.stretch = 12.0;
    e.geometry.shear = -3.0;
    e.geometry.past_edge = true;
    e.negative = Negative {
        enabled: true,
        film_type: FilmType::ColorNegative,
        base: [0.72, 0.41, 0.26],
        base_source: BaseSource::Sampled,
        exposure: 0.5,
        balance: [0.1, 0.0, -0.2],
        black: [0.05, 0.04, 0.06],
        white: [1.9, 1.85, 1.95],
        auto_black_white: false,
        black_white_linked: false,
    };
    e.camera = Camera {
        profile: ProfileChoice::Named("A profile".into()),
        look_table: true,
        tone_curve: true,
    };
    e.placed_under = 1;
    let a = &mut e.adjustments[0];
    a.opacity = 0.5;
    a.mask.refine = 0.25;
    a.look.tint.enabled = false;
    a.look.light.baseline = Some(0.2);
    a.look.light.tone.midtones = -0.1;
    a.look.detail = Detail {
        enabled: false,
        texture: 0.1,
        clarity: 0.2,
        structure: 0.3,
        dehaze: 0.4,
        sharpen: 0.5,
        output_sharpen: 0.6,
        output_sharpen_radius: Some(0.7),
        output_sharpen_threshold: Some(0.8),
    };
    for c in &mut a.mask.components {
        if let Shape::Part {
            person: Some(p), ..
        } = &mut c.shape
        {
            p.picture = Some("a picture".into());
        }
    }
    let shape = |shape| Component {
        shape,
        ..Component::default()
    };
    a.mask.components.push(shape(Shape::Part {
        phrase: "a phrase".into(),
        route: Route::Other("a route".into()),
        person: None,
    }));
    a.mask.components.push(shape(Shape::Landscape {
        group: LandscapeGroup::Other("a group".into()),
    }));
    a.mask.components.push(shape(Shape::Depth {
        near: 0.1,
        far: 0.4,
        near_feather: 0.05,
        far_feather: 0.2,
    }));
    let p = &mut e.retouch.patches[0];
    p.seed = 3;
    p.remove = true;
    p.fast = true;
    out.push(("every field away from its default", e));
    let mut e = crate::testing::exposed(0.2);
    e.lens.chosen = LensChoice::Lcp("a.lcp".into());
    out.push(("an lcp", e));
    // An offset with no tint, which `strip` writes without its tint.
    let mut e = crate::testing::exposed(0.3);
    e.white_balance = WhiteBalance::Offset {
        mired: 10.0,
        tint: 0.0,
    };
    out.push(("an offset with no tint", e));
    out
}

/// A key of a state: its path as `strip` names it (`plain`), the same
/// with each tagged value's variant after it ([`TAGGED`]), and its JSON
/// pointer.
struct Key {
    plain: String,
    path: String,
    pointer: String,
}

/// Every key of `v`, at `plain` and `path`.
fn keys(v: &Value, plain: &str, path: &str, pointer: &str, out: &mut Vec<Key>) {
    match v {
        Value::Array(items) => {
            for (i, x) in items.iter().enumerate() {
                keys(
                    x,
                    &format!("{plain}[]"),
                    &format!("{path}[]"),
                    &format!("{pointer}/{i}"),
                    out,
                );
            }
        }
        Value::Object(o) => {
            let tag = TAGGED
                .iter()
                .find(|(p, _)| *p == plain)
                .and_then(|(_, k)| o.get(*k))
                .and_then(Value::as_str);
            let path = match tag {
                Some(t) => format!("{path}{{{t}}}"),
                None => path.to_string(),
            };
            for (k, x) in o {
                let join = |p: &str| {
                    if p.is_empty() {
                        k.clone()
                    } else {
                        format!("{p}.{k}")
                    }
                };
                let (plain, path) = (join(plain), join(&path));
                let pointer = format!("{pointer}/{}", k.replace('~', "~0").replace('/', "~1"));
                keys(x, &plain, &path, &pointer, out);
                out.push(Key {
                    plain,
                    path,
                    pointer,
                });
            }
        }
        _ => {}
    }
}

fn all_keys(v: &Value) -> Vec<Key> {
    let mut out = Vec::new();
    keys(v, "", "", "", &mut out);
    out
}

/// Whether `part` is `whole` with keys left out: what serde writes of
/// a state against its tree. The first place they part, if anywhere.
fn within(part: &Value, whole: &Value, at: &str) -> Result<(), String> {
    match (part, whole) {
        (Value::Object(p), Value::Object(w)) => {
            for (k, x) in p {
                let at = format!("{at}/{k}");
                match w.get(k) {
                    Some(y) => within(x, y, &at)?,
                    None => return Err(format!("{at}: serde writes it, the tree has none")),
                }
            }
            Ok(())
        }
        (Value::Array(p), Value::Array(w)) if p.len() == w.len() => {
            for (i, (x, y)) in p.iter().zip(w).enumerate() {
                within(x, y, &format!("{at}/{i}"))?;
            }
            Ok(())
        }
        _ if part == whole => Ok(()),
        _ => Err(format!("{at}: serde writes {part}, the tree {whole}")),
    }
}

fn text(v: &Value) -> String {
    let mut out = String::new();
    canonical(v, &mut out);
    out
}

/// Every place `a` and `b` differ, by pointer, with what `b` holds
/// there (`(gone)` for nothing): all but `skip` and what is under it.
fn moved(
    a: Option<&Value>,
    b: Option<&Value>,
    at: &str,
    skip: &str,
    out: &mut Vec<(String, String)>,
) {
    if at == skip || at.strip_prefix(skip).is_some_and(|r| r.starts_with('/')) {
        return;
    }
    match (a, b) {
        (Some(Value::Object(x)), Some(Value::Object(y))) => {
            let ks: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in ks {
                let p = format!("{at}/{}", k.replace('~', "~0").replace('/', "~1"));
                moved(x.get(k), y.get(k), &p, skip, out);
            }
        }
        (Some(Value::Array(x)), Some(Value::Array(y))) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                moved(Some(p), Some(q), &format!("{at}/{i}"), skip, out);
            }
        }
        _ if a == b => {}
        _ => out.push((at.to_string(), b.map_or("(gone)".into(), text))),
    }
}

/// What a reader fills at a path, as the fixture has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    /// The value's compact JSON; `(unread)` when the state does not
    /// read without its key, `(gone)` when it reads but the value that
    /// held the key is gone with it (a crop missing a side is none),
    /// `variant` for a variant's line; two values joined by ` or ` where
    /// states read the key two ways; and after ` | moves`, every other
    /// field the read moved, with what it moved to.
    pub(crate) value: String,
    /// No build leaves the key out (a variant's tag, or a key the state
    /// does not read without): the line pins how a reader takes a
    /// hand-edited file, not a default. Written `path ~ value`.
    pub(crate) by_hand: bool,
}

/// What a reader fills at each path of a state when its key is absent,
/// and each enum's variants (`enum Type::Variant`). The fields since 10
/// ([`LATER`]) are taken out of the values of the sections they are in,
/// and of what a read moves.
pub(crate) fn filled_now() -> BTreeMap<String, Line> {
    let mut base: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut moves: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut tags: BTreeSet<String> = BTreeSet::new();
    let later = |path: &str| LATER.iter().any(|(l, ..)| is_under(path, l));
    ENUMS.with(|m| m.borrow_mut().clear());
    for (name, edit) in edits() {
        let written = full_value(&edit);
        let whole = tree(&edit);
        if let Err(e) = within(&written, &whole, "") {
            panic!(
                "{name}: the tree is not what serde writes ({e}): \
                 the_tree_is_what_serde_writes_with_every_field_in says where"
            );
        }
        let again: Edit = serde_json::from_value(written.clone()).unwrap();
        assert!(
            tree(&again) == whole,
            "{name}: does not read back as written"
        );
        let mut paths: BTreeMap<String, String> = BTreeMap::new();
        for key in all_keys(&whole) {
            paths.insert(key.pointer.clone(), key.path.clone());
            if TAGGED.iter().any(|(p, k)| key.plain == format!("{p}.{k}")) {
                tags.insert(key.path.clone());
            }
        }
        for key in all_keys(&whole) {
            let mut without = written.clone();
            remove(&mut without, &key.pointer);
            let filled = match serde_json::from_value::<Edit>(without) {
                Err(_) => "(unread)".to_string(),
                Ok(read) => {
                    let read = tree(&read);
                    let mut others = Vec::new();
                    moved(Some(&whole), Some(&read), "", &key.pointer, &mut others);
                    let into = moves.entry(key.path.clone()).or_default();
                    for (pointer, v) in others {
                        let path = paths.get(&pointer).cloned().unwrap_or(pointer);
                        if !later(&path) {
                            into.insert(format!("{path} = {v}"));
                        }
                    }
                    match read.pointer(&key.pointer) {
                        None => "(gone)".to_string(),
                        Some(v) => {
                            let mut v = v.clone();
                            without_later(&mut v, &key);
                            text(&v)
                        }
                    }
                }
            };
            base.entry(key.path).or_default().insert(filled);
        }
    }
    let mut out: BTreeMap<String, Line> = base
        .into_iter()
        .map(|(path, v)| {
            // A key two states read two ways (a mask's white off with a
            // light kept, or with none) has both.
            let v = v.into_iter().collect::<Vec<_>>().join(" or ");
            // A tag, and a key the state does not read without, are
            // never left out: `strip` leaves out only what reads the
            // same without it.
            // A value gone with its key may still be one a writer
            // leaves out (an offset's tint of none): only a key the
            // state does not read without is never left out.
            let by_hand = tags.contains(&path) || v.split(" or ").all(|v| v == "(unread)");
            let m = moves.remove(&path).unwrap_or_default();
            let value = if m.is_empty() {
                v
            } else {
                format!(
                    "{v} | moves {}",
                    m.into_iter().collect::<Vec<_>>().join(", ")
                )
            };
            (path, Line { value, by_hand })
        })
        .collect();
    for (ty, all) in ENUMS.with(|m| m.borrow().clone()) {
        for v in all {
            let line = Line {
                value: "variant".into(),
                by_hand: false,
            };
            out.insert(format!("enum {ty}::{v}"), line);
        }
    }
    out
}

/// The value at `at` without the fields under it that are since 10
/// ([`LATER`]): so a field given a level leaves its section's line as
/// schema 10 has it.
fn without_later(v: &mut Value, at: &Key) {
    let mut under = Vec::new();
    keys(v, &at.plain, &at.path, "", &mut under);
    for k in under {
        if LATER.iter().any(|(l, ..)| is_under(&k.path, l)) {
            remove(v, &k.pointer);
        }
    }
}

/// `v` with the key `pointer` names taken out, if it is there.
fn remove(v: &mut Value, pointer: &str) {
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    let key = key.replace("~1", "/").replace("~0", "~");
    if let Some(Value::Object(o)) = v.pointer_mut(parent) {
        o.remove(&key);
    }
}

/// Whether `path` is `under` or a path inside it.
fn is_under(path: &str, under: &str) -> bool {
    path.strip_prefix(under)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[', '{']))
}

/// [`filled_now`] as the fixture holds it, a line a path, the fields
/// since 10 ([`LATER`]) left out.
pub(crate) fn filled_text() -> String {
    filled_now()
        .into_iter()
        .filter(|(path, _)| !LATER.iter().any(|(l, ..)| is_under(path, l)))
        .map(|(path, l)| {
            let sep = if l.by_hand { "~" } else { "=" };
            format!("{path} {sep} {}\n", l.value)
        })
        .collect()
}

/// The fixture's lines, by path.
fn fixture() -> BTreeMap<String, Line> {
    FILLED
        .lines()
        .map(|l| {
            let at = |sep: &str| l.find(sep).unwrap_or(usize::MAX);
            let (eq, tilde) = (at(" = "), at(" ~ "));
            let i = eq.min(tilde);
            assert!(
                i != usize::MAX,
                "a line is `path = value` or `path ~ value`: {l}"
            );
            let line = Line {
                value: l[i + 3..].to_string(),
                by_hand: tilde < eq,
            };
            (l[..i].to_string(), line)
        })
        .collect()
}

/// The paths written now that are neither schema 10's nor in [`LATER`].
fn added(census: &BTreeMap<String, Line>, now: &BTreeMap<String, Line>) -> Vec<String> {
    now.iter()
        .filter(|(path, _)| {
            !census.contains_key(*path) && !LATER.iter().any(|(l, ..)| is_under(path, l))
        })
        .map(|(path, l)| format!("{path} = {}", l.value))
        .collect()
}

/// What serde writes of the edits names every field of their trees and
/// no other, and is their trees with keys left out: so the tree takes
/// each type apart as serde writes it, and the edits hold every field
/// away from its default somewhere. Every list and option of a tree is
/// filled somewhere, and every variant with fields is there.
#[test]
fn the_tree_is_what_serde_writes_with_every_field_in() {
    let mut tree_paths = BTreeSet::new();
    let mut written_paths = BTreeSet::new();
    let mut empty = BTreeSet::new();
    let mut filled = BTreeSet::new();
    SEEN.with(|s| s.borrow_mut().clear());
    ENUMS.with(|m| m.borrow_mut().clear());
    for (name, edit) in edits() {
        let t = tree(&edit);
        let w = full_value(&edit);
        if let Err(e) = within(&w, &t, "") {
            panic!("{name}: {e}");
        }
        for key in all_keys(&t) {
            match t.pointer(&key.pointer) {
                Some(Value::Null) => empty.insert(key.plain.clone()),
                Some(Value::Array(a)) if a.is_empty() => empty.insert(key.plain.clone()),
                _ => filled.insert(key.plain.clone()),
            };
            tree_paths.insert(key.plain);
        }
        written_paths.extend(all_keys(&w).into_iter().map(|k| k.plain));
    }
    let unwritten: Vec<_> = tree_paths.difference(&written_paths).collect();
    assert!(
        unwritten.is_empty(),
        "no edit in census.rs's `edits` holds these away from their defaults, so no \
         file here has them: set each in `edits` (step 2 of census.rs's doc):\n{unwritten:#?}"
    );
    let never: Vec<_> = empty.difference(&filled).collect();
    assert!(
        never.is_empty(),
        "these lists and options are empty in every edit in census.rs's `edits`, so \
         the fields of what they hold are in no tree: fill each there:\n{never:#?}"
    );
    let seen = SEEN.with(|s| s.borrow().clone());
    let mut missing = Vec::new();
    for (ty, all) in ENUMS.with(|m| m.borrow().clone()) {
        for v in all.iter().filter(|v| v.contains(['(', '{'])) {
            let name = format!("{ty}::{v}");
            if !seen.contains(&name) {
                missing.push(name);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "no edit in census.rs's `edits` holds these variants, so their fields are in no \
         tree: hold one each there:\n{missing:#?}"
    );
}

/// No default a reader fills changes within schema 10, nor does a
/// field or a variant of 10 go: each path of the fixture is filled as
/// it holds. A state leaves out what is at its default, so a changed
/// default changes every picture an earlier build wrote, at the same
/// id, and what an earlier build shows of this one's.
#[test]
fn no_default_a_reader_fills_changes_within_schema_10() {
    let census = fixture();
    let now = filled_now();
    let added: Vec<String> = added(&census, &now)
        .into_iter()
        .map(|l| l.split(" = ").next().unwrap().to_string())
        .collect();
    let (mut new_field, mut by_hand, mut bad) = (Vec::new(), Vec::new(), Vec::new());
    for (path, was) in &census {
        let line = match now.get(path) {
            Some(v) if v.value == was.value => continue,
            Some(v) => format!("{path}: was {}, now {}", was.value, v.value),
            None => format!("{path}: was {}, and is no field or variant now", was.value),
        };
        if added
            .iter()
            .any(|a| is_under(a, path) || line.contains(a.as_str()))
        {
            new_field.push(line);
        } else if was.by_hand {
            by_hand.push(line);
        } else {
            bad.push(line);
        }
    }
    let mut why = Vec::new();
    if !bad.is_empty() {
        why.push(format!(
            "A default a reader fills for a key left out has changed, or what the read \
             moves with it, or a field or a variant of schema 10 has gone. Under schema 10 \
             a field left out reads as its default (§724), so a change needs a schema bump \
             and a migration that writes the old value where it was left out (or a new \
             field in place of the old):\n{}",
            bad.join("\n")
        ));
    }
    if !new_field.is_empty() {
        why.push(format!(
            "These lines of schema 10 moved with a field or a variant added under them or \
             beside them: no schema bump. Give it its feature level and its line in \
             census.rs's LATER (every_field_is_schema_10_s_or_has_a_feature_level names it), \
             and they read as 10's again:\n{}",
            new_field.join("\n")
        ));
    }
    if !by_hand.is_empty() {
        why.push(format!(
            "These lines pin how a reader takes a key no build leaves out (`path ~ value`: \
             a hand-edited file's), and the reader has changed: no state a build wrote reads \
             otherwise, so no schema bump. If the change is meant (a required field made \
             loose, say), write the line as it reads now in fixtures/filled-at-10.txt:\n{}",
            by_hand.join("\n")
        ));
    }
    assert!(why.is_empty(), "{}", why.join("\n\n"));
}

/// Every field and variant a state writes is in schema 10's census or
/// has a feature level: one added since, written by this build and read
/// by one at 10, is ignored there (a variant read as its catch-all) and
/// dropped from every state on its write, while each state keeps its
/// id.
#[test]
fn every_field_is_schema_10_s_or_has_a_feature_level() {
    let census = fixture();
    let now = filled_now();
    let added = added(&census, &now);
    assert!(
        added.is_empty(),
        "a field or a variant is written that schema 10's census does not hold \
         (fixtures/filled-at-10.txt, complete when 10 was cut). A build at 10 would read a \
         file with it, ignore it or read its catch-all, and drop it from every state it \
         writes back, keeping their ids. Give each a feature level in levels.rs, and its \
         line in census.rs's LATER as (path, level, what is filled), from below; a section \
         added whole takes one line, for its path alone. Before that, step 2 of census.rs's \
         doc: the field is set away from its default in `edits`:\n{}",
        added.join("\n")
    );
    let mut levels = BTreeSet::new();
    for (path, level, filled) in LATER {
        assert!(
            *level > VERSION,
            "{path}: a feature level runs from the schema's next"
        );
        assert!(levels.insert(path), "{path} is in LATER twice");
        assert!(
            *level <= crate::levels::KNOWN,
            "{path}: level {level} past the levels this build knows (levels.rs)"
        );
        assert!(!census.contains_key(*path), "{path} is schema 10's");
        assert_eq!(
            now.get(*path).map(|l| l.value.as_str()),
            Some(*filled),
            "{path}: no field or variant, or what a reader fills for it has changed: \
             a level's default never changes"
        );
    }
}

/// Writes the fixture again. Only before schema 10's cut.
#[test]
#[ignore]
fn write_the_filled_defaults() {
    if !crate::testing::may_write_golden() {
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/filled-at-10.txt");
    std::fs::write(path, filled_text()).unwrap();
}

/// No edit without a frame's lift is held at the lift's level or writes
/// it: the golden edits and the census's own, their lift taken out,
/// write at the floor they wrote at before it, and say nothing of it.
#[test]
fn an_edit_without_a_lift_keeps_its_floor_and_writes_none() {
    for (name, mut e) in edits() {
        e.lift = None;
        // And nothing a later level holds.
        e.geometry.stretch = 0.0;
        e.geometry.shear = 0.0;
        e.own_render = None;
        e.geometry.past_edge = false;
        // The census's own edit holds the Negative level on its own;
        // this test is about the lift, so it goes out with it.
        e.negative = Default::default();
        assert!(crate::levels::write_floor([&e]) < 13, "{name}");
        let json = serde_json::to_value(&e).unwrap();
        assert!(json.get("lift").is_none(), "{name}");
        let mut s = crate::Sidecar::default();
        s.record(e);
        assert!(!s.to_json().contains("\"lift\""), "{name}");
    }
}
