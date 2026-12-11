use super::*;

#[test]
fn a_field_starts_on_the_number_alone() {
    assert_eq!(editable("+0.4 EV"), "0.4");
    assert_eq!(editable("-0.25 EV"), "-0.25");
    assert_eq!(editable("+12"), "12");
    assert_eq!(editable("-12%"), "-12");
    assert_eq!(editable("35%"), "35");
    assert_eq!(editable("1.5"), "1.5");
    assert_eq!(editable("1.50x"), "1.50");
    assert_eq!(editable("5600 K"), "5600");
    assert_eq!(editable("+1.5\u{2030}"), "1.5");
    assert_eq!(editable("123.4\u{b0}"), "123.4");
    assert_eq!(editable("auto 0.75"), "0.75");
    assert_eq!(editable("auto"), "");
    assert_eq!(editable(""), "");
}

#[test]
fn a_typed_number_is_read_in_the_shown_unit_and_clamped() {
    // Exposure: shown as it is, in stops.
    assert_eq!(parse("0.5", 1.0, -5.0, 5.0), Some(0.5));
    assert_eq!(parse("+0.5 EV", 1.0, -5.0, 5.0), Some(0.5));
    assert_eq!(parse("-1,25", 1.0, -5.0, 5.0), Some(-1.25));
    assert_eq!(parse("\u{2212}2", 1.0, -5.0, 5.0), Some(-2.0));
    // Outside the range: clamped, not refused.
    assert_eq!(parse("9", 1.0, -5.0, 5.0), Some(5.0));
    assert_eq!(parse("-9", 1.0, -5.0, 5.0), Some(-5.0));
    // A percent: 40 is 0.4 of a 0 to 1 value.
    assert_eq!(parse("40", 100.0, 0.0, 1.0), Some(0.4));
    assert_eq!(parse("40%", 100.0, 0.0, 1.0), Some(0.4));
    assert_eq!(parse("-150", 100.0, -1.0, 1.0), Some(-1.0));
    // A multiplier, as a log slider shows it, with or without its x.
    assert_eq!(parse("1.5", 1.0, 0.5, 2.0), Some(1.5));
    assert_eq!(parse("x1.5", 1.0, 0.5, 2.0), Some(1.5));
    assert_eq!(parse("1.5x", 1.0, 0.5, 2.0), Some(1.5));
    assert_eq!(parse("0.1", 1.0, 0.5, 2.0), Some(0.5));
    // A leading point.
    assert_eq!(parse(".5", 1.0, -5.0, 5.0), Some(0.5));
}

#[test]
fn what_is_not_a_number_is_refused() {
    assert_eq!(parse("abc", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("  ", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("+", 1.0, -5.0, 5.0), None);
    assert_eq!(parse(".", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("ev 2", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("1.2.3", 1.0, -5.0, 5.0), None);
    assert_eq!(parse("1 2", 1.0, -5.0, 5.0), None);
    // A scale of nothing: a black-and-white weight at a strength
    // of 0 reads 0 whatever the weight, and cannot be typed.
    assert_eq!(parse("1", 0.0, -1.0, 1.0), None);
}

/// Every slider says how its reading scales its value, and says
/// it truly: where the text rounds the slider's own value times a
/// factor, the slider's `scale` is that factor (1 when it has
/// none). A slider whose text is someone else's reading must
/// carry a `scale` of its own.
#[test]
fn every_slider_scale_matches_its_text() {
    let dir = std::path::Path::new(greycard_slint::PANEL_DIR);
    let (mut checked, mut indirect) = (0, 0);
    for file in std::fs::read_dir(dir).expect("the panel's sources") {
        let path = file.expect("a panel source").path();
        if path.extension().is_none_or(|e| e != "slint") {
            continue;
        }
        // A Windows checkout ends its lines in CRLF.
        let source = std::fs::read_to_string(&path)
            .expect("a panel source reads")
            .replace("\r\n", "\n");
        for (at, _) in source.match_indices("EditSlider {") {
            let body = block(&source[at + "EditSlider {".len()..]);
            let value = field(body, "value <=> root.").expect("a slider's value");
            let text = field(body, "text: ").expect("a slider's text");
            let scale = field(body, "scale: ");
            let own = format!("round(root.{value}");
            let factor = text.find(&own).map(|i| {
                let after = &text[i + own.len()..];
                match after.strip_prefix(" * ") {
                    None => 1.0,
                    Some(after) => {
                        let (times, after) = leading_number(after);
                        match after.strip_prefix(") / ") {
                            Some(over) => times / leading_number(over).0,
                            None => times,
                        }
                    }
                }
            });
            let name = path.file_name().unwrap().to_string_lossy();
            match factor {
                Some(f) => match scale {
                    Some(s) => assert_eq!(
                        s.parse::<f32>().ok(),
                        Some(f),
                        "{name}: {value}'s scale {s} against its text {text}"
                    ),
                    None => assert_eq!(f, 1.0, "{name}: {value} needs a scale of {f}"),
                },
                None => {
                    // A reading made from another property: listed
                    // here, text and scale both, so a change to
                    // either fails until it is looked at.
                    let (_, want_text, want_scale) = INDIRECT
                        .iter()
                        .find(|(v, _, _)| *v == value)
                        .unwrap_or_else(|| {
                            panic!("{name}: {value}'s text {text} is not its own; list it")
                        });
                    assert!(
                        text.contains(want_text),
                        "{name}: {value}'s text {text} no longer reads {want_text}"
                    );
                    assert_eq!(scale, *want_scale, "{name}: {value}'s scale");
                    assert!(
                        value != "bw-weight"
                            || source.contains(
                                "property <float> bw-applied: root.bw-weight * root.bw-strength;"
                            ),
                        "the weight's reading is no longer weight times strength"
                    );
                    indirect += 1;
                }
            }
            checked += 1;
        }
    }
    assert!(checked > 60, "only {checked} sliders found");
    assert_eq!(indirect, INDIRECT.len(), "a listed slider is gone");
}

/// The sliders whose reading goes through another property: the
/// value, the property the text reads, the slider's scale. The
/// weight reads the grey's move, weight times strength, so it goes
/// back over the strength; the strength reads its own value in
/// hundredths, and the tint's hue its own value from Rust, one to
/// one.
const INDIRECT: [(&str, &str, Option<&str>); 3] = [
    (
        "bw-weight",
        "round(root.bw-applied * 100) / 100",
        Some("root.bw-strength"),
    ),
    ("bw-strength", "root.bw-strength-cents", None),
    ("tint-hue", "root.tint-hue-text", None),
];

/// The exposure's value typed in the window: a click on the
/// reading, the number, Enter. It sets the value, fires the
/// slider's change once, and the save that follows records one
/// step. Escape and a text that is no number leave the value as
/// it was and fire nothing; a number past the range is clamped.
/// Enter and Escape both hand the keys back to the window.
#[test]
fn a_number_typed_into_a_slider_sets_it_as_a_drag_would() {
    use crate::testing;
    use slint::platform::Key;
    use std::cell::Cell;
    use std::rc::Rc;

    let app = testing::window(1);
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 950.0));
    let (state, _worker) = testing::state_for(&app, testing::folder(1));
    app.invoke_select(0);
    assert_eq!(state.borrow().current, Some(0));

    // The window's own handling of a change, counted.
    let changes = Rc::new(Cell::new(0));
    {
        let (changes, state, app_weak) = (changes.clone(), state.clone(), app.as_weak());
        app.on_view_changed(move || {
            changes.set(changes.get() + 1);
            crate::panel::edit::schedule_save(&mut state.borrow_mut(), app_weak.clone());
        });
    }
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(
            crate::panel::edit::SAVE_MS + 100,
        ));
        slint::platform::update_timers_and_animations();
    };
    settle();
    let states = || state.borrow().sidecars[0].states();
    let before = states();
    let done = || app.global::<Typing>().get_done();
    let open_field = || {
        let (at, size) = testing::slider_field(&app, EXPOSURE);
        testing::click(&app, at.x + size.width / 2.0, at.y + size.height / 2.0);
    };

    open_field();
    testing::type_text(&app, "0.5");
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 0.5);
    assert_eq!(changes.get(), 1, "one change");
    assert_eq!(done(), 1, "the keys handed back");
    settle();
    assert_eq!(states(), before + 1, "one history step");
    assert_eq!(
        state.borrow().sidecars[0].current().look().light.exposure,
        0.5
    );
    // The window's keys work again: Tab puts the panels away and
    // brings them back.
    assert!(!app.get_left_hidden());
    testing::press(&app, Key::Tab);
    assert!(app.get_left_hidden(), "Tab reached the window");
    testing::press(&app, Key::Tab);
    assert!(!app.get_left_hidden());

    // Escape: nothing typed counts.
    open_field();
    testing::type_text(&app, "3");
    testing::press(&app, Key::Escape);
    assert_eq!(app.get_exposure(), 0.5);
    assert_eq!(changes.get(), 1);
    assert_eq!(done(), 2);

    // Not a number: the same.
    open_field();
    testing::type_text(&app, "abc");
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 0.5);
    assert_eq!(changes.get(), 1);
    settle();
    assert_eq!(states(), before + 1);

    // Past the range: the end of it.
    open_field();
    testing::type_text(&app, "9");
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 5.0);
    assert_eq!(changes.get(), 2);
    settle();
    assert_eq!(states(), before + 2);

    // Enter on the reading untouched: the reading is rounded, and
    // reading it back would move the value. Nothing happens.
    app.set_exposure(0.4437);
    open_field();
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 0.4437);
    assert_eq!(changes.get(), 2, "no change for the reading as it was");
    // Typed over with the reading's own number, the same: it is
    // the text that is compared.
    open_field();
    testing::type_text(&app, "0.44");
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 0.4437);
    assert_eq!(changes.get(), 2);
    // Any other number is set.
    open_field();
    testing::type_text(&app, "0.45");
    testing::press(&app, Key::Return);
    assert_eq!(app.get_exposure(), 0.45);
    assert_eq!(changes.get(), 3);
}

/// A field open when its section goes, with a tab, a click on a
/// tab: the field closes and the window's keys work at once.
#[test]
fn a_field_taken_away_while_open_hands_the_keys_back() {
    use crate::testing;
    use std::cell::RefCell;
    use std::rc::Rc;

    let app = testing::window(1);
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 950.0));
    let (_state, _worker) = testing::state_for(&app, testing::folder(1));
    app.invoke_select(0);
    let keys = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let keys = keys.clone();
        app.on_meta_key(move |k| {
            keys.borrow_mut().push(k.to_string());
            true
        });
    }

    // A tab switched by a click on it.
    let (at, size) = testing::slider_field(&app, EXPOSURE);
    testing::click(&app, at.x + size.width / 2.0, at.y + size.height / 2.0);
    testing::type_text(&app, "1");
    assert!(keys.borrow().is_empty(), "typed into the field");
    testing::click_panel_tab(&app, "Crop");
    assert_eq!(app.get_panel_tab(), "Crop");
    testing::press(&app, "3");
    assert_eq!(*keys.borrow(), ["3"], "the rating key reached the window");
    assert_eq!(app.get_exposure(), 0.0, "nothing typed counted");

    // A tab switched from elsewhere, the field's section gone
    // under it with nothing clicked.
    app.set_panel_tab("Develop".into());
    let (at, size) = testing::slider_field(&app, EXPOSURE);
    testing::click(&app, at.x + size.width / 2.0, at.y + size.height / 2.0);
    testing::type_text(&app, "1");
    assert_eq!(keys.borrow().len(), 1);
    app.set_panel_tab("Retouch".into());
    testing::press(&app, "4");
    assert_eq!(*keys.borrow(), ["3", "4"]);
    assert_eq!(app.get_exposure(), 0.0);
}

/// Every slider names its line of the one table of steps (a slider
/// whose units change, one line for each), and the table has every
/// line some slider names.
#[test]
fn every_slider_takes_its_steps_from_the_table() {
    let dir = std::path::Path::new(greycard_slint::PANEL_DIR);
    let controls = std::fs::read_to_string(dir.parent().unwrap().join("kit/slider.slint"))
        .expect("the slider's source")
        .replace("\r\n", "\n");
    let at = controls.find("export global Steps {").expect("the table");
    let table = block(&controls[at + "export global Steps {".len()..]);
    let lines: Vec<&str> = table
        .lines()
        .filter_map(|l| l.trim().strip_prefix("out property <Nudge> "))
        .map(|l| l.split(':').next().unwrap())
        .collect();
    let mut named = std::collections::BTreeSet::new();
    let mut checked = 0;
    for file in std::fs::read_dir(dir).expect("the panel's sources") {
        let path = file.expect("a panel source").path();
        if path.extension().is_none_or(|e| e != "slint") {
            continue;
        }
        let source = std::fs::read_to_string(&path)
            .expect("a panel source reads")
            .replace("\r\n", "\n");
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        for (at, _) in source.match_indices("EditSlider {") {
            let body = block(&source[at + "EditSlider {".len()..]);
            let steps = field(body, "steps: ")
                .unwrap_or_else(|| panic!("{name}: a slider without its steps"));
            let each: Vec<&str> = steps
                .split("Steps.")
                .skip(1)
                .map(|s| {
                    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                        .next()
                        .unwrap()
                })
                .collect();
            assert!(
                !each.is_empty(),
                "{name}: steps not from the table: {steps}"
            );
            for steps in each {
                assert!(lines.contains(&steps), "{name}: no line {steps}");
                named.insert(steps.to_string());
            }
            checked += 1;
        }
    }
    assert!(checked > 60, "only {checked} sliders found");
    let idle: Vec<_> = lines.iter().filter(|l| !named.contains(**l)).collect();
    assert!(idle.is_empty(), "no slider takes {idle:?}");
}

/// The window, a frame open on the Develop tab, and the exposure
/// slider focused by a press on its label, which moves nothing.
fn exposure_focused() -> (
    App,
    std::rc::Rc<crate::Shared>,
    std::rc::Rc<crate::worker::Worker>,
) {
    use crate::testing;
    let app = testing::window(3);
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 950.0));
    let (state, worker) = testing::state_for(&app, testing::folder(3));
    app.invoke_select(0);
    focus_slider(&app, EXPOSURE);
    assert_eq!(app.get_exposure(), 0.0, "the press moved nothing");
    (app, state, worker)
}

/// The exposure slider's id.
const EXPOSURE: &str = "LightSection::exposure";

/// A press on the label of the slider `id`: focus, no jump.
fn focus_slider(app: &App, id: &str) {
    let (x, y) = crate::testing::slider_label(app, id);
    crate::testing::click(app, x, y);
}

fn shifted(app: &App, key: impl Into<slint::SharedString>) {
    use slint::platform::{Key, WindowEvent};
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    crate::testing::press(app, key);
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

/// Up and plus nudge the exposure by a tenth of a stop, Shift by a
/// third; Down, minus and the other arrows the same ways. Each is
/// one change of the slider, as a step of a drag is.
#[test]
fn a_focused_slider_is_nudged_by_its_steps() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, _state, _worker) = exposure_focused();
    let changes = std::rc::Rc::new(std::cell::Cell::new(0));
    {
        let changes = changes.clone();
        app.on_view_changed(move || changes.set(changes.get() + 1));
    }
    press(&app, Key::UpArrow);
    assert!(near(app.get_exposure(), 0.1), "{}", app.get_exposure());
    press(&app, "+");
    assert!(near(app.get_exposure(), 0.2), "{}", app.get_exposure());
    shifted(&app, Key::UpArrow);
    assert!(
        near(app.get_exposure(), 0.2 + 1.0 / 3.0),
        "{}",
        app.get_exposure()
    );
    assert_eq!(changes.get(), 3);
    // Shift is the arrows' alone: with plus and minus, the small
    // step, since on some boards Shift makes them other keys.
    shifted(&app, "+");
    assert!(
        near(app.get_exposure(), 0.3 + 1.0 / 3.0),
        "{}",
        app.get_exposure()
    );
    shifted(&app, "_");
    assert!(
        near(app.get_exposure(), 0.2 + 1.0 / 3.0),
        "{}",
        app.get_exposure()
    );
    assert_eq!(changes.get(), 5);
    shifted(&app, Key::DownArrow);
    press(&app, "-");
    press(&app, "=");
    press(&app, Key::LeftArrow);
    assert!(near(app.get_exposure(), 0.1), "{}", app.get_exposure());
    press(&app, Key::RightArrow);
    assert!(near(app.get_exposure(), 0.2), "{}", app.get_exposure());
    assert_eq!(changes.get(), 10);
    // Held at its end, it stays there.
    app.set_exposure(4.95);
    shifted(&app, Key::UpArrow);
    assert_eq!(app.get_exposure(), 5.0);
}

/// A drag of the handle leaves its press value smoothly: inside
/// the dead zone nothing moves, and the first step past it moves
/// the value by the step's distance past the zone, not the zone's
/// width as well. Shift held moves it a tenth as far, and pressed
/// or let go mid-drag the value carries on from where it is.
#[test]
fn a_drag_starts_smoothly_and_shift_makes_it_fine() {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let (app, _state, _worker) = exposure_focused();
    let (at, size) = crate::testing::by_id(&app, EXPOSURE);
    let y = std::cell::Cell::new(at.y + size.height / 2.0);
    // On the track, well left of the handle at zero.
    let x0 = at.x + size.width * 0.35;
    let pointer = |kind: &str, x: f32| {
        let position = slint::LogicalPosition::new(x, y.get());
        let button = PointerEventButton::Left;
        app.window().dispatch_event(match kind {
            "down" => WindowEvent::PointerPressed { position, button },
            "up" => WindowEvent::PointerReleased { position, button },
            _ => WindowEvent::PointerMoved { position },
        });
    };
    let shift = |down: bool| {
        let text = Key::Shift.into();
        app.window().dispatch_event(if down {
            WindowEvent::KeyPressed { text }
        } else {
            WindowEvent::KeyReleased { text }
        });
    };
    // A click on the track jumps the handle there.
    pointer("move", x0);
    pointer("down", x0);
    pointer("up", x0);
    let v0 = app.get_exposure();
    assert!(v0 < -0.5, "the click jumped the value: {v0}");
    // Not a double click.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    // The focus scrolled the panel: where the slider is now.
    let (at, size) = crate::testing::by_id(&app, EXPOSURE);
    y.set(at.y + size.height / 2.0);
    pointer("move", x0);

    // Grabbed where it now sits: a press and a move inside the
    // zone move nothing.
    pointer("down", x0);
    pointer("move", x0 + 3.0);
    assert_eq!(app.get_exposure(), v0, "inside the dead zone");
    pointer("move", x0 + 5.0);
    let v1 = app.get_exposure();
    pointer("move", x0 + 25.0);
    let v2 = app.get_exposure();
    // A pixel of the track, in the value, from twenty of them.
    let px = (v2 - v1) / 20.0;
    assert!(px > 0.0, "the drag moved nothing");
    assert!(
        (v1 - v0 - px).abs() < 1e-4,
        "the first step past the zone moved {} px",
        (v1 - v0) / px
    );
    // Shift: a tenth as far, from where the value is.
    shift(true);
    pointer("move", x0 + 45.0);
    let v3 = app.get_exposure();
    assert!((v3 - v2 - 2.0 * px).abs() < 1e-4, "{}", (v3 - v2) / px);
    // Let go: full speed again, from there.
    shift(false);
    pointer("move", x0 + 55.0);
    let v4 = app.get_exposure();
    assert!((v4 - v3 - 10.0 * px).abs() < 1e-4, "{}", (v4 - v3) / px);
    // Past the end and back: where it left.
    let past = at.x + size.width + 50.0;
    pointer("move", past);
    assert_eq!(app.get_exposure(), 5.0);
    pointer("move", x0 + 55.0);
    assert!(
        (app.get_exposure() - v4).abs() < 1e-4,
        "{}",
        app.get_exposure()
    );
    // Past it again, then Shift: fine from the end, not pinned there.
    pointer("move", past);
    shift(true);
    pointer("move", past - 10.0);
    let v5 = app.get_exposure();
    assert!((v5 - (5.0 - px)).abs() < 1e-4, "{}", (5.0 - v5) / px);
    shift(false);
    pointer("up", past - 10.0);
}

/// Period focuses the next slider down, comma the one above; the
/// arrows then move the one focused and no other.
#[test]
fn comma_and_period_move_the_focus_between_sliders() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, _state, _worker) = exposure_focused();
    press(&app, ".");
    press(&app, Key::UpArrow);
    assert_eq!(app.get_exposure(), 0.0, "the exposure let go");
    assert!(
        near(app.get_contrast(), 2f32.powf(0.02)),
        "the contrast took the keys: {}",
        app.get_contrast()
    );
    press(&app, ".");
    press(&app, Key::UpArrow);
    assert!(near(app.get_highlights(), 0.05), "{}", app.get_highlights());
    press(&app, ",");
    press(&app, ",");
    press(&app, Key::UpArrow);
    assert!(near(app.get_exposure(), 0.1), "back on the exposure");
    assert!(near(app.get_highlights(), 0.05));
    assert!(near(app.get_contrast(), 2f32.powf(0.02)));
}

/// Midtones is one row of the Light section, between Highlights
/// and Shadows and read as they are; a step of it sets the edit's
/// midtones and records one history step named as its neighbors'
/// are; a double-click puts it back to zero, one more step.
#[test]
fn midtones_sits_between_highlights_and_shadows_and_is_one_step() {
    use crate::testing;
    use slint::platform::Key;
    let app = testing::window(1);
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 950.0));
    let (state, _worker) = testing::state_for(&app, testing::folder(1));
    app.invoke_select(0);
    app.set_collapsed_wb(true);
    {
        let (state, app_weak) = (state.clone(), app.as_weak());
        app.on_view_changed(move || {
            crate::panel::edit::schedule_save(&mut state.borrow_mut(), app_weak.clone());
        });
    }
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(
            crate::panel::edit::SAVE_MS + 100,
        ));
        slint::platform::update_timers_and_animations();
    };
    settle();
    // The Light section scrolled into view, by its shadows
    // slider, so highlights and midtones above it are in view
    // too: Negative above the section pushes it out of the
    // first view, and the panel builds only what is in view.
    testing::by_id(&app, "LightSection::shadows-slider");
    let sliders = slider_values(&app);
    let row = |id: &str| {
        let rows: Vec<_> = sliders.iter().filter(|s| s.0 == id).collect();
        assert_eq!(rows.len(), 1, "{id}: {rows:?}");
        rows[0].clone()
    };
    let (high, mid, shadows) = (
        row("LightSection::highlights-slider"),
        row(MIDTONES),
        row("LightSection::shadows-slider"),
    );
    assert!(
        high.2 < mid.2 && mid.2 < shadows.2,
        "{high:?} {mid:?} {shadows:?}"
    );
    assert_eq!(mid.1, high.1, "read as its neighbor is at zero");

    let states = || state.borrow().sidecars[0].states();
    let current = || state.borrow().sidecars[0].current().clone();
    let before = states();
    let was = current();
    focus_slider(&app, MIDTONES);
    testing::press(&app, Key::UpArrow);
    assert!(near(app.get_midtones(), 0.05), "{}", app.get_midtones());
    settle();
    assert_eq!(states(), before + 1, "one history step");
    let now = current();
    assert!(near(now.look().light.tone.midtones, 0.05));
    assert_eq!(now.look().light.tone.highlights, 0.0);
    assert_eq!(now.look().light.tone.shadows, 0.0);
    assert_eq!(
        greycard_edit::history::describe(&was, &now, &[]),
        "Midtones +0.05"
    );
    assert_eq!(row_value(&app, MIDTONES), "+0.05 EV");

    // A double-click on it: back to zero, one more step.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    let (x, y) = testing::slider_label(&app, MIDTONES);
    testing::click(&app, x, y);
    testing::click(&app, x, y);
    assert_eq!(app.get_midtones(), 0.0);
    settle();
    assert_eq!(states(), before + 2);
    assert_eq!(current().look().light.tone.midtones, 0.0);
}

/// The midtones slider's id.
const MIDTONES: &str = "LightSection::midtones-slider";

/// The value of the slider `id` as a screen reader has it.
fn row_value(app: &App, id: &str) -> String {
    slider_values(app)
        .into_iter()
        .find(|s| s.0 == id)
        .map(|s| s.1)
        .unwrap_or_default()
}

/// The window's sliders by their ids, and each one's value as a
/// screen reader has it, its top, and its height.
fn slider_values(app: &App) -> Vec<(String, String, f32, f32)> {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(0.0, 0.0),
        });
    ElementQuery::from_root(app)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Slider)
        .find_all()
        .into_iter()
        .map(|e| {
            (
                e.id().unwrap_or_default().to_string(),
                e.accessible_value().unwrap_or_default().to_string(),
                e.absolute_position().y,
                e.size().height,
            )
        })
        // The query can return a slider more than once: each once.
        .fold(Vec::new(), |mut all, s| {
            if !all.contains(&s) {
                all.push(s);
            }
            all
        })
}

/// The slider Up moves, and where it is: found by the value that
/// changed, then put back with Down.
fn focused_slider(app: &App) -> (String, f32, f32) {
    use crate::testing::press;
    use slint::platform::Key;
    let before = slider_values(app);
    press(app, Key::UpArrow);
    let after = slider_values(app);
    press(app, Key::DownArrow);
    let moved = after
        .into_iter()
        .find(|a| !before.iter().any(|b| b.0 == a.0 && b.1 == a.1))
        .expect("a slider took the arrow");
    (moved.0, moved.2, moved.2 + moved.3)
}

/// The panel's view, top and foot, in the window.
fn panel_view(app: &App) -> (f32, f32) {
    let view = i_slint_backend_testing::ElementHandle::find_by_element_id(app, "App::panel-view")
        .next()
        .unwrap();
    let (at, size) = (view.absolute_position(), view.size());
    (at.y, at.y + size.height)
}

/// Period down the Develop tab: the panel scrolls so that each
/// slider reached is in its view. A section opening above the
/// focused one keeps it in view; the wheel taking it out of view
/// hands the keys to the window rather than to nobody.
#[test]
fn a_slider_reached_by_a_key_is_scrolled_into_view() {
    use crate::testing::press;
    use slint::platform::Key;
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1000));
        slint::platform::update_timers_and_animations();
    };
    let (app, state, _worker) = exposure_focused();
    app.set_collapsed_wb(true);
    settle();
    let (top, bottom) = panel_view(&app);
    // The exposure near the view's foot: Negative pushed Light
    // down the panel, and the scroll that finds the exposure
    // leaves it mid-view, so the walk would go many sliders
    // down before the panel first scrolls, with the white
    // balance's header long out of view above the slider it
    // reaches. Staged at the foot, the walk scrolls on its
    // second step and that header is still in view for the
    // click below. Scrolling up to it after the walk would
    // take the focused slider out of view and the keys with
    // it. Two steps, not one: a slider is 28 px, so staged
    // with its foot 48 px above the view's, the first step
    // stays in view and the second scrolls, and the comma
    // walk back leaves the exposure's foot 64 px above the
    // view's, clear of the wheel's place 40 px above it
    // below. One step would leave the exposure over that
    // place, and a wheel over the focused slider moves the
    // slider instead of the panel.
    let exposure = slider_values(&app)
        .into_iter()
        .find(|s| s.0 == EXPOSURE)
        .expect("the exposure's slider");
    app.set_panel_scroll(app.get_panel_scroll() + ((bottom - 48.0) - (exposure.2 + exposure.3)));
    settle();
    let start = app.get_panel_scroll();
    let mut steps = 0;
    while steps < 30 && app.get_panel_scroll() >= start {
        steps += 1;
        press(&app, ".");
        let (label, y0, y1) = focused_slider(&app);
        assert!(
            y0 >= top && y1 <= bottom,
            "{label} at {y0}..{y1}, the view {top}..{bottom}"
        );
    }
    assert!(
        app.get_panel_scroll() < start,
        "the walk never left the first view"
    );
    // The white balance opened above it by a click on its header:
    // the slider is pushed down past the view's foot, and the
    // panel follows it.
    let (label, _, _) = focused_slider(&app);
    click_header(&app, "WhiteBalanceSection", top, bottom);
    settle();
    assert!(!app.get_collapsed_wb());
    let (again, y0, y1) = focused_slider(&app);
    assert_eq!(again, label, "the slider kept the keys");
    assert!(y0 >= top && y1 <= bottom, "{y0}..{y1} in {top}..{bottom}");
    // Back up to the exposure, in view again.
    for _ in 0..steps {
        press(&app, ",");
    }
    let (id, y0, y1) = focused_slider(&app);
    assert_eq!(id, EXPOSURE);
    assert!(y0 >= top && y1 <= bottom, "{y0}..{y1} in {top}..{bottom}");
    // The wheel takes the panel to its foot, from under it.
    wheel_to_foot(&app);
    press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(1), "the window's arrow");
    assert_eq!(app.get_exposure(), 0.0);
}

/// The wheel over the panel, near its foot and away from the
/// focused slider, notch by notch until the panel rests at its
/// foot: the user's own scroll, as the window gets it.
fn wheel_to_foot(app: &App) {
    use slint::platform::WindowEvent;
    let view = i_slint_backend_testing::ElementHandle::find_by_element_id(app, "App::panel-view")
        .next()
        .unwrap();
    let (at, size) = (view.absolute_position(), view.size());
    let position = slint::LogicalPosition::new(at.x + 40.0, at.y + size.height - 40.0);
    let mut last = f32::NAN;
    for _ in 0..200 {
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: -120.0,
        });
        for _ in 0..30 {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
        }
        let now = app.get_panel_scroll();
        if now == last {
            return;
        }
        last = now;
    }
    panic!("the wheel never reached the panel's foot");
}

/// Period from the exposure through every Develop slider, every
/// section open, in a window short enough that the panel scrolls
/// many times: each step keeps the keys on a slider, a new one,
/// and the walk passes the vignette's Amount. Slint animates its
/// own scroll to a slider that took the focus, and that scroll is
/// not the user's, so it never lets the slider go.
#[test]
fn period_keeps_the_keys_down_to_the_vignettes_amount() {
    use crate::testing::{click, press};
    use i_slint_backend_testing::ElementHandle;
    let frames = |n: usize| {
        for _ in 0..n {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
        }
    };
    // The panel builds the sections in its view: the exposure is
    // found and focused in a tall window, which then gets short.
    let app = crate::testing::window(3);
    app.window().set_size(slint::LogicalSize::new(
        1500.0,
        950.0 + crate::testing::TOP_BAR,
    ));
    let (_state, _worker) = crate::testing::state_for(&app, crate::testing::folder(3));
    app.invoke_select(0);
    frames(60);
    // A control a property has just brought in is built on the
    // next event: a pointer move at the corner, where nothing is.
    let find = |id: &str| {
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(0.0, 0.0),
            });
        ElementHandle::find_by_element_id(&app, id).next()
    };
    // The light section scrolled into view and brought to the
    // view's top, its body built: Negative above it pushes it
    // out of the first view.
    app.set_collapsed_light(false);
    let (light, _) = crate::testing::header(&app, "LightSection");
    let (top, _) = panel_view(&app);
    app.set_panel_scroll(app.get_panel_scroll() - (light.y - top));
    frames(60);
    let exposure = find("LightSection::exposure").expect("the exposure's slider");
    let (at, size) = (exposure.absolute_position(), exposure.size());
    click(&app, at.x + 8.0, at.y + size.height / 2.0);
    frames(60);
    for (_, _, set) in crate::panel::edit::FOLDS {
        set(&app, false);
    }
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 500.0));
    frames(60);
    let keys = app.global::<crate::SliderKeys>();
    let mut holder = keys.get_holder();
    assert_ne!(holder, 0, "the exposure took the keys");
    // The vignette's Amount, if built, and whether the arrow moves
    // it: put back at once.
    let at_amount = || {
        let amount = find("VignetteSection::amount")?;
        let before = amount.accessible_value();
        press(&app, slint::platform::Key::UpArrow);
        let after = amount.accessible_value();
        press(&app, slint::platform::Key::DownArrow);
        Some(before != after)
    };
    let (mut scrolls, mut last_scroll, mut reached) = (0, app.get_panel_scroll(), false);
    for step in 1..=200 {
        press(&app, ".");
        // As a user presses: a few frames apart, the animated
        // scroll caught partway.
        frames(6);
        let now = keys.get_holder();
        assert_ne!(now, 0, "step {step}: the keys let go");
        if app.get_panel_scroll() != last_scroll {
            scrolls += 1;
            last_scroll = app.get_panel_scroll();
        }
        if at_amount() == Some(true) {
            reached = true;
            break;
        }
        assert_ne!(now, holder, "step {step}: Period moved nothing");
        holder = now;
    }
    assert!(reached, "the walk never reached the vignette's Amount");
    assert!(scrolls >= 3, "the panel scrolled only {scrolls} times");
}

/// The other way: the user's wheel over the panel, a slider
/// focused, takes it out of view, and the slider lets go of the
/// keys, so the next arrow is the window's.
#[test]
fn the_wheel_taking_a_focused_slider_out_of_view_lets_it_go() {
    use slint::platform::Key;
    let (app, state, _worker) = exposure_focused();
    assert_ne!(app.global::<crate::SliderKeys>().get_holder(), 0);
    wheel_to_foot(&app);
    assert_eq!(app.global::<crate::SliderKeys>().get_holder(), 0, "let go");
    crate::testing::press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(1), "the window's arrow");
    assert_eq!(app.get_exposure(), 0.0);
}

/// A click on the header of the section of the type `section` in
/// view, found without scrolling the panel (as `testing::header`
/// would).
fn click_header(app: &App, section: &str, top: f32, bottom: f32) {
    let title = section;
    let header = crate::testing::section_part(app, section, "Section::row")
        .unwrap_or_else(|| panic!("no {section:?}"));
    let (at, size) = (header.absolute_position(), header.size());
    let y = at.y + size.height / 2.0;
    assert!(
        y > top && y < bottom,
        "{title:?} at {y}, the view {top}..{bottom}"
    );
    crate::testing::click(app, at.x + size.width / 2.0, y);
}

/// A click on the header of the focused slider's own section folds
/// it away: the slider lets go, and the window has the keys.
#[test]
fn folding_the_focused_sliders_section_hands_the_keys_back() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, state, _worker) = exposure_focused();
    let (top, bottom) = panel_view(&app);
    click_header(&app, "LightSection", top, bottom);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1000));
    slint::platform::update_timers_and_animations();
    assert!(app.get_collapsed_light());
    press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(1), "the window's arrow");
    assert_eq!(app.get_exposure(), 0.0);
}

/// In a slider's typed value, Up and Down nudge it and Tab sets
/// what was typed and opens the next slider's, Shift+Tab the one
/// above. The last Enter hands the keys back.
#[test]
fn tab_goes_from_one_typed_value_to_the_next() {
    use crate::testing;
    use slint::platform::Key;
    let (app, _state, _worker) = exposure_focused();
    let (at, size) = testing::slider_field(&app, EXPOSURE);
    testing::click(&app, at.x + size.width / 2.0, at.y + size.height / 2.0);
    testing::type_text(&app, "1");
    testing::press(&app, Key::Tab);
    assert_eq!(app.get_exposure(), 1.0, "Tab set the typed value");
    assert!(!app.get_left_hidden(), "Tab never reached the window");
    // The contrast's value is open now, all selected.
    testing::type_text(&app, "1.5");
    testing::press(&app, Key::UpArrow);
    assert!(
        near(app.get_contrast(), 1.5 * 2f32.powf(0.02)),
        "typed, then nudged: {}",
        app.get_contrast()
    );
    shifted(&app, Key::Tab);
    // Back on the exposure's value.
    testing::press(&app, Key::DownArrow);
    assert!(near(app.get_exposure(), 0.9), "{}", app.get_exposure());
    testing::type_text(&app, "0.3");
    testing::press(&app, Key::Return);
    assert!(near(app.get_exposure(), 0.3));
    assert!(near(app.get_contrast(), 1.5 * 2f32.powf(0.02)));
    // The window's keys again.
    testing::press(&app, Key::Tab);
    assert!(app.get_left_hidden(), "Tab reached the window");
}

/// A nudge is saved as a drag is: once the panel has rested, one
/// history step. A run of nudges inside the rest is one step too,
/// as a drag's many changes are.
#[test]
fn a_nudge_is_one_history_step() {
    use crate::testing;
    use slint::platform::Key;
    let app = testing::window(1);
    let (state, _worker) = testing::state_for(&app, testing::folder(1));
    app.invoke_select(0);
    {
        let (state, app_weak) = (state.clone(), app.as_weak());
        app.on_view_changed(move || {
            crate::panel::edit::schedule_save(&mut state.borrow_mut(), app_weak.clone());
        });
    }
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(
            crate::panel::edit::SAVE_MS + 100,
        ));
        slint::platform::update_timers_and_animations();
    };
    settle();
    let states = || state.borrow().sidecars[0].states();
    let before = states();
    focus_slider(&app, EXPOSURE);
    testing::press(&app, Key::UpArrow);
    settle();
    assert_eq!(states(), before + 1, "one step");
    assert!(near(
        state.borrow().sidecars[0].current().look().light.exposure,
        0.1
    ));
    testing::press(&app, Key::UpArrow);
    testing::press(&app, Key::UpArrow);
    testing::press(&app, Key::UpArrow);
    settle();
    assert_eq!(states(), before + 2, "three in a run, one step");
    assert!(near(
        state.borrow().sidecars[0].current().look().light.exposure,
        0.4
    ));
}

/// The window's keys with no slider focused: a rating, the arrow
/// to the next frame. A focused slider takes the arrow and leaves
/// the rating to the window; Escape gives the arrow back.
#[test]
fn a_focused_slider_takes_only_its_own_keys() {
    use crate::testing::press;
    use slint::platform::Key;
    use std::cell::RefCell;
    use std::rc::Rc;
    let app = crate::testing::window(3);
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 950.0));
    let (state, _worker) = crate::testing::state_for(&app, crate::testing::folder(3));
    app.invoke_select(0);
    let rated = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let rated = rated.clone();
        app.on_meta_key(move |k| {
            rated.borrow_mut().push(k.to_string());
            true
        });
    }
    // Nothing focused: the window's.
    press(&app, "3");
    assert_eq!(*rated.borrow(), ["3"]);
    press(&app, Key::RightArrow);
    assert_eq!(
        state.borrow().current,
        Some(1),
        "the arrow reached the strip"
    );

    focus_slider(&app, EXPOSURE);
    press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(1), "the slider took the arrow");
    assert!(near(app.get_exposure(), 0.1));
    press(&app, "4");
    assert_eq!(*rated.borrow(), ["3", "4"], "the rating reached the window");
    assert!(near(app.get_exposure(), 0.1));
    // The pointer crossing the picture leaves the keys with it.
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(700.0, 400.0),
        });
    press(&app, Key::UpArrow);
    assert!(near(app.get_exposure(), 0.2), "the slider kept the keys");
    assert_eq!(state.borrow().current, Some(1));

    press(&app, Key::Escape);
    press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(2), "the window's arrow again");
}

/// G with a slider focused: the grid takes the keys, so its arrow
/// moves the selection and plus zooms the tiles; the exposure
/// stays where it was.
#[test]
fn the_grid_takes_the_keys_from_a_focused_slider() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, state, _worker) = exposure_focused();
    press(&app, "g");
    assert!(app.get_grid_open());
    press(&app, Key::RightArrow);
    assert_eq!(app.get_selected(), 1, "the grid's arrow");
    assert_eq!(state.borrow().current, Some(1));
    press(&app, "+");
    press(&app, "-");
    assert_eq!(app.get_exposure(), 0.0, "the slider let go");
}

/// L with a slider focused: the lightbox puts the panel away, and
/// its keys are the window's at once.
#[test]
fn the_lightbox_takes_the_keys_from_a_focused_slider() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, _state, _worker) = exposure_focused();
    press(&app, "l");
    assert!(app.get_lightbox());
    let across = app.get_lightbox_across();
    press(&app, Key::UpArrow);
    press(&app, "-");
    assert_eq!(app.get_exposure(), 0.0, "the slider let go");
    assert_ne!(app.get_lightbox_across(), across, "the lightbox's minus");
    press(&app, "l");
    assert!(!app.get_lightbox(), "L out again");
}

/// W with a slider focused: the pipette is in hand, and the slider
/// keeps the arrows, as it does after a rating key.
#[test]
fn a_focused_slider_keeps_the_arrows_after_a_tool_key() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, state, _worker) = exposure_focused();
    press(&app, "w");
    assert_eq!(app.get_picking(), "White");
    press(&app, Key::UpArrow);
    assert!(near(app.get_exposure(), 0.1), "{}", app.get_exposure());
    press(&app, Key::RightArrow);
    assert!(near(app.get_exposure(), 0.2), "{}", app.get_exposure());
    assert_eq!(state.borrow().current, Some(0), "the slider took the arrow");
}

/// F8 with a slider focused: the panel goes, and the window's keys
/// work at once.
#[test]
fn hiding_the_panel_takes_the_keys_from_a_focused_slider() {
    use crate::testing::press;
    use slint::platform::Key;
    let (app, state, _worker) = exposure_focused();
    press(&app, Key::F8);
    assert!(app.get_right_hidden());
    press(&app, Key::RightArrow);
    assert_eq!(state.borrow().current, Some(1), "the window's arrow");
    assert_eq!(app.get_exposure(), 0.0);
}

/// The text of a block that starts just inside its brace, to the
/// brace that closes it.
fn block(from: &str) -> &str {
    let mut depth = 1;
    for (i, c) in from.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &from[..i];
                }
            }
            _ => {}
        }
    }
    from
}

/// A property's expression in a block, from `key` to its `;` at
/// the end of a line.
fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let at = body
        .match_indices(key)
        .find(|&(i, _)| {
            body[..i].ends_with(' ') && body[..i].trim_end_matches(' ').ends_with('\n')
        })?
        .0;
    let rest = &body[at + key.len()..];
    let end = rest.find(";\n")?;
    Some(&rest[..end])
}

fn leading_number(text: &str) -> (f32, &str) {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    (text[..end].parse().expect("a factor"), &text[end..])
}

/// A focused slider near the top of the panel's view, short of the
/// foot, as the sections above it fold: the panel, pulled back into
/// its sections' reach in the same frames, is not taken for the
/// wheel, and the slider is kept in view rather than let go of.
#[test]
fn a_slider_near_the_top_is_kept_as_the_sections_above_it_fold() {
    use crate::testing::{panel_scroll_and_end, press};
    let step = |ms: u64| {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
    };
    let (app, _state, _worker) = exposure_focused();
    app.window()
        .set_size(slint::LogicalSize::new(1500.0, 800.0));
    for (_, _, set) in crate::panel::edit::FOLDS {
        set(&app, false);
    }
    step(1000);
    focus_slider(&app, EXPOSURE);
    step(1000);
    // Period down to the panel's last slider, near its foot.
    let (mut last, mut still) = (0.0, 0);
    for _ in 0..200 {
        press(&app, ".");
        step(100);
        let now = app.get_panel_scroll();
        still = if now == last { still + 1 } else { 0 };
        last = now;
        if still == 8 {
            break;
        }
    }
    // That slider brought up near the view's top: the panel short
    // of its foot by most of a view.
    let (label, y0, _) = focused_slider(&app);
    let (top, bottom) = panel_view(&app);
    app.set_panel_scroll(app.get_panel_scroll() + top + 20.0 - y0);
    step(1000);
    let (_, near, _) = focused_slider(&app);
    assert!(
        (near - (top + 20.0)).abs() < 1.0,
        "{label} at {near}, the view from {top}"
    );
    let (before, _) = panel_scroll_and_end(&app);
    app.set_collapsed_light(true);
    app.set_collapsed_color(true);
    app.set_collapsed_curves(true);
    app.set_collapsed_mixer(true);
    app.set_collapsed_grading(true);
    for _ in 0..10 {
        step(16);
    }
    step(1000);
    // The case this is about: the folds took the sections' reach
    // above the scroll, and the panel was pulled back into it.
    let (after, end) = panel_scroll_and_end(&app);
    assert!(
        end + 1.0 < -before && after >= -end - 0.5,
        "the panel pulled back: {before} -> {after}, reach {end}"
    );
    let (kept, y0, y1) = focused_slider(&app);
    assert_eq!(kept, label, "the same slider has the keys");
    assert!(
        y0 >= top && y1 <= bottom,
        "{label} at {y0}..{y1}, the view {top}..{bottom}"
    );
}
