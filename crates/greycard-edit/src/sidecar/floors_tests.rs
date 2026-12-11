//! A file says what may read it and what may write it (§724): a newer
//! build's file whose write floor is past this schema opens read-only
//! and is never written, by a save, a checked save, or a join; one whose
//! read floor is past it is refused; one with no floors is judged by its
//! states, as before them.

use super::*;
use crate::sync::{Stamp, join};
use crate::testing::{exposed, scratch};
use crate::{Error, VERSION};

fn read(json: &str) -> Result<Sidecar> {
    Sidecar::from_json(json, &Edit::default())
}

/// A file a build at schema 20 wrote: floors read 10, write `write`;
/// states at 20 with a field this build does not know and enum values
/// it does not know (a grain, a shape, a repair method, a lens choice,
/// a brush stroke's op, a component's mode, an aspect); meta; a turn;
/// a key at the top this build does not know.
fn schema_20(write: u32) -> String {
    let rest = serde_json::json!({
        "current": {
            "version": 20,
            "light": {"exposure": 0.5, "sparkle": 3.0},
            "grain": {"kind": "cinema", "amount": 20.0},
            "geometry": {"aspect": {"kind": "golden"}},
            "lens": {"chosen": "a_new_way"},
            "adjustments": [{
                "id": 1,
                "name": "One",
                "mask": {"components": [
                    {"mode": "xor", "shape": {"kind": "hologram", "depth": 2}},
                    {"shape": {"kind": "brush", "strokes": [{"points": [[0.1, 0.1]], "op": "smudge"}]}}
                ]}
            }],
            "retouch": {"patches": [{"id": 1, "method": "generate", "points": [[0.5, 0.5]]}]}
        },
        "id": "b",
        "parent": "a",
        "history": [{"version": 20, "light": {"exposure": 0.25}, "id": "a"}],
        "meta": {"rating": 3},
        "turn": 1,
        "constellations": ["a later build's own"],
    })
    .to_string();
    // Floors first, as every build that writes them writes them.
    format!(
        r#"{{"floors": {{"read": 10, "write": {write}}}, {}"#,
        &rest[1..]
    )
}

/// A file a build at schema 20 wrote, past this build's write floor,
/// opens with what this build knows of it, and read-only.
#[test]
fn a_newer_build_s_file_opens_read_only() {
    let s = read(&schema_20(20)).unwrap();
    assert!(s.read_only());
    assert_eq!(s.newer, Some(20));
    assert_eq!(s.current().light.exposure, 0.5);
    assert_eq!(s.history[0].edit().light.exposure, 0.25);
    assert_eq!(s.meta.rating, 3);
    assert_eq!(
        s.current().grain.kind,
        Default::default(),
        "an unknown value reads as the default"
    );
    assert_eq!(s.current().retouch.patches[0].method, Default::default());
    assert!(matches!(s.writable(), Err(Error::ReadOnly(20))));
}

/// A file whose write floor is this build's own is read and written as
/// any other: a later build that adds nothing this one would lose
/// leaves the floor where it was.
#[test]
fn a_file_at_our_write_floor_is_written() {
    let mut json: serde_json::Value = serde_json::from_str(&schema_20(VERSION)).unwrap();
    json["current"]["version"] = VERSION.into();
    json["history"][0]["version"] = VERSION.into();
    let s = read(&json.to_string());
    // Its unknown values are not read loosely: only a newer file's are.
    assert!(
        s.is_err(),
        "an unknown value in a file of this schema is refused, as ever"
    );
    let mut plain = Sidecar::default();
    plain.record(exposed(1.0));
    let json = plain.to_json();
    let back = read(&json).unwrap();
    assert!(!back.read_only());
    assert!(json.contains("\"floors\""));
}

/// Every file says its floors, this build's own, first.
#[test]
fn every_file_says_its_floors() {
    let s = Sidecar::default();
    let v: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
    assert_eq!(
        v["floors"],
        serde_json::json!({"read": VERSION, "write": VERSION})
    );
    assert!(
        s.to_json()
            .trim_start_matches(['{', ' ', '\n'])
            .starts_with("\"floors\"")
    );
}

/// A grain's Roughness away from its default, in any state of any line,
/// a snapshot's too, raises the file's write floor to 11, which a build
/// at 10 opens read-only, and leaves its states at schema 10 and the
/// read floor at 10, so that build still shows the picture. Without
/// one, the file is what it was. This build reads and writes either,
/// byte for byte.
#[test]
fn a_roughness_raises_the_write_floor_alone() {
    let rough = |e: &mut Edit| e.grain.roughness = 0.8;
    let mut plain = Sidecar::default();
    plain.record(exposed(1.0));
    assert_eq!(plain.floors(), Floors::OURS);
    let floors = |s: &Sidecar| {
        let v: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
        (v["floors"].clone(), v["current"]["version"].clone())
    };
    assert_eq!(
        floors(&plain),
        (serde_json::json!({"read": 10, "write": 10}), VERSION.into())
    );
    let mut in_current = plain.clone();
    let mut e = exposed(1.5);
    rough(&mut e);
    in_current.record(e);
    let mut in_history = in_current.clone();
    in_history.record(exposed(2.0));
    let mut in_snapshot = plain.clone();
    let mut e = exposed(0.5);
    rough(&mut e);
    in_snapshot.record(e);
    in_snapshot.take_snapshot("rough", 1);
    in_snapshot.record(exposed(2.0));
    for (how, s) in [
        ("current", &in_current),
        ("history", &in_history),
        ("snapshot", &in_snapshot),
    ] {
        assert_eq!(
            floors(s),
            (serde_json::json!({"read": 10, "write": 11}), VERSION.into()),
            "{how}"
        );
        let back = read(&s.to_json()).unwrap();
        assert!(!back.read_only(), "{how}");
        assert_eq!(back.to_json(), s.to_json(), "{how}");
    }
    const { assert!(Floors::KNOWN > VERSION) };
}

/// A Roughness in what the file does not write raises nothing: the
/// start of a frame nobody developed (a Lightroom XMP's or a default
/// preset's), with a rating beside it, is written at 10, and holds no
/// Roughness; its first recorded state that keeps the Roughness raises
/// the floor.
#[test]
fn a_roughness_only_in_the_start_raises_nothing() {
    let mut start = Edit::default();
    start.grain.roughness = 0.8;
    let mut s = Sidecar::starting_at(&start);
    s.meta.rating = 3;
    assert_eq!(s.current().grain.roughness, 0.8);
    assert_eq!(s.floors(), Floors::OURS);
    let json = s.to_json();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["floors"], serde_json::json!({"read": 10, "write": 10}));
    assert!(!json.contains("roughness"), "{json}");
    let mut e = start.clone();
    e.light.exposure = 0.5;
    s.record(e);
    assert_eq!(s.floors().write, 11);
}

/// A file whose read floor is past this build's schema is refused: it
/// holds what this build would read wrongly.
#[test]
fn a_read_floor_past_ours_is_refused() {
    let mut json: serde_json::Value = serde_json::from_str(&schema_20(20)).unwrap();
    json["floors"]["read"] = 20.into();
    assert!(matches!(read(&json.to_string()), Err(Error::Newer(20))));
}

/// A file with no floors is judged by its states, as before floors: one
/// past this schema is refused.
#[test]
fn a_file_with_no_floors_is_judged_by_its_states() {
    let mut json: serde_json::Value = serde_json::from_str(&schema_20(20)).unwrap();
    json.as_object_mut().unwrap().remove("floors");
    assert!(matches!(read(&json.to_string()), Err(Error::Newer(20))));
}

/// Nothing writes a read-only file: not a save, a checked save, a write
/// elsewhere, nor a step, a meta change, or a turn on it; the file on
/// disk is as the newer build left it.
#[test]
fn nothing_writes_a_newer_build_s_file() {
    let dir = scratch("floors-write");
    let raw = dir.join("IMG_0001.CR3");
    std::fs::write(&raw, b"raw").unwrap();
    let path = Sidecar::path_for(&raw);
    let text = schema_20(20);
    std::fs::write(&path, &text).unwrap();
    let mut s = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
    assert!(!s.record(exposed(2.0)), "a step is refused");
    s.meta.rating = 5;
    s.turn_by(1, Some(1.5));
    assert!(matches!(
        s.save_unchecked(&raw, Placement::Beside),
        Err(Error::ReadOnly(20))
    ));
    let stamp = Stamp {
        at: 1,
        host: "here".into(),
    };
    assert!(matches!(
        s.save_checked(&raw, Placement::Beside, &stamp),
        Err(Error::ReadOnly(20))
    ));
    let elsewhere = dir.join("copy.gcd");
    assert!(matches!(s.write_to(&elsewhere), Err(Error::ReadOnly(20))));
    assert!(!elsewhere.exists());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "left as it was"
    );
    greycard_core::testing::remove_dir_retry(&dir);
}

/// A copy this build wrote, saved over a newer build's file on disk:
/// the checked save finds the newer file and writes nothing over it. A
/// join with a newer copy is read-only too, and is not written.
#[test]
fn a_newer_file_on_disk_or_in_a_join_is_not_written_over() {
    let dir = scratch("floors-over");
    let raw = dir.join("IMG_0001.CR3");
    std::fs::write(&raw, b"raw").unwrap();
    let mut ours = Sidecar::default();
    ours.record(exposed(1.0));
    ours.save_unchecked(&raw, Placement::Beside).unwrap();
    let mut ours = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
    // A newer build saves the frame meanwhile.
    let path = Sidecar::path_for(&raw);
    let text = schema_20(20);
    std::fs::write(&path, &text).unwrap();
    ours.record(exposed(1.5));
    let stamp = Stamp {
        at: 2,
        host: "here".into(),
    };
    assert!(matches!(
        ours.save_checked(&raw, Placement::Beside, &stamp),
        Err(Error::ReadOnly(20))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let theirs = read(&text).unwrap();
    for joined in [join(&ours, &theirs), join(&theirs, &ours)] {
        assert!(joined.read_only());
        assert!(
            joined
                .clone()
                .save_unchecked(&raw, Placement::Beside)
                .is_err()
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    greycard_core::testing::remove_dir_retry(&dir);
}

/// A newer build's file in one place and this build's in the other,
/// both ways round: the newer is the frame's ([`Sidecar::find`]), so it
/// opens read-only and nothing is saved; and neither a save's clean-up
/// ([`Sidecar::drop_other`]) nor a move ([`Sidecar::settle`]) removes
/// it, nor one that will not read.
#[test]
fn a_newer_build_s_copy_in_the_other_place_is_never_removed() {
    for (newer_at, ours_at) in [
        (Placement::Beside, Placement::Folder),
        (Placement::Folder, Placement::Beside),
    ] {
        let dir = scratch("floors-places");
        let raw = dir.join("IMG_0001.CR3");
        std::fs::write(&raw, b"raw").unwrap();
        let mut ours = Sidecar::default();
        ours.record(exposed(1.0));
        ours.save_unchecked(&raw, ours_at).unwrap();
        let newer = Sidecar::path_in(&raw, newer_at);
        std::fs::create_dir_all(newer.parent().unwrap()).unwrap();
        let text = schema_20(20);
        std::fs::write(&newer, &text).unwrap();
        assert_eq!(Sidecar::find(&raw), Some(newer.clone()), "{newer_at:?}");
        let s = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
        assert!(s.read_only());
        Sidecar::drop_other(&raw, ours_at);
        assert_eq!(std::fs::read_to_string(&newer).unwrap(), text);
        assert_eq!(Sidecar::settle(&raw, ours_at).unwrap(), Settled::Kept);
        assert_eq!(Sidecar::settle(&raw, newer_at).unwrap(), Settled::Kept);
        assert_eq!(std::fs::read_to_string(&newer).unwrap(), text);
        assert!(Sidecar::path_in(&raw, ours_at).exists(), "ours left too");
        // One that will not parse is set aside, its bytes kept, and
        // stands in the way no more.
        std::fs::write(&newer, "{ not json").unwrap();
        Sidecar::drop_other(&raw, ours_at);
        assert!(!newer.exists());
        let bad = newer.with_file_name(format!(
            "{}.bad",
            newer.file_name().unwrap().to_string_lossy()
        ));
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{ not json");
        std::fs::write(&newer, "{ not json either").unwrap();
        assert_eq!(Sidecar::settle(&raw, ours_at).unwrap(), Settled::InPlace);
        assert!(!newer.exists() && Sidecar::path_in(&raw, ours_at).exists());
        greycard_core::testing::remove_dir_retry(&dir);
    }
}

/// Whether a copy is a newer build's is read from its head alone, and
/// what a copy is (ours, a newer build's, broken) is read again at each
/// ask: a newer build's file put in place of ours under the same length
/// is never taken for ours. A newer build's file cut off mid-write is a
/// newer build's, not broken.
#[test]
fn a_copy_s_verdict_is_read_fresh_and_floors_from_the_head() {
    let dir = scratch("floors-verdict");
    let raw = dir.join("IMG_0001.CR3");
    let path = Sidecar::path_for(&raw);
    std::fs::write(&path, schema_20(20)).unwrap();
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Kept);
    assert!(super::by_newer_build(&path));
    let mut ours = Sidecar::default();
    ours.record(exposed(1.0));
    let text = ours.to_json();
    std::fs::write(&path, &text).unwrap();
    assert!(!super::by_newer_build(&path));
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Ours);
    // Floors not at the head: a file from before floors, no newer's.
    std::fs::write(
        &path,
        r#"{"saved": 1, "floors": {"read": 10, "write": 20}}"#,
    )
    .unwrap();
    assert!(!super::by_newer_build(&path));
    std::fs::write(&path, "[1, 2").unwrap();
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Broken);
    // Ours, then a newer build's of the same length in its place.
    std::fs::write(&path, &text).unwrap();
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Ours);
    let newer = schema_20(20);
    let newer = format!("{newer:<width$}", width = text.len().max(newer.len()));
    std::fs::write(&path, &newer).unwrap();
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Kept);
    // A newer build's cut off mid-write.
    std::fs::write(&path, &schema_20(20)[..80]).unwrap();
    assert_eq!(Sidecar::copy_is(&path), crate::CopyIs::Kept);
    greycard_core::testing::remove_dir_retry(&dir);
}

/// A newer build saves the frame while this build holds it: the save
/// refuses, this copy's edit is kept beside the frame under the name
/// another writer's would be (`.other`), and the copy is read-only from
/// then, so nothing more is taken on it.
#[test]
fn a_save_over_a_newer_file_keeps_ours_beside_it_and_goes_read_only() {
    let dir = scratch("floors-aside");
    let raw = dir.join("IMG_0001.CR3");
    std::fs::write(&raw, b"raw").unwrap();
    let mut ours = Sidecar::default();
    ours.record(exposed(1.0));
    ours.save_unchecked(&raw, Placement::Beside).unwrap();
    let mut ours = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
    let path = Sidecar::path_for(&raw);
    let text = schema_20(20);
    std::fs::write(&path, &text).unwrap();
    assert!(ours.record(exposed(1.75)));
    let stamp = Stamp {
        at: 3,
        host: "here".into(),
    };
    let e = ours
        .save_checked_said(&raw, Placement::Beside, &stamp)
        .unwrap_err();
    assert!(matches!(e.error, Error::ReadOnly(20)));
    assert_eq!(e.asides.kept.len(), 1, "ours kept aside");
    let kept = Sidecar::read_as_file(&e.asides.kept[0]).unwrap();
    assert_eq!(kept.current().light.exposure, 1.75);
    assert!(e.asides.kept[0].to_string_lossy().ends_with(".other"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(ours.read_only());
    assert!(!ours.record(exposed(2.0)));
    greycard_core::testing::remove_dir_retry(&dir);
}

/// An edit with a Depth shape at `exposure`.
fn with_depth(exposure: f32) -> Edit {
    let mut edit = exposed(exposure);
    let mut a = crate::Adjustment::default();
    a.mask.components.push(crate::mask::Component {
        shape: crate::mask::Shape::DEPTH,
        ..Default::default()
    });
    edit.adjustments.push(a);
    edit
}

fn floors_of(s: &Sidecar) -> serde_json::Value {
    let v: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
    v["floors"].clone()
}

/// A file any of whose states holds a Depth shape is written with the
/// write floor of its level (§734: a new enum value raises the write
/// floor), first in the file where an older build reads its head; one
/// with none is written at the schema; and the floor follows the
/// content, back to the schema once no state holds the shape.
#[test]
fn a_depth_shape_raises_the_write_floor_while_a_state_holds_it() {
    let level = 12;
    let mut s = Sidecar::default();
    s.record(exposed(0.5));
    assert_eq!(
        floors_of(&s),
        serde_json::json!({"read": VERSION, "write": VERSION})
    );
    s.record(with_depth(0.7));
    assert_eq!(
        floors_of(&s),
        serde_json::json!({"read": VERSION, "write": level})
    );
    // Taken out of the current state, still held by the history.
    s.record(exposed(0.9));
    assert_eq!(floors_of(&s)["write"], level);
    // This build reads and writes its own file.
    let back = read(&s.to_json()).unwrap();
    assert!(!back.read_only());
    assert_eq!(back.history.len(), s.history.len());
    // No state holds it: the schema's floor again.
    s.clear_history();
    assert!(
        s.edits()
            .all(|e| crate::levels::write_floor([e]) == VERSION)
    );
    assert_eq!(floors_of(&s)["write"], VERSION);
}

/// An older build, at schema 10, reads such a file and never writes
/// it: its write floor is past that build's schema (the rule this
/// build kept until the levels, `floors.write > VERSION`), so the
/// shape it would read as `Unknown` and drop is never written away.
/// Its other states and its meta still read. Shown by that rule on the
/// file's head, as the older build's own head check reads it, and by
/// this build's read of a file a build past our level wrote.
#[test]
fn a_build_at_ten_reads_a_depth_file_and_never_writes_it() {
    let mut s = Sidecar::default();
    s.record(exposed(0.25));
    s.record(with_depth(0.5));
    s.meta.rating = 3;
    let text = s.to_json();
    let head: serde_json::Value = serde_json::from_str(&text).unwrap();
    let floors = Floors::read(&head["floors"]);
    assert!(floors.read <= VERSION, "it reads the file");
    assert!(floors.write > VERSION, "and never writes it");
    let dir = scratch("depth-floor");
    let path = dir.join("frame.gcd");
    std::fs::write(&path, &text).unwrap();
    assert!(!super::by_newer_build(&path), "ours to write");
    // A build past our level is to us what we are to a build at 10.
    let mut past: serde_json::Value = head.clone();
    past["floors"]["write"] = (crate::levels::KNOWN + 1).into();
    let theirs = read(&past.to_string()).unwrap();
    assert!(theirs.read_only());
    assert!(
        theirs
            .history
            .iter()
            .any(|h| h.edit().light.exposure == 0.25)
    );
    assert_eq!(theirs.meta.rating, 3);
    greycard_core::testing::remove_dir_retry(&dir);
}

/// A sidecar an earlier build of the Depth mask wrote, before Grain's
/// Roughness took level 11: its write floor 11, a state at 10 holding a
/// Depth shape.
const DEPTH_AT_11: &str = r#"{"floors": {"read": 10, "write": 11}, "current": {"version": 10, "id": "b", "parent": "a", "light": {"exposure": 0.5}, "adjustments": [{"id": 1, "name": "Far", "mask": {"components": [{"shape": {"kind": "depth", "near": 0.6, "far": 1.0, "near_feather": 0.1, "far_feather": 0.0}}]}}]}, "history": [{"version": 10, "id": "a", "light": {"exposure": 0.25}}], "meta": {"rating": 2}}"#;

/// Such a file is this build's: it knows level 11 and the shape, so it
/// opens the file to write, reads the shape whole, and writes it back
/// at the shape's level, 12, which a build at 11 then opens read-only.
#[test]
fn a_depth_file_an_earlier_build_wrote_at_11_is_written_at_12() {
    let depth = crate::mask::Shape::Depth {
        near: 0.6,
        far: 1.0,
        near_feather: 0.1,
        far_feather: 0.0,
    };
    let s = read(DEPTH_AT_11).unwrap();
    assert!(!s.read_only());
    assert_eq!(s.newer, None);
    assert_eq!(s.current().adjustments[0].mask.components[0].shape, depth);
    assert_eq!(s.history[0].edit().light.exposure, 0.25);
    assert_eq!(floors_of(&s), serde_json::json!({"read": 10, "write": 12}));
    // Through the disk: loaded, a step recorded, and saved.
    let dir = scratch("depth-at-11");
    let raw = dir.join("IMG_0001.CR3");
    std::fs::write(&raw, b"raw").unwrap();
    let path = Sidecar::path_for(&raw);
    std::fs::write(&path, DEPTH_AT_11).unwrap();
    assert!(!super::by_newer_build(&path), "ours to write");
    let mut s = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
    let mut e = s.current().clone();
    e.light.exposure = 0.75;
    assert!(s.record(e));
    s.save_unchecked(&raw, Placement::Beside).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let head: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(head["floors"], serde_json::json!({"read": 10, "write": 12}));
    let back = Sidecar::load(&raw, &Edit::default()).unwrap().unwrap();
    assert_eq!(
        back.current().adjustments[0].mask.components[0].shape,
        depth
    );
    assert_eq!(back.current().light.exposure, 0.75);
    greycard_core::testing::remove_dir_retry(&dir);
}

/// A file a state of which carries a frame's lift (`Edit::lift`) is
/// written at the lift's level, 13; a build that knows only 12 opens it
/// read-only, never writing the lift away. This build reads and writes
/// it, the lift kept.
#[test]
fn a_lift_file_is_written_at_13_and_read_only_to_a_build_at_12() {
    let mut lifted = exposed(0.3);
    lifted.lift = Some(2.0);
    let mut s = Sidecar::default();
    s.record(lifted);
    assert_eq!(
        floors_of(&s),
        serde_json::json!({"read": VERSION, "write": 13})
    );
    let back = read(&s.to_json()).unwrap();
    assert!(!back.read_only());
    assert_eq!(back.current().lift, Some(2.0));
    // A build at 12 opens a file read-only whose write floor passes 12.
    let head: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
    let floors = Floors::read(&head["floors"]);
    assert!(floors.write > 12, "a build at 12 never writes it");
    assert!(floors.read <= VERSION, "and still reads it");
}

/// An edit naming `look` at `exposure`.
fn with_look(exposure: f32, look: &str) -> Edit {
    let mut edit = exposed(exposure);
    edit.look_lut.lut = crate::look::LutChoice::Named(look.into());
    edit
}

/// A file a state of which names a look in a folder of the look
/// directory is written at level 14, the state current, in the history,
/// or a snapshot's: a build at 13 opens it read-only, as 0.13.1, which
/// refuses the name and would show the frame without its look, opens
/// any file past its schema. This build reads and writes it, the name
/// kept.
#[test]
fn a_look_in_a_folder_is_written_at_14_and_read_only_to_a_build_at_13() {
    let mut s = Sidecar::default();
    s.record(with_look(0.3, "portraits/warm"));
    assert_eq!(
        floors_of(&s),
        serde_json::json!({"read": VERSION, "write": 14})
    );
    let back = read(&s.to_json()).unwrap();
    assert!(!back.read_only());
    assert!(back.current().look_lut.names("portraits/warm"));
    assert_eq!(back.to_json(), s.to_json());
    // Out of the current state, still held by the history, then by a
    // snapshot alone.
    s.take_snapshot("warm", 1);
    s.record(with_look(0.4, "warm"));
    assert_eq!(floors_of(&s)["write"], 14);
    s.clear_history();
    assert_eq!(floors_of(&s)["write"], 14, "the snapshot holds it");
    // A build at 13 never writes it, and still reads it; shown as this
    // build reads a file a level past its own.
    let head: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
    let floors = Floors::read(&head["floors"]);
    assert!(floors.write > 13, "a build at 13 never writes it");
    assert!(floors.read <= VERSION, "and still reads it");
    let mut past = head.clone();
    past["floors"]["write"] = (crate::levels::KNOWN + 1).into();
    let theirs = read(&past.to_string()).unwrap();
    assert!(theirs.read_only());
    assert!(theirs.current().look_lut.names("warm"));
}

/// A look at the top of the directory raises nothing: the file is
/// written at the schema's floors, and reads and writes back byte for
/// byte, as every file named its look before looks had folders.
#[test]
fn a_look_at_the_top_keeps_the_file_as_it_was() {
    let mut s = Sidecar::default();
    s.record(with_look(0.3, "Neon"));
    let text = s.to_json();
    assert_eq!(
        floors_of(&s),
        serde_json::json!({"read": VERSION, "write": VERSION})
    );
    assert!(text.contains(r#""lut": "Neon""#), "{text}");
    assert_eq!(read(&text).unwrap().to_json(), text);
}
