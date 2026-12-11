//! The feature levels a file's write floor is raised to (§724): what a
//! later build writes into a state at schema [`VERSION`] that an earlier
//! build would drop on a write, or would read and show as another
//! picture.
//!
//! The rules:
//!
//! - Levels are handed out here, one for each such field, in order from
//!   [`VERSION`] + 1, and never reused, never renumbered: a build that
//!   knows level `n` knows every level up to it, and a file at `n`
//!   holds nothing past it.
//! - A file's write floor is the highest level any state it writes
//!   holds, or [`VERSION`] when none does ([`write_floor`]). Only what
//!   is written counts: a line nobody developed writes no state, and
//!   its start, which the reader makes, raises nothing.
//! - An older build opens a file whose write floor passes its own
//!   [`KNOWN`] read-only: it shows the picture as it would without the
//!   field, and never writes over the field.
//! - A [`VERSION`] bump is for a migration or a changed default, not for
//!   a field these levels can carry; it must skip past [`KNOWN`], so a
//!   file at one of these levels is never taken for a state's schema.

use crate::{Edit, Sidecar, VERSION};

/// A level: its number, the field it is for, and whether an edit holds
/// that field away from what an earlier build reads it as.
pub struct Level {
    pub level: u32,
    pub name: &'static str,
    pub holds: fn(&Edit) -> bool,
}

/// The Negative section's level: handed out at merge, so the
/// number here is the next free one at the time of writing, and
/// this constant is the one place to change. It was 15 when first
/// written; upstream took 15 (geometry.stretch) and 16
/// (geometry.shear) on 2026-12-02, so the rebase onto 26f7346
/// moved it to 17; upstream then took 17 (own_render) on
/// 2026-12-03, so the rebase onto 1ecc28f moved it to 18; and
/// upstream took 18 (geometry.past_edge), so the rebase onto
/// c9c9423 moved it to 19, the next free number. An edit with
/// the section on holds it, even at the section's defaults: a build
/// that does not know the section would read the frame as a
/// positive and drop the section on a write. Except for a slide:
/// Slide adds no stage, so a slide frame with the section on
/// renders exactly as with it off, and an older build shows the
/// same picture — it holds nothing (see the level's comment).
pub const NEGATIVE_LEVEL: u32 = 19;

/// Every level, in order.
pub const LEVELS: &[Level] = &[
    // 2026-11-27: a grain's Roughness away from its default. A build at
    // 10 reads the grain as the default's and would drop the field.
    Level {
        level: 11,
        name: "grain.roughness",
        holds: |e| e.grain.roughness != crate::grain::ROUGHNESS,
    },
    // 2026-11-29: a Depth shape in a mask, switched off or not. A build
    // at 11 reads it as its `Unknown` and would drop it from the mask.
    Level {
        level: 12,
        name: "Shape::Depth",
        holds: |e| {
            e.adjustments
                .iter()
                .flat_map(|a| &a.mask.components)
                .any(|c| c.shape.is_depth())
        },
    },
    // 2026-11-30: the lift a frame's capture gives its edit (a Fujifilm
    // DR200 or DR400 frame's stops). A build at 12 reads the edit
    // without it, draws the frame that much dark, and would drop it.
    Level {
        level: 13,
        name: "lift",
        holds: |e| e.lift.is_some(),
    },
    // 2026-12-02: a look named in a folder of the look directory
    // (`portraits/warm`, §790). A build at 13 refuses a name with a `/`
    // and renders the frame without its look, saying so only in the
    // log. A look at the top of the directory holds nothing, so every
    // file written before keeps its floor.
    Level {
        level: 14,
        name: "look_lut.lut in a folder",
        holds: |e| crate::look::folder_part(e.look_lut.lut.name()).is_some(),
    },
    // 2026-12-02: a stretch of one axis beside the perspective's tilts.
    // A build at 14 draws the frame unstretched, its crop over another
    // part of the picture, and would drop the field.
    Level {
        level: 15,
        name: "geometry.stretch",
        holds: |e| e.geometry.stretch != 0.0,
    },
    // 2026-12-02: a shear beside it, read and dropped the same way.
    Level {
        level: 16,
        name: "geometry.shear",
        holds: |e| e.geometry.shear != 0.0,
    },
    // 2026-12-03: the file's own render, on or off (`Edit::own_render`,
    // a phone's DNG). A build at 16 draws the frame without it and
    // would drop it.
    Level {
        level: 17,
        name: "own_render",
        holds: |e| e.own_render.is_some(),
    },
    // 2026-12-03: a crop let past the picture's edge. A build at 17
    // reads the crop as held on the picture, shows the largest that
    // fits where it does not, and would drop the switch.
    Level {
        level: 18,
        name: "geometry.past_edge",
        holds: |e| e.geometry.past_edge,
    },
    // The Negative section, on and converting: a build without it
    // reads the frame as a positive and would drop the section on
    // a write, so the level is held whenever the section is on,
    // even at its defaults. A section off, even with a base kept
    // for when it goes back on, holds nothing: the picture is the
    // positive either way. A slide holds nothing either: Slide
    // adds no stage, so the list is the off list step for step and
    // an older build shows the identical picture — the level test
    // is "would an older build show a different picture", and for
    // a slide the answer is no. This reads Jess's "held whenever
    // Negative is on" as "held whenever it is on and converting";
    // flag it to him in the PR description to confirm.
    Level {
        level: NEGATIVE_LEVEL,
        name: "negative",
        holds: |e| {
            e.negative.enabled && !matches!(e.negative.film_type.known(), crate::FilmType::Slide)
        },
    },
];

/// A level a field outside every state holds: the meta, a line's
/// records, anything else a sidecar writes beside its states. The same
/// numbers as [`LEVELS`]: a field added from now on takes the next one,
/// in either table. Every such field is in the file census
/// (`sidecar/census.rs`), which gives it this level or says why an
/// older build may drop it.
pub struct FileLevel {
    pub level: u32,
    pub name: &'static str,
    pub holds: fn(&Sidecar) -> bool,
}

/// Every file level, in order.
pub const FILE_LEVELS: &[FileLevel] = &[
    // 0.14.0: the location's four words (`Meta::sublocation`, `city`,
    // `state`, `country`) and the times they were set at. A build at 10
    // (0.13) reads the meta without them and drops them on its next
    // save. They landed before the first level (11), so every build
    // that knows 11 knows them, and they share it.
    FileLevel {
        level: 11,
        name: "meta location",
        holds: |s| {
            let (m, t) = (&s.meta, &s.meta_at);
            [&m.sublocation, &m.city, &m.state, &m.country]
                .iter()
                .any(|w| !w.is_empty())
                || [&t.sublocation, &t.city, &t.state, &t.country]
                    .iter()
                    .any(|set| !set.is_unset())
        },
    },
];

/// The highest level this build reads and writes under: the last of
/// either table, or [`VERSION`] when both are empty.
pub const KNOWN: u32 = {
    let mut known = VERSION;
    let mut i = 0;
    while i < LEVELS.len() {
        if LEVELS[i].level > known {
            known = LEVELS[i].level;
        }
        i += 1;
    }
    let mut i = 0;
    while i < FILE_LEVELS.len() {
        if FILE_LEVELS[i].level > known {
            known = FILE_LEVELS[i].level;
        }
        i += 1;
    }
    known
};

/// The write floor `s`'s fields outside its states raise it to: the
/// highest file level it holds, else [`VERSION`].
pub fn file_floor(s: &Sidecar) -> u32 {
    FILE_LEVELS
        .iter()
        .filter(|l| (l.holds)(s))
        .map(|l| l.level)
        .fold(VERSION, u32::max)
}

/// The write floor of a file whose written states are `edits`: the
/// highest level any of them holds, else [`VERSION`].
pub fn write_floor<'a>(edits: impl IntoIterator<Item = &'a Edit>) -> u32 {
    let mut floor = VERSION;
    for e in edits {
        for l in LEVELS.iter().rev() {
            if l.level <= floor {
                break;
            }
            if (l.holds)(e) {
                floor = l.level;
                break;
            }
        }
        if floor == KNOWN {
            break;
        }
    }
    floor
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The levels run strictly up from the schema's next, by one, so
    /// none is ever skipped or given twice, and the highest is known.
    #[test]
    fn the_levels_run_up_from_the_schema_s_next() {
        // A file level shares a state level only where the field landed
        // before that level was handed out: said here, one by one.
        const SHARED: &[(u32, &str)] = &[(11, "meta location")];
        let states: Vec<u32> = LEVELS.iter().map(|l| l.level).collect();
        let files: Vec<u32> = FILE_LEVELS.iter().map(|l| l.level).collect();
        for table in [&states, &files] {
            assert!(table.windows(2).all(|w| w[0] < w[1]), "{table:?}");
        }
        for l in FILE_LEVELS {
            assert!(
                !states.contains(&l.level) || SHARED.contains(&(l.level, l.name)),
                "{}: level {} is a state's; a file field takes the next one",
                l.name,
                l.level
            );
        }
        let mut all: Vec<u32> = states.iter().chain(&files).copied().collect();
        all.sort_unstable();
        all.dedup();
        let want: Vec<u32> = (VERSION + 1..=KNOWN).collect();
        assert_eq!(all, want, "none skipped, the highest known");
        assert_eq!(write_floor(&[Edit::default()]), VERSION);
        let mut rough = Edit::default();
        rough.grain.roughness = 0.8;
        assert_eq!(write_floor([&Edit::default(), &rough]), 11);
        assert!((LEVELS[0].holds)(&rough));
    }

    /// An edit with a Depth shape, switched off or not, holds level 12,
    /// and with a Roughness besides still 12; one without holds less.
    #[test]
    fn a_depth_shape_holds_level_12() {
        use crate::mask::{Component, Shape};
        let mut edit = Edit::default();
        let mut a = crate::Adjustment::default();
        a.mask.components.push(Component {
            shape: Shape::DEPTH,
            enabled: false,
            ..Default::default()
        });
        edit.adjustments.push(a);
        assert_eq!(write_floor([&edit]), 12);
        assert!((LEVELS[1].holds)(&edit));
        edit.grain.roughness = 0.8;
        assert_eq!(write_floor([&edit]), 12);
        edit.adjustments.clear();
        assert_eq!(write_floor([&edit]), 11);
    }

    /// An edit with a frame's lift holds level 13, with a Depth shape
    /// besides still 13; one without, less.
    #[test]
    fn a_lift_holds_level_13() {
        let mut edit = Edit {
            lift: Some(2.0),
            ..Edit::default()
        };
        assert_eq!(write_floor([&edit]), 13);
        assert!((LEVELS[2].holds)(&edit));
        edit.grain.roughness = 0.8;
        assert_eq!(write_floor([&Edit::default(), &edit]), 13);
        edit.lift = None;
        assert_eq!(write_floor([&edit]), 11);
    }

    /// An edit naming a look in a folder holds level 14, at any
    /// strength, and with a lift besides still 14; one naming a look at
    /// the top of the directory, or none, holds nothing of it.
    #[test]
    fn a_look_in_a_folder_holds_level_14() {
        use crate::look::LutChoice;
        let mut edit = Edit::default();
        edit.look_lut.lut = LutChoice::Named("portraits/warm".into());
        assert_eq!(write_floor([&edit]), 14);
        assert!((LEVELS[3].holds)(&edit));
        edit.look_lut.strength = 0.0;
        assert_eq!(write_floor([&edit]), 14);
        edit.lift = Some(1.0);
        assert_eq!(write_floor([&Edit::default(), &edit]), 14);
        edit.lift = None;
        for top in ["warm", "Neon.agx", "none"] {
            edit.look_lut.lut = LutChoice::from_name(top);
            assert_eq!(write_floor([&edit]), VERSION, "{top}");
        }
    }

    /// A stretch holds level 15 and a shear 16, each alone and the two
    /// together; a frame with only its tilts holds neither.
    /// The file's own render, on or off, holds level 17; an edit of a
    /// frame that carries none, or a DCP's tone curve, holds nothing.
    #[test]
    fn the_files_own_render_holds_level_17() {
        let mut edit = Edit {
            own_render: Some(true),
            ..Edit::default()
        };
        assert_eq!(write_floor([&edit]), 17);
        edit.own_render = Some(false);
        assert_eq!(write_floor([&edit]), 17);
        edit.own_render = None;
        edit.camera.tone_curve = true;
        edit.camera.profile = crate::camera::ProfileChoice::Named("Natural".into());
        assert!(write_floor([&edit]) < 17);
    }

    #[test]
    fn a_stretch_holds_level_15_and_a_shear_16() {
        let mut edit = Edit::default();
        edit.geometry.vertical = 10.0;
        assert_eq!(write_floor([&edit]), VERSION);
        edit.geometry.stretch = -8.0;
        assert_eq!(write_floor([&edit]), 15);
        assert!((LEVELS[4].holds)(&edit) && !(LEVELS[5].holds)(&edit));
        edit.geometry.shear = 2.0;
        assert_eq!(write_floor([&Edit::default(), &edit]), 16);
        edit.geometry.stretch = 0.0;
        assert_eq!(write_floor([&edit]), 16);
        assert!(!(LEVELS[4].holds)(&edit) && (LEVELS[5].holds)(&edit));
    }

    /// An edit whose crop may pass the picture's edge holds level 18,
    /// with a crop or without; one held on the picture holds nothing
    /// of it, whatever its crop.
    #[test]
    fn a_crop_past_the_edge_holds_level_18() {
        let mut edit = Edit::default();
        edit.geometry.past_edge = true;
        assert_eq!(write_floor([&edit]), 18);
        assert!((LEVELS[7].holds)(&edit));
        edit.lift = Some(1.0);
        assert_eq!(write_floor([&Edit::default(), &edit]), 18);
        edit.geometry.past_edge = false;
        edit.geometry.angle = 5.0;
        edit.geometry.crop = Some(crate::geometry::Crop::of([0.1, 0.1, 0.5, 0.5]));
        assert_eq!(write_floor([&edit]), 13);
    }

    /// An edit with the Negative section on holds its level, even
    /// at the section's defaults: an older build would show the
    /// negative as a negative. Off, it holds nothing, even with a
    /// base kept for when it goes back on. A slide on holds nothing
    /// either: Slide adds no stage, so an older build shows the
    /// identical picture.
    #[test]
    fn a_negative_on_holds_its_level_and_a_negative_off_holds_none() {
        let mut edit = Edit {
            negative: crate::Negative::on(crate::FilmType::ColorNegative),
            ..Default::default()
        };
        assert_eq!(write_floor([&edit]), NEGATIVE_LEVEL);
        assert!((LEVELS[8].holds)(&edit));
        edit.negative.base = [0.72, 0.41, 0.26];
        edit.negative.base_source = crate::BaseSource::Sampled;
        assert_eq!(write_floor([&edit]), NEGATIVE_LEVEL);
        edit.negative.enabled = false;
        assert_eq!(write_floor([&edit]), VERSION);
        assert!(!(LEVELS[8].holds)(&edit));
    }

    /// A slide with the section on holds nothing, while a black
    /// and white negative on holds the level: the slide's stage
    /// list is the off list step for step, the mono conversion is
    /// not.
    #[test]
    fn a_slide_on_holds_no_level_and_a_mono_negative_on_holds_it() {
        let slide = Edit {
            negative: crate::Negative::on(crate::FilmType::Slide),
            ..Default::default()
        };
        assert_eq!(write_floor([&slide]), VERSION);
        assert!(!(LEVELS[8].holds)(&slide));
        let mono = Edit {
            negative: crate::Negative::on(crate::FilmType::BlackWhiteNegative),
            ..Default::default()
        };
        assert_eq!(write_floor([&mono]), NEGATIVE_LEVEL);
        assert!((LEVELS[8].holds)(&mono));
    }
}
