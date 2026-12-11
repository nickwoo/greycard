use super::scopes::ANALYSIS_WIDTH;
use super::*;
use greycard_core::image::WorkingImage;
use greycard_edit::brush::{RASTER_WIDTH, WIDE_RASTER_WIDTH};
use greycard_edit::mask::{Component, Mode, Shape};
use greycard_edit::{Look, Mask};
use greycard_render::finish::Baked;
use rayon::prelude::*;

use crate::testing::device;

/// The shaders parse and validate. Nothing else in `cargo test`
/// reads the WGSL — the pipelines are built against a real
/// device, which the test machines have no business needing — so
/// without this a typo in `viewport.wgsl` is found by a black
/// viewport rather than by the suite. `Capabilities::all` because
/// this is asking whether the source is a well-formed module,
/// not which device would accept it; the device says that.
#[test]
fn the_shaders_parse_and_validate() {
    for (name, source) in [
        ("viewport.wgsl", include_str!("../viewport.wgsl")),
        ("scope.wgsl", include_str!("../scope.wgsl")),
        ("peaking.wgsl", include_str!("../peaking.wgsl")),
        ("osharp.wgsl", include_str!("../osharp.wgsl")),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{name}:\n{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }
}

/// A literal of the viewport shader's, `const NAME: f32 = value;` at
/// the start of a line.
fn shader_literal(name: &str) -> f32 {
    let shader = include_str!("../viewport.wgsl");
    let prefix = format!("const {name}: f32 = ");
    let line = shader.lines().find(|l| l.starts_with(&prefix)).expect(name);
    line.trim_start_matches(&prefix)
        .trim_end_matches(';')
        .parse()
        .unwrap()
}

/// The shader's AgX white, past which everything is white, is the
/// render crate's to a millionth.
#[test]
fn the_shaders_agx_white_past_is_the_cpus() {
    let value = greycard_render::agx::WHITE_PAST;
    let literal = shader_literal("AGX_WHITE_PAST");
    eprintln!("AGX_WHITE_PAST: cpu {value:.8}, shader {literal:.8}");
    assert!(
        (literal - value).abs() <= 2e-6 * value.abs().max(1.0),
        "shader AGX_WHITE_PAST {literal} against {value}"
    );
}

/// The means leave out the texels the render crate's leave out.
#[test]
fn the_shaders_tap_limit_is_the_cpus() {
    assert_eq!(
        shader_literal("TAP_LIMIT"),
        greycard_render::finish::TAP_LIMIT
    );
}

/// The shader's fade of the color shifts at black is the render
/// crate's exactly.
#[test]
fn the_shaders_shift_fade_at_black_is_the_cpus() {
    for (name, value) in [
        ("SHADE_BLACK", greycard_render::finish::SHADE_BLACK),
        ("SHADE_LIGHT", greycard_render::finish::SHADE_LIGHT),
    ] {
        assert_eq!(shader_literal(name), value, "the shader's {name}");
    }
}

/// The shader's midtones bell, and what the summed midtones, shadows,
/// and highlights are held to, are the render crate's exactly.
#[test]
fn the_shaders_midtones_bell_is_the_cpus() {
    use greycard_render::finish::{
        HIGHLIGHTS_LIMIT, MIDTONES_LIMIT, MIDTONES_PEAK, MIDTONES_REACH, MIDTONES_UNDER_FOOT,
        SHADOWS_LIMIT,
    };
    for (name, value) in [
        ("MIDTONES_PEAK", MIDTONES_PEAK),
        ("MIDTONES_UNDER_FOOT", MIDTONES_UNDER_FOOT),
        ("MIDTONES_REACH", MIDTONES_REACH),
        ("MIDTONES_LIMIT", MIDTONES_LIMIT),
        ("SHADOWS_LIMIT", SHADOWS_LIMIT),
        ("HIGHLIGHTS_LIMIT", HIGHLIGHTS_LIMIT),
    ] {
        assert_eq!(shader_literal(name), value, "the shader's {name}");
    }
}

/// A local with `shapes` joined in order and nothing to its look.
pub(super) fn local_of(shapes: Vec<(Shape, Mode)>) -> Local {
    Local {
        baked: Baked::of(&Look::default()),
        mask: Mask {
            components: shapes
                .into_iter()
                .map(|(shape, mode)| Component {
                    shape,
                    mode,
                    ..Default::default()
                })
                .collect(),
            invert: false,
            ..Default::default()
        },
        enabled: true,
        rasters: Vec::new(),
        refined: None,
        depth: None,
        opacity: 1.0,
    }
}

/// How far the shader's weights for each of `locals` over `image`
/// at `exposure` stops of global exposure are from the CPU's
/// (`Local::weight_sampled` on `finish::sample`): the largest and
/// the mean difference, in weight, over every pixel and local.
/// The CPU is handed the picture the GPU has, rounded to half
/// floats, so what is measured is the two implementations; the
/// read back is eight bits, so half a level (0.002) is the floor.
/// With `covered`, every mask must take in some of the picture, so
/// that two blank answers cannot agree.
fn gpu_against_cpu(
    device: &gpu::Device,
    queue: &gpu::Queue,
    image: &WorkingImage,
    locals: &[Local],
    exposure: f32,
    covered: bool,
) -> (f32, f32) {
    gpu_against_cpu_sampled(device, queue, image, None, locals, exposure, covered)
}

/// [`gpu_against_cpu`] with the range masks reading `before`, the
/// picture from before the Detail section, beside the planes, where
/// there is one: the CPU reads it in the source's place.
fn gpu_against_cpu_sampled(
    device: &gpu::Device,
    queue: &gpu::Queue,
    image: &WorkingImage,
    before: Option<&WorkingImage>,
    locals: &[Local],
    exposure: f32,
    covered: bool,
) -> (f32, f32) {
    use greycard_render::finish::{local_ab, sample};
    let (w, h) = (image.width, image.height);
    let halves = Halves::from_image(image, None);
    let read = before.unwrap_or(image);
    let seen = WorkingImage {
        width: w,
        height: h,
        data: read
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let mut renderer = Renderer::new(device, queue);
    renderer.upload(&halves);
    let planes = greycard_render::detail::DetailPlanes::with_sample(
        None,
        before.map(|b| Arc::new(b.clone())),
        1.0,
    );
    renderer.set_detail(planes.as_ref());
    let ab = local_ab(&seen);
    let stops = exposure;
    let mut worst = 0.0f32;
    let mut sum = 0.0f64;
    for (k, local) in locals.iter().enumerate() {
        let mut view = View::blank();
        view.center = (w as f32 / 2.0, h as f32 / 2.0);
        view.plane = (w as f32, h as f32);
        view.frame_size = (w as f32, h as f32);
        view.light.exposure = exposure;
        view.locals = locals.to_vec();
        view.show_mask = Some(k);
        view.mask_alone = true;
        let target = renderer.render(w as u32, h as u32, &view).0;
        let shown = renderer.read_back(&target).expect("read back");
        // The largest difference, their sum, how many pixels are
        // more than a level out, and how many the CPU has over half
        // in and part in, so a check of two blank pictures cannot
        // pass.
        let (local_worst, local_sum, over, full, part) = (0..h)
            .into_par_iter()
            .map(|y| {
                let mut t = (0.0f32, 0.0f64, 0usize, 0usize, 0usize);
                for x in 0..w {
                    let i = y * w + x;
                    let px = seen.pixel(x, y);
                    let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / w as f32);
                    let cpu = local.weight_sampled(u, v, Some(sample(px, Some(ab[i]), stops)));
                    let gpu = f32::from(shown.get_pixel(x as u32, y as u32)[0]) / 255.0;
                    let d = (cpu - gpu).abs();
                    if d > t.0 && std::env::var_os("GREYCARD_MASK_WORST").is_some() {
                        let s = sample(px, Some(ab[i]), stops);
                        eprintln!("  worse: {d:.4} at {x},{y} px {px:?} cpu {cpu} gpu {gpu} {s:?}");
                    }
                    t.0 = t.0.max(d);
                    t.1 += f64::from(d);
                    t.2 += usize::from(d > 1.5 / 255.0);
                    t.3 += usize::from(cpu > 0.5);
                    t.4 += usize::from(cpu > 0.0 && cpu < 1.0);
                }
                t
            })
            .reduce(
                || (0.0, 0.0, 0, 0, 0),
                |a, b| (a.0.max(b.0), a.1 + b.1, a.2 + b.2, a.3 + b.3, a.4 + b.4),
            );
        eprintln!(
            "mask {k}: {:.1}% over half, {:.1}% part in, max difference {local_worst:.4}, \
             {over} pixels more than a level out",
            100.0 * full as f32 / (w * h) as f32,
            100.0 * part as f32 / (w * h) as f32
        );
        assert!(
            !covered || (full > w * h / 200 && part > w * h / 200),
            "mask {k} is blank"
        );
        worst = worst.max(local_worst);
        sum += local_sum;
    }
    (worst, (sum / (w * h * locals.len()) as f64) as f32)
}

/// The masks the checks run: a luminance window, a color one at
/// the skin preset and one at a blue, and each kind intersected
/// with a drawn gradient: the skin, which a real frame of browns
/// and reds has plenty of, and the lightness from 30 up.
fn range_locals() -> Vec<Local> {
    vec![
        local_of(vec![(
            Shape::Luminance {
                low: 0.45,
                high: 0.8,
                low_feather: 0.1,
                high_feather: 0.05,
            },
            Mode::Add,
        )]),
        local_of(vec![(Shape::skin(), Mode::Add)]),
        local_of(vec![(Shape::color_at(250.0), Mode::Add)]),
        local_of(vec![
            (
                Shape::Linear {
                    from: [0.0, 0.7],
                    to: [0.0, 0.0],
                },
                Mode::Add,
            ),
            (Shape::skin(), Mode::Intersect),
        ]),
        local_of(vec![
            (
                Shape::Linear {
                    from: [0.0, 0.0],
                    to: [0.0, 0.8],
                },
                Mode::Add,
            ),
            (
                Shape::Luminance {
                    low: 0.3,
                    high: 1.0,
                    low_feather: 0.1,
                    high_feather: 0.0,
                },
                Mode::Intersect,
            ),
        ]),
    ]
}

/// A field that runs every hue across and every lightness down,
/// with a little noise so the local mean has something to do.
pub(super) fn field() -> WorkingImage {
    let (w, h) = (360usize, 240usize);
    let ok = greycard_core::color::Oklab::for_working_space();
    let from_lms = greycard_core::color::invert3(ok.to_lms).unwrap();
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let l = 0.1 + 0.85 * y as f32 / h as f32;
            let hue = (x as f32).to_radians();
            let chroma = 0.12 * (0.5 + 0.5 * ((x * 7 + y * 3) as f32 * 0.37).sin());
            let lab = [l, chroma * hue.cos(), chroma * hue.sin()];
            let lms = greycard_core::color::apply3(&greycard_core::color::LAB_TO_LMS, lab)
                .map(|v| v * v * v);
            data.extend(greycard_core::color::apply3(&from_lms, lms).map(|v| v.max(0.0)));
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// The scopes' bins as the compute pass makes them, for `scope`
/// weighed by `weigh_by`: `analyze` until its read back lands.
fn gpu_bins(
    renderer: &mut Renderer,
    view: &View,
    scope: Scope,
    weigh_by: Option<usize>,
) -> Vec<u32> {
    for _ in 0..100 {
        let (bins, in_flight) = renderer.analyze(view, scope, weigh_by);
        if !in_flight
            && let Some((taken, bins)) = bins
            && taken == scope
        {
            return bins.to_vec();
        }
        let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    }
    panic!("the scope's read back never landed");
}

/// `v` drawn `w` by `h` as the scopes' analysis draws it: to the
/// export space's encoded values, through no table.
fn analysis_shot(renderer: &mut Renderer, w: u32, h: u32, v: &View) -> image::RgbaImage {
    // The masks' rasters are put on the GPU by a render.
    let _ = renderer.render(w, h, v);
    let target = renderer.make_target("analysis shot", w, h);
    let mut encoder = renderer
        .device
        .create_command_encoder(&gpu::CommandEncoderDescriptor {
            label: Some("analysis shot"),
        });
    renderer.draw(&mut encoder, &target, v, false);
    renderer.queue.submit(Some(encoder.finish()));
    renderer.read_back(&target).expect("read back")
}

/// The scopes weighed by a mask, on the GPU, against the CPU's
/// reference (`scope::weighted_bins`) over the same analysis
/// picture and coverage: the picture drawn through the view as
/// `analyze` draws it and read back, its alpha checked against the
/// mask's own weight, then binned both ways. Unweighted, the bins
/// are the unweighted reference's and the picture is the same with
/// the weighing on or off.
#[test]
fn the_weighted_scopes_are_the_cpus() {
    let Some((device, queue)) = device("the weighted scopes' GPU check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    // A gradient across the top, the skin, and a window above
    // anything the field holds, which takes in nothing.
    let mut locals = vec![
        local_of(vec![(
            Shape::Linear {
                from: [0.2, 0.0],
                to: [0.8, 0.0],
            },
            Mode::Add,
        )]),
        local_of(vec![(Shape::skin(), Mode::Add)]),
        local_of(vec![(
            Shape::Luminance {
                low: 1.5,
                high: 2.0,
                low_feather: 0.0,
                high_feather: 0.0,
            },
            Mode::Add,
        )]),
    ];
    locals[0].baked.light.exposure = 0.5;
    view.locals = locals;
    let _ = renderer.render(w as u32, h as u32, &view).0;
    // The analysis picture as `analyze` draws it.
    let aw = ANALYSIS_WIDTH;
    let ah = (aw * h as u32 / w as u32).max(1);
    let whole = |weigh_by: Option<usize>, show: Option<usize>| View {
        zoom: aw as f32 / w as f32,
        pixel: 0.0,
        center: (w as f32 / 2.0, h as f32 / 2.0),
        weigh_by,
        show_mask: show,
        mask_alone: show.is_some(),
        ..view.clone()
    };
    let mut shot = |v: &View| analysis_shot(&mut renderer, aw, ah, v);
    let plain = shot(&whole(None, None));
    let (aw, ah) = (aw as usize, ah as usize);
    let rgb = |img: &image::RgbaImage| -> Vec<[f32; 3]> {
        img.pixels()
            .map(|p| [0, 1, 2].map(|c| f32::from(p[c]) / 255.0))
            .collect()
    };
    assert!(plain.pixels().all(|p| p[3] == 0xff), "alpha is 1 unweighed");
    let pixels = rgb(&plain);
    let mut shots = Vec::new();
    for k in 0..view.locals.len() {
        let weighed = shot(&whole(Some(k), None));
        // The weighing changes the alpha and nothing else.
        assert_eq!(rgb(&weighed), pixels, "mask {k}: the picture moved");
        // And the alpha is the mask's weight, as the mask on show
        // draws it.
        let alone = shot(&whole(None, Some(k)));
        let worst = weighed
            .pixels()
            .zip(alone.pixels())
            .map(|(a, b)| a[3].abs_diff(b[0]))
            .max()
            .unwrap_or(0);
        assert!(worst <= 1, "mask {k}: alpha {worst} levels from the mask");
        let coverage: Vec<f32> = weighed.pixels().map(|p| f32::from(p[3]) / 255.0).collect();
        shots.push(coverage);
    }
    // The first two take in part of the picture and the third none.
    let cover = |c: &[f32]| c.iter().sum::<f32>() / c.len() as f32;
    assert!(
        (0.1..0.9).contains(&cover(&shots[0])),
        "{}",
        cover(&shots[0])
    );
    assert!(
        (0.005..0.9).contains(&cover(&shots[1])),
        "{}",
        cover(&shots[1])
    );
    assert_eq!(cover(&shots[2]), 0.0);
    // The binning is exact arithmetic on the same bytes, and the
    // histogram and waveforms agree to the count; a vectorscope
    // cell edge, where the shader's floating point rounds a last
    // bit apart from the CPU's, moves the odd one, weighed or not
    // (2 counts on Vulkan here, before the weighing too).
    let compare = |what: &str, gpu: &[u32], cpu: &[u32]| {
        let off: u64 = gpu
            .iter()
            .zip(cpu)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mass: u64 = cpu.iter().map(|&n| u64::from(n)).sum();
        eprintln!("{what}: {off} of {mass} apart");
        assert!(off <= 8, "{what}: {off} of {mass} apart");
    };
    for scope in Scope::ALL {
        let gpu = gpu_bins(&mut renderer, &view, scope, None);
        let cpu = scope::bins(scope, &pixels, aw, ah);
        compare(&format!("{scope:?} unweighed"), &gpu, &cpu);
        if scope != Scope::Vector {
            assert_eq!(gpu, cpu, "{scope:?} unweighed");
        }
        for (k, coverage) in shots.iter().enumerate() {
            let gpu = gpu_bins(&mut renderer, &view, scope, Some(k));
            let cpu = scope::weighted_bins(scope, &pixels, coverage, aw, ah);
            compare(&format!("{scope:?} weighed by mask {k}"), &gpu, &cpu);
            if scope != Scope::Vector {
                assert_eq!(gpu, cpu, "{scope:?} weighed by mask {k}");
            }
            if k == 2 {
                assert!(gpu.iter().all(|&n| n == 0), "{scope:?}: nothing selected");
            }
        }
    }
}

/// A mask's Opacity scales what is seen of it, not only its look: the
/// red of the mask on show is mixed in by the weight times the Opacity,
/// and the scopes weighed by the mask take that same product as its
/// coverage. At an Opacity of none there is no red and nothing
/// selected; the mask drawn alone, which the weights are measured by,
/// stays the mask.
#[test]
fn the_overlay_and_the_selection_follow_a_masks_opacity() {
    let Some((device, queue)) = device("the overlay's Opacity GPU check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width as u32, image.height as u32);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    // A gradient across the picture and nothing to its look, so the
    // picture under the red is the same at every Opacity.
    let at = |opacity: f32, show: Option<usize>, weigh_by: Option<usize>, alone: bool| {
        let mut local = local_of(vec![(
            Shape::Linear {
                from: [0.2, 0.0],
                to: [0.8, 0.0],
            },
            Mode::Add,
        )]);
        local.opacity = opacity;
        View {
            locals: vec![local],
            show_mask: show,
            mask_alone: alone,
            weigh_by,
            ..view.clone()
        }
    };
    let mut shot = |v: &View| analysis_shot(&mut renderer, w, h, v);
    let plain = shot(&at(1.0, None, None, false));
    let whole = shot(&at(1.0, Some(0), None, false));
    let part = shot(&at(0.4, Some(0), None, false));
    let none = shot(&at(0.0, Some(0), None, false));
    let weight = shot(&at(0.4, Some(0), None, true));
    let weight_whole = shot(&at(1.0, Some(0), None, true));
    // The most two pictures differ by, in levels, over the three colors.
    let apart = |a: &image::RgbaImage, b: &image::RgbaImage| {
        a.pixels()
            .zip(b.pixels())
            .flat_map(|(p, q)| (0..3).map(move |c| p[c].abs_diff(q[c])))
            .max()
            .unwrap_or(0)
    };
    assert_eq!(
        apart(&weight, &weight_whole),
        0,
        "the mask alone is the mask"
    );
    // To a level: a look that is nothing still rounds apart at none of it.
    assert!(apart(&none, &plain) <= 1, "no Opacity, no red");
    // The red at 0.4 is four tenths of the way from the picture to the
    // red at a whole Opacity, to the eight bits' rounding.
    let mut most = 0;
    for ((p, f), q) in plain.pixels().zip(whole.pixels()).zip(part.pixels()) {
        for c in 0..3 {
            let (p, f, q) = (f32::from(p[c]), f32::from(f[c]), f32::from(q[c]));
            most = most.max((f - p).abs() as u32);
            let want = p + 0.4 * (f - p);
            assert!((q - want).abs() <= 1.5, "{q} for {want} ({p} to {f})");
        }
    }
    assert!(most > 40, "the red is there to measure: {most} levels");
    // The scopes' coverage: the weight times the Opacity, in the alpha.
    let covered = shot(&at(1.0, None, Some(0), false));
    let partly = shot(&at(0.4, None, Some(0), false));
    let not = shot(&at(0.0, None, Some(0), false));
    for ((m, a), b) in weight.pixels().zip(covered.pixels()).zip(partly.pixels()) {
        assert!(a[3].abs_diff(m[0]) <= 1, "whole: the weight");
        let want = 0.4 * f32::from(m[0]);
        assert!((f32::from(b[3]) - want).abs() <= 1.0, "{} for {want}", b[3]);
    }
    assert!(not.pixels().all(|p| p[3] == 0), "nothing selected");
    assert!(
        covered.pixels().any(|p| p[3] == 0xff),
        "and all of it, whole"
    );
}

/// The scopes, the clipping lamps, and the readout are taken again
/// when the curve the picture is finished with changes: the display
/// curve, the source (where its white is), and a camera profile's own
/// tone curve switched on. Each change starts a new analysis.
#[test]
fn the_scopes_are_taken_again_when_the_finishing_curve_changes() {
    let Some((device, queue)) = device("the scopes' key check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let (make, model) = greycard_render::testing::GFX;
    view.source = Source::raw(make, model);
    let curve = std::sync::Arc::new(
        greycard_core::tone_curve::ToneCurve::new(&[[0.0, 0.0], [0.5, 0.7], [1.0, 1.0]]).unwrap(),
    );
    let tone = greycard_render::profile_tone::ProfileTone::new(curve, None);
    let changes = [
        (
            "the display curve",
            View {
                display_curve: greycard_edit::DisplayCurve::Agx,
                ..view.clone()
            },
        ),
        (
            "the source",
            View {
                source: Source::SCENE,
                ..view.clone()
            },
        ),
        (
            "the profile's tone curve",
            View {
                profile_tone: Some(tone),
                ..view.clone()
            },
        ),
    ];
    for (what, changed) in changes {
        let _ = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
        let (_, in_flight) = renderer.analyze(&view, Scope::Rgb, None);
        assert!(!in_flight, "{what}: settled");
        let (_, in_flight) = renderer.analyze(&changed, Scope::Rgb, None);
        assert!(in_flight, "{what}: a new analysis");
        let _ = gpu_bins(&mut renderer, &changed, Scope::Rgb, None);
    }
}

/// The color the readout under the pointer reads is the analysis
/// picture's at that point of the frame, or over a reach one of the
/// box's own pixels, and it is in the bins the compute pass made of
/// that picture where `scope::marks` puts it: each channel's
/// histogram level, the waveform's column of that pixel, the
/// vectorscope's cell. So no mark is ever drawn off the trace. A new
/// image reads nothing until its own analysis is back.
#[test]
fn the_color_under_the_pointer_is_in_the_scopes_bins() {
    let Some((device, queue)) = device("the readout's GPU check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    let halves = Halves::from_image(&image, None);
    renderer.upload(&halves);
    assert_eq!(
        renderer.analyzed_at(0.5, 0.5, 0.0),
        None,
        "nothing before an analysis"
    );
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let _ = renderer.render(w as u32, h as u32, &view).0;
    let aw = ANALYSIS_WIDTH;
    let ah = (aw * h as u32 / w as u32).max(1);
    let whole = View {
        zoom: aw as f32 / w as f32,
        pixel: 0.0,
        center: (w as f32 / 2.0, h as f32 / 2.0),
        ..view.clone()
    };
    let picture = analysis_shot(&mut renderer, aw, ah, &whole);
    let color = |x: u32, y: u32| {
        let p = picture.get_pixel(x, y);
        [0, 1, 2].map(|i| f32::from(p[i]) / 255.0)
    };
    let points = [
        (0.0, 0.0),
        (0.13, 0.71),
        (0.5, 0.5),
        (0.77, 0.21),
        (0.999, 0.999),
    ];
    // The bins `marks` puts a reading in all have something in them.
    let on_trace = |bins: &[u32], scope: Scope, r: scope::Reading, what: &str| {
        let level = |ch: usize| scope::level(r.color[ch]);
        for ch in 0..3 {
            assert!(
                bins[ch * scope::LEVELS + level(ch)] > 0,
                "{scope:?} {what} histogram"
            );
        }
        match scope.kind() {
            1 => {
                let column = (r.across * scope::COLUMNS as f32) as usize;
                for ch in 0..3 {
                    let at =
                        scope::HIST + (ch * scope::COLUMNS + column) * scope::LEVELS + level(ch);
                    assert!(bins[at] > 0, "{scope:?} {what} channel {ch}");
                }
            }
            2 => {
                let cell = scope::wheel_cell(r.color).expect("on the wheel");
                assert!(bins[scope::HIST + cell] > 0, "{scope:?} {what}");
            }
            _ => {}
        }
    };
    let reach = 2u32;
    for scope in Scope::ALL {
        let bins = gpu_bins(&mut renderer, &view, scope, None);
        for &(u, v) in &points {
            let r = renderer
                .analyzed_at(u, v, 0.0)
                .expect("an analysis was read");
            assert!(r.selected, "unweighed, every pixel is counted");
            let (x, y) = ((u * aw as f32) as u32, (v * ah as f32) as u32);
            assert_eq!(r.color, color(x, y), "({u}, {v})");
            assert_eq!(r.across, (x as f32 + 0.5) / aw as f32, "({u}, {v})");
            on_trace(&bins, scope, r, &format!("({u}, {v})"));
            // Over a reach, one of the box's own pixels, cut at the
            // picture's edge, and in the bins at its own column.
            let r = renderer
                .analyzed_at(u, v, reach as f32 / aw as f32)
                .unwrap();
            let in_box = (y.saturating_sub(reach)..=(y + reach).min(ah - 1)).any(|by| {
                (x.saturating_sub(reach)..=(x + reach).min(aw - 1))
                    .any(|bx| color(bx, by) == r.color && r.across == (bx as f32 + 0.5) / aw as f32)
            });
            assert!(in_box, "({u}, {v}) over a reach: {r:?}");
            on_trace(&bins, scope, r, &format!("({u}, {v}) over a reach"));
        }
    }
    // Weighed by a gradient across the frame: one end is outside the
    // selection, on no trace, and reads the plain color with that
    // said; the other is in it, and its color is in the weighed bins,
    // over a reach as at a point.
    view.locals = vec![local_of(vec![(
        Shape::Linear {
            from: [0.3, 0.0],
            to: [0.7, 0.0],
        },
        Mode::Add,
    )])];
    let plain = |u: f32, v: f32| color((u * aw as f32) as u32, (v * ah as f32) as u32);
    let bins = gpu_bins(&mut renderer, &view, Scope::Rgb, Some(0));
    let ends = [(0.05, 0.5), (0.95, 0.5)];
    let read = ends.map(|(u, v)| renderer.analyzed_at(u, v, 0.0).unwrap());
    assert!(
        read[0].selected != read[1].selected,
        "one end in the selection and one out: {read:?}"
    );
    for (&(u, v), r) in ends.iter().zip(read) {
        // The weighing leaves the picture's colors alone.
        assert_eq!(r.color, plain(u, v), "({u}, {v})");
        if r.selected {
            on_trace(&bins, Scope::Rgb, r, &format!("weighed ({u}, {v})"));
            let r = renderer
                .analyzed_at(u, v, reach as f32 / aw as f32)
                .unwrap();
            assert!(r.selected);
            on_trace(
                &bins,
                Scope::Rgb,
                r,
                &format!("weighed ({u}, {v}) over a reach"),
            );
        }
    }
    // A new image: its own analysis, not the last one's pixels at its
    // shape, is what a reading waits for, and a picture taken before
    // it came in is not kept when it lands.
    view.locals.clear();
    let (_, in_flight) = renderer.analyze(&view, Scope::Rgb, None);
    assert!(in_flight, "an analysis under way");
    renderer.upload(&halves);
    assert_eq!(renderer.analyzed_at(0.5, 0.5, 0.0), None, "after an upload");
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let _ = renderer.analyze(&view, Scope::Rgb, None);
    assert_eq!(
        renderer.analyzed_at(0.5, 0.5, 0.0),
        None,
        "the picture taken before the upload"
    );
    let mut read = None;
    for _ in 0..100 {
        let _ = renderer.analyze(&view, Scope::Rgb, None);
        read = renderer.analyzed_at(0.5, 0.5, 0.0);
        if read.is_some() {
            break;
        }
        let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    }
    assert!(read.is_some(), "the new image's analysis is read");
}

/// A read back whose map callback wgpu dropped without calling (a
/// surface configure that raced the worker drops what it collected)
/// is let go: the scopes stop waiting on it, unmap the buffer wgpu
/// mapped, and analyze again, and that analysis lands.
#[test]
fn a_lost_scopes_read_back_is_made_again() {
    let Some((device, queue)) = device("the lost read back's check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let first = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    // The next analysis, for an edit of its own, goes out ...
    view.light.exposure = 0.5;
    let (_, in_flight) = renderer.analyze(&view, Scope::Rgb, None);
    assert!(in_flight, "an analysis under way");
    // ... its maps are done, as wgpu-core's poll inside the configure
    // leaves them, and its callbacks are dropped with their senders.
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let lost = || {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        Some(rx)
    };
    renderer.scopes.main.in_flight = lost();
    renderer.scopes.picture_in_flight = lost();
    // The scopes let it go and send the analysis again at once, so the
    // window's frames do not wait on it for the rest of the session;
    // mapping the staging buffers again would fail had they not been
    // unmapped, costing the scopes one more cycle.
    let (bins, in_flight) = renderer.analyze(&view, Scope::Rgb, None);
    assert!(bins.is_none(), "nothing read from the lost one");
    assert!(in_flight, "the analysis made again");
    assert!(
        renderer.scopes.main.in_flight.as_ref().unwrap().try_recv()
            != Err(std::sync::mpsc::TryRecvError::Disconnected),
        "a live read back in place of the lost one"
    );
    let again = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    assert_ne!(again, first, "the bins of the brighter edit");
    assert!(renderer.take_navigator().is_some(), "the navigator's too");
    // And idle once it has landed.
    let (_, in_flight) = renderer.analyze(&view, Scope::Rgb, None);
    assert!(!in_flight);
}

/// The scopes, the clipping lamps on the histogram's ends, and the
/// readout under the pointer are of the export space's encoded values
/// whatever the monitor: a monitor's table, and a soft proof's gamut
/// marks over it, move none of the bins and no reading, though they
/// move the picture's every level. The navigator is what the viewport
/// shows, through the table, and so its bins are another picture's.
#[test]
fn the_scopes_read_the_export_not_the_monitors_table() {
    let Some((device, queue)) = device("the scopes' display table check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let _ = renderer.render(w as u32, h as u32, &view).0;
    let points = [(0.05, 0.05), (0.13, 0.71), (0.5, 0.5), (0.95, 0.95)];
    let take = |renderer: &mut Renderer| {
        let bins: Vec<_> = Scope::ALL
            .map(|scope| gpu_bins(renderer, &view, scope, None))
            .to_vec();
        let navigator = renderer.take_navigator().expect("the navigator's picture");
        let read = points.map(|(u, v)| renderer.analyzed_at(u, v, 0.0).expect("a reading"));
        (bins, navigator, read)
    };
    let (plain, plain_nav, plain_read) = take(&mut renderer);
    use crate::display;
    use greycard_render::export::Space;
    let tables = [
        (
            "an Adobe RGB monitor",
            display::Lut3d::build(Space::Srgb, &display::MonitorProfile::AdobeRgb, None),
        ),
        (
            "an sRGB proof with its gamut marks on that monitor",
            display::Lut3d::build(
                Space::Srgb,
                &display::MonitorProfile::AdobeRgb,
                Some(&display::Proof {
                    profile: display::ProofProfile::Space(Space::Srgb),
                    intent: display::ProofIntent::Relative,
                    warn: true,
                }),
            ),
        ),
    ];
    let rgb = |px: &[[u8; 4]]| -> Vec<[f32; 3]> {
        px.iter()
            .map(|p| [p[0], p[1], p[2]].map(|c| f32::from(c) / 255.0))
            .collect()
    };
    let (nw, nh) = (plain_nav.width as usize, plain_nav.height as usize);
    for (what, table) in tables {
        let table = table.expect("the table");
        if what.contains("proof") {
            assert!(table.warn.iter().any(|&m| m), "{what}: marks nothing");
        }
        renderer.set_display_lut(&table);
        let (bins, nav, read) = take(&mut renderer);
        for ((scope, a), b) in Scope::ALL.iter().zip(&bins).zip(&plain) {
            assert_eq!(a, b, "{what}: the {scope:?} bins moved");
        }
        assert_eq!(read, plain_read, "{what}: the readout moved");
        // The navigator went through the table, and the viewport with
        // it: the same picture drawn at the navigator's size.
        let moved = nav
            .pixels
            .iter()
            .zip(&plain_nav.pixels)
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            moved > nav.pixels.len() / 2,
            "{what}: the navigator moved {moved}"
        );
        let shown = View {
            zoom: ANALYSIS_WIDTH as f32 / w as f32,
            pixel: 0.0,
            ..view.clone()
        };
        let t = renderer.render(nw as u32, nh as u32, &shown).0;
        let viewport = renderer.read_back(&t).expect("read back");
        assert!(
            viewport
                .pixels()
                .zip(&nav.pixels)
                .all(|(a, b)| [a[0], a[1], a[2]] == [b[0], b[1], b[2]]),
            "{what}: the navigator is not the viewport"
        );
        // Binned as the scopes would have binned it before, the
        // table's picture is another histogram.
        let tabled = scope::bins(Scope::Rgb, &rgb(&nav.pixels), nw, nh);
        assert_ne!(tabled, plain[0], "{what}: the table changed no level");
    }
}

/// The shader's range masks are the CPU's, on the field.
#[test]
fn the_shaders_range_masks_are_the_cpus() {
    let Some((device, queue)) = device("the range masks' GPU check") else {
        return;
    };
    let image = field();
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &range_locals(), -0.3, true);
    eprintln!("range masks, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 3.0 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}

/// With the Detail section on, the shader's range masks read the
/// picture from before it, as the CPU's do: on the field dehazed, the
/// masks that the dehazed field would move are where the field puts
/// them.
#[test]
fn the_shaders_range_masks_read_the_picture_from_before_detail() {
    use greycard_render::finish::{local_ab, sample};
    let before = field();
    let mut after = before.clone();
    greycard_core::develop::dehaze::dehaze(
        &mut after,
        &greycard_core::develop::dehaze::DehazeOptions { amount: 0.6 },
    );
    // The premise: read off the dehazed field, a window moves.
    let locals = range_locals();
    let (ab0, ab1) = (local_ab(&before), local_ab(&after));
    let (w, h) = (before.width, before.height);
    let moved = (0..w * h)
        .filter(|&i| {
            let (x, y) = (i % w, i / w);
            let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / w as f32);
            let at = |img: &WorkingImage, ab: &[[f32; 2]]| {
                locals[0].weight_sampled(u, v, Some(sample(img.pixel(x, y), Some(ab[i]), -0.3)))
            };
            (at(&before, &ab0) - at(&after, &ab1)).abs() > 0.05
        })
        .count();
    assert!(moved > w * h / 50, "the dehaze moves the window: {moved}");
    let Some((device, queue)) = device("the range masks' sample before Detail") else {
        return;
    };
    let (worst, mean) =
        gpu_against_cpu_sampled(&device, &queue, &after, Some(&before), &locals, -0.3, true);
    eprintln!("range masks read before Detail, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 3.0 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}

/// The range masks' picture goes up only while a drawn mask reads
/// it: a switched-off adjustment's Luminance window leaves it at a
/// texel, switching it on puts it up, switching it off again takes it
/// down, and showing the switched-off one's mask puts it up.
#[test]
fn the_range_sample_goes_up_only_while_a_drawn_mask_reads_it() {
    let Some((device, queue)) = device("the range sample's upload") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width as u32, image.height as u32);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let planes = greycard_render::detail::DetailPlanes::with_sample(
        None,
        Some(Arc::new(image.clone())),
        1.0,
    );
    renderer.set_detail(planes.as_ref());
    let mut local = local_of(vec![(Shape::LUMINANCE, Mode::Add)]);
    local.enabled = false;
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    view.locals = vec![local];
    let size = |r: &Renderer| (r.sample.width(), r.sample.height());
    renderer.render(w, h, &view);
    assert_eq!(size(&renderer), (1, 1), "switched off, nothing reads it");
    view.locals[0].enabled = true;
    renderer.render(w, h, &view);
    assert_eq!(size(&renderer), (w, h), "switched on");
    view.locals[0].enabled = false;
    renderer.render(w, h, &view);
    assert_eq!(size(&renderer), (1, 1), "switched off again");
    view.show_mask = Some(0);
    renderer.render(w, h, &view);
    assert_eq!(size(&renderer), (w, h), "its mask shown");
    renderer.set_detail(None);
    assert_eq!(size(&renderer), (1, 1), "a develop without one");
}

/// Refined masks on the GPU are the CPU's: the range masks above,
/// one of them inverted, each refined against the field. The shader is
/// handed the refined raster alone, so a shape or the invert read
/// again on top of it would be far off.
#[test]
fn the_shaders_refined_masks_are_the_cpus() {
    let image = field();
    let picture = greycard_render::refine::mask_picture(&image);
    let aspect = image.height as f32 / image.width as f32;
    let mut locals = range_locals();
    locals[3].mask.invert = true;
    for (k, l) in locals.iter_mut().enumerate() {
        l.mask.refine = 0.2 + 0.2 * k as f32;
        l.refine(&picture, aspect, -0.3, 0.5);
        assert!(l.refined.is_some(), "local {k} refined");
    }
    let packed = super::locals::locals_gpu(&locals, 8192, None);
    assert_eq!(packed.shapes.len(), locals.len(), "one raster a mask");
    assert_eq!(packed.rasters.len(), locals.len());
    let Some((device, queue)) = device("the refined masks' GPU check") else {
        return;
    };
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &locals, -0.3, true);
    eprintln!("refined masks, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 3.0 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}

/// Two Skies' wide rasters beside a brush's and a learned mask's
/// narrow ones: the narrow ones in their array at their own size, the
/// wide ones in an array of their own, each read inside its own size
/// as `Raster::at` reads it on the CPU. The wide ones' patterns are
/// finer than a narrow texel and differ from each other, so reading a
/// layer in the wrong array, the wrong layer, or at the wrong size is
/// far off; and each local is checked alone.
#[test]
fn wide_rasters_beside_narrow_ones_are_the_cpus() {
    use greycard_edit::brush::Raster;
    let image = field();
    let aspect = image.height as f32 / image.width as f32;
    let pattern = |w: usize, period: f32| {
        let h = greycard_edit::brush::raster_height(w, aspect);
        let data = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (u, v) = (x as f32 / w as f32, y as f32 / w as f32);
                let ring = 0.5 + 0.5 * ((u * 7.0 + v * 5.0) * period).sin();
                let block = if (u - 0.3).abs() < 0.2 && v < 0.4 {
                    1.0
                } else {
                    0.0
                };
                ((ring * 0.6 + block * 0.4) * 255.0).round() as u8
            })
            .collect();
        RasterRef(Arc::new(Raster::from_data(aspect, w, data)))
    };
    let sky = pattern(WIDE_RASTER_WIDTH, 37.0);
    let other_sky = pattern(WIDE_RASTER_WIDTH, 23.0);
    assert_eq!((sky.0.width, sky.0.height), (4096, 2731));
    let subject = pattern(RASTER_WIDTH, 11.0);
    let mut stroke =
        greycard_edit::brush::Stroke::new(greycard_edit::brush::Op::Add, 0.12, 0.6, 1.0);
    stroke.points = vec![[0.2, 0.2], [0.5, 0.4], [0.8, 0.3]];
    let strokes = vec![stroke];
    let brush = RasterRef(Arc::new(Raster::of(&strokes, aspect)));
    let with = |shape: Shape, raster: &RasterRef| {
        let mut l = local_of(vec![(shape, Mode::Add)]);
        l.rasters = vec![Some(raster.clone())];
        l
    };
    // Narrow, wide, narrow, wide: each array's layers in their order.
    let locals = vec![
        with(Shape::Brush { strokes }, &brush),
        with(Shape::Sky { picks: Vec::new() }, &sky),
        with(Shape::Subject {}, &subject),
        with(Shape::Sky { picks: Vec::new() }, &other_sky),
    ];
    let gpu_locals = super::locals::locals_gpu(&locals, 8192, None);
    assert_eq!(gpu_locals.rasters.len(), 2);
    assert_eq!(gpu_locals.wide.len(), 2);
    assert_eq!(
        super::locals::Brushes::size(&gpu_locals.rasters),
        (2048, 1365),
        "the narrow array keeps the narrow size"
    );
    assert_eq!(super::locals::Brushes::size(&gpu_locals.wide), (4096, 2731));
    let Some((device, queue)) = device("the wide rasters' GPU check") else {
        return;
    };
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &locals, 0.0, true);
    eprintln!("narrow and wide rasters, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 3.0 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}

/// A brush that cuts: its paint and its cut in two layers, joined on
/// the GPU as on the CPU, over a gradient it adds to and takes from;
/// and the same strokes in a brush joined by Intersect, which reads
/// its paint alone in one layer.
#[test]
fn a_brushs_cut_is_the_cpus() {
    use greycard_edit::brush::{Op, Raster, Stroke};
    let image = field();
    let aspect = image.height as f32 / image.width as f32;
    let stroke = |op: Op, points: Vec<[f32; 2]>, flow: f32| Stroke {
        points,
        ..Stroke::new(op, 0.08, 0.6, flow)
    };
    let strokes = vec![
        stroke(Op::Add, vec![[0.6, 0.1], [0.9, 0.5]], 1.0),
        stroke(Op::Subtract, vec![[0.1, 0.2], [0.4, 0.3]], 1.0),
        stroke(Op::Subtract, vec![[0.2, 0.5], [0.7, 0.4]], 0.5),
        stroke(Op::Add, vec![[0.3, 0.1], [0.3, 0.6]], 0.4),
        stroke(Op::Erase, vec![[0.15, 0.25], [0.2, 0.3]], 1.0),
    ];
    let brush = RasterRef(Arc::new(Raster::of(&strokes, aspect)));
    assert!(brush.0.cut().is_some());
    let gradient = Shape::Linear {
        from: [0.0, 0.0],
        to: [1.0, 0.6],
    };
    let with = |mode: Mode| {
        let mut l = local_of(vec![
            (gradient.clone(), Mode::Add),
            (
                Shape::Brush {
                    strokes: strokes.clone(),
                },
                mode,
            ),
        ]);
        l.rasters = vec![None, Some(brush.clone())];
        l
    };
    let locals = vec![with(Mode::Add), with(Mode::Intersect)];
    let packed = super::locals::locals_gpu(&locals, 8192, None);
    assert_eq!(packed.rasters.len(), 3, "two layers and one");
    let is_cut = |l: &super::locals::Layer| matches!(l.plane, super::locals::Plane::Cut(_));
    assert!(is_cut(&packed.rasters[1]) && !is_cut(&packed.rasters[2]));
    // The cut takes the mask away where the gradient gave it.
    let cut = locals[0].weight_sampled(0.4, 0.3, None);
    assert!(cut < 0.05, "{cut}");
    let Some((device, queue)) = device("the brush cut's GPU check") else {
        return;
    };
    for local in &locals {
        let (worst, mean) = gpu_against_cpu(
            &device,
            &queue,
            &image,
            std::slice::from_ref(local),
            0.0,
            true,
        );
        eprintln!("a brush's cut, GPU against CPU: max {worst:.4}, mean {mean:.5}");
        assert!(worst <= 3.0 / 255.0, "max {worst}");
        assert!(mean <= 0.5 / 255.0, "mean {mean}");
    }
}

/// The shader's linear gradient eases out of both ends as `Shape::at`
/// does (issue 182), across the frame, down it, and at a slant: a
/// straight ramp is ten levels and more out of the eased one over
/// most of its length.
#[test]
fn a_linear_gradients_ease_is_the_cpus() {
    let image = field();
    let locals: Vec<Local> = [
        ([0.1, 0.0], [0.9, 0.0]),
        ([0.0, 0.6], [0.0, 0.05]),
        ([0.2, 0.1], [0.7, 0.5]),
    ]
    .into_iter()
    .map(|(from, to)| local_of(vec![(Shape::Linear { from, to }, Mode::Add)]))
    .collect();
    let Some((device, queue)) = device("the linear gradient's GPU check") else {
        return;
    };
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &locals, 0.0, true);
    eprintln!("linear gradients, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 1.5 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}

/// A switched-off adjustment's mask can still be shown, and its
/// range shapes read the picture for it even when no switched-on
/// one does: not an empty sample, which painted a window from 0
/// over the whole frame and a color window over none of it.
#[test]
fn a_switched_off_range_mask_shows_what_it_would_take() {
    let off = |shape: Shape| {
        let mut l = local_of(vec![(shape, Mode::Add)]);
        l.enabled = false;
        l
    };
    let dark = off(Shape::Luminance {
        low: 0.0,
        high: 0.3,
        low_feather: 0.0,
        high_feather: 0.05,
    });
    let color = off(Shape::color_at(250.0));
    assert_eq!(range_reads(std::slice::from_ref(&dark)), 1.0);
    assert_eq!(range_reads(&[dark.clone(), color.clone()]), 2.0);
    assert_eq!(range_reads(&[local_of(vec![])]), 0.0);
    let Some((device, queue)) = device("the switched-off range mask's check") else {
        return;
    };
    let image = field();
    for local in [dark, color] {
        let (worst, _) = gpu_against_cpu(
            &device,
            &queue,
            &image,
            std::slice::from_ref(&local),
            0.0,
            true,
        );
        assert!(worst <= 3.0 / 255.0, "max {worst}");
    }
}

/// The mixer reads the mean the color windows made, brought to its
/// own exposure, rather than making it again: a picture with the
/// mixer on and a color window whose look does nothing is the
/// picture without the window, to the byte.
#[test]
fn the_mixer_reads_the_color_windows_mean() {
    let Some((device, queue)) = device("the shared mean's check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    view.light.exposure = 0.7;
    view.mixer.enabled = true;
    view.mixer.hue[1] = 20.0;
    view.mixer.saturation[5] = 0.6;
    let mut shot = |view: &View| {
        let target = renderer.render(w as u32, h as u32, view).0;
        renderer.read_back(&target).expect("read back")
    };
    let without = shot(&view);
    view.locals = vec![local_of(vec![(Shape::color_at(250.0), Mode::Add)])];
    let with = shot(&view);
    // Within a level: the mean is one computation shared by the
    // window and the mixer, but the mixer re-exposes it, and a
    // backend that contracts multiplies (Metal on the Mac runner)
    // rounds that a last bit apart from Vulkan's.
    let worst = with
        .as_raw()
        .iter()
        .zip(without.as_raw())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 1,
        "the window changed the mixer's picture by {worst} levels"
    );
    // And the mixer does act, so the check is of something.
    view.mixer.enabled = false;
    assert!(shot(&view) != without);
}

/// A picture read through a turn it has not caught up with draws
/// what the picture developed at that turn draws: the texture
/// turned on the CPU (`orient`, as the develop turns it) and read
/// straight, against the unturned texture read through
/// `source_turn`, for each quarter. The mixer's local mean and
/// the cubic reader both read about a pixel, and a mask sits off
/// center in the turned picture's own positions, so a reader or a
/// mask left in the texture's positions shows.
#[test]
fn a_texture_read_through_a_turn_is_the_turned_texture() {
    use greycard_core::develop::orient;
    use greycard_core::raw::Orientation;
    let Some((device, queue)) = device("the lagging turn's check") else {
        return;
    };
    let image = field();
    // A guide plane whose texels divide the picture, turned with
    // it by the same map, so the texture's guide read through the
    // turn can be told from the turned one's.
    let scale = 8;
    let guide_of = |w: usize, h: usize, at: &dyn Fn(usize, usize) -> f32| {
        let data: Vec<f32> = (0..h / scale)
            .flat_map(|y| (0..w / scale).map(move |x| (x, y)))
            .map(|(x, y)| at(x, y))
            .collect();
        greycard_render::finish::Guide {
            width: w / scale,
            height: h / scale,
            scale,
            range: greycard_render::finish::plane_range(&data),
            data,
            picture: None,
        }
    };
    let plain = |x: usize, y: usize| ((x * 7 + y * 3) % 11) as f32 * 0.3 - 1.5;
    let (iw, ih) = (image.width, image.height);
    let guide = guide_of(iw, ih, &plain);
    let mut renderer = Renderer::new(&device, &queue);
    for ((quarters, orientation), cubic) in [
        (1u8, Orientation::Rotate90),
        (2, Orientation::Rotate180),
        (3, Orientation::Rotate270),
    ]
    .into_iter()
    .flat_map(|q| [(q, true), (q, false)])
    {
        let turned = orient(image.clone(), orientation);
        let (w, h) = (turned.width, turned.height);
        let (gw, gh) = (iw / scale, ih / scale);
        let turned_guide = guide_of(w, h, &|x, y| {
            let (tx, ty) = crate::render::texel_of(
                (x as i64, y as i64),
                (w as u32 / scale as u32, h as u32 / scale as u32),
                quarters,
            );
            assert!((tx as usize) < gw && (ty as usize) < gh);
            plain(tx as usize, ty as usize)
        });
        let mut view = View::blank();
        view.light.tone.shadows = 0.6;
        view.light.tone.highlights = -0.5;
        view.center = (w as f32 / 2.0, h as f32 / 2.0);
        view.plane = (w as f32, h as f32);
        view.frame_size = (w as f32, h as f32);
        view.cubic = cubic;
        view.mixer.enabled = true;
        view.mixer.hue[1] = 20.0;
        view.mixer.saturation[5] = 0.6;
        let mut local = local_of(vec![(
            Shape::Radial {
                center: [0.3, 0.2],
                radius: [0.15, 0.1],
                angle: 0.0,
                feather: 0.3,
            },
            Mode::Add,
        )]);
        local.baked.light.exposure = 1.0;
        view.locals = vec![local];
        let mut shot = |source: &WorkingImage, guide: &greycard_render::finish::Guide, lag: u8| {
            renderer.upload(&Halves::from_image(source, None));
            renderer.set_guide(guide);
            let v = View {
                source_turn: lag,
                ..view.clone()
            };
            let target = renderer.render(w as u32, h as u32, &v).0;
            renderer.read_back(&target).expect("read back")
        };
        let developed = shot(&turned, &turned_guide, 0);
        let lagging = shot(&image, &guide, quarters);
        let worst = developed
            .as_raw()
            .iter()
            .zip(lagging.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        eprintln!("{quarters} quarters, cubic {cubic}: at most {worst} levels apart");
        assert!(
            worst <= 1,
            "{quarters} quarters, cubic {cubic}: the lagging texture is {worst} levels off"
        );
        // And reading it straight is another picture, so the
        // check is of the turn.
        if quarters % 2 == 0 {
            assert!(shot(&image, &guide, 0) != developed);
            // And the guide is read through the turn too: the
            // texture's own guide read straight is another picture.
            assert!(shot(&image, &turned_guide, quarters) != developed);
        }
    }
}

/// The color pick's mean at each of its sizes is its square's, the
/// square clamped at the picture's edges, of the picture as the GPU
/// holds it.
#[test]
fn the_pick_reads_the_mean_of_its_square_at_each_size() {
    use crate::render::{SAMPLE_SIZES, sample_reach};
    let Some((device, queue)) = device("the pick sample's check") else {
        return;
    };
    let image = field();
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (w, h) = (image.width as i64, image.height as i64);
    let held = |x: i64, y: i64, k: usize| {
        half::f16::from_f32(image.data[(y * w + x) as usize * 3 + k]).to_f32()
    };
    for size in SAMPLE_SIZES {
        let reach = i64::from(sample_reach(size));
        assert_eq!(2 * reach + 1, i64::from(size));
        for (x, y) in [(180, 120), (3, 7), (w - 1, h - 1)] {
            let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
            for yy in (y - reach).max(0)..(y + reach + 1).min(h) {
                for xx in (x - reach).max(0)..(x + reach + 1).min(w) {
                    for (k, s) in sum.iter_mut().enumerate() {
                        *s += held(xx, yy, k);
                    }
                    n += 1.0;
                }
            }
            let want = sum.map(|v| v / n);
            let got = renderer
                .sample(x, y, reach as u32)
                .expect("sampled")
                .expect("on the picture");
            for k in 0..3 {
                assert!(
                    (got[k] - want[k]).abs() <= 1e-5 * want[k].abs().max(1.0),
                    "{size} at {x},{y}: {got:?} against {want:?}"
                );
            }
        }
    }
    // Any other size reads as the first, the droppers' own 5x5.
    assert_eq!(sample_reach(7), 2);
}

/// A dropper's read during a turn's lag is the read of the develop
/// at the new turn: the unturned texture sampled at the texel
/// `texel_of` names is the turned texture sampled at the pixel.
#[test]
fn a_pick_through_a_turn_reads_the_pixel_the_turned_develop_has() {
    use greycard_core::develop::orient;
    use greycard_core::raw::Orientation;
    let Some((device, queue)) = device("the lagging pick's check") else {
        return;
    };
    let image = field();
    let mut renderer = Renderer::new(&device, &queue);
    for (lag, orientation) in [
        (1u8, Orientation::Rotate90),
        (2, Orientation::Rotate180),
        (3, Orientation::Rotate270),
    ] {
        let turned = orient(image.clone(), orientation);
        let size = (turned.width as u32, turned.height as u32);
        let points = [
            (0i64, 0i64),
            (7, 3),
            (40, 150),
            (size.0 as i64 - 1, size.1 as i64 - 2),
        ];
        renderer.upload(&Halves::from_image(&turned, None));
        let developed: Vec<_> = points
            .iter()
            .map(|&(x, y)| renderer.sample(x, y, 2).expect("sampled"))
            .collect();
        renderer.upload(&Halves::from_image(&image, None));
        for (k, &(x, y)) in points.iter().enumerate() {
            let (tx, ty) = crate::render::texel_of((x, y), size, lag);
            let lagging = renderer.sample(tx, ty, 2).expect("sampled");
            assert!(
                lagging.is_some(),
                "{lag} quarters at {x},{y}: off the picture"
            );
            assert_eq!(lagging, developed[k], "{lag} quarters at {x},{y}");
        }
    }
}

/// The Light section switched off keeps the base curve on the GPU
/// as `finish_pixel` does (issue #9, where off took the curve away
/// and the picture got darker). The check is against the CPU: the
/// view for the section off with sliders set, through
/// `effective()`, draws what `finish_pixel` makes of the default
/// edit, curve and all. The same sliders on are drawn first, so a
/// view that ignored them could not pass for one that undid them.
#[test]
fn the_light_switch_off_keeps_the_base_curve_on_the_gpu() {
    let Some((device, queue)) = device("the light switch's check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let mut shot = |view: &View| {
        let target = renderer.render(w as u32, h as u32, view).0;
        renderer.read_back(&target).expect("read back")
    };
    let mut set = Light {
        exposure: 1.2,
        ..Light::default()
    };
    set.tone.contrast = 1.4;
    set.tone.whites = 0.5;
    set.tone.blacks = -0.1;
    view.light = set;
    let lit = shot(&view);
    set.enabled = false;
    view.light = set.effective();
    let off = shot(&view);
    assert!(lit != off, "the sliders act, so the check is of something");
    // And that picture is the CPU's, to a level or so: sRGB, the
    // renderer's output until told otherwise, and the display
    // table the identity.
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let global = Baked::global(&greycard_edit::Edit::default(), Source::SCENE);
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let mut worst = 0.0f32;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            let px = [seen[i], seen[i + 1], seen[i + 2]];
            let cpu = greycard_render::finish::finish_pixel(px, &global, &[], &to_out);
            let gpu = off.get_pixel(x as u32, y as u32);
            for k in 0..3 {
                worst = worst.max((cpu[k] - f32::from(gpu[k]) / 255.0).abs());
            }
        }
    }
    eprintln!("light off, GPU against CPU: max difference {worst:.4}");
    assert!(worst < 2.5 / 255.0, "{worst}");
}

/// AgX on the GPU is `agx::tone_agx` on the CPU, over the parity
/// frame's primaries, near blacks and highlights past white, at
/// exposures from three stops down to four up: the switch reaches
/// the shader through `with_look`, and both sides read the same
/// field of the edit.
#[test]
fn the_agx_curve_on_the_gpu_is_the_cpus() {
    a_display_curve_on_the_gpu_is_the_cpus(greycard_edit::DisplayCurve::Agx, "the AgX curve");
}

/// The gate between a fitted look table and a picture's display
/// curve, on both sides: a table fitted under AgX applies to a
/// picture on AgX and is no look at all on one on per channel, the
/// GPU's picture then being, level for level, its picture with no
/// look; a general table applies under both; and wherever a table
/// applies the GPU is the CPU's finish with it. The gate is one
/// decision (`look::gate`) made before either side is handed a
/// table, which is what the agreement rests on.
#[test]
fn a_fitted_table_is_off_under_another_curve_on_both_sides() {
    use greycard_edit::DisplayCurve;
    let Some((device, queue)) = device("the fitted table's gate") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let tagged = |comments: &[&str]| {
        let mut t = (*look_tables()[0]).clone();
        t.comments = comments.iter().map(|c| c.to_string()).collect();
        Arc::new(t)
    };
    let fitted = tagged(&[greycard_edit::look::FITTED, "display_curve: agx"]);
    let general = tagged(&["made by a grading application"]);
    let mut render = |edit: &greycard_edit::Edit, look: Option<&lut::Look>| {
        renderer.set_look(look);
        renderer.set_output(to_out);
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            ..View::with_look(edit)
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        let shown = renderer.read_back(&target).expect("read back");
        let gpu: Vec<u8> = shown.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let cpu = greycard_render::finish::finish_with(
            &seen,
            None,
            &Baked::global(edit, Source::SCENE),
            &[],
            |x, y| ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / w as f32),
            |_, _| (0.0, None),
            None,
            None,
            look.filter(|l| !l.is_off()),
            &to_out,
            |v: f32| v,
        );
        (cpu, gpu)
    };
    let worst = |cpu: &[f32], gpu: &[u8]| {
        cpu.iter()
            .zip(gpu)
            .map(|(c, g)| (c - f32::from(*g) / 255.0).abs())
            .fold(0.0f32, f32::max)
    };
    let mean_levels = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| (f64::from(*x) - f64::from(*y)).abs())
            .sum::<f64>()
            / a.len() as f64
    };
    for curve in DisplayCurve::ALL {
        let edit = greycard_edit::Edit {
            display_curve: curve,
            ..Default::default()
        };
        let (bare_cpu, bare_gpu) = render(&edit, None);
        for (table, what) in [(&fitted, "fitted under AgX"), (&general, "general")] {
            let resolved = lut::Look::new(table.clone(), 1.0).unwrap();
            let look = greycard_edit::look::gate(Some(resolved), curve);
            let applies = what == "general" || curve == DisplayCurve::Agx;
            assert_eq!(look.is_some(), applies, "{what} under {curve:?}");
            let (cpu, gpu) = render(&edit, look.as_ref());
            let d = worst(&cpu, &gpu);
            let moved = mean_levels(&gpu, &bare_gpu);
            eprintln!(
                "{what} under {curve:?}: applied {applies}, GPU against CPU {:.2} levels, \
                 {moved:.2} levels from no look on average",
                d * 255.0
            );
            assert!(d < 2.5 / 255.0, "{what} under {curve:?}: {d}");
            if applies {
                assert!(moved > 1.0, "{what} under {curve:?} changed nothing");
            } else {
                assert_eq!(gpu, bare_gpu, "{what} under {curve:?} on the GPU");
                assert_eq!(cpu, bare_cpu, "{what} under {curve:?} on the CPU");
            }
        }
    }
}

/// Midtones on the GPU is the CPU's: along its travel, at three
/// exposures and two contrasts, beside the shadows and the highlights
/// it sits between, the guide plane read, and in a mask that adds its
/// own over the picture's, past the slider's limit where the sum is
/// held; and the shadows and highlights summed past it the same way,
/// under one mask and under two overlapping, either sign.
#[test]
fn midtones_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::{finish_with, guide_plane};
    let Some((device, queue)) = device("the midtones check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let mut guide = guide_plane(&seen);
    for v in &mut guide.data {
        *v = half::f16::from_f32(*v).to_f32();
    }
    let source = Source::SCENE;
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    renderer.set_guide(&guide);
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let iw = w as f32;
    let plain = {
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source,
            ..View::with_look(&greycard_edit::Edit::default())
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        renderer.read_back(&target).expect("read back")
    };
    let mut cases = Vec::new();
    for exposure in [-1.0f32, 0.0, 1.0] {
        for contrast in [1.0f32, 1.3] {
            for midtones in [-2.0f32, -0.6, 1.0, 2.0] {
                cases.push((exposure, contrast, midtones, 0.0, 0.0, vec![]));
            }
        }
    }
    cases.push((0.3, 1.0, 1.5, 1.0, -1.0, vec![]));
    cases.push((0.0, 1.0, -1.5, -1.0, 1.5, vec![]));
    // A mask over the right half adding its own past the limit, its
    // midtones, shadows, and highlights; a second over the right two
    // thirds, overlapping it.
    cases.push((0.0, 1.0, 1.5, 0.0, 0.0, vec![[1.5f32, 0.0, 0.0]]));
    cases.push((0.0, 1.0, -0.5, 0.0, 0.0, vec![[-2.0, 0.0, 0.0]]));
    cases.push((0.0, 1.0, 0.0, 1.5, 0.0, vec![[0.0, 1.5, 0.0]]));
    cases.push((0.0, 1.0, 0.0, -1.0, 0.0, vec![[0.0, -2.0, 0.0]]));
    cases.push((0.0, 1.0, 0.0, 0.0, 1.5, vec![[0.0, 0.0, 2.0]]));
    cases.push((0.0, 1.0, 0.0, 0.0, -1.5, vec![[0.0, 0.0, -1.5]]));
    cases.push((
        0.0,
        1.0,
        0.0,
        1.0,
        -1.0,
        vec![[0.0, 1.0, -1.0], [0.0, 1.5, -1.5]],
    ));
    cases.push((
        0.3,
        1.0,
        0.5,
        -1.0,
        1.0,
        vec![[0.5, -1.5, 1.5], [1.0, -1.0, 1.0]],
    ));
    for (exposure, contrast, midtones, shadows, highlights, local) in cases {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = exposure;
        edit.light.tone.contrast = contrast;
        edit.light.tone.midtones = midtones;
        edit.light.tone.shadows = shadows;
        edit.light.tone.highlights = highlights;
        for (i, [m, s, hl]) in local.iter().copied().enumerate() {
            let mut look = Look::default();
            look.light.tone.midtones = m;
            look.light.tone.shadows = s;
            look.light.tone.highlights = hl;
            let from = [0.45 - 0.2 * i as f32, 0.0];
            edit.adjustments.push(greycard_edit::Adjustment {
                id: 1 + i as u64,
                mask: Mask {
                    components: vec![Component {
                        shape: Shape::Linear {
                            from,
                            to: [from[0] + 0.1, 0.0],
                        },
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                look,
                ..Default::default()
            });
        }
        let shift = greycard_render::testing::white_shift();
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect();
        let global = Baked::global(&edit, source);
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source,
            locals: locals.clone(),
            ..View::with_look(&edit)
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        let shown = renderer.read_back(&target).expect("read back");
        let cpu = finish_with(
            &seen,
            None,
            &global,
            &locals,
            |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
            |_, _| (0.0, None),
            Some((&guide, iw)),
            None,
            None,
            &to_out,
            |v: f32| v,
        );
        let mut worst = (0.0f32, 0, 0);
        let mut moved = 0usize;
        for y in 0..h {
            for x in 0..w {
                let gpu = shown.get_pixel(x as u32, y as u32);
                if gpu != plain.get_pixel(x as u32, y as u32) {
                    moved += 1;
                }
                for k in 0..3 {
                    let d = (cpu[(y * w + x) * 3 + k] - f32::from(gpu[k]) / 255.0).abs();
                    if d > worst.0 {
                        worst = (d, x, y);
                    }
                }
            }
        }
        eprintln!(
            "exposure {exposure}, contrast {contrast}, midtones {midtones}, shadows {shadows}, highlights {highlights}, mask {local:?}: {worst:?}"
        );
        assert!(moved > 0, "the case moves the picture");
        assert!(
            worst.0 < 1.5 / 255.0,
            "exposure {exposure}, contrast {contrast}, midtones {midtones}, mask {local:?}: {worst:?}"
        );
    }
}

/// The output sharpen on the GPU is the CPU's: at 1:1 over the parity
/// frame, at amounts, radii, and thresholds across their ranges, under
/// a mask's look too, every pixel within a level; and at no
/// amount the viewport is the one draw it was, to the bit.
#[test]
fn the_output_sharpen_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::finish_with;
    let Some((device, queue)) = device("the output sharpen check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let source = Source::SCENE;
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let iw = w as f32;
    let draw = |renderer: &mut Renderer, edit: &greycard_edit::Edit, locals: &[Local]| {
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source,
            locals: locals.to_vec(),
            ..View::with_look(edit)
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        renderer.read_back(&target).expect("read back")
    };
    let plain = draw(&mut renderer, &greycard_edit::Edit::default(), &[]);
    let mut off = greycard_edit::Edit::default();
    off.output_sharpen.radius = 2.5;
    off.output_sharpen.threshold = 0.05;
    assert_eq!(
        draw(&mut renderer, &off, &[]),
        plain,
        "no amount, no change"
    );
    let mut cases = Vec::new();
    for amount in [0.3f32, 1.0, 2.0] {
        for radius in [0.5f32, 1.0, 3.0] {
            for threshold in [0.0f32, 0.01, 0.05] {
                cases.push((amount, radius, threshold, false, false));
            }
        }
    }
    cases.push((1.5, 1.5, 0.01, true, false));
    // Under AgX's rail, a color curve putting channels under zero at the
    // sharpen, which holds them at zero there as before the gamut op.
    cases.push((1.5, 1.0, 0.0, false, true));
    cases.push((1.5, 1.5, 0.01, true, true));
    for (amount, radius, threshold, masked, agx) in cases {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.4;
        if agx {
            edit.display_curve = greycard_edit::DisplayCurve::Agx;
            edit.curves.red_green = vec![[0.0, 0.85], [1.0, 0.85]];
            edit.curves.blue_yellow = vec![[0.0, 0.2], [1.0, 0.2]];
        }
        edit.output_sharpen.amount = amount;
        edit.output_sharpen.radius = radius;
        edit.output_sharpen.threshold = threshold;
        if masked {
            let mut look = Look::default();
            look.light.exposure = -1.0;
            edit.adjustments.push(greycard_edit::Adjustment {
                id: 1,
                mask: Mask {
                    components: vec![Component {
                        shape: Shape::Linear {
                            from: [0.45, 0.0],
                            to: [0.55, 0.0],
                        },
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                look,
                ..Default::default()
            });
        }
        let shift = greycard_render::testing::white_shift();
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect();
        let global = Baked::global(&edit, source);
        let shown = draw(&mut renderer, &edit, &locals);
        let cpu = finish_with(
            &seen,
            None,
            &global,
            &locals,
            |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
            |_, _| (0.0, None),
            None,
            None,
            None,
            &to_out,
            |v: f32| v,
        );
        let mut unsharpened = edit.clone();
        unsharpened.output_sharpen.amount = 0.0;
        let before = draw(&mut renderer, &unsharpened, &locals);
        let (mut worst, mut sum, mut moved) = ((0.0f32, 0, 0), 0.0f64, 0usize);
        for y in 0..h {
            for x in 0..w {
                let gpu = shown.get_pixel(x as u32, y as u32);
                if gpu != before.get_pixel(x as u32, y as u32) {
                    moved += 1;
                }
                for k in 0..3 {
                    let d = (cpu[(y * w + x) * 3 + k] - f32::from(gpu[k]) / 255.0).abs();
                    sum += f64::from(d);
                    if d > worst.0 {
                        worst = (d, x, y);
                    }
                }
            }
        }
        eprintln!(
            "amount {amount}, radius {radius}, threshold {threshold}, mask {masked}, agx {agx}: \
             {moved} pixels moved, worst {:.2} levels at {},{}, mean {:.3} levels",
            worst.0 * 255.0,
            worst.1,
            worst.2,
            sum / (w * h * 3) as f64 * 255.0
        );
        assert!(moved > w * h / 10, "the case moves the picture");
        // Within the read back's own rounding: a level at the most, and
        // a fifth of one on the mean. The mean mostly measures the gamut
        // op's float rounding on the frame's saturated colors (0.177 on
        // lavapipe with nothing sharpened; the clamp's came under 0.15),
        // since the sharpen moves a few hundred pixels of the frame:
        // the worst pixel's gate does the work.
        assert!(
            worst.0 < 1.0 / 255.0 && sum / ((w * h * 3) as f64) < 0.2 / 255.0,
            "amount {amount}, radius {radius}, threshold {threshold}, agx {agx}: {worst:?}"
        );
    }
}

/// The viewport at `zoom` (a whole number, 1 and up) over `seen`, as the
/// shader takes it, worked on the CPU: each target pixel's picture read
/// bilinearly where the view puts it, finished to the look table, the
/// luminance blurred by the output sharpen's taps a picture's pixel
/// apart, its blur held only at the picture's own edges (the margin
/// past the window drawn as the window is), and on to the output.
/// `whole`: masks whole over the frame, whose shares (at radii of their
/// own or the picture's) set every pixel's terms alike; each term's
/// blur is its own radius's, the margin the widest's. `blocks`: the
/// setting, past 1:1 drawing picture pixels as blocks. With each
/// pixel, what its Show mask paints (`output_sharpen::shown`). `None`
/// where the target shows the canvas.
#[allow(clippy::too_many_arguments)]
fn osharp_view_on_the_cpu(
    seen: &WorkingImage,
    global: &Baked,
    whole: &[greycard_render::finish::Local],
    blocks: bool,
    zoom: usize,
    center: (f32, f32),
    (vw, vh): (usize, usize),
    to_out: &[[f32; 3]; 3],
) -> Vec<Option<([f32; 3], f32)>> {
    use greycard_render::finish::{finish_pixel_display, finish_pixel_output};
    use greycard_render::output_sharpen::{Plan, half_width, luminance, moved, shown, soft};
    let plan = Plan::finishing(&global.output_sharpen, whole)
        .unwrap()
        .holding(global.agx_railed());
    let on: Vec<(&Baked, f32)> = whole.iter().map(|l| (&l.baked, 1.0)).collect();
    let mut amounts = vec![0.0; plan.terms()];
    plan.amounts_at(&on, &mut amounts);
    let (radii, reads) = plan.blurs();
    let thresholds: Vec<f32> = plan.thresholds().collect();
    let z = zoom as f32;
    let taps: Vec<(f32, usize)> = radii.iter().map(|&r| (r * z, half_width(r))).collect();
    let m = taps.iter().map(|t| t.1).max().unwrap() * zoom;
    let (lw, lh) = (vw + 2 * m, vh + 2 * m);
    let (w, h) = (seen.width, seen.height);
    // The frame position under a pixel of the margined texture.
    let q = |x: usize, y: usize| {
        (
            (x as f32 + 0.5 - m as f32 - vw as f32 * 0.5) / z + center.0,
            (y as f32 + 0.5 - m as f32 - vh as f32 * 0.5) / z + center.1,
        )
    };
    let inside = |(qx, qy): (f32, f32)| qx >= 0.0 && qy >= 0.0 && qx < w as f32 && qy < h as f32;
    let bilinear = |(qx, qy): (f32, f32)| {
        let (u, v) = (qx - 0.5, qy - 0.5);
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = (u - x0, v - y0);
        let at = |x: f32, y: f32| {
            seen.pixel(
                (x.max(0.0) as usize).min(w - 1),
                (y.max(0.0) as usize).min(h - 1),
            )
        };
        let (a, b, c, d) = (
            at(x0, y0),
            at(x0 + 1.0, y0),
            at(x0, y0 + 1.0),
            at(x0 + 1.0, y0 + 1.0),
        );
        [0, 1, 2].map(|k| {
            (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy
        })
    };
    // Drawn as blocks a pixel reads at the center of the picture pixel
    // under it, and the sharpen's blur at the center of the margined
    // pixel that center is in (`magnify`); otherwise a pixel's own.
    let past = magnify::blocked(z, 1.0, blocks);
    let read_at = |at: (f32, f32)| if past { magnify::snap(at, 1.0) } else { at };
    let blur_at = |x: usize, y: usize| {
        if !past {
            return (x, y);
        }
        let s = magnify::snap(q(x, y), 1.0);
        (
            ((s.0 - center.0) * z + vw as f32 * 0.5 + m as f32).floor() as usize,
            ((s.1 - center.1) * z + vh as f32 * 0.5 + m as f32).floor() as usize,
        )
    };
    let colors: Vec<Option<[f32; 3]>> = (0..lw * lh)
        .map(|i| {
            let at = q(i % lw, i / lw);
            inside(at).then(|| {
                finish_pixel_display(
                    bilinear(read_at(at)),
                    global,
                    &on,
                    0.0,
                    None,
                    None,
                    None,
                    None,
                )
            })
        })
        .collect();
    let l: Vec<f32> = colors
        .iter()
        .map(|c| c.map_or(f32::NAN, luminance))
        .collect();
    // The pixels the taps are held between: the picture's.
    let xs: Vec<usize> = (0..lw)
        .filter(|&x| colors[(lh / 2) * lw + x].is_some())
        .collect();
    let ys: Vec<usize> = (0..lh)
        .filter(|&y| colors[y * lw + lw / 2].is_some())
        .collect();
    let (x0, x1) = (xs[0], *xs.last().unwrap());
    let (y0, y1) = (ys[0], *ys.last().unwrap());
    let blur_line = |(sigma, n): (f32, usize),
                     len_lo: usize,
                     len_hi: usize,
                     at: &dyn Fn(usize) -> f32,
                     c: usize| {
        let s = sigma.max(1e-3);
        let (mut acc, mut sum) = (0.0f32, 0.0f32);
        for i in -(n as i64)..=n as i64 {
            let d = i as f32 * z;
            let j = (c as i64 + i * zoom as i64).clamp(len_lo as i64, len_hi as i64) as usize;
            let wgt = (-(d * d) / (2.0 * s * s)).exp();
            acc += wgt * at(j);
            sum += wgt;
        }
        acc / sum
    };
    let across: Vec<Vec<f32>> = taps
        .iter()
        .map(|&t| {
            let mut across = vec![f32::NAN; lw * lh];
            for y in y0..=y1 {
                for x in x0..=x1 {
                    across[y * lw + x] = blur_line(t, x0, x1, &|j| l[y * lw + j], x);
                }
            }
            across
        })
        .collect();
    (0..vw * vh)
        .map(|i| {
            let (x, y) = (i % vw + m, i / vw + m);
            let c = colors[y * lw + x]?;
            let (bx, by) = blur_at(x, y);
            let here = l[y * lw + x];
            let (mut amount, mut delta) = (0.0f32, 0.0f32);
            let mut terms = Vec::new();
            for (k, (&a, read)) in amounts.iter().zip(&reads).enumerate() {
                if let (true, Some(b)) = (a > 0.0, read) {
                    let blurred = blur_line(taps[*b], y0, y1, &|j| across[*b][j * lw + bx], by);
                    amount += a;
                    delta += a * soft(here - blurred, thresholds[k]);
                    terms.push((a, here - blurred, thresholds[k]));
                }
            }
            Some((
                finish_pixel_output(
                    moved(c, here, amount, delta, plan.picture.hold),
                    global,
                    None,
                    to_out,
                ),
                shown(terms),
            ))
        })
        .collect()
}

/// The output sharpen at the window's edge is the interior's: at 1:1
/// to 4:1, panned so the picture runs past three sides of the window
/// and its own edge shows on the fourth, on and off the pixel grid, the
/// border pixels are as close to the CPU as the interior's, within a
/// level.
///
/// The pans are eighths and quarters of a pixel at zooms of powers of
/// two, so the view's own bilinear falls on weights every texture unit
/// holds exactly. A real card's filter keeps the weights to about
/// 1/256: with the sharpen all but off, the view alone strays from this
/// exact CPU bilinear by 1.1 levels at a pan of 77/256 and 1.9 at 3:1,
/// and at a pan of 0.3 the sharpen carries it to 4. That is the view's
/// resampling, not the sharpen; the sharpen's edges at 3:1 and 1.5:1
/// are the flat picture's test.
#[test]
fn the_output_sharpen_holds_at_the_windows_edge_at_any_zoom() {
    let Some((device, queue)) = device("the output sharpen's edge check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let (vw, vh) = (40usize, 30usize);
    // Two masks whole over the frame at radii of their own, beside the
    // picture's: three blurs, the margin the widest's.
    let own = |radii: [(f32, Option<f32>); 2]| -> Vec<greycard_render::finish::Local> {
        radii
            .iter()
            .enumerate()
            .map(|(i, &(r, t))| {
                let mut look = Look::default();
                look.detail.output_sharpen = 0.7;
                look.detail.output_sharpen_radius = Some(r);
                look.detail.output_sharpen_threshold = t;
                let a = greycard_edit::Adjustment {
                    id: i as u64 + 1,
                    mask: Mask {
                        components: vec![Component {
                            shape: Shape::Linear {
                                from: [-1.0, 0.0],
                                to: [-2.0, 0.0],
                            },
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    look,
                    ..Default::default()
                };
                greycard_render::finish::Local::of(&a, vec![None], None)
            })
            .collect()
    };
    for (zoom, radius, shift, masks) in [
        (1usize, 3.0f32, 0.0f32, Vec::new()),
        (2, 1.5, 0.0, Vec::new()),
        (4, 3.0, 0.0, Vec::new()),
        (4, 0.5, 0.0, Vec::new()),
        (1, 3.0, 0.25, Vec::new()),
        (1, 1.0, 0.5, Vec::new()),
        (2, 3.0, 0.375, Vec::new()),
        (4, 2.0, 0.375, Vec::new()),
        (4, 1.0, 0.125, Vec::new()),
        (1, 1.0, 0.25, own([(3.0, Some(0.0)), (0.6, None)])),
        (2, 0.8, 0.375, own([(2.5, None), (1.3, Some(0.03))])),
        (4, 1.5, 0.125, own([(0.5, Some(0.0)), (3.0, None)])),
    ] {
        // The picture's left edge in the window, the rest past it, the
        // edge off the pixel grid by `shift` of a picture's pixel.
        let center = (
            vw as f32 / (2.0 * zoom as f32) - 2.0 + shift,
            h as f32 / 2.0 + 1.0 - shift,
        );
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.4;
        edit.output_sharpen.amount = 1.5;
        edit.output_sharpen.radius = radius;
        let global = Baked::global(&edit, Source::SCENE);
        for blocks in [false, true] {
            let view = View {
                zoom: zoom as f32,
                blocks,
                center,
                plane: (w as f32, h as f32),
                frame_size: (w as f32, h as f32),
                locals: masks.clone(),
                ..View::with_look(&edit)
            };
            let shown = {
                let target = renderer.render(vw as u32, vh as u32, &view).0;
                renderer.read_back(&target).expect("read back")
            };
            let cpu = osharp_view_on_the_cpu(
                &seen,
                &global,
                &masks,
                blocks,
                zoom,
                center,
                (vw, vh),
                &to_out,
            );
            let (mut border, mut interior, mut picture) = (0.0f32, 0.0f32, 0usize);
            for y in 0..vh {
                for x in 0..vw {
                    let Some((c, _)) = cpu[y * vw + x] else {
                        continue;
                    };
                    picture += 1;
                    let g = shown.get_pixel(x as u32, y as u32);
                    let d = (0..3)
                        .map(|k| (c[k] - f32::from(g[k]) / 255.0).abs())
                        .fold(0.0f32, f32::max);
                    if x < 3 || y < 3 || x >= vw - 3 || y >= vh - 3 {
                        border = border.max(d);
                    } else {
                        interior = interior.max(d);
                    }
                }
            }
            eprintln!(
                "zoom {zoom}, blocks {blocks}, radius {radius}, shift {shift}, {} masks at own \
             radii: border worst {:.2} levels, interior worst {:.2} levels, {picture} pixels \
             of picture",
                masks.len(),
                border * 255.0,
                interior * 255.0
            );
            assert!(picture > vw * vh / 2, "the picture is on show");
            assert!(
                border < 1.0 / 255.0 && interior < 1.0 / 255.0,
                "zoom {zoom}, blocks {blocks}: border {border}, interior {interior}"
            );
            // Its Show mask, drawn alone as grey, is the CPU's too: a
            // quarter of a level on the mean, the read back's rounding,
            // and under two at the worst, where the knee's slope
            // magnifies the blur's float rounding off the pixel grid
            // (1.2 on an RX 9070 XT at a pan of a quarter).
            let alone = {
                let v = View {
                    show_output_sharpen: true,
                    mask_alone: true,
                    ..view.clone()
                };
                let target = renderer.render(vw as u32, vh as u32, &v).0;
                renderer.read_back(&target).expect("read back")
            };
            let (mut worst, mut sum, mut lit) = (0.0f32, 0.0f32, 0usize);
            for y in 0..vh {
                for x in 0..vw {
                    let Some((_, m)) = cpu[y * vw + x] else {
                        continue;
                    };
                    let g = f32::from(alone.get_pixel(x as u32, y as u32)[0]) / 255.0;
                    worst = worst.max((m - g).abs());
                    sum += (m - g).abs();
                    lit += usize::from(m > 0.5);
                }
            }
            eprintln!(
                "  its mask: worst {:.2} levels, mean {:.3}, {lit} pixels over half",
                worst * 255.0,
                sum / picture as f32 * 255.0
            );
            assert!(lit > 0, "the mask paints somewhere");
            assert!(
                worst < 2.0 / 255.0 && sum / (picture as f32) < 0.35 / 255.0,
                "zoom {zoom}, blocks {blocks}: the mask's worst {worst}"
            );
        }
    }
}

/// Fit view, under 1:1: the viewport at half over the parity frame is
/// the CPU's export at half its size, the frame boxed down two by two
/// as the view's footprint averages it and finished at that reach, the
/// sharpen at its radius in the half-size picture's own pixels, as an
/// export of that size takes it.
#[test]
fn the_output_sharpen_at_half_is_the_half_size_exports() {
    use greycard_render::finish::finish_reaching;
    let Some((device, queue)) = device("the output sharpen at half") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let (hw, hh) = (w / 2, h / 2);
    let mut half_image = WorkingImage::new(hw, hh);
    for y in 0..hh {
        for x in 0..hw {
            for k in 0..3 {
                let at = |xx: usize, yy: usize| seen[(yy * w + xx) * 3 + k];
                half_image.data[(y * hw + x) * 3 + k] = (at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1))
                    / 4.0;
            }
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    for (amount, radius) in [(1.0f32, 1.0f32), (2.0, 3.0), (0.5, 2.0)] {
        let mut edit = greycard_edit::Edit::default();
        edit.output_sharpen.amount = amount;
        edit.output_sharpen.radius = radius;
        let global = Baked::global(&edit, Source::SCENE);
        let view = View {
            zoom: 0.5,
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            ..View::with_look(&edit)
        };
        let shown = {
            let target = renderer.render(hw as u32, hh as u32, &view).0;
            renderer.read_back(&target).expect("read back")
        };
        let cpu = finish_reaching(
            &half_image,
            0.5,
            None,
            &global,
            &[],
            |x, y| ((x as f32 + 0.5) / hw as f32, (y as f32 + 0.5) / hw as f32),
            |_, _| (0.0, None),
            None,
            None,
            None,
            &to_out,
            |v: f32| v,
        );
        let mut worst = 0.0f32;
        for y in 0..hh {
            for x in 0..hw {
                let g = shown.get_pixel(x as u32, y as u32);
                for k in 0..3 {
                    worst = worst.max((cpu[(y * hw + x) * 3 + k] - f32::from(g[k]) / 255.0).abs());
                }
            }
        }
        eprintln!(
            "half, amount {amount}, radius {radius}: worst {:.2} levels",
            worst * 255.0
        );
        assert!(
            worst < 1.0 / 255.0,
            "amount {amount}, radius {radius}: {worst}"
        );
    }
}

/// A mask's share of the output sharpen on the GPU is the CPU's: at 1:1
/// and at half (the fit view against the half-size export boxed down as
/// the view's footprint averages it), a mask at +100 over the picture's
/// off, at -100 over the picture's 100% and 200%, at -50 over 200% under
/// an opacity, a share and a picture's both under an opacity, and one
/// under a Detail switched off; every pixel
/// within a level. With the picture's off, not a pixel the mask does not
/// reach moves, at either zoom; and the shader's top of the amount is
/// the edit's.
#[test]
fn a_masks_output_sharpen_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::{Local, finish_reaching};
    assert_eq!(
        shader_literal("OSHARP_AMOUNT_MAX"),
        greycard_edit::output_sharpen::AMOUNT_MAX
    );
    let Some((device, queue)) = device("a mask's output sharpen") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let full = WorkingImage {
        width: w,
        height: h,
        data: seen.clone(),
    };
    let (hw, hh) = (w / 2, h / 2);
    let mut half_image = WorkingImage::new(hw, hh);
    for y in 0..hh {
        for x in 0..hw {
            for k in 0..3 {
                let at = |xx: usize, yy: usize| seen[(yy * w + xx) * 3 + k];
                half_image.data[(y * hw + x) * 3 + k] = (at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1))
                    / 4.0;
            }
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let shift = greycard_render::testing::white_shift();
    // The right half, ramped in over a tenth of the frame.
    let mask = Mask {
        components: vec![Component {
            shape: Shape::Linear {
                from: [0.45, 0.0],
                to: [0.55, 0.0],
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    // (picture's amount, mask's share, opacity, the mask's Detail on)
    let cases = [
        (0.0f32, 1.0f32, 1.0f32, true),
        (1.0, -1.0, 1.0, true),
        (2.0, -1.0, 1.0, true),
        (2.0, -0.5, 0.8, true),
        (0.5, 0.7, 0.6, true),
        (1.5, 0.5, 1.0, true),
        (0.0, 1.0, 1.0, false),
    ];
    // And under AgX's rail with a color curve putting channels under zero
    // at the sharpen, which holds them at zero there as before the gamut
    // op: a mask taking the picture's sharpen down, and one adding its own.
    let agx = [(2.0f32, -0.5f32, 0.8f32, true), (0.0, 1.0, 1.0, true)];
    let cases = cases
        .into_iter()
        .map(|c| (c, false))
        .chain(agx.into_iter().map(|c| (c, true)));
    for ((amount, share, opacity, detail_on), agx) in cases {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.3;
        if agx {
            edit.display_curve = greycard_edit::DisplayCurve::Agx;
            edit.curves.red_green = vec![[0.0, 0.85], [1.0, 0.85]];
            edit.curves.blue_yellow = vec![[0.0, 0.2], [1.0, 0.2]];
        }
        edit.output_sharpen.amount = amount;
        edit.output_sharpen.radius = 1.4;
        let mut look = Look::default();
        look.detail.output_sharpen = share;
        look.detail.enabled = detail_on;
        edit.adjustments.push(greycard_edit::Adjustment {
            id: 1,
            mask: mask.clone(),
            look,
            opacity,
            ..Default::default()
        });
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect();
        let global = Baked::global(&edit, Source::SCENE);
        let mut plain = edit.clone();
        plain.output_sharpen.amount = 0.0;
        plain.adjustments[0].look.detail.output_sharpen = 0.0;
        let plain_locals: Vec<Local> = plain
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect();
        for zoom in [1.0f32, 0.5] {
            let (vw, vh, picture) = if zoom == 1.0 {
                (w, h, &full)
            } else {
                (hw, hh, &half_image)
            };
            let draw = |renderer: &mut Renderer, edit: &greycard_edit::Edit, locals: &[Local]| {
                let view = View {
                    zoom,
                    center: (w as f32 / 2.0, h as f32 / 2.0),
                    plane: (w as f32, h as f32),
                    frame_size: (w as f32, h as f32),
                    source: Source::SCENE,
                    locals: locals.to_vec(),
                    ..View::with_look(edit)
                };
                let target = renderer.render(vw as u32, vh as u32, &view).0;
                renderer.read_back(&target).expect("read back")
            };
            let shown = draw(&mut renderer, &edit, &locals);
            let before = draw(&mut renderer, &plain, &plain_locals);
            let cpu = finish_reaching(
                picture,
                zoom,
                None,
                &global,
                &locals,
                |x, y| ((x as f32 + 0.5) / vw as f32, (y as f32 + 0.5) / vw as f32),
                |_, _| (0.0, None),
                None,
                None,
                None,
                &to_out,
                |v: f32| v,
            );
            let (mut worst, mut sum, mut moved, mut outside) = (0.0f32, 0.0f64, 0usize, 0u8);
            for y in 0..vh {
                for x in 0..vw {
                    let g = shown.get_pixel(x as u32, y as u32);
                    let b = before.get_pixel(x as u32, y as u32);
                    if g != b {
                        moved += 1;
                    }
                    let u = (x as f32 + 0.5) / vw as f32;
                    if amount == 0.0
                        && locals[0].weight_sampled(u, (y as f32 + 0.5) / vw as f32, None) == 0.0
                    {
                        for k in 0..3 {
                            outside = outside.max(g[k].abs_diff(b[k]));
                        }
                    }
                    for k in 0..3 {
                        let d = (cpu[(y * vw + x) * 3 + k] - f32::from(g[k]) / 255.0).abs();
                        sum += f64::from(d);
                        worst = worst.max(d);
                    }
                }
            }
            eprintln!(
                "amount {amount}, share {share}, opacity {opacity}, detail {detail_on}, agx {agx}, zoom {zoom}: \
                 {moved} moved, worst {:.2} levels, mean {:.3}, outside the mask {outside}",
                worst * 255.0,
                sum / (vw * vh * 3) as f64 * 255.0
            );
            assert!(
                // As `the_output_sharpen_on_the_gpu_is_the_cpus`: a fifth
                // of a level on the mean, which mostly measures the gamut
                // op's rounding (0.177 with nothing sharpened); the worst
                // pixel's gate does the work.
                worst < 1.0 / 255.0 && sum / ((vw * vh * 3) as f64) < 0.2 / 255.0,
                "amount {amount}, share {share}, zoom {zoom}: {worst}"
            );
            assert_eq!(outside, 0, "amount {amount}, share {share}, zoom {zoom}");
            if detail_on || amount > 0.0 {
                assert!(moved > vw * vh / 20, "the case moves the picture");
            } else {
                assert_eq!(moved, 0, "a Detail switched off puts no share on");
            }
        }
    }
}

/// The picture's grain on the GPU is the CPU's across the Roughness and
/// up to 200%: both kinds, a fine and a coarse Size, Roughness 0, the
/// default, and 1, at 100% and 200%, at 1:1 over the whole frame; every
/// pixel within a level, and what the grain changes within 1% in slope.
#[test]
fn the_grains_roughness_and_200_on_the_gpu_are_the_cpus() {
    use greycard_render::finish::{finish_reaching, grain_drawn};
    let Some((device, queue)) = device("the grain's roughness") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let mut image = WorkingImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let i = (y * w + x) * 3;
            image.data[i..i + 3].copy_from_slice(&[
                0.12 + 0.1 * u,
                0.15 + 0.06 * v,
                0.2 - 0.08 * u,
            ]);
        }
    }
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let full = WorkingImage {
        width: w,
        height: h,
        data: seen,
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let draw = |renderer: &mut Renderer, edit: &greycard_edit::Edit| {
        let view = View {
            zoom: 1.0,
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source: Source::SCENE,
            ..View::with_look(edit)
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        renderer.read_back(&target).expect("read back")
    };
    let cpu = |edit: &greycard_edit::Edit| {
        let global = Baked::global(edit, Source::SCENE);
        let grain = grain_drawn(&edit.grain, &[]).map(|(g, _)| g);
        let (iw, ih) = (w as f32, h as f32);
        finish_reaching(
            &full,
            1.0,
            None,
            &global,
            &[],
            |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
            |x, y| {
                let (u, v) = ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / ih);
                (0.0, grain.map(|g| g.at(u, v, iw / ih)))
            },
            None,
            None,
            None,
            &to_out,
            |v: f32| v,
        )
    };
    let edit_of = |amount: f32, size: f32, roughness: f32, kind: greycard_edit::grain::Kind| {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.4;
        edit.grain = greycard_edit::Grain {
            amount,
            size,
            roughness,
            kind,
            ..Default::default()
        };
        edit
    };
    let plain = edit_of(0.0, 1.0, 0.5, Default::default());
    let (before, made_plain) = (draw(&mut renderer, &plain), cpu(&plain));
    for kind in greycard_edit::grain::Kind::ALL {
        for size in [0.6f32, 1.8] {
            for roughness in [0.0f32, 0.5, 1.0] {
                for amount in [1.0f32, 2.0] {
                    let edit = edit_of(amount, size, roughness, kind);
                    let shown = draw(&mut renderer, &edit);
                    let made = cpu(&edit);
                    let (mut worst, mut gc, mut cc) = (0.0f32, 0.0f64, 0.0f64);
                    for y in 0..h {
                        for x in 0..w {
                            let g = shown.get_pixel(x as u32, y as u32);
                            let b = before.get_pixel(x as u32, y as u32);
                            for k in 0..3 {
                                let i = (y * w + x) * 3 + k;
                                worst = worst.max((made[i] - f32::from(g[k]) / 255.0).abs());
                                let by_cpu = f64::from(made[i] - made_plain[i]) * 255.0;
                                let by_gpu = f64::from(g[k]) - f64::from(b[k]);
                                gc += by_gpu * by_cpu;
                                cc += by_cpu * by_cpu;
                            }
                        }
                    }
                    let slope = gc / cc;
                    eprintln!(
                        "{kind:?} size {size} roughness {roughness} amount {amount}: \
                         worst {:.2} levels, slope {slope:.4}",
                        worst * 255.0
                    );
                    assert!(worst < 1.0 / 255.0, "{kind:?} {size} {roughness} {amount}");
                    assert!(
                        (slope - 1.0).abs() < 0.01,
                        "{kind:?} {size} {roughness} {amount}"
                    );
                }
            }
        }
    }
}

/// A mask's Grain on the GPU is the CPU's: at 1:1 over the whole
/// frame, at 1:1 panned so the view is a part of the frame across the
/// mask's feather (the frame's pixels the export makes there), and at
/// half (against the half-size export boxed down as the view's
/// footprint averages it); a feathered radial at -100 and +100 over the
/// picture's grain, +40 over 30%, +100 and +40 over 0%, an Amount under
/// an opacity, two masks over each other, and one under a Grain
/// switched off. Every pixel within a level. With the picture's at 0%,
/// not a pixel the masks do not reach moves; an Amount of zero, one
/// switched off, and one too small to act draw the same picture to the
/// bit; and the shader's threshold is the CPU's.
#[test]
fn a_masks_grain_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::{Local, finish_reaching, grain_drawn};
    assert_eq!(
        shader_literal("DETAIL_NEGLIGIBLE"),
        greycard_render::detail::NEGLIGIBLE
    );
    let Some((device, queue)) = device("a mask's grain") else {
        return;
    };
    // Midtones, where the grain shows most, gently varied.
    let (w, h) = (160usize, 96usize);
    let mut image = WorkingImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let i = (y * w + x) * 3;
            image.data[i..i + 3].copy_from_slice(&[
                0.12 + 0.1 * u,
                0.15 + 0.06 * v,
                0.2 - 0.08 * u,
            ]);
        }
    }
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let full = WorkingImage {
        width: w,
        height: h,
        data: seen.clone(),
    };
    let (hw, hh) = (w / 2, h / 2);
    let mut half_image = WorkingImage::new(hw, hh);
    for y in 0..hh {
        for x in 0..hw {
            for k in 0..3 {
                let at = |xx: usize, yy: usize| seen[(yy * w + xx) * 3 + k];
                half_image.data[(y * hw + x) * 3 + k] = (at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1))
                    / 4.0;
            }
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let radial = |center: [f32; 2]| Mask {
        components: vec![Component {
            shape: Shape::Radial {
                center,
                radius: [0.22, 0.16],
                angle: 0.0,
                feather: 0.6,
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    let edit_of = |amount: f32, shares: &[(f32, f32, bool)]| {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.4;
        edit.grain.amount = amount;
        edit.grain.size = 1.5;
        for (i, &(share, opacity, on)) in shares.iter().enumerate() {
            let look = Look {
                grain: greycard_edit::LocalGrain {
                    enabled: on,
                    amount: share,
                },
                ..Look::default()
            };
            edit.adjustments.push(greycard_edit::Adjustment {
                id: i as u64 + 1,
                mask: radial([0.4 + 0.2 * i as f32, 0.3]),
                look,
                opacity,
                ..Default::default()
            });
        }
        edit
    };
    let locals_of = |edit: &greycard_edit::Edit| -> Vec<Local> {
        edit.adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], None))
            .collect()
    };
    // What the viewport shows of `edit` at `zoom`, a view `vw` by `vh`
    // about frame pixel `center`.
    let draw = |renderer: &mut Renderer,
                edit: &greycard_edit::Edit,
                zoom: f32,
                (vw, vh): (usize, usize),
                center: (f32, f32)| {
        let view = View {
            zoom,
            center,
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source: Source::SCENE,
            locals: locals_of(edit),
            ..View::with_look(edit)
        };
        let target = renderer.render(vw as u32, vh as u32, &view).0;
        renderer.read_back(&target).expect("read back")
    };
    // The export's finish of `edit` over `picture`, `pw` wide, its
    // grain drawn as `export::render` draws it.
    let cpu = |edit: &greycard_edit::Edit, picture: &WorkingImage, reach: f32| {
        let (pw, ph) = (picture.width, picture.height);
        let locals = locals_of(edit);
        let global = Baked::global(edit, Source::SCENE);
        let grain = grain_drawn(&edit.grain, &locals).map(|(g, _)| g);
        let (iw, ih) = (pw as f32, ph as f32);
        finish_reaching(
            picture,
            reach,
            None,
            &global,
            &locals,
            |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
            |x, y| {
                let (u, v) = ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / ih);
                (0.0, grain.map(|g| g.at(u, v, iw / ih)))
            },
            None,
            None,
            None,
            &to_out,
            |v: f32| v,
        )
    };
    // (the picture's Amount, each mask's Amount, opacity, and switch)
    type Shares<'a> = &'a [(f32, f32, bool)];
    let cases: [(f32, Shares); 8] = [
        (0.6, &[(-1.0, 1.0, true)]),
        (0.5, &[(1.0, 1.0, true)]),
        (0.3, &[(0.4, 1.0, true)]),
        (0.0, &[(1.0, 1.0, true)]),
        (0.0, &[(0.4, 1.0, true)]),
        (0.7, &[(-0.6, 0.5, true)]),
        (0.0, &[(0.8, 1.0, true), (0.7, 0.8, true)]),
        (0.0, &[(1.0, 1.0, false)]),
    ];
    for (amount, shares) in cases {
        let edit = edit_of(amount, shares);
        let plain = edit_of(
            amount,
            &shares
                .iter()
                .map(|&(_, o, on)| (0.0, o, on))
                .collect::<Vec<_>>(),
        );
        let weight = |u: f32, v: f32| {
            locals_of(&edit)
                .iter()
                .map(|l| l.weight_sampled(u, v, None))
                .fold(0.0f32, f32::max)
        };
        // (zoom, the view's size, its center, the picture the CPU
        // finishes, and the frame pixel the view's corner is at in it)
        let views = [
            (
                1.0f32,
                (w, h),
                (w as f32 / 2.0, h as f32 / 2.0),
                &full,
                (0, 0),
            ),
            (1.0, (64, 48), (80.0, 30.0), &full, (48, 6)),
            (
                0.5,
                (hw, hh),
                (w as f32 / 2.0, h as f32 / 2.0),
                &half_image,
                (0, 0),
            ),
        ];
        for (zoom, (vw, vh), center, picture, (ox, oy)) in views {
            let shown = draw(&mut renderer, &edit, zoom, (vw, vh), center);
            let before = draw(&mut renderer, &plain, zoom, (vw, vh), center);
            let made = cpu(&edit, picture, zoom);
            let made_plain = cpu(&plain, picture, zoom);
            let pw = picture.width;
            let (mut worst, mut moved, mut outside) = (0.0f32, 0usize, 0u8);
            // What the masks' grain changes, the GPU's against the CPU's,
            // in levels: their slope, which the readback's rounding
            // averages out of, so a factor a few percent off shows.
            let (mut gc, mut cc) = (0.0f64, 0.0f64);
            for y in 0..vh {
                for x in 0..vw {
                    let g = shown.get_pixel(x as u32, y as u32);
                    let b = before.get_pixel(x as u32, y as u32);
                    if g != b {
                        moved += 1;
                    }
                    let (px, py) = (x + ox, y + oy);
                    let (u, v) = ((px as f32 + 0.5) / pw as f32, (py as f32 + 0.5) / pw as f32);
                    if amount == 0.0 && weight(u, v) == 0.0 {
                        for k in 0..3 {
                            outside = outside.max(g[k].abs_diff(b[k]));
                        }
                    }
                    for k in 0..3 {
                        let c = made[(py * pw + px) * 3 + k];
                        worst = worst.max((c - f32::from(g[k]) / 255.0).abs());
                        let by_cpu = f64::from(c - made_plain[(py * pw + px) * 3 + k]) * 255.0;
                        let by_gpu = f64::from(g[k]) - f64::from(b[k]);
                        gc += by_gpu * by_cpu;
                        cc += by_cpu * by_cpu;
                    }
                }
            }
            let slope = if cc > 0.0 { gc / cc } else { 1.0 };
            eprintln!(
                "grain {amount}, shares {shares:?}, zoom {zoom}, view {vw}x{vh}: {moved} moved, \
                 worst {:.2} levels, the change's slope {slope:.4} over {cc:.0}, outside the masks {outside}",
                worst * 255.0
            );
            assert!(worst < 1.0 / 255.0, "{amount} {shares:?} {zoom}: {worst}");
            // The masks' Amounts read 3% high in the shader moved it 1.6%
            // where the sum is held at the top, and the worst pixel past a
            // level (tried once); the rounding of the two 8-bit reads
            // moves it under 0.75% on lavapipe.
            assert!(
                (slope - 1.0).abs() < 0.01,
                "{amount} {shares:?} {zoom}: the change's slope {slope}"
            );
            assert_eq!(outside, 0, "{amount} {shares:?} {zoom}");
            if shares.iter().all(|s| s.2) {
                assert!(moved > vw * vh / 20, "the case moves the picture");
            } else {
                assert_eq!(moved, 0, "a Grain switched off adds nothing");
            }
        }
    }
    // A share of zero is the picture as before, to the bit: so is one
    // switched off, and one too small to act anywhere, which reads
    // every pixel's share and finds it the picture's.
    for amount in [0.6f32, 0.0] {
        let zero = draw(
            &mut renderer,
            &edit_of(amount, &[(0.0, 1.0, true)]),
            1.0,
            (w, h),
            (w as f32 / 2.0, h as f32 / 2.0),
        );
        for shares in [
            [(1.0, 1.0, false)],
            [(-1.0, 1.0, false)],
            [(1e-4, 1.0, true)],
        ] {
            let other = draw(
                &mut renderer,
                &edit_of(amount, &shares),
                1.0,
                (w, h),
                (w as f32 / 2.0, h as f32 / 2.0),
            );
            assert!(zero == other, "{amount} {shares:?}");
        }
    }
}

/// Masks' Output sharpen at Radii and Thresholds of their own on the
/// GPU is the CPU's, at 1:1 and at half as
/// `a_masks_output_sharpen_on_the_gpu_is_the_cpus` measures it: one mask
/// at radius 3 and threshold 0 over the picture's off (the case the
/// setting is for); +200 at its own radius beside a take with a radius
/// the take does not read and a threshold alone, over the picture's
/// own; three own settings on two radii under opacities, the picture's
/// on; a fourth own setting past the three, at the picture's; and under
/// AgX's rail. Every pixel within a level, and with the picture's off
/// not a pixel the masks do not reach moves.
#[test]
fn masks_own_output_sharpen_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::{Local, finish_reaching};
    let Some((device, queue)) = device("masks' own output sharpen") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let full = WorkingImage {
        width: w,
        height: h,
        data: seen.clone(),
    };
    let (hw, hh) = (w / 2, h / 2);
    let mut half_image = WorkingImage::new(hw, hh);
    for y in 0..hh {
        for x in 0..hw {
            for k in 0..3 {
                let at = |xx: usize, yy: usize| seen[(yy * w + xx) * 3 + k];
                half_image.data[(y * hw + x) * 3 + k] = (at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1))
                    / 4.0;
            }
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let shift = greycard_render::testing::white_shift();
    let ramp = |from: f32, to: f32| Mask {
        components: vec![Component {
            shape: Shape::Linear {
                from: [from, 0.0],
                to: [to, 0.0],
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    // (share, own radius, own threshold, the ramp's ends, opacity)
    type M = (f32, Option<f32>, Option<f32>, (f32, f32), f32);
    // (the picture's amount, its masks, AgX)
    let cases: Vec<(f32, Vec<M>, bool)> = vec![
        (
            0.0,
            vec![(1.0, Some(3.0), Some(0.0), (0.45, 0.55), 1.0)],
            false,
        ),
        (
            1.0,
            vec![
                (2.0, Some(0.5), None, (0.3, 0.6), 1.0),
                (-0.5, Some(3.0), Some(0.0), (0.7, 0.4), 1.0),
                (0.8, None, Some(0.05), (0.6, 0.9), 0.7),
            ],
            false,
        ),
        (
            0.6,
            vec![
                (0.6, Some(2.5), None, (0.2, 0.5), 0.8),
                (0.4, Some(0.7), Some(0.0), (0.8, 0.5), 1.0),
                (1.0, Some(2.5), Some(0.03), (0.4, 0.7), 0.5),
            ],
            false,
        ),
        (
            0.0,
            vec![
                (0.5, Some(0.6), None, (0.3, 0.5), 1.0),
                (0.5, Some(1.1), None, (0.4, 0.6), 1.0),
                (0.5, Some(2.0), None, (0.5, 0.7), 1.0),
                (0.9, Some(2.9), None, (0.6, 0.8), 1.0),
            ],
            false,
        ),
        (
            1.5,
            vec![(1.6, Some(2.6), Some(0.0), (0.4, 0.6), 0.9)],
            true,
        ),
        // The sum held: three own terms at +200 overlapping over the
        // picture's 200%, and +200 just off the picture's radius over
        // its 100%.
        (
            2.0,
            vec![
                (2.0, Some(0.6), None, (0.3, 0.7), 1.0),
                (2.0, Some(1.5), Some(0.0), (0.4, 0.8), 1.0),
                (2.0, Some(3.0), Some(0.05), (0.2, 0.6), 1.0),
            ],
            false,
        ),
        (1.0, vec![(2.0, Some(1.41), None, (0.3, 0.7), 1.0)], false),
    ];
    for (amount, masks, agx) in cases {
        let mut edit = greycard_edit::Edit::default();
        edit.light.exposure = 0.3;
        if agx {
            edit.display_curve = greycard_edit::DisplayCurve::Agx;
            edit.curves.red_green = vec![[0.0, 0.85], [1.0, 0.85]];
            edit.curves.blue_yellow = vec![[0.0, 0.2], [1.0, 0.2]];
        }
        edit.output_sharpen.amount = amount;
        edit.output_sharpen.radius = 1.4;
        for (i, &(share, radius, threshold, (from, to), opacity)) in masks.iter().enumerate() {
            let mut look = Look::default();
            look.detail.output_sharpen = share;
            look.detail.output_sharpen_radius = radius;
            look.detail.output_sharpen_threshold = threshold;
            edit.adjustments.push(greycard_edit::Adjustment {
                id: i as u64 + 1,
                mask: ramp(from, to),
                look,
                opacity,
                ..Default::default()
            });
        }
        let locals_of = |e: &greycard_edit::Edit| -> Vec<Local> {
            e.adjustments
                .iter()
                .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
                .collect()
        };
        let locals = locals_of(&edit);
        let plan = greycard_render::output_sharpen::Plan::finishing(&edit.output_sharpen, &locals)
            .expect("a sharpen");
        let global = Baked::global(&edit, Source::SCENE);
        let mut plain = edit.clone();
        plain.output_sharpen.amount = 0.0;
        for a in &mut plain.adjustments {
            a.look.detail.output_sharpen = 0.0;
        }
        let plain_locals = locals_of(&plain);
        for zoom in [1.0f32, 0.5] {
            let (vw, vh, picture) = if zoom == 1.0 {
                (w, h, &full)
            } else {
                (hw, hh, &half_image)
            };
            let draw = |renderer: &mut Renderer, edit: &greycard_edit::Edit, locals: &[Local]| {
                let view = View {
                    zoom,
                    center: (w as f32 / 2.0, h as f32 / 2.0),
                    plane: (w as f32, h as f32),
                    frame_size: (w as f32, h as f32),
                    source: Source::SCENE,
                    locals: locals.to_vec(),
                    ..View::with_look(edit)
                };
                let target = renderer.render(vw as u32, vh as u32, &view).0;
                renderer.read_back(&target).expect("read back")
            };
            let shown = draw(&mut renderer, &edit, &locals);
            let before = draw(&mut renderer, &plain, &plain_locals);
            let cpu = finish_reaching(
                picture,
                zoom,
                None,
                &global,
                &locals,
                |x, y| ((x as f32 + 0.5) / vw as f32, (y as f32 + 0.5) / vw as f32),
                |_, _| (0.0, None),
                None,
                None,
                None,
                &to_out,
                |v: f32| v,
            );
            let (mut worst, mut sum, mut moved, mut outside) = (0.0f32, 0.0f64, 0usize, 0u8);
            for y in 0..vh {
                for x in 0..vw {
                    let g = shown.get_pixel(x as u32, y as u32);
                    let b = before.get_pixel(x as u32, y as u32);
                    if g != b {
                        moved += 1;
                    }
                    let (u, v) = ((x as f32 + 0.5) / vw as f32, (y as f32 + 0.5) / vw as f32);
                    if amount == 0.0 && locals.iter().all(|l| l.weight_sampled(u, v, None) == 0.0) {
                        for k in 0..3 {
                            outside = outside.max(g[k].abs_diff(b[k]));
                        }
                    }
                    for k in 0..3 {
                        let d = (cpu[(y * vw + x) * 3 + k] - f32::from(g[k]) / 255.0).abs();
                        sum += f64::from(d);
                        worst = worst.max(d);
                    }
                }
            }
            eprintln!(
                "amount {amount}, {} masks, own {:?}, agx {agx}, zoom {zoom}: {moved} moved, \
                 worst {:.2} levels, mean {:.3}, outside the masks {outside}",
                masks.len(),
                plan.own,
                worst * 255.0,
                sum / (vw * vh * 3) as f64 * 255.0
            );
            assert!(
                worst < 1.0 / 255.0 && sum / ((vw * vh * 3) as f64) < 0.2 / 255.0,
                "amount {amount}, {masks:?}, zoom {zoom}: {}",
                worst * 255.0
            );
            assert_eq!(outside, 0, "amount {amount}, {masks:?}, zoom {zoom}");
            assert!(moved > vw * vh / 20, "the case moves the picture");
        }
    }
}

/// What masks' own Output sharpen radii cost a window's draw: a 1600 by
/// 1000 view of a frame that size at 1:1, the least of ten draws read
/// back, with the sharpen off, the picture's alone (radius 3), and one,
/// two, and three masks whole over the frame at radii of their own.
/// Ignored: a measurement, run by hand on the card in question,
/// `cargo test -p greycard-viewport --release --lib
/// the_cost_of_own_radii_in_the_window -- --ignored --nocapture`.
#[test]
#[ignore]
fn the_cost_of_own_radii_in_the_window() {
    use greycard_render::finish::Local;
    let Some((device, queue)) = device("the cost of own radii") else {
        return;
    };
    let (w, h) = (1600usize, 1000usize);
    let mut image = WorkingImage::new(w, h);
    for (i, v) in image.data.iter_mut().enumerate() {
        let p = i / 3;
        let (x, y) = (p % w, p / w);
        *v = 0.05 + 0.4 * (((x / 7) ^ (y / 5)) & 1) as f32 + 0.01 * (i % 3) as f32;
    }
    let mut renderer = Renderer::new(&device, &queue);
    // Timed as the window draws, through the variants.
    renderer.set_variant_build(VariantBuild::AtOnce);
    renderer.upload(&Halves::from_image(&image, None));
    let whole = Mask {
        components: vec![Component {
            shape: Shape::Linear {
                from: [-1.0, 0.0],
                to: [-2.0, 0.0],
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    let radii = [2.0f32, 0.8, 2.5];
    let mut least = Vec::new();
    for (amount, masks) in [(0.0, 0usize), (1.0, 0), (1.0, 1), (1.0, 2), (1.0, 3)] {
        let mut edit = greycard_edit::Edit::default();
        edit.output_sharpen.amount = amount;
        edit.output_sharpen.radius = 3.0;
        for (i, r) in radii.iter().take(masks).enumerate() {
            let mut look = Look::default();
            look.detail.output_sharpen = 0.5;
            look.detail.output_sharpen_radius = Some(*r);
            edit.adjustments.push(greycard_edit::Adjustment {
                id: i as u64 + 1,
                mask: whole.clone(),
                look,
                ..Default::default()
            });
        }
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None], None))
            .collect();
        let view = View {
            zoom: 1.0,
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source: Source::SCENE,
            locals,
            ..View::with_look(&edit)
        };
        let mut best = f64::INFINITY;
        for _ in 0..10 {
            // A guide set again asks for a draw, as a change would.
            renderer.set_guide(&greycard_render::finish::Guide::NONE);
            let started = std::time::Instant::now();
            let t = renderer.render(w as u32, h as u32, &view).0;
            renderer.read_back(&t).expect("read back");
            best = best.min(started.elapsed().as_secs_f64() * 1e3);
        }
        least.push(best);
        eprintln!("amount {amount}, {masks} masks at own radii: {best:.1} ms a draw");
    }
    assert!(least.iter().all(|t| t.is_finite()));
}

/// A mask's output sharpen holds past 1:1, turned, and panned, where
/// the CPU twin is the picture's own sharpen at the amount the masks
/// make: two masks whole over the frame at any shares draw what the
/// picture's own draws at the amount `amount_at` gives (the takes
/// scaling the picture's, multiplying, the additions summing), within
/// a level; and a ramped mask, at +100 over the picture's off or at
/// -100 over its 200%, moves not a pixel its weight does not reach,
/// the weight read back from the same view (`mask_alone`), and under
/// its full weight takes the picture's off to within a level.
#[test]
fn a_masks_output_sharpen_holds_past_one_turned_and_panned() {
    let Some((device, queue)) = device("a mask's output sharpen past 1:1") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width as f32, image.height as f32);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let shift = greycard_render::testing::white_shift();
    let linear = |from: [f32; 2], to: [f32; 2]| Mask {
        components: vec![Component {
            shape: Shape::Linear { from, to },
            ..Default::default()
        }],
        ..Default::default()
    };
    // One everywhere: the frame is all on the `from` side.
    let whole = linear([-1.0, 0.0], [-2.0, 0.0]);
    let ramp = linear([0.45, 0.0], [0.55, 0.0]);
    let (vw, vh) = (64u32, 48u32);
    // (zoom, turn in degrees, the center as a share of the bounds).
    let views = [
        (2.0f32, 0.0f32, (0.3f32, 0.6f32)),
        (3.0, 0.0, (0.5, 0.35)),
        (1.0, 10.0, (0.45, 0.55)),
        (2.0, 30.0, (0.6, 0.4)),
        (0.75, 45.0, (0.5, 0.5)),
    ];
    for (zoom, degrees, (cx, cy)) in views {
        let (s, c) = degrees.to_radians().sin_cos();
        let (bw, bh) = (w * c + h * s, w * s + h * c);
        let draw = |renderer: &mut Renderer,
                    picture: f32,
                    masks: &[(&Mask, f32)],
                    alone: Option<usize>| {
            let mut edit = greycard_edit::Edit::default();
            edit.light.exposure = 0.3;
            edit.output_sharpen.amount = picture;
            edit.output_sharpen.radius = 1.2;
            edit.output_sharpen.threshold = 0.005;
            for (i, (mask, share)) in masks.iter().enumerate() {
                let mut look = Look::default();
                look.detail.output_sharpen = *share;
                edit.adjustments.push(greycard_edit::Adjustment {
                    id: i as u64 + 1,
                    mask: (*mask).clone(),
                    look,
                    ..Default::default()
                });
            }
            let locals: Vec<Local> = edit
                .adjustments
                .iter()
                .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
                .collect();
            let view = View {
                zoom,
                center: (bw * cx, bh * cy),
                plane: (bw, bh),
                frame_size: (bw, bh),
                matrix: [[c, -s], [s, c]],
                source: Source::SCENE,
                locals,
                show_mask: alone,
                mask_alone: alone.is_some(),
                ..View::with_look(&edit)
            };
            let target = renderer.render(vw, vh, &view).0;
            renderer.read_back(&target).expect("read back")
        };
        let at = format!("zoom {zoom}, turned {degrees}, center {cx},{cy}");
        let worst =
            |a: &image::RgbaImage, b: &image::RgbaImage, keep: &dyn Fn(u32, u32) -> bool| {
                let mut most = 0u8;
                for (x, y, p) in a.enumerate_pixels() {
                    if keep(x, y) {
                        let q = b.get_pixel(x, y);
                        for k in 0..3 {
                            most = most.max(p[k].abs_diff(q[k]));
                        }
                    }
                }
                most
            };
        // (picture, first share, second share, the amount it is).
        for (picture, a, b, amount) in [
            (0.0f32, 1.0f32, 0.0f32, 1.0f32),
            (2.0, -0.5, -0.5, 0.5),
            (1.5, -1.0, 0.5, 0.5),
            (2.0, -1.0, 0.0, 0.0),
            (1.0, -0.5, 0.25, 0.75),
        ] {
            let got = draw(&mut renderer, picture, &[(&whole, a), (&whole, b)], None);
            let want = draw(&mut renderer, amount, &[(&whole, 0.0), (&whole, 0.0)], None);
            let off = worst(&got, &want, &|_, _| true);
            assert!(off <= 1, "{at}: {picture} with {a} and {b}, {off} levels");
        }
        let weight = draw(&mut renderer, 0.0, &[(&ramp, 0.0)], Some(0));
        let (mut none, mut all) = (0usize, 0usize);
        for p in weight.pixels() {
            none += usize::from(p[0] == 0);
            all += usize::from(p[0] == 255);
        }
        assert!(
            none > 100 && all > 100,
            "{at}: the ramp in view, {none} and {all}"
        );
        // Outside: no weight at the pixel or beside it. A pixel the
        // read-back rounds to none can hold a weight under half a
        // level, enough to tip a level of the sharpen, on the band
        // between; the blocks once hid it, a block a weight.
        let outside = |x: u32, y: u32| {
            (x.saturating_sub(1)..=(x + 1).min(vw - 1)).all(|i| {
                (y.saturating_sub(1)..=(y + 1).min(vh - 1)).all(|j| weight.get_pixel(i, j)[0] == 0)
            })
        };
        let inside = |x: u32, y: u32| weight.get_pixel(x, y)[0] == 255;
        let plain = draw(&mut renderer, 0.0, &[(&ramp, 0.0)], None);
        let added = draw(&mut renderer, 0.0, &[(&ramp, 1.0)], None);
        assert_eq!(worst(&added, &plain, &outside), 0, "{at}: +100 outside");
        assert!(worst(&added, &plain, &inside) > 0, "{at}: +100 moves");
        let own = draw(&mut renderer, 2.0, &[(&ramp, 0.0)], None);
        let taken = draw(&mut renderer, 2.0, &[(&ramp, -1.0)], None);
        assert_eq!(worst(&taken, &own, &outside), 0, "{at}: -100 outside");
        assert!(worst(&taken, &plain, &inside) <= 1, "{at}: -100 inside");
        assert!(
            worst(&own, &plain, &inside) > 1,
            "{at}: the picture's moves"
        );
        // Two radii of the masks' own, two layers: a mask whole over the
        // frame at radius 2 and the ramp at radius 0.5, the picture's
        // off. Where the ramp weighs nothing the first alone is the
        // picture's own at radius 2, within a level; under it the second
        // moves the picture further. There is no CPU twin of a turned
        // view; this holds the layers to the single blur the test holds.
        let draw_own = |renderer: &mut Renderer,
                        picture: f32,
                        radius: f32,
                        masks: &[(&Mask, f32, Option<f32>)]| {
            let mut edit = greycard_edit::Edit::default();
            edit.light.exposure = 0.3;
            edit.output_sharpen.amount = picture;
            edit.output_sharpen.radius = radius;
            edit.output_sharpen.threshold = 0.005;
            for (i, (mask, share, own)) in masks.iter().enumerate() {
                let mut look = Look::default();
                look.detail.output_sharpen = *share;
                look.detail.output_sharpen_radius = *own;
                edit.adjustments.push(greycard_edit::Adjustment {
                    id: i as u64 + 1,
                    mask: (*mask).clone(),
                    look,
                    ..Default::default()
                });
            }
            let locals: Vec<Local> = edit
                .adjustments
                .iter()
                .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
                .collect();
            let view = View {
                zoom,
                center: (bw * cx, bh * cy),
                plane: (bw, bh),
                frame_size: (bw, bh),
                matrix: [[c, -s], [s, c]],
                source: Source::SCENE,
                locals,
                ..View::with_look(&edit)
            };
            let target = renderer.render(vw, vh, &view).0;
            renderer.read_back(&target).expect("read back")
        };
        let layered = draw_own(
            &mut renderer,
            0.0,
            1.2,
            &[(&whole, 1.0, Some(2.0)), (&ramp, 1.0, Some(0.5))],
        );
        let at_two = draw_own(
            &mut renderer,
            1.0,
            2.0,
            &[(&whole, 0.0, None), (&ramp, 0.0, None)],
        );
        let off = worst(&layered, &at_two, &outside);
        assert!(off <= 1, "{at}: two radii, outside the ramp, {off} levels");
        assert!(
            worst(&layered, &at_two, &inside) > 1,
            "{at}: the second radius moves under the ramp"
        );
        eprintln!("{at}: {none} pixels outside the ramp, {all} under it");
    }
}

/// The output sharpen comes on with its amount, on colors outside the
/// gamut too: the passes run at no amount (a mask that sharpens weighs
/// nothing anywhere) draw what no passes draw, to the bit; and at an
/// amount of next to nothing every pixel is within a level of that,
/// where a hold at zero switched on whole at the first ulp once moved
/// an out-of-gamut color by whole levels (the parity sweep's seed
/// 0x67726579 edit 195 on a real card: a mask weighing next to nothing
/// there on the card and nothing on lavapipe, 3.7 levels of blue). The
/// sharpen holds nothing at zero now (the gamut op brings such a color
/// in), and this holds that nothing else switches on.
#[test]
fn the_output_sharpen_comes_on_with_its_amount() {
    use greycard_render::finish::finish_pixel_display;
    // The hold's ramp under AgX's rail is the CPU's.
    assert_eq!(
        shader_literal("OSHARP_HOLD_RAMP"),
        greycard_render::output_sharpen::HOLD_RAMP
    );
    let Some((device, queue)) = device("the output sharpen's onset") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let shift = greycard_render::testing::white_shift();
    let mut base = greycard_edit::Edit::default();
    base.light.exposure = 0.4;
    // The wheels at their strongest, toward cyan in the shadows and
    // magenta in the midtones: the darker colors pushed past the gamut.
    base.grading.enabled = true;
    base.grading.shadows = greycard_edit::grading::Wheel {
        hue: 200.0,
        saturation: 1.0,
    };
    base.grading.midtones = greycard_edit::grading::Wheel {
        hue: 330.0,
        saturation: 1.0,
    };
    base.output_sharpen.radius = 1.6;
    // The edit puts colors outside the working space's gamut: some
    // channel under zero at the sharpen.
    let global = Baked::global(&base, Source::SCENE);
    let outside = image
        .data
        .chunks(3)
        .filter(|px| {
            let c = finish_pixel_display(
                [px[0], px[1], px[2]].map(|v| half::f16::from_f32(v).to_f32()),
                &global,
                &[],
                0.0,
                None,
                None,
                None,
                None,
            );
            c.iter().any(|v| *v < -1e-3)
        })
        .count();
    assert!(outside > 20, "{outside} pixels outside the gamut");
    let draw = |renderer: &mut Renderer, edit: &greycard_edit::Edit| {
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect();
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            source: Source::SCENE,
            locals,
            ..View::with_look(edit)
        };
        let passes = osharp::Taps::of(&view).is_some();
        let target = renderer.render(w as u32, h as u32, &view).0;
        (passes, renderer.read_back(&target).expect("read back"))
    };
    let (passes, none) = draw(&mut renderer, &base);
    assert!(!passes);
    // A mask at +100 that weighs nothing anywhere: the frame is all
    // past its `to` side.
    let mut idle = base.clone();
    let mut look = Look::default();
    look.detail.output_sharpen = 1.0;
    idle.adjustments.push(greycard_edit::Adjustment {
        id: 1,
        mask: Mask {
            components: vec![Component {
                shape: Shape::Linear {
                    from: [-2.0, 0.0],
                    to: [-1.0, 0.0],
                },
                ..Default::default()
            }],
            ..Default::default()
        },
        look,
        ..Default::default()
    });
    let (passes, at_none) = draw(&mut renderer, &idle);
    assert!(passes, "the mask's share runs the passes");
    assert!(at_none == none, "the passes at no amount are no passes");
    let worst = |a: &image::RgbaImage, b: &image::RgbaImage| {
        a.pixels()
            .zip(b.pixels())
            .flat_map(|(p, q)| (0..3).map(move |k| p[k].abs_diff(q[k])))
            .max()
            .unwrap_or(0)
    };
    // Amounts of the size a weight's last bits make. Larger ones move
    // a color whose luminance is just over black by whole levels, as
    // they should: its ratio is the sharpened luminance over a
    // luminance of next to nothing, on either side alike.
    for amount in [1e-7f32, 1e-6] {
        let mut faint = base.clone();
        faint.output_sharpen.amount = amount;
        let (passes, shown) = draw(&mut renderer, &faint);
        assert!(passes);
        let off = worst(&shown, &none);
        eprintln!("at an amount of {amount}: {off} levels from none");
        assert!(off <= 1, "at an amount of {amount}: {off} levels");
    }
}

/// A flat picture sharpens to itself in the viewport, whatever its
/// edges land on: every edge in view, at zooms under 1:1 and over it,
/// in odd windows and off the pixel grid, the sharpen at its strongest
/// moves no pixel. The edges land between pixels, on a pixel's center
/// (a pan of half a pixel), and on whole and half target positions on
/// each side in turn: where the edge falls on a texel's center, the
/// shader's own call of picture or canvas is the one the taps keep,
/// on any device's arithmetic.
#[test]
fn a_flat_picture_keeps_its_edges_in_the_viewport() {
    let Some((device, queue)) = device("the output sharpen on a flat picture") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let windows = [
        (141u32, 97u32),
        (77, 51),
        (61, 43),
        (255, 171),
        (41, 29),
        (40, 31),
        (33, 33),
    ];
    let mut cases = 0;
    for &(vw, vh) in &windows {
        for zoom in [0.37f32, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0] {
            // A picture well inside the window, every edge in view.
            let w = ((vw as f32 * 0.8 / zoom) as usize).max(4);
            let h = ((vh as f32 * 0.8 / zoom) as usize).max(4);
            let image = WorkingImage {
                width: w,
                height: h,
                data: vec![0.18; w * h * 3],
            };
            renderer.upload(&Halves::from_image(&image, None));
            let (fw, fh) = (w as f32, h as f32);
            let (hw, hh) = (vw as f32 / 2.0, vh as f32 / 2.0);
            // Panned off the grid, both ways at once.
            let mut centers: Vec<(String, (f32, f32))> = [0.0f32, 0.3, 0.5, 0.71]
                .iter()
                .map(|&s| (format!("shift {s}"), (fw / 2.0 + s, fh / 2.0 - s)))
                .collect();
            // One edge at a time on a whole or a half target position
            // a tenth of the window in from its side: the left edge is
            // at `(0 - cx) * zoom + vw / 2`, the right at
            // `(w - cx) * zoom + vw / 2`, and so down.
            let (ix, iy) = ((vw as f32 * 0.1).round(), (vh as f32 * 0.1).round());
            for frac in [0.0f32, 0.5] {
                let (left, top) = (ix + frac, iy + frac);
                let (right, bottom) = (vw as f32 - ix + frac, vh as f32 - iy + frac);
                centers.extend([
                    (format!("left at {left}"), ((hw - left) / zoom, fh / 2.0)),
                    (
                        format!("right at {right}"),
                        (fw - (right - hw) / zoom, fh / 2.0),
                    ),
                    (format!("top at {top}"), (fw / 2.0, (hh - top) / zoom)),
                    (
                        format!("bottom at {bottom}"),
                        (fw / 2.0, fh - (bottom - hh) / zoom),
                    ),
                ]);
            }
            for (what, center) in centers {
                let view = |amount: f32| {
                    let mut edit = greycard_edit::Edit::default();
                    edit.output_sharpen.amount = amount;
                    edit.output_sharpen.radius = 3.0;
                    edit.output_sharpen.threshold = 0.0;
                    View {
                        zoom,
                        center,
                        plane: (w as f32, h as f32),
                        frame_size: (w as f32, h as f32),
                        ..View::with_look(&edit)
                    }
                };
                let draw = |renderer: &mut Renderer, v: &View| {
                    let target = renderer.render(vw, vh, v).0;
                    renderer.read_back(&target).expect("read back")
                };
                let off = draw(&mut renderer, &view(0.0));
                let on = draw(&mut renderer, &view(2.0));
                let worst = off
                    .pixels()
                    .zip(on.pixels())
                    .flat_map(|(a, b)| (0..3).map(move |k| a[k].abs_diff(b[k])))
                    .max()
                    .unwrap_or(0);
                assert_eq!(
                    worst, 0,
                    "{vw}x{vh} at zoom {zoom}, {what}: a pixel moved {worst} levels"
                );
                cases += 1;
            }
        }
    }
    eprintln!("{cases} flat cases, none moved");
}

/// A flat picture turned, as crop mode shows the turned source whole
/// with canvas in the frame's corners, sharpens to itself: a row holds
/// picture and canvas both, so a column the blur down reads can be
/// canvas in one row and picture in the next, and the blur across
/// keeps the canvas's mark there for the blur down to stop at.
#[test]
fn a_flat_picture_turned_keeps_its_edges_in_the_viewport() {
    let Some((device, queue)) = device("the output sharpen on a turned flat picture") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let (w, h) = (90usize, 60usize);
    renderer.upload(&Halves::from_image(
        &WorkingImage {
            width: w,
            height: h,
            data: vec![0.18; w * h * 3],
        },
        None,
    ));
    let mut cases = 0;
    for degrees in [3.0f32, 10.0, 30.0, 45.0, 60.0] {
        let (s, c) = degrees.to_radians().sin_cos();
        // The turned source's bounds: the frame crop mode shows.
        let (bw, bh) = (w as f32 * c + h as f32 * s, w as f32 * s + h as f32 * c);
        for zoom in [0.5f32, 1.0, 1.5, 3.0] {
            let (vw, vh) = ((bw * zoom) as u32 + 9, (bh * zoom) as u32 + 9);
            let view = |amount: f32| {
                let mut edit = greycard_edit::Edit::default();
                edit.output_sharpen.amount = amount;
                edit.output_sharpen.radius = 3.0;
                edit.output_sharpen.threshold = 0.0;
                View {
                    zoom,
                    center: (bw / 2.0, bh / 2.0),
                    plane: (bw, bh),
                    frame_size: (bw, bh),
                    matrix: [[c, -s], [s, c]],
                    ..View::with_look(&edit)
                }
            };
            let draw = |renderer: &mut Renderer, v: &View| {
                let target = renderer.render(vw, vh, v).0;
                renderer.read_back(&target).expect("read back")
            };
            let off = draw(&mut renderer, &view(0.0));
            let on = draw(&mut renderer, &view(2.0));
            let worst = off
                .pixels()
                .zip(on.pixels())
                .flat_map(|(a, b)| (0..3).map(move |k| a[k].abs_diff(b[k])))
                .max()
                .unwrap_or(0);
            assert_eq!(
                worst, 0,
                "turned {degrees} degrees at zoom {zoom}: a pixel moved {worst} levels"
            );
            cases += 1;
        }
    }
    eprintln!("{cases} turned flat cases, none moved");
}

/// The sharpen's targets: one pair a size, kept while it is on so the
/// scopes' drawing does not make the viewport's again, and let go of
/// once it is off.
#[test]
fn the_output_sharpens_targets_are_kept_by_size_and_let_go_of() {
    let Some((device, queue)) = device("the output sharpen's targets") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut edit = greycard_edit::Edit::default();
    edit.output_sharpen.amount = 1.0;
    let view = |edit: &greycard_edit::Edit| View {
        zoom: 1.0,
        center: (w as f32 / 2.0, h as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_size: (w as f32, h as f32),
        ..View::with_look(edit)
    };
    renderer.render(w as u32, h as u32, &view(&edit));
    renderer.render(20, 14, &view(&edit));
    edit.output_sharpen.amount = 1.2;
    renderer.render(w as u32, h as u32, &view(&edit));
    let kept = renderer.osharp.kept();
    assert_eq!(kept.len(), 2, "{kept:?}");
    // Masks at radii of their own deepen the viewport's size in place,
    // a layer a radius, and leave the scopes' size kept; fewer radii
    // after read the deeper target and make none.
    let (w32, h32) = (w as u32, h as u32);
    let mut own = edit.clone();
    for (i, r) in [2.0f32, 0.6].into_iter().enumerate() {
        let mut look = Look::default();
        look.detail.output_sharpen = 0.5;
        look.detail.output_sharpen_radius = Some(r);
        own.adjustments.push(greycard_edit::Adjustment {
            id: i as u64 + 1,
            look,
            mask: Mask {
                components: vec![Component::default()],
                ..Default::default()
            },
            ..Default::default()
        });
    }
    let with_locals = |edit: &greycard_edit::Edit| View {
        locals: edit
            .adjustments
            .iter()
            .map(|a| greycard_render::finish::Local::of(a, vec![None], None))
            .collect(),
        ..view(edit)
    };
    renderer.render(w32, h32, &with_locals(&own));
    // The margin is the widest blur's: six at radius 2.
    let deep = renderer.osharp.kept_layers();
    assert!(deep.contains(&(w32 + 12, h32 + 12, 3)), "{deep:?}");
    assert!(
        deep.contains(&(26, 20, 1)),
        "the scopes' size kept: {deep:?}"
    );
    own.adjustments.pop();
    renderer.render(w32, h32, &with_locals(&own));
    renderer.render(w32, h32, &view(&edit));
    let sorted = |mut v: Vec<(u32, u32, u32)>| {
        v.sort_unstable();
        v
    };
    assert_eq!(
        sorted(renderer.osharp.kept_layers()),
        sorted(deep),
        "the deeper one serves, and nothing is made"
    );
    edit.output_sharpen.amount = 0.0;
    renderer.render(w as u32, h as u32, &view(&edit));
    assert!(renderer.osharp.kept().is_empty());
}

/// A merge's pull on its kept range on the GPU is the CPU's: the
/// highlights along its negative travel and past it, at eight
/// exposures, the guide plane read, on a frame whose top is over
/// display white once the headroom's exposure is on it and under it at
/// the lowest; the whites
/// down from a light touch to past its slider, its roll after the
/// pull.
#[test]
fn a_merges_pull_on_the_gpu_is_the_cpus() {
    use greycard_render::finish::{Baseline, Kept, finish_with, guide_plane};
    let Some((device, queue)) = device("the merge's pull check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let mut guide = guide_plane(&seen);
    for v in &mut guide.data {
        *v = half::f16::from_f32(*v).to_f32();
    }
    let source = Source::Scene(Baseline::DEFAULT.with_headroom(2.5));
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    renderer.set_guide(&guide);
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let mut edit = greycard_edit::Edit::default();
    edit.light.tone.shadows = 0.5;
    let iw = w as f32;
    let mut pulled = 0;
    for (exposure, whites) in [-5.0f32, -4.0, -3.0, -2.0, -1.0, 0.0, 1.0, 2.0]
        .into_iter()
        .flat_map(|e| [-0.5f32, -1.86, -3.0].map(|w| (e, w)))
    {
        for highlights in [-2.0f32, -1.0, -0.4, 0.0, 1.0] {
            edit.light.exposure = exposure;
            edit.light.tone.whites = whites;
            edit.light.tone.highlights = highlights;
            let global = Baked::global(&edit, source);
            let white = greycard_render::finish::White::of(source, &edit.light);
            let kept = Kept::of(
                guide.range,
                source.baseline(&edit.light) + exposure,
                1.0,
                source.headroom(),
                white.stops,
            );
            if kept.is_some() && highlights < 0.0 {
                pulled += 1;
            }
            let view = View {
                center: (w as f32 / 2.0, h as f32 / 2.0),
                plane: (w as f32, h as f32),
                frame_size: (w as f32, h as f32),
                source,
                ..View::with_look(&edit)
            };
            let target = renderer.render(w as u32, h as u32, &view).0;
            let shown = renderer.read_back(&target).expect("read back");
            let cpu = finish_with(
                &seen,
                None,
                &global,
                &[],
                |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
                |_, _| (0.0, None),
                Some((&guide, iw)),
                None,
                None,
                &to_out,
                |v: f32| v,
            );
            let mut worst = (0.0f32, 0, 0);
            for y in 0..h {
                for x in 0..w {
                    let gpu = shown.get_pixel(x as u32, y as u32);
                    for k in 0..3 {
                        let d = (cpu[(y * w + x) * 3 + k] - f32::from(gpu[k]) / 255.0).abs();
                        if d > worst.0 {
                            worst = (d, x, y);
                        }
                    }
                }
            }
            eprintln!(
                "exposure {exposure}, whites {whites}, highlights {highlights}, pulled {}: {worst:?}",
                kept.is_some()
            );
            assert!(
                worst.0 < 1.5 / 255.0,
                "exposure {exposure}, whites {whites}, highlights {highlights}: {worst:?}"
            );
        }
    }
    assert!(pulled >= 6, "the pull acted in {pulled} cases");
}

/// The same Highlights and Whites reached either way round, one slider
/// dragged after the other on a renderer that drew the first, draw the
/// same picture as a fresh renderer handed both at once: the white
/// point and its roll read nothing the renderer kept from the frame
/// before.
#[test]
fn the_sliders_in_either_order_draw_what_a_fresh_render_draws() {
    let Some((device, queue)) = device("the sliders' order check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width as u32, image.height as u32);
    let guide = greycard_render::finish::guide_plane(&image);
    let draw = |renderer: &mut Renderer, highlights: f32, whites: f32| {
        let mut edit = greycard_edit::Edit::default();
        edit.light.tone.highlights = highlights;
        edit.light.tone.whites = whites;
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            ..View::with_look(&edit)
        };
        let target = renderer.render(w, h, &view).0;
        renderer.read_back(&target).expect("read back")
    };
    let fresh = || {
        let mut r = Renderer::new(&device, &queue);
        r.upload(&Halves::from_image(&image, None));
        r.set_guide(&guide);
        r
    };
    for (highlights, whites) in [(-2.0f32, -2.0f32), (-1.0, -1.0), (-2.0, -0.5)] {
        let mut first_h = fresh();
        draw(&mut first_h, highlights, 0.0);
        let a = draw(&mut first_h, highlights, whites);
        let mut first_w = fresh();
        draw(&mut first_w, 0.0, whites);
        let b = draw(&mut first_w, highlights, whites);
        let c = draw(&mut fresh(), highlights, whites);
        assert!(
            a.as_raw() == c.as_raw(),
            "{highlights} {whites}: Highlights first"
        );
        assert!(
            b.as_raw() == c.as_raw(),
            "{highlights} {whites}: Whites first"
        );
    }
}

/// A camera profile's tone curve on the GPU is `ProfileTone::apply` on
/// the CPU, in the display curve's place under either of ours: a
/// synthetic curve of Adobe's shape, 128 points, and an offset, over
/// the parity frame's primaries, near blacks, and highlights past
/// white, at the same exposures.
#[test]
fn a_profile_tone_curve_on_the_gpu_is_the_cpus() {
    let points: Vec<[f32; 2]> = (0..128)
        .map(|i| {
            let x = i as f32 / 127.0;
            let y = 1.0 - (1.0 - x).powf(2.2);
            [x, (0.85 * y + 0.15 * x * x * (3.0 - 2.0 * x)).min(1.0)]
        })
        .collect();
    let curve = std::sync::Arc::new(greycard_core::tone_curve::ToneCurve::new(&points).unwrap());
    let tone = greycard_render::profile_tone::ProfileTone::new(curve, Some(-0.64));
    for curve in greycard_edit::DisplayCurve::ALL {
        display_curve_parity(curve, Some(tone.clone()), "the profile's tone curve");
    }
}

/// The file's own render on the GPU is the CPU's: its curve read at
/// the file's exposure, and under a negative one the ramp before it.
#[test]
fn the_files_own_render_on_the_gpu_is_the_cpus() {
    let points: Vec<[f32; 2]> = (0..64)
        .map(|i| {
            let x = i as f32 / 63.0;
            [x, (x * (2.0 - x)).powf(0.8)]
        })
        .collect();
    let curve = std::sync::Arc::new(greycard_core::tone_curve::ToneCurve::new(&points).unwrap());
    let tone = greycard_render::profile_tone::ProfileTone::own(curve);
    display_curve_parity(
        greycard_edit::DisplayCurve::default(),
        Some(tone),
        "the file's own render",
    );
}

/// A frame of saturated lights: each column a hue between the working
/// space's primaries, each row a stop brighter, from a twentieth of
/// display white to eight times it, so the gamut op meets every part of
/// itself (the early out, the rail, the bound, and the roll) at once.
fn saturated_frame() -> WorkingImage {
    let (w, h) = (48usize, 32usize);
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let hue = (x as f32 * 7.5).to_radians();
            let level = 2f32.powf(y as f32 / 4.0 - 4.5);
            let c = [0.0f32, 120.0, 240.0].map(|k| (hue - k.to_radians()).cos().max(0.0));
            // A little of the others in every other row, so not every
            // light sits on a face of the cube.
            let mix = if y % 2 == 0 { 0.0 } else { 0.08 };
            data.extend(c.map(|v| level * (v + mix)));
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// The gamut op on the GPU is the CPU's on any color the finish can
/// hand it, those outside the working cube among them, which the
/// display stage makes only by curves and masks: the shader under test
/// takes the source's pixel straight into the op, so each pixel is one
/// color. Into sRGB, P3, Adobe RGB, and ProPhoto RGB (whose white is
/// D50), for a scene and a picture already rendered; read back in
/// eight bits.
#[test]
fn the_gamut_op_on_the_gpu_is_the_cpus_on_any_color() {
    let Some((device, queue)) = device("the gamut op's check") else {
        return;
    };
    let wgsl = include_str!("../viewport.wgsl");
    let op_line = "        s = gamut_unclamped(gamut_output(), c);";
    assert_eq!(wgsl.matches(op_line).count(), 1);
    let wgsl = wgsl.replace(op_line, "        s = gamut_unclamped(gamut_output(), t);");
    let (w, h) = (64usize, 64usize);
    let ok = greycard_core::color::Oklab::for_working_space();
    let mut state = 0x2545_f491_u32;
    let mut unit = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    // Half the frame where the bound and the roll act into sRGB (a reach
    // of 1 to 1.8 there, the bound's onset at 1.1), so a change to
    // either shows in many pixels and by more than the readback's
    // rounding (review L6): the bound's onset moved by 0.05 shows by
    // eight levels here, under a gate of one.
    let srgb = greycard_render::gamut::Op::for_output(
        &greycard_render::export::Space::Srgb.matrix(),
        greycard_render::gamut::Params::SCENE,
    )
    .unwrap();
    let mut data = Vec::with_capacity(w * h * 3);
    while data.len() < w * h * 3 {
        let c = [unit(), unit(), unit()].map(|v| 1.8 * v - 0.3);
        // Of light, if not of a light inside the working space: a
        // positive Oklab lightness.
        let lms = greycard_core::color::apply3(&ok.to_lms, c).map(|v| v.abs().cbrt().copysign(v));
        if greycard_core::color::apply3(&greycard_core::color::LMS_TO_LAB, lms)[0] <= 0.0 {
            continue;
        }
        let bound = (1.0..1.8).contains(&srgb.reach(srgb.rail(c).0));
        if data.len() < w * h * 3 / 2 || bound {
            data.extend(c);
        }
    }
    let image = WorkingImage {
        width: w,
        height: h,
        data,
    };
    let mut renderer = Renderer::with_shader(&device, &queue, &wgsl);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    use greycard_render::export::Space;
    for space in [
        Space::Srgb,
        Space::DisplayP3,
        Space::AdobeRgb,
        Space::ProPhotoRgb,
    ] {
        let to_out = space.matrix();
        renderer.set_output(to_out);
        for source in [Source::SCENE, Source::Display] {
            let view = View {
                center: (w as f32 / 2.0, h as f32 / 2.0),
                plane: (w as f32, h as f32),
                frame_size: (w as f32, h as f32),
                source,
                ..View::blank()
            };
            let target = renderer.render(w as u32, h as u32, &view).0;
            let shown = renderer.read_back(&target).expect("read back");
            let op = greycard_render::gamut::Op::for_output(
                &to_out,
                greycard_render::finish::gamut_params(source),
            )
            .unwrap();
            let mut worst = (0.0f32, [0.0f32; 3], [0.0f32; 3], [0.0f32; 3]);
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 3;
                    let px = [seen[i], seen[i + 1], seen[i + 2]];
                    let cpu = op.apply(px).map(greycard_render::finish::encode);
                    let gpu = shown.get_pixel(x as u32, y as u32);
                    let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                    for k in 0..3 {
                        let d = (cpu[k] - gpu[k]).abs();
                        if d > worst.0 {
                            worst = (d, px, cpu, gpu);
                        }
                    }
                }
            }
            eprintln!("the op into {space:?} from {source:?}, GPU against CPU: {worst:?}");
            assert!(worst.0 < 1.0 / 255.0, "{space:?} {source:?}: {worst:?}");
        }
    }
}

/// The gamut op in the finish on the GPU is the CPU's: over saturated
/// lights at three exposures, into sRGB, P3, Rec.2020, and ProPhoto
/// RGB, for a scene and for a picture already rendered, with and
/// without a look table and a camera profile's curve, under each
/// display curve (AgX's rail with the table clipped at its entry, as
/// before the op). Read back in eight bits, so half a level is the
/// floor; the largest difference is held under one, so the bound's
/// onset moved by 0.05 shows (by six levels; review L6).
#[test]
fn the_gamut_finish_on_the_gpu_is_the_cpus() {
    let Some((device, queue)) = device("the gamut finish's check") else {
        return;
    };
    let image = saturated_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let table = look_tables().into_iter().next().expect("a table");
    let look = lut::Look::new(table, 0.8).expect("the table's primaries");
    let tone = profile_tones().into_iter().next();
    use greycard_render::export::Space;
    {
        let mut worst = (0.0f32, [0.0f32; 3], [0.0f32; 3], [0.0f32; 3], String::new());
        for space in [
            Space::Srgb,
            Space::DisplayP3,
            Space::Rec2020,
            Space::ProPhotoRgb,
        ] {
            let to_out = space.matrix();
            renderer.set_output(to_out);
            for source in [Source::SCENE, Source::Display] {
                for with_look in [false, true] {
                    renderer.set_look(with_look.then_some(&look));
                    let profiles = if source.is_scene() {
                        vec![None, tone.clone()]
                    } else {
                        vec![None]
                    };
                    for profile in profiles {
                        for (stops, curve) in [-2.0f32, 0.0, 2.0]
                            .into_iter()
                            .flat_map(|s| greycard_edit::DisplayCurve::ALL.map(|c| (s, c)))
                        {
                            let mut edit = greycard_edit::Edit {
                                display_curve: curve,
                                ..Default::default()
                            };
                            edit.light.exposure = stops;
                            let view = View {
                                center: (w as f32 / 2.0, h as f32 / 2.0),
                                plane: (w as f32, h as f32),
                                frame_size: (w as f32, h as f32),
                                source,
                                profile_tone: profile.clone(),
                                ..View::with_look(&edit)
                            };
                            let target = renderer.render(w as u32, h as u32, &view).0;
                            let shown = renderer.read_back(&target).expect("read back");
                            let global =
                                Baked::global(&edit, source).with_profile_tone(profile.clone());
                            for y in 0..h {
                                for x in 0..w {
                                    let i = (y * w + x) * 3;
                                    let px = [seen[i], seen[i + 1], seen[i + 2]];
                                    let cpu = greycard_render::finish::finish_pixel_with(
                                        px,
                                        &global,
                                        &[],
                                        0.0,
                                        None,
                                        None,
                                        None,
                                        None,
                                        with_look.then_some(&look),
                                        &to_out,
                                    );
                                    let gpu = shown.get_pixel(x as u32, y as u32);
                                    let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                                    for k in 0..3 {
                                        let d = (cpu[k] - gpu[k]).abs();
                                        if d > worst.0 {
                                            worst = (
                                                d,
                                                px,
                                                cpu,
                                                gpu,
                                                format!(
                                                    "{space:?} {source:?} look {with_look} \
                                                     profile {} {stops} {curve:?}",
                                                    profile.is_some()
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        eprintln!("the gamut finish, GPU against CPU: {worst:?}");
        assert!(worst.0 < 1.0 / 255.0, "{worst:?}");
    }
}

/// A grey look table, a monochrome style's camera match, gives no
/// color on the GPU, as on the CPU (issue 232): over the saturated
/// frame's hues to eight times white, under every display curve, into
/// sRGB, P3, and Rec.2020, every pixel's channels within a level of
/// each other, and within a level of the CPU's.
#[test]
fn a_grey_look_on_the_gpu_gives_no_color() {
    let Some((device, queue)) = device("the grey look's check") else {
        return;
    };
    let image = saturated_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let mut table = lut::Lut3d::identity(17);
    for v in table.data.iter_mut() {
        let l = (0.3 * v[0] + 0.6 * v[1] + 0.1 * v[2]).powf(1.1);
        *v = [half::f16::from_f32(l).to_f32(); 3];
    }
    let look = lut::Look::new(Arc::new(table), 1.0).expect("the table's primaries");
    assert!(look.is_grey());
    renderer.set_look(Some(&look));
    use greycard_render::export::Space;
    let (mut color, mut apart) = (0.0f32, 0.0f32);
    for space in [Space::Srgb, Space::DisplayP3, Space::Rec2020] {
        let to_out = space.matrix();
        renderer.set_output(to_out);
        for curve in greycard_edit::DisplayCurve::ALL {
            let edit = greycard_edit::Edit {
                display_curve: curve,
                ..Default::default()
            };
            let view = View {
                center: (w as f32 / 2.0, h as f32 / 2.0),
                plane: (w as f32, h as f32),
                frame_size: (w as f32, h as f32),
                ..View::with_look(&edit)
            };
            let target = renderer.render(w as u32, h as u32, &view).0;
            let shown = renderer.read_back(&target).expect("read back");
            let global = Baked::global(&edit, Source::SCENE);
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 3;
                    let px = [seen[i], seen[i + 1], seen[i + 2]];
                    let cpu = greycard_render::finish::finish_pixel_with(
                        px,
                        &global,
                        &[],
                        0.0,
                        None,
                        None,
                        None,
                        None,
                        Some(&look),
                        &to_out,
                    );
                    let gpu = shown.get_pixel(x as u32, y as u32);
                    let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                    let spread = |c: [f32; 3]| {
                        c.iter().fold(f32::MIN, |a, v| a.max(*v))
                            - c.iter().fold(f32::MAX, |a, v| a.min(*v))
                    };
                    color = color.max(spread(gpu)).max(spread(cpu));
                    for k in 0..3 {
                        apart = apart.max((cpu[k] - gpu[k]).abs());
                    }
                }
            }
        }
    }
    eprintln!(
        "a grey look: {:.2} levels of color at most, GPU {:.2} levels from the CPU",
        color * 255.0,
        apart * 255.0
    );
    // A level and a half: the read back rounds a grey whose channels
    // differ by float error to eight bits each (1.00 measured on a
    // 5070 Ti, 0.00 on lavapipe); a colored pixel is far past it.
    assert!(
        color <= 1.5 / 255.0 && apart <= 1.5 / 255.0,
        "{color} {apart}"
    );
}

/// The black and white's constants in the shader are `bw.rs`'s.
#[test]
fn the_shaders_black_and_white_constants_are_the_cpus() {
    use greycard_edit::bw::{
        BREADTH, RANGE, STRETCH_MIN, WIDE_LIGHT_FLOOR, WIDE_SIGMA, WIDE_STEP, WIDE_TAPS,
    };
    assert_eq!(shader_literal("BW_RANGE"), RANGE);
    assert_eq!(shader_literal("BW_BREADTH"), BREADTH);
    assert_eq!(shader_literal("BW_STRETCH_MIN"), STRETCH_MIN);
    assert_eq!(shader_literal("BW_WIDE_STEP"), WIDE_STEP);
    assert_eq!(shader_literal("BW_WIDE_SIGMA"), WIDE_SIGMA);
    assert_eq!(shader_literal("BW_LIGHT_FLOOR"), WIDE_LIGHT_FLOOR);
    let taps = include_str!("../viewport.wgsl")
        .lines()
        .find_map(|l| l.strip_prefix("const BW_WIDE_TAPS: i32 = "))
        .expect("BW_WIDE_TAPS");
    assert_eq!(
        taps.trim_end_matches(';').parse::<i32>().unwrap(),
        WIDE_TAPS
    );
}

/// Skin with blotchy chroma noise beside a blue shirt, `w` by `h`, and
/// lights past the clip, white and red, along the top: the black and
/// white's checks' picture.
fn bw_frame(w: usize, h: usize) -> WorkingImage {
    let ok = greycard_core::color::Oklab::for_working_space();
    let from_lms = greycard_core::color::invert3(ok.to_lms).unwrap();
    let lab_to = |lab: [f32; 3]| {
        let lms =
            greycard_core::color::apply3(&greycard_core::color::LAB_TO_LMS, lab).map(|v| v * v * v);
        greycard_core::color::apply3(&from_lms, lms)
    };
    let hash = |x: usize, y: usize, c: usize| {
        let mut z = (x as u64) << 32 | (y as u64) << 8 | c as u64;
        z = (z ^ (z >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        ((z ^ (z >> 33)) >> 40) as f32 / (1u64 << 24) as f32 - 0.5
    };
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let px = if y < 3 {
                if x % 2 == 0 {
                    [8.0, 7.5, 9.0]
                } else {
                    [6.0, 0.3, 0.2]
                }
            } else if x < w * 5 / 8 {
                let noise = |c| hash(x / 3, y / 3, c) * 0.03;
                let hue = 50f32.to_radians();
                lab_to([
                    0.7,
                    0.05 * hue.cos() + noise(0),
                    0.05 * hue.sin() + noise(1),
                ])
            } else {
                lab_to([0.55, -0.03, -0.1])
            };
            data.extend(px);
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// [`bw_frame`] with its blue side mottled too, a few percent a
/// channel in blocks of three, so a mean read at any edge of a frame
/// over it reads something other than its neighbor's.
fn wide_frame(w: usize, h: usize) -> WorkingImage {
    let mut image = bw_frame(w, h);
    for y in 3..h {
        for x in w * 5 / 8..w {
            for c in 0..3 {
                let mut z = ((x / 3) as u64) << 32 | ((y / 3) as u64) << 8 | c as u64;
                z = (z ^ (z >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                let n = ((z ^ (z >> 32)) >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
                image.data[(y * w + x) * 3 + c] *= 1.0 + 0.12 * n;
            }
        }
    }
    image
}

/// How a black and white check is drawn: the whole source at 1:1, the
/// source in a texture reduced by two and drawn in blocks of two, or a
/// crop of it.
#[derive(Clone, Copy, Debug)]
enum BwDraw {
    Whole,
    Halved,
    Crop {
        origin: (usize, usize),
        size: (usize, usize),
    },
}

/// The finish of `edit` (the black and white or the mixer) over [`bw_frame`] on the GPU drawn as
/// `draw` says, against the CPU's over the picture the export would
/// have (the frame's pixels as the texture holds them): the most any
/// channel is apart, the most color either side shows, and the most
/// the wide mean moved a pixel from what its own hue gives, in levels.
fn bw_both_sides(
    device: &gpu::Device,
    queue: &gpu::Queue,
    edit: &greycard_edit::Edit,
    draw: BwDraw,
) -> (f32, f32, f32) {
    bw_both_sides_poisoned(device, queue, edit, draw, &[])
}

/// [`bw_both_sides`] with the texels at `poison` made NaN in the
/// texture, every other one an infinity, as a device's develop may
/// leave them: those pixels are left out of the measure with the pixels
/// beside them, and every other is a number on the CPU's side.
fn bw_both_sides_poisoned(
    device: &gpu::Device,
    queue: &gpu::Queue,
    edit: &greycard_edit::Edit,
    draw: BwDraw,
    poison: &[(usize, usize)],
) -> (f32, f32, f32) {
    use greycard_render::finish::{Reference, finish_pixel_with, local_ab, wide_lab_at};
    let (w, h) = (64usize, 40usize);
    let image = bw_frame(w, h);
    let mut halves = Halves::from_image(&image, None);
    for (k, &(x, y)) in poison.iter().enumerate() {
        let v = if k % 2 == 0 {
            half::f16::NAN
        } else {
            half::f16::INFINITY
        };
        halves.pixels[(y * w + x) * 4..(y * w + x) * 4 + 3].fill(v);
    }
    let mut renderer = Renderer::new(device, queue);
    let k = match draw {
        BwDraw::Halved => 2,
        _ => 1,
    };
    if k > 1 {
        renderer.most_side = (w.max(h) / k) as u32;
    }
    renderer.upload(&halves);
    assert_eq!(renderer.reduced_by(), k as u32);
    let to_out = greycard_render::export::Space::Srgb.matrix();
    renderer.set_output(to_out);
    // The texture as the shader reads it, in floats.
    let texels = super::reduce::halves::<4>(&halves.pixels, w, h, k);
    let (tw, th) = (w.div_ceil(k), h.div_ceil(k));
    let texture = WorkingImage {
        width: tw,
        height: th,
        data: texels
            .chunks(4)
            .flat_map(|t| [t[0].to_f32(), t[1].to_f32(), t[2].to_f32()])
            .collect(),
    };
    // The frame the export would have, in the texture's pixels.
    let ((ox, oy), (fw, fh)) = match draw {
        BwDraw::Crop { origin, size } => (origin, size),
        _ => ((0, 0), (tw, th)),
    };
    let seen = WorkingImage {
        width: fw,
        height: fh,
        data: (0..fh)
            .flat_map(|y| (0..fw).map(move |x| (x, y)))
            .flat_map(|(x, y)| texture.pixel(x + ox, y + oy))
            .collect(),
    };
    let local = local_ab(&seen);
    let wide = wide_lab_at(&seen, &local, 1.0 / k as f32);
    let (vw, vh) = (fw * k, fh * k);
    let view = View {
        center: (vw as f32 / 2.0, vh as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_origin: ((ox * k) as f32, (oy * k) as f32),
        frame_size: (vw as f32, vh as f32),
        zoom: 1.0,
        pixel: k as f32,
        blocks: k > 1,
        ..View::with_look(edit)
    };
    let target = renderer.render(vw as u32, vh as u32, &view).0;
    let shown = renderer.read_back(&target).expect("read back");
    let global = Baked::global(edit, Source::SCENE);
    let (mut color, mut apart, mut moved) = (0.0f32, 0.0f32, 0.0f32);
    let spread = |c: [f32; 3]| {
        c.iter().fold(f32::MIN, |a, v| a.max(*v)) - c.iter().fold(f32::MAX, |a, v| a.min(*v))
    };
    for y in 0..vh {
        for x in 0..vw {
            let (sx, sy) = (x / k, y / k);
            // The poisoned texels, and the pixels the picture's own
            // read filters them into: a filter's tap of no weight on
            // a NaN is a NaN, a texel each way at most.
            let (tx, ty) = (sx + ox, sy + oy);
            if poison
                .iter()
                .any(|&(px, py)| tx.abs_diff(px) <= 1 && ty.abs_diff(py) <= 1)
            {
                continue;
            }
            let i = sy * fw + sx;
            let at = |r: Option<Reference>| {
                finish_pixel_with(
                    seen.pixel(sx, sy),
                    &global,
                    &[],
                    0.0,
                    None,
                    r,
                    None,
                    None,
                    None,
                    &to_out,
                )
            };
            let cpu = at(Some(Reference {
                mean: local[i],
                wide: Some(wide[i]),
            }));
            assert!(
                cpu.iter().all(|v| v.is_finite()),
                "({x}, {y}): the CPU's {cpu:?}"
            );
            moved = moved.max((cpu[1] - at(None)[1]).abs());
            let gpu = shown.get_pixel(x as u32, y as u32);
            let gpu = [0, 1, 2].map(|c| f32::from(gpu[c]) / 255.0);
            color = color.max(spread(gpu)).max(spread(cpu));
            for c in 0..3 {
                apart = apart.max((cpu[c] - gpu[c]).abs());
            }
        }
    }
    (apart * 255.0, color * 255.0, moved * 255.0)
}

/// The black and white on the GPU is the CPU's, the wide mean its hue
/// is read from and the stretch of hue the weights are read over
/// included (issue 369): under the red band alone, the lights past the
/// clip as grey as the rest. On the whole source; on a texture reduced
/// by two, the wide mean's taps a texel fewer apart; and on a crop,
/// whose edges both means are held to as the export's are.
#[test]
fn the_black_and_white_on_the_gpu_is_the_cpus() {
    let Some((device, queue)) = device("the black and white's check") else {
        return;
    };
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights[0] = -0.6;
    edit.bw.strength = 2.0;
    for draw in [
        BwDraw::Whole,
        BwDraw::Halved,
        BwDraw::Crop {
            origin: (9, 5),
            size: (40, 30),
        },
    ] {
        let (apart, color, moved) = bw_both_sides(&device, &queue, &edit, draw);
        eprintln!(
            "black and white, {draw:?}: GPU {apart:.2} levels from the CPU, {color:.2} levels \
             of color at most, the wide mean {moved:.2} levels from the pixel's own hue"
        );
        // The wide mean is read: the pixel's own hue would be another
        // picture on the noisy skin.
        assert!(moved > 3.0, "{draw:?}: {moved}");
        assert!(color <= 1.5 && apart <= 1.5, "{draw:?}: {color} {apart}");
    }
}

/// A texel that is no number in the developed picture leaves no square
/// about it under the mixer or the black and white: the means about
/// its neighbors leave it out on both sides, and every pixel past the
/// ones the picture's own read filters it into is the CPU's.
#[test]
fn a_texel_that_is_no_number_leaves_no_square() {
    let Some((device, queue)) = device("the means' NaN check") else {
        return;
    };
    // NaN inside the frame and at its edge, an infinity inside.
    let poison = [(20, 20), (40, 12), (0, 7)];
    let mut mixer = greycard_edit::Edit::default();
    mixer.mixer.enabled = true;
    mixer.mixer.luminance[0] = -1.5;
    mixer.mixer.luminance[1] = 1.5;
    let mut bw = greycard_edit::Edit::default();
    bw.bw.enabled = true;
    bw.bw.weights[0] = -0.6;
    bw.bw.strength = 2.0;
    for (what, edit) in [("mixer", &mixer), ("black and white", &bw)] {
        let (apart, _, moved) =
            bw_both_sides_poisoned(&device, &queue, edit, BwDraw::Whole, &poison);
        eprintln!("{what} about a NaN: GPU {apart:.2} levels from the CPU");
        assert!(moved > 3.0, "{what}: the mean is read ({moved})");
        assert!(apart <= 1.5, "{what}: {apart} levels apart");
    }
}

/// The black and white under a mask's own white balance on both sides:
/// the wide mean is taken through the mask's white with the pixel, as
/// the mixer's mean is (`rebalanced`), and with the white the picture
/// differs.
#[test]
fn the_black_and_white_under_a_masks_white_agrees_on_both_sides() {
    let Some((device, queue)) = device("the black and white under a mask's white check") else {
        return;
    };
    let image = bw_frame(48, 32);
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights = greycard_edit::bw::Filter::Orange.weights();
    edit.bw.weights[0] = -1.0;
    edit.bw.strength = 2.0;
    let warm = Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 3000.0,
            tint: 0.004,
        },
        ..Look::default()
    };
    edit.adjustments.push(everywhere(warm));
    let (cpu, gpu) = both_sides(&device, &queue, &image, &edit);
    let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(1), "{worst:?}");
    let grey = cpu.chunks(3).all(|p| p[0] == p[1] && p[1] == p[2]);
    assert!(grey);
    let mut plain = edit.clone();
    plain.adjustments[0].look.white_balance = greycard_edit::LocalWhite::Off;
    let (bare, _) = both_sides(&device, &queue, &image, &plain);
    let moved = cpu.iter().zip(&bare).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(moved >= Some(5), "{moved:?}");
}

/// The viewport's shader with the wide mean never read from its
/// texture (`wide_held`), so worked out at every pixel; or with the
/// texture drawn as nothing (`fs_wide`).
fn wide_mean_variant(device: &gpu::Device, queue: &gpu::Queue, never: bool) -> Renderer {
    let wgsl = include_str!("../viewport.wgsl");
    let (from, to) = if never {
        (
            "return all(at >= p.wide_box.xy) && all(at <= p.wide_box.zw);",
            "return false;",
        )
    } else {
        (
            "return vec4<f32>(wide_lab_in(at, local, vec2<i32>(0), hi), 1.0);",
            "return vec4<f32>(0.0);",
        )
    };
    assert!(wgsl.contains(from));
    settled(Renderer::with_shader(
        device,
        queue,
        &wgsl.replace(from, to),
    ))
}

/// `renderer` drawing the wide mean as soon as the source and the white
/// have held for a frame, as they have at the second of [`wide_shot`]'s
/// renders.
fn settled(mut renderer: Renderer) -> Renderer {
    renderer.wide_mean.quiet = std::time::Duration::ZERO;
    renderer
}

/// A view of a `w` by `h` source for the wide mean's checks: the frame
/// `crop` (origin, size) at `zoom`, its center in the middle, through
/// `edit` and the preview's `white`.
fn wide_view(
    edit: &greycard_edit::Edit,
    (w, h): (usize, usize),
    crop: ((f32, f32), (f32, f32)),
    zoom: f32,
    white: [[f32; 3]; 3],
) -> View {
    let shift = greycard_render::testing::white_shift();
    let ((ox, oy), (fw, fh)) = crop;
    View {
        center: (fw / 2.0, fh / 2.0),
        plane: (w as f32, h as f32),
        frame_origin: (ox, oy),
        frame_size: (fw, fh),
        zoom,
        white,
        locals: edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
            .collect(),
        ..View::with_look(edit)
    }
}

/// `v` drawn by `renderer` the size of its frame at its zoom, read back:
/// rendered twice, the frame a source and white have rested by.
fn wide_shot(renderer: &mut Renderer, v: &View) -> Vec<u8> {
    let (tw, th) = (
        (v.frame_size.0 * v.zoom).round() as u32,
        (v.frame_size.1 * v.zoom).round() as u32,
    );
    renderer.render(tw, th, v);
    let target = renderer.render(tw, th, v).0;
    renderer.read_back(&target).expect("read back").into_raw()
}

/// The wide mean drawn once into its texture draws the picture the mean
/// worked out at each pixel draws, within a level's rounding
/// (`variants::assert_the_same_picture`): under the black and
/// white, the black and white with a mixer slider that reads the 5x5
/// mean, and the black and white under a mask's own white; at 1:1, at a
/// fit, on a texture reduced by two and by three, and on a crop, a
/// quarter turn, a straighten, a perspective, and a mirror, whose edge
/// band is worked out where it is drawn. The texture is read: drawn as
/// nothing, it draws another picture.
#[test]
fn the_wide_mean_held_draws_what_the_mean_worked_out_draws() {
    let Some((device, queue)) = device("the wide mean's texture check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let halves = Halves::from_image(&wide_frame(w, h), None);
    let mut bw = greycard_edit::Edit::default();
    bw.bw.enabled = true;
    bw.bw.weights[0] = -0.6;
    bw.bw.weights[1] = 0.4;
    let mut shifted = bw.clone();
    shifted.mixer.hue[0] = 0.5;
    let mut whited = bw.clone();
    whited.bw.weights = greycard_edit::bw::Filter::Orange.weights();
    whited.bw.weights[0] = -1.0;
    whited.bw.strength = 2.0;
    whited.adjustments.push(everywhere(Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 3000.0,
            tint: 0.004,
        },
        ..Look::default()
    }));
    let white = [[1.08, 0.02, 0.0], [0.0, 1.0, 0.0], [0.0, 0.03, 0.9]];
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    let crop = ((13.0, 7.0), (120.0, 80.0));
    for (name, edit) in [
        ("black and white", &bw),
        ("a hue slider", &shifted),
        ("a mask's white", &whited),
    ] {
        for (draw, crop, zoom, reduced) in [
            ("1:1", whole, 1.0, 1),
            ("fit", whole, 0.4, 1),
            ("halved", whole, 1.0, 2),
            ("a third", whole, 1.0, 3),
            ("crop", crop, 1.0, 1),
            ("turned", ((5.0, 9.0), (80.0, 130.0)), 1.0, 1),
            ("straightened", crop, 1.0, 1),
            ("in perspective", crop, 1.0, 1),
            ("mirrored", crop, 1.0, 1),
        ] {
            let mut v = wide_view(edit, (w, h), crop, zoom, white);
            if draw == "turned" {
                // A quarter turn the texture has not caught up with.
                v.source_turn = 1;
                v.plane = (h as f32, w as f32);
            } else if draw == "straightened" {
                let (s, c) = 3f32.to_radians().sin_cos();
                v.matrix = [[c, -s], [s, c]];
            } else if draw == "in perspective" {
                v.persp = [0.004, -0.003];
            } else if draw == "mirrored" {
                v.matrix = [[-1.0, 0.0], [0.0, 1.0]];
            }
            let shoot = |renderer: &mut Renderer| {
                if reduced > 1 {
                    renderer.most_side = (w as u32).div_ceil(reduced);
                }
                renderer.upload(&halves);
                assert_eq!(renderer.reduced_by(), reduced, "{draw}");
                wide_shot(renderer, &v)
            };
            let mut held = settled(Renderer::new(&device, &queue));
            let shown = shoot(&mut held);
            assert_eq!(held.wide_mean.draws, 1, "{name}, {draw}");
            let worked = shoot(&mut wide_mean_variant(&device, &queue, true));
            variants::assert_the_same_picture(
                &shown,
                &worked,
                &format!("{name}, {draw}: the mean held against the mean worked out"),
            );
            let nothing = shoot(&mut wide_mean_variant(&device, &queue, false));
            assert!(nothing != worked, "{name}, {draw}: the texture is not read");
        }
    }
}

/// The wide mean is drawn again for whatever it is made from, and
/// nothing else: a new source, a reduced texture of the same picture,
/// and a new preview white each draw it again and draw what a fresh
/// renderer draws; a crop moved and a mask's white do not, the one
/// read in its edge band where it is drawn and the other taken over
/// the mean as read.
#[test]
fn the_wide_mean_is_drawn_again_for_what_it_is_made_from() {
    let Some((device, queue)) = device("the wide mean's renewal check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let first = Halves::from_image(&bw_frame(w, h), None);
    let mut other = bw_frame(w, h);
    for v in other.data.iter_mut().step_by(3) {
        *v *= 0.6;
    }
    let second = Halves::from_image(&other, None);
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights[0] = -0.8;
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    let plain = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let warm = [[1.3, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.7]];
    // What a renderer that never held a mean draws.
    let fresh = |halves: &Halves, most: Option<u32>, v: &View| {
        let mut r = wide_mean_variant(&device, &queue, true);
        if let Some(m) = most {
            r.most_side = m;
        }
        r.upload(halves);
        wide_shot(&mut r, v)
    };
    let mut r = settled(Renderer::new(&device, &queue));
    r.upload(&first);
    let v = wide_view(&edit, (w, h), whole, 1.0, plain);
    wide_shot(&mut r, &v);
    assert_eq!(r.wide_mean.draws, 1);
    // Another source.
    r.upload(&second);
    assert_eq!(
        wide_shot(&mut r, &v),
        fresh(&second, None, &v),
        "a new source"
    );
    assert_eq!(r.wide_mean.draws, 2);
    // The same picture landing reduced.
    r.most_side = (w / 2) as u32;
    r.upload(&second);
    assert_eq!(
        wide_shot(&mut r, &v),
        fresh(&second, Some((w / 2) as u32), &v),
        "a reduced texture"
    );
    assert_eq!(r.wide_mean.draws, 3);
    // Another preview white.
    let warmed = wide_view(&edit, (w, h), whole, 1.0, warm);
    let shot = wide_shot(&mut r, &warmed);
    assert_eq!(
        shot,
        fresh(&second, Some((w / 2) as u32), &warmed),
        "a white"
    );
    assert_eq!(r.wide_mean.draws, 4);
    // A crop moved, frame by frame as a drag moves it: not drawn again.
    for (i, x) in [3.0f32, 9.0, 17.0].into_iter().enumerate() {
        let v = wide_view(
            &edit,
            (w, h),
            ((x, 2.0 + i as f32), (110.0, 70.0)),
            1.0,
            warm,
        );
        let shot = wide_shot(&mut r, &v);
        assert_eq!(
            shot,
            fresh(&second, Some((w / 2) as u32), &v),
            "a crop at {x}"
        );
    }
    // A mask's white.
    let mut whited = edit.clone();
    whited.adjustments.push(everywhere(Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 3000.0,
            tint: 0.004,
        },
        ..Look::default()
    }));
    let v = wide_view(&whited, (w, h), whole, 1.0, warm);
    assert_eq!(
        wide_shot(&mut r, &v),
        fresh(&second, Some((w / 2) as u32), &v),
        "a mask's white"
    );
    assert_eq!(r.wide_mean.draws, 4);
}

/// The wide mean is up only while something reads it: none for a mixer
/// moved, up for the black and white, let go of when it is off again,
/// none for a luminance slider, and let go of when the picture is lent.
#[test]
fn the_wide_mean_is_up_only_while_read() {
    let Some((device, queue)) = device("the wide mean's keeping check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let mut r = settled(Renderer::new(&device, &queue));
    r.upload(&Halves::from_image(&bw_frame(w, h), None));
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    let white = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut hue = greycard_edit::Edit::default();
    hue.mixer.hue[1] = 0.4;
    hue.mixer.saturation[2] = 0.4;
    wide_shot(&mut r, &wide_view(&hue, (w, h), whole, 1.0, white));
    assert_eq!((r.wide_mean.bytes(), r.wide_mean.draws), (0, 0));
    let mut bw = greycard_edit::Edit::default();
    bw.bw.enabled = true;
    wide_shot(&mut r, &wide_view(&bw, (w, h), whole, 1.0, white));
    assert_eq!(r.wide_mean.bytes(), (w * h * 8) as u64);
    wide_shot(&mut r, &wide_view(&hue, (w, h), whole, 1.0, white));
    assert_eq!(r.wide_mean.bytes(), 0);
    let mut lum = hue.clone();
    lum.mixer.luminance[0] = -0.5;
    wide_shot(&mut r, &wide_view(&lum, (w, h), whole, 1.0, white));
    assert_eq!(r.wide_mean.bytes(), 0);
    // Lent, on a picture past the stand-in's side.
    let (w, h) = (STAND_IN_SIDE as usize + 40, 24usize);
    r.upload(&Halves::from_image(&bw_frame(w, h), None));
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    wide_shot(&mut r, &wide_view(&bw, (w, h), whole, 0.25, white));
    assert_eq!(r.wide_mean.bytes(), (w * h * 8) as u64);
    let lent = r.lend();
    assert!(
        lent.iter()
            .any(|(what, b)| *what == "the black and white's mean" && *b > 0),
        "{lent:?}"
    );
    assert_eq!(r.wide_mean.bytes(), 0);
}

/// The wide mean waits for the source and the white to rest: a white
/// balance dragged frame by frame draws no mean, each frame working it
/// out where it is drawn, and the frame after the drag rests draws it
/// and draws the same picture; a source landing is drawn the first
/// time without it, and its mean drawn after.
#[test]
fn the_wide_mean_waits_for_a_drag_to_rest() {
    let Some((device, queue)) = device("the wide mean's rest check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let halves = Halves::from_image(&bw_frame(w, h), None);
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights[0] = -0.8;
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    let white_at = |t: f32| {
        [
            [1.0 + 0.3 * t, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0 - 0.3 * t],
        ]
    };
    let mut r = Renderer::new(&device, &queue);
    // Long enough that no frame here rests by the clock.
    r.wide_mean.quiet = std::time::Duration::from_secs(3600);
    r.upload(&halves);
    let mut worked = wide_mean_variant(&device, &queue, true);
    worked.upload(&halves);
    let shot = |r: &mut Renderer, v: &View| {
        let target = r.render(w as u32, h as u32, v).0;
        r.read_back(&target).expect("read back").into_raw()
    };
    let mut last = Vec::new();
    for step in 0..12 {
        let v = wide_view(&edit, (w, h), whole, 1.0, white_at(step as f32 / 11.0));
        last = shot(&mut r, &v);
        assert_eq!(r.wide_mean.draws, 0, "drawn at step {step}");
        assert!(r.wide_mean_waits());
    }
    // At rest, but not yet for long enough: still none.
    let rest = wide_view(&edit, (w, h), whole, 1.0, white_at(1.0));
    assert_eq!(shot(&mut r, &rest), last);
    assert_eq!(r.wide_mean.draws, 0);
    // Rested: drawn once, and the picture is the one drawn without it.
    r.wide_mean.quiet = std::time::Duration::ZERO;
    let held = shot(&mut r, &rest);
    assert_eq!(r.wide_mean.draws, 1);
    assert!(!r.wide_mean_waits());
    variants::assert_the_same_picture(&held, &last, "the mean read against the mean worked out");
    variants::assert_the_same_picture(
        &held,
        &wide_shot(&mut worked, &rest),
        "the mean read against a renderer's that never holds one",
    );
    shot(&mut r, &rest);
    assert_eq!(r.wide_mean.draws, 1);
    // A develop landing: its first frame works the mean out.
    r.upload(&halves);
    variants::assert_the_same_picture(
        &shot(&mut r, &rest),
        &held,
        "a landing's first frame against the mean read",
    );
    assert_eq!(r.wide_mean.draws, 1);
    assert_eq!(shot(&mut r, &rest), held);
    assert_eq!(r.wide_mean.draws, 2);
}

/// A mean the card refuses (here a texture past its limits, as one it
/// has no memory for) ends nothing: the frame works the mean out where
/// it is drawn and draws what a renderer that never holds one draws,
/// the source's mean is not asked for again frame after frame, and the
/// next source's is.
#[test]
fn a_wide_mean_refused_is_worked_out_where_it_is_drawn() {
    let Some((device, queue)) = device("the wide mean's refusal check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let halves = Halves::from_image(&bw_frame(w, h), None);
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights[5] = -1.0;
    let whole = ((0.0, 0.0), (w as f32, h as f32));
    let white = [[1.1, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.9]];
    let v = wide_view(&edit, (w, h), whole, 1.0, white);
    let mut worked = wide_mean_variant(&device, &queue, true);
    worked.upload(&halves);
    let expected = wide_shot(&mut worked, &v);
    let mut r = settled(Renderer::new(&device, &queue));
    r.wide_mean.refuse = true;
    r.upload(&halves);
    let refused = "the mean refused against a renderer's that never holds one";
    variants::assert_the_same_picture(&wide_shot(&mut r, &v), &expected, refused);
    assert_eq!((r.wide_mean.draws, r.wide_mean.bytes()), (0, 0));
    assert!(!r.wide_mean_waits(), "asked for again");
    variants::assert_the_same_picture(&wide_shot(&mut r, &v), &expected, refused);
    assert!(!r.wide_mean_waits(), "asked for again");
    // Another source, which the card takes.
    r.wide_mean.refuse = false;
    r.upload(&halves);
    variants::assert_the_same_picture(
        &wide_shot(&mut r, &v),
        &expected,
        "the mean held against a renderer's that never holds one",
    );
    assert_eq!(r.wide_mean.draws, 1);
}

/// A source given again at another full size, drawn by the scopes
/// before the next render, reads no mean drawn for the last size.
#[test]
fn the_wide_mean_is_not_read_for_another_full_size() {
    let Some((device, queue)) = device("the wide mean's full size check") else {
        return;
    };
    let (w, h) = (160usize, 96usize);
    let halves = Halves::from_image(&bw_frame(w, h), None);
    let mut edit = greycard_edit::Edit::default();
    edit.bw.enabled = true;
    edit.bw.weights[0] = -0.8;
    let white = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut r = settled(Renderer::new(&device, &queue));
    r.upload(&halves);
    wide_shot(
        &mut r,
        &wide_view(
            &edit,
            (w, h),
            ((0.0, 0.0), (w as f32, h as f32)),
            1.0,
            white,
        ),
    );
    assert_eq!(r.wide_mean.draws, 1);
    // The same texture standing for a picture twice the size.
    let texture = r.developed().expect("developed").clone();
    let (fw, fh) = (2 * w, 2 * h);
    let v = wide_view(
        &edit,
        (fw, fh),
        ((0.0, 0.0), (fw as f32, fh as f32)),
        0.5,
        white,
    );
    let analysis = |r: &mut Renderer| {
        let target = r.make_target("analysis shot", w as u32, h as u32);
        let mut encoder = r
            .device
            .create_command_encoder(&gpu::CommandEncoderDescriptor {
                label: Some("analysis shot"),
            });
        r.draw(&mut encoder, &target, &v, false);
        r.queue.submit(Some(encoder.finish()));
        r.read_back(&target).expect("read back").into_raw()
    };
    let mut worked = wide_mean_variant(&device, &queue, true);
    worked.upload(&halves);
    let theirs = worked.developed().expect("developed").clone();
    worked.set_source_sized(theirs, (fw as u32, fh as u32));
    r.set_source_sized(texture, (fw as u32, fh as u32));
    assert_eq!(analysis(&mut r), analysis(&mut worked));
}

/// The text of the WGSL function `name` in `wgsl`, from its `fn` to
/// its closing brace and the end of that line, whichever line ending
/// the checkout gave the file.
fn wgsl_fn<'a>(wgsl: &'a str, name: &str) -> &'a str {
    let start = wgsl.find(&format!("fn {name}(")).expect(name);
    let close = start + wgsl[start..].find("\n}").expect(name) + 2;
    let end = close + wgsl[close..].find('\n').expect(name) + 1;
    &wgsl[start..end]
}

/// `probe(i)` of `source` (WGSL defining it) for `i` from 0 to `n`
/// (at most 16), run on the GPU and read back as full floats.
fn wgsl_probe(device: &gpu::Device, queue: &gpu::Queue, source: &str, n: u32) -> Vec<[f32; 4]> {
    let wgsl = format!(
        "{source}\n@vertex\nfn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{\n    \
         return vec4<f32>(f32(i32(i & 1u) * 4 - 1), f32(i32(i >> 1u) * 4 - 1), 0.0, 1.0);\n}}\n\
         @fragment\nfn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{\n    \
         return probe(u32(pos.x));\n}}\n"
    );
    let module = device.create_shader_module(gpu::ShaderModuleDescriptor {
        label: Some("probe"),
        source: gpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let format = gpu::TextureFormat::Rgba32Float;
    let pipeline = device.create_render_pipeline(&gpu::RenderPipelineDescriptor {
        label: Some("probe"),
        layout: None,
        vertex: gpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(gpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        primitive: gpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: gpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let target = device.create_texture(&gpu::TextureDescriptor {
        label: Some("probe"),
        size: gpu::Extent3d {
            width: n,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: gpu::TextureDimension::D2,
        format,
        usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let buffer = device.create_buffer(&gpu::BufferDescriptor {
        label: Some("probe"),
        size: 256,
        usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
            label: Some("probe"),
            color_attachments: &[Some(gpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: gpu::Operations {
                    load: gpu::LoadOp::Clear(gpu::Color::TRANSPARENT),
                    store: gpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        gpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: gpu::Origin3d::ZERO,
            aspect: gpu::TextureAspect::All,
        },
        gpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: gpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        gpu::Extent3d {
            width: n,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    slice.map_async(gpu::MapMode::Read, |_| {});
    crate::lost::poll(device, gpu::PollType::wait_indefinitely()).expect("probe");
    let data = slice.get_mapped_range().expect("probe");
    let floats: Vec<f32> = bytemuck::cast_slice(&data[..]).to_vec();
    floats
        .chunks(4)
        .take(n as usize)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect()
}

/// The shader's hue and stretch at the ends of their inputs, on values
/// every driver takes alike: no chroma, a lightness under black, a
/// quotient past a float's range, and a chroma or a lightness that is
/// no number, made at run time where the driver's float arithmetic
/// makes one. Each is the CPU's, and a hue without chroma is a number
/// even where `atan2(0, 0)` is NaN, which WGSL leaves to the driver
/// (one that answers so stands in here).
#[test]
fn the_shaders_hue_and_stretch_hold_at_their_ends() {
    let Some((device, queue)) = device("the hue and stretch's ends check") else {
        return;
    };
    let wgsl = include_str!("../viewport.wgsl");
    let consts: String = wgsl
        .lines()
        .filter(|l| l.starts_with("const BW_BREADTH") || l.starts_with("const BW_STRETCH_MIN"))
        .map(|l| format!("{l}\n"))
        .collect();
    let hue_of = wgsl_fn(wgsl, "hue_of").replace("atan2(", "nan_atan2(");
    // Each a chroma and a lightness for the stretch, and an a and a b
    // for the hue. Then a chroma under the smallest normal float, whose
    // quotient is past the largest, and a NaN for the stretch where
    // `NAN_MARK` stands (the hue takes the mark as it is).
    const NAN_MARK: f32 = 12345.0;
    let cases: [(f32, f32); 10] = [
        (0.0, 0.0),
        (0.0, 0.7),
        (0.05, 0.7),
        (0.05, -0.2),
        (-0.03, 0.04),
        (0.3, 1.0),
        (1e-39, 1.0),
        (NAN_MARK, 0.7),
        (0.05, NAN_MARK),
        (NAN_MARK, NAN_MARK),
    ];
    let nan_at = |v: f32| if v == NAN_MARK { f32::NAN } else { v };
    let inputs: String = cases
        .iter()
        .map(|(a, b)| format!("vec2<f32>({a:e}, {b:e}), "))
        .collect();
    let source = format!(
        "{consts}{}{}{hue_of}\
         fn nan_atan2(y: f32, x: f32) -> f32 {{\n    if (y == 0.0 && x == 0.0) {{\n        \
         return (x - x) / (y - y);\n    }}\n    return atan2(y, x);\n}}\n\
         fn nan_at(v: f32) -> f32 {{\n    if (v == {NAN_MARK:e}) {{\n        \
         return (v - v) / (v - v);\n    }}\n    return v;\n}}\n\
         fn probe(i: u32) -> vec4<f32> {{\n    \
         var cases = array<vec2<f32>, {n}>({inputs});\n    let c = cases[min(i, {last}u)];\n    \
         return vec4<f32>(hue_of(c), bw_stretch(nan_at(c.x), nan_at(c.y)), 0.0, 0.0);\n}}\n",
        wgsl_fn(wgsl, "wrap360"),
        wgsl_fn(wgsl, "bw_stretch"),
        n = cases.len(),
        last = cases.len() - 1,
    );
    let got = wgsl_probe(&device, &queue, &source, cases.len() as u32);
    for (&(a, b), g) in cases.iter().zip(&got) {
        let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
        let stretch = greycard_edit::bw::stretch(nan_at(a), nan_at(b));
        assert!(g[0].is_finite() && g[1].is_finite(), "({a}, {b}): {g:?}");
        assert!(
            (g[0] - hue).abs() < 1e-3,
            "hue of ({a}, {b}): {} against {hue}",
            g[0]
        );
        assert!(
            (g[1] - stretch).abs() <= 1e-4 * stretch,
            "stretch of ({a}, {b}): {} against {stretch}",
            g[1]
        );
    }
}

/// The viewport in a profile loaded from a file is its export: the
/// finish into a wide one (D50) and a narrow one (inside sRGB) on the
/// GPU is the CPU's that the export writes from, the gamut op bringing
/// the saturated lights into the profile's own gamut, at three
/// exposures under each display curve, for a scene and a picture
/// already rendered. Read back in eight bits, under one level.
#[test]
fn the_finish_into_a_loaded_profile_on_the_gpu_is_the_exports() {
    let Some((device, queue)) = device("the loaded profile's check") else {
        return;
    };
    let image = saturated_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    use greycard_render::export::{FileProfile, Space};
    let mut worst = (0.0f32, [0.0f32; 3], [0.0f32; 3], [0.0f32; 3], String::new());
    for wide in [true, false] {
        let icc = greycard_render::testing::matrix_profile(wide, "Loaded");
        let p = FileProfile::from_bytes(std::path::Path::new("/t.icc"), icc).unwrap();
        let to_out = p.matrix();
        // Not a space of ours: the test means something only if the
        // matrix is the profile's own.
        assert!(to_out != Space::Srgb.matrix() && to_out != Space::Rec2020.matrix());
        renderer.set_output(to_out);
        for source in [Source::SCENE, Source::Display] {
            for (stops, curve) in [-2.0f32, 0.0, 2.0]
                .into_iter()
                .flat_map(|s| greycard_edit::DisplayCurve::ALL.map(|c| (s, c)))
            {
                let mut edit = greycard_edit::Edit {
                    display_curve: curve,
                    ..Default::default()
                };
                edit.light.exposure = stops;
                let view = View {
                    center: (w as f32 / 2.0, h as f32 / 2.0),
                    plane: (w as f32, h as f32),
                    frame_size: (w as f32, h as f32),
                    source,
                    ..View::with_look(&edit)
                };
                let target = renderer.render(w as u32, h as u32, &view).0;
                let shown = renderer.read_back(&target).expect("read back");
                let global = Baked::global(&edit, source);
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * w + x) * 3;
                        let px = [seen[i], seen[i + 1], seen[i + 2]];
                        let cpu = greycard_render::finish::finish_pixel_with(
                            px,
                            &global,
                            &[],
                            0.0,
                            None,
                            None,
                            None,
                            None,
                            None,
                            &to_out,
                        );
                        let gpu = shown.get_pixel(x as u32, y as u32);
                        let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                        for k in 0..3 {
                            let d = (cpu[k] - gpu[k]).abs();
                            if d > worst.0 {
                                worst = (
                                    d,
                                    px,
                                    cpu,
                                    gpu,
                                    format!("wide {wide} {source:?} {stops} {curve:?}"),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    eprintln!("the finish into a loaded profile, GPU against CPU: {worst:?}");
    assert!(worst.0 < 1.0 / 255.0, "{worst:?}");
}

/// The whites down, the white point and its roll over display white
/// (issue 132): on the GPU it is the CPU's, at the slider's steps and
/// past its limit as a picture's and its masks' add, under both display
/// curves and from a body's own white, over the parity frame's lights
/// up to eight times display white and its saturated channels; at
/// exposures that put the frame's lights over the reach, inside it,
/// across the knee, and under it; and with Highlights down.
#[test]
fn the_whites_roll_on_the_gpu_is_the_cpus() {
    let Some((device, queue)) = device("the whites roll's check") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let (make, model) = greycard_render::testing::GFX;
    let mut worst = (0.0f32, [0.0f32; 3], [0.0f32; 3], [0.0f32; 3], String::new());
    for curve in [
        greycard_edit::DisplayCurve::Channels,
        greycard_edit::DisplayCurve::Agx,
    ] {
        for source in [Source::SCENE, Source::raw(make, model)] {
            for whites in [-0.25f32, -0.5, -1.0, -2.0, -3.5, -6.0] {
                for (exposure, highlights) in [-2.0f32, -0.5, 0.0, 1.0, 2.5]
                    .into_iter()
                    .flat_map(|e| [(e, 0.0f32), (e, -1.5)])
                {
                    let mut edit = greycard_edit::Edit {
                        display_curve: curve,
                        ..Default::default()
                    };
                    edit.light.exposure = exposure;
                    edit.light.tone.whites = whites;
                    edit.light.tone.highlights = highlights;
                    let view = View {
                        center: (w as f32 / 2.0, h as f32 / 2.0),
                        plane: (w as f32, h as f32),
                        frame_size: (w as f32, h as f32),
                        source,
                        ..View::with_look(&edit)
                    };
                    let target = renderer.render(w as u32, h as u32, &view).0;
                    let shown = renderer.read_back(&target).expect("read back");
                    let global = Baked::global(&edit, source);
                    for y in 0..h {
                        for x in 0..w {
                            let i = (y * w + x) * 3;
                            let px = [seen[i], seen[i + 1], seen[i + 2]];
                            let cpu =
                                greycard_render::finish::finish_pixel(px, &global, &[], &to_out);
                            let gpu = shown.get_pixel(x as u32, y as u32);
                            let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                            for k in 0..3 {
                                let d = (cpu[k] - gpu[k]).abs();
                                if d > worst.0 {
                                    worst = (
                                        d,
                                        px,
                                        cpu,
                                        gpu,
                                        format!(
                                            "{curve:?} {source:?} {whites} {exposure} {highlights}"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    eprintln!("the whites roll, GPU against CPU: {worst:?}");
    assert!(worst.0 < 1.5 / 255.0, "{worst:?}");
}

fn a_display_curve_on_the_gpu_is_the_cpus(curve: greycard_edit::DisplayCurve, what: &str) {
    display_curve_parity(curve, None, what)
}

fn display_curve_parity(
    curve: greycard_edit::DisplayCurve,
    profile_tone: Option<greycard_render::profile_tone::ProfileTone>,
    what: &str,
) {
    let Some((device, queue)) = device(&format!("{what}'s check")) else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let mut edit = greycard_edit::Edit {
        display_curve: curve,
        ..Default::default()
    };
    // At the default baseline and at a body's own, whose display white
    // and AgX's fit reach the shader through its uniforms; and with a
    // DR400 frame's lift (`Edit::lift`), two stops on the body's zero,
    // which reaches it through the source the edit lifts; and a DNG's
    // own negative `BaselineExposure`, which the file's own render
    // takes as a ramp in its curve rather than a gain.
    let (make, model) = greycard_render::testing::GFX;
    let dng =
        Source::Scene(greycard_render::finish::Baseline::of_body(make, model).with_dng(Some(-0.3)));
    for (source, zero) in [
        (Source::SCENE, None),
        (Source::raw(make, model), None),
        (Source::raw(make, model), Some(2.0)),
        (dng, None),
    ] {
        edit.lift = zero;
        let mut worst = (0.0f32, [0.0f32; 3], [0.0f32; 3], [0.0f32; 3], 0.0f32);
        // The signed difference's mean and its root mean square over
        // the channels not at either end, in levels: the GPU is read
        // back in 8 bits, so the square root of a twelfth (0.29) is
        // the quantization's own, and a mean well under a hundredth of
        // a level says the curve on the GPU has no bias against the
        // CPU's that the quantization could hide.
        let (mut sum, mut sq, mut n) = (0.0f64, 0.0f64, 0usize);
        for stops in [-3.0f32, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0] {
            edit.light.exposure = stops;
            let view = View {
                center: (w as f32 / 2.0, h as f32 / 2.0),
                plane: (w as f32, h as f32),
                frame_size: (w as f32, h as f32),
                source: source.lifted(&edit),
                profile_tone: profile_tone.clone(),
                ..View::with_look(&edit)
            };
            let target = renderer.render(w as u32, h as u32, &view).0;
            let shown = renderer.read_back(&target).expect("read back");
            let global = Baked::global(&edit, source).with_profile_tone(profile_tone.clone());
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 3;
                    let px = [seen[i], seen[i + 1], seen[i + 2]];
                    let cpu = greycard_render::finish::finish_pixel(px, &global, &[], &to_out);
                    let gpu = shown.get_pixel(x as u32, y as u32);
                    let gpu = [0, 1, 2].map(|k| f32::from(gpu[k]) / 255.0);
                    for k in 0..3 {
                        let d = (cpu[k] - gpu[k]).abs();
                        if d > worst.0 {
                            worst = (d, px, cpu, gpu, stops);
                        }
                        if cpu[k] > 0.02 && cpu[k] < 0.98 {
                            let signed = f64::from(gpu[k] - cpu[k]) * 255.0;
                            sum += signed;
                            sq += signed * signed;
                            n += 1;
                        }
                    }
                }
            }
        }
        eprintln!(
            "{what} from {source:?} at {zero:?}, GPU against CPU: {worst:?}; over {n} channels mean {:+.4} levels, rms {:.3}",
            sum / n as f64,
            (sq / n as f64).sqrt()
        );
        assert!(worst.0 < 1.5 / 255.0, "{source:?} at {zero:?}: {worst:?}");
    }
}

/// How far each display curve's value on the GPU is from the CPU's
/// before the point curves, which an 8-bit read back cannot show on
/// its own: a master point curve rising from 0 to 1 across a
/// fiftieth of the encoded range magnifies every pixel that lands
/// in it by fifty to seventy-five, and that curve inverted on the
/// GPU's level gives the pixel's encoded value to a few
/// hundred-thousandths. The output space is Rec.2020, the working
/// space, so the level is the curve's own value where the gamut op
/// leaves the color the curves make (a pixel it moves, a saturated one
/// its rail takes under sRGB's top, is passed over). Over the parity
/// frame at three exposures and five windows, for each curve: how
/// many channels landed in a window, the root mean square and the
/// largest gap, in levels of the encoded value. The random parity
/// test finds such a gap only when a drawn curve is this steep
/// where a pixel lands, and then reads it as whole levels; this
/// says how big the gap is for every pixel, whichever curve.
#[test]
fn a_display_curves_gap_before_the_point_curves() {
    use greycard_edit::curve::lookup;
    let Some((device, queue)) = device("the display curves' gap") else {
        return;
    };
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    renderer.set_output(greycard_render::export::Space::Rec2020.matrix());
    let op = greycard_render::gamut::Op::for_output(
        &greycard_render::export::Space::Rec2020.matrix(),
        greycard_render::finish::gamut_params(Source::SCENE),
    )
    .unwrap();
    let unencode = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let mut report = Vec::new();
    for curve in greycard_edit::DisplayCurve::ALL {
        let (mut sq, mut sum, mut n, mut worst) = (0.0f64, 0.0f64, 0usize, 0.0f32);
        for window in [0.1f32, 0.3, 0.5, 0.7, 0.9] {
            for stops in [-2.0f32, 0.0, 2.0] {
                let mut edit = greycard_edit::Edit {
                    display_curve: curve,
                    ..Default::default()
                };
                edit.light.exposure = stops;
                edit.curves.rgb = vec![
                    [0.0, 0.0],
                    [window - 0.01, 0.0],
                    [window + 0.01, 1.0],
                    [1.0, 1.0],
                ];
                let view = View {
                    center: (w as f32 / 2.0, h as f32 / 2.0),
                    plane: (w as f32, h as f32),
                    frame_size: (w as f32, h as f32),
                    ..View::with_look(&edit)
                };
                let target = renderer.render(w as u32, h as u32, &view).0;
                let shown = renderer.read_back(&target).expect("read back");
                let global = Baked::global(&edit, Source::SCENE);
                let look = edit.look();
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * w + x) * 3;
                        let px = [seen[i], seen[i + 1], seen[i + 2]];
                        let before = greycard_render::finish::pick(
                            px,
                            &look.light,
                            &look.mixer,
                            &look.color,
                            &edit.bw,
                            &look.tint,
                            &global.curves,
                            Source::SCENE,
                            curve,
                            None,
                            greycard_render::finish::FRAME_TYPICAL,
                        )
                        .encoded;
                        let made =
                            [0, 1, 2].map(|k| unencode(lookup(&global.curves, k, before[k])));
                        let out = op.apply(made);
                        if (0..3).any(|k| (out[k] - made[k]).abs() > 1e-4) {
                            continue;
                        }
                        let gpu = shown.get_pixel(x as u32, y as u32);
                        for k in 0..3 {
                            let e = before[k];
                            let level = f32::from(gpu[k]) / 255.0;
                            if (e - window).abs() > 0.008 || !(0.02..0.98).contains(&level) {
                                continue;
                            }
                            // The curve inverted on the GPU's level, by
                            // bisection over the window, where it rises.
                            let (mut lo, mut hi) = (window - 0.011, window + 0.011);
                            for _ in 0..40 {
                                let mid = 0.5 * (lo + hi);
                                if lookup(&global.curves, k, mid) < level {
                                    lo = mid;
                                } else {
                                    hi = mid;
                                }
                            }
                            let gap = (0.5 * (lo + hi) - e) * 255.0;
                            sq += f64::from(gap * gap);
                            sum += f64::from(gap);
                            n += 1;
                            worst = worst.max(gap.abs());
                        }
                    }
                }
            }
        }
        report.push((
            curve,
            n,
            (sq / n.max(1) as f64).sqrt(),
            sum / n.max(1) as f64,
            worst,
        ));
    }
    eprintln!("| curve | channels | rms gap | mean gap | largest gap |");
    for (curve, n, rms, mean, worst) in &report {
        eprintln!("| {curve:?} | {n} | {rms:.4} | {mean:+.4} | {worst:.4} |");
    }
    // NVIDIA and lavapipe both: an rms of 0.006 levels and a largest
    // of 0.02 for each of the three curves, which is the chain's
    // float rounding; a tenth of a level is five times that.
    for (curve, n, _, _, worst) in &report {
        assert!(*n > 100, "{curve:?}: only {n} channels landed in a window");
        assert!(
            *worst < 0.1,
            "{curve:?}: {worst} levels before the point curves"
        );
    }
}

/// Milliseconds a 4K viewport frame takes on this device with each
/// display curve, the default edit otherwise; printed, for the
/// notes. The frame is the parity frame drawn at 3840 by 2160, so
/// the cost is the shader's per pixel and not the texture's.
#[test]
#[ignore = "a timing, run by hand in release"]
fn the_cost_of_a_4k_frame() {
    let Some((device, queue)) = device("the 4K frame's timing") else {
        return;
    };
    let image = parity_frame();
    let mut renderer = Renderer::new(&device, &queue);
    // Timed as the window draws, through the variants.
    renderer.set_variant_build(VariantBuild::AtOnce);
    renderer.upload(&Halves::from_image(&image, None));
    let (w, h) = (3840u32, 2160u32);
    for curve in greycard_edit::DisplayCurve::ALL {
        let edit = greycard_edit::Edit {
            display_curve: curve,
            ..Default::default()
        };
        // The renderer draws again only for another view, so each
        // frame moves the exposure by a thousandth of a stop.
        let mut time = |frames: u32| {
            let start = std::time::Instant::now();
            for i in 0..frames {
                let mut edit = edit.clone();
                edit.light.exposure = i as f32 * 1e-3;
                let view = View {
                    center: (image.width as f32 / 2.0, image.height as f32 / 2.0),
                    plane: (image.width as f32, image.height as f32),
                    frame_size: (w as f32, h as f32),
                    ..View::with_look(&edit)
                };
                let (target, _) = renderer.render(w, h, &view);
                // Read back, so the frame is finished before the
                // next; the copy of 33 MB is in the figure.
                let _ = renderer.read_back(&target);
            }
            start.elapsed().as_secs_f64() * 1e3 / f64::from(frames)
        };
        time(3);
        eprintln!(
            "{curve:?}: {:.2} ms a 4K frame, read back included",
            time(20)
        );
    }
}

/// The auto white balance's grid is the picture's own pixels at
/// the grid's points, as the CPU would pick them, row and column.
#[test]
fn the_sample_grid_reads_the_pixels_on_its_points() {
    let Some((device, queue)) = device("the sample grid's check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    assert!(renderer.sample_grid(64).unwrap().is_none());
    renderer.upload(&Halves::from_image(&image, None));
    let (grid, width) = renderer.sample_grid(64).unwrap().unwrap();
    let step = w / 64;
    assert_eq!(width, (step / 2..w).step_by(step).count());
    let mut want = Vec::new();
    for y in (step / 2..h).step_by(step) {
        for x in (step / 2..w).step_by(step) {
            let i = (y * w + x) * 3;
            want.push([0, 1, 2].map(|k| half::f16::from_f32(image.data[i + k]).to_f32()));
        }
    }
    assert_eq!(grid.len(), want.len());
    assert_eq!(grid, want);
}

/// A picture no taller than half the grid's step has no row on the
/// grid: its middle row stands in, rather than a buffer of zero size.
#[test]
fn the_sample_grid_of_a_very_wide_picture_reads_its_middle_row() {
    let Some((device, queue)) = device("the wide sample grid's check") else {
        return;
    };
    let (w, h) = (4096usize, 2usize);
    let data: Vec<f32> = (0..w * h * 3)
        .map(|i| ((i / 3) % w) as f32 / w as f32 + (i / 3 / w) as f32)
        .collect();
    let image = WorkingImage {
        width: w,
        height: h,
        data,
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (grid, width) = renderer.sample_grid(64).unwrap().unwrap();
    let step = w / 64;
    assert_eq!(width, (step / 2..w).step_by(step).count());
    let want: Vec<[f32; 3]> = (step / 2..w)
        .step_by(step)
        .map(|x| {
            let v = half::f16::from_f32(image.data[(h / 2 * w + x) * 3]).to_f32();
            [v; 3]
        })
        .collect();
    assert_eq!(grid, want);
}

/// A picture already rendered for a display takes a clip where a
/// raw takes the curve, on the GPU as `finish_pixel` has it, so the
/// source's mapping to the shader's mode is checked both ways.
#[test]
fn a_rendered_picture_takes_a_clip_on_the_gpu_as_on_the_cpu() {
    let Some((device, queue)) = device("the rendered picture's check") else {
        return;
    };
    let image = field();
    let (w, h) = (image.width, image.height);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let seen: Vec<f32> = image
        .data
        .iter()
        .map(|v| half::f16::from_f32(*v).to_f32())
        .collect();
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let mut worst_of = |source: Source| {
        let mut view = View::blank();
        view.center = (w as f32 / 2.0, h as f32 / 2.0);
        view.plane = (w as f32, h as f32);
        view.frame_size = (w as f32, h as f32);
        view.source = source;
        let target = renderer.render(w as u32, h as u32, &view).0;
        let shown = renderer.read_back(&target).expect("read back");
        let global = Baked::global(&greycard_edit::Edit::default(), source);
        let mut worst = 0.0f32;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                let px = [seen[i], seen[i + 1], seen[i + 2]];
                let cpu = greycard_render::finish::finish_pixel(px, &global, &[], &to_out);
                let gpu = shown.get_pixel(x as u32, y as u32);
                for k in 0..3 {
                    worst = worst.max((cpu[k] - f32::from(gpu[k]) / 255.0).abs());
                }
            }
        }
        worst
    };
    let display = worst_of(Source::Display);
    let scene = worst_of(Source::SCENE);
    eprintln!("GPU against CPU: rendered {display:.4}, raw {scene:.4}");
    assert!(display < 2.5 / 255.0, "{display}");
    assert!(scene < 2.5 / 255.0, "{scene}");
}

/// The same on a real frame, developed at the defaults, with the
/// CPU's time for the masks over it: `GREYCARD_MASK_FRAME` names
/// the raw. Run it in release, ignored tests included, with the
/// output shown.
#[test]
#[ignore]
fn a_real_frames_range_masks() {
    use greycard_render::finish::{local_ab, sample};
    let Some(path) = std::env::var_os("GREYCARD_MASK_FRAME") else {
        panic!("set GREYCARD_MASK_FRAME to a raw");
    };
    let frame = greycard_core::decode::decode_path(&path).expect("decode");
    let developed = greycard_core::develop::develop(
        &frame,
        &greycard_core::develop::DevelopSettings::default(),
    )
    .expect("develop");
    let image = developed.image;
    let (w, h) = (image.width, image.height);
    eprintln!("{w} x {h}, {:.1} MP", (w * h) as f32 / 1e6);
    let locals = range_locals();
    // The CPU's cost: the mean a and b once, then each pixel's
    // sample and every mask's weight, as `finish_with` pays it.
    let start = std::time::Instant::now();
    let ab = local_ab(&image);
    let mean_took = start.elapsed();
    let weights: f32 = (0..h)
        .into_par_iter()
        .map(|y| {
            let mut acc = 0.0;
            for x in 0..w {
                let i = y * w + x;
                let px = image.pixel(x, y);
                let s = Some(sample(px, Some(ab[i]), 0.0));
                let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / w as f32);
                for l in &locals {
                    acc += l.weight_sampled(u, v, s);
                }
            }
            acc
        })
        .sum();
    eprintln!(
        "CPU: the mean {:.0} ms, then the sample and {} masks a pixel {:.0} ms (sum {weights:.0})",
        mean_took.as_secs_f64() * 1e3,
        locals.len(),
        (start.elapsed() - mean_took).as_secs_f64() * 1e3
    );
    // And what an export's finish pays whole, the least of five:
    // with no local, a luminance window alone (no mean), a color
    // window.
    let global = Baked::global(&greycard_edit::Edit::default(), Source::SCENE);
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let once = |locals: &[Local]| {
        let start = std::time::Instant::now();
        let out: Vec<u8> = greycard_render::finish::finish_with(
            &image,
            None,
            &global,
            locals,
            |x, y| ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / w as f32),
            |_, _| (0.0, None),
            None,
            None,
            None,
            &to_out,
            |v| (v * 255.0).round() as u8,
        );
        std::hint::black_box(out);
        start.elapsed().as_secs_f64() * 1e3
    };
    let finish = |locals: &[Local]| (0..5).map(|_| once(locals)).fold(f64::MAX, f64::min);
    eprintln!(
        "finish: no local {:.0} ms, a luminance window {:.0} ms, a color window {:.0} ms",
        finish(&[]),
        finish(&locals[..1]),
        finish(&locals[1..2])
    );
    let Some((device, queue)) = device("the real frame's GPU check") else {
        return;
    };
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &locals, 0.0, true);
    eprintln!("real frame, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    // A few dozen pixels on the whole frame are a few levels out,
    // all in the luminance window's steep high fade, where a small
    // difference in what the shader reads for a pixel is multiplied
    // by the fade's slope; the same pixels cut out on a texture of
    // their own agree to half a level. Which difference in the
    // read that is has not been pinned down.
    assert!(worst <= 4.0 / 255.0, "max {worst}");
    let (cw, ch) = (1024.min(w), 1024.min(h));
    let (x0, y0) = ((w - cw) / 2, (h - ch) / 2);
    let mut crop = WorkingImage::new(cw, ch);
    for y in 0..ch {
        let from = ((y0 + y) * w + x0) * 3;
        crop.data[y * cw * 3..(y + 1) * cw * 3].copy_from_slice(&image.data[from..from + cw * 3]);
    }
    let (worst, mean) = gpu_against_cpu(&device, &queue, &crop, &locals, 0.0, false);
    eprintln!("its middle, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 1.5 / 255.0, "max {worst}");
}

/// A small seeded generator for the parity test: splitmix64, each
/// edit seeded from the run's seed and its own index, so one edit
/// is replayed from those two numbers alone.
struct Rng(u64);

impl Rng {
    fn new(seed: u64, k: u64) -> Self {
        let mut r = Rng(seed ^ k.wrapping_mul(0xD1B5_4A32_D192_ED03));
        r.next();
        r
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 0 to 1, 24 bits of it.
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// A slider: moved, with chance `p`, else at `rest`; moved, at
    /// `lo` a fifth of the time, at `hi` a fifth, and anywhere
    /// between otherwise, since the ends and their sums are where
    /// the arithmetic breaks first. Both draws are taken either
    /// way, so what follows is the same whatever this one says.
    fn slider(&mut self, p: f32, lo: f32, hi: f32, rest: f32) -> f32 {
        let moved = self.chance(p);
        let u = self.unit();
        let v = if u < 0.2 {
            lo
        } else if u >= 0.8 {
            hi
        } else {
            lo + (hi - lo) * (u - 0.2) / 0.6
        };
        if moved { v } else { rest }
    }

    /// A slider always moved: `slider` with its ends as likely.
    fn moved(&mut self, lo: f32, hi: f32) -> f32 {
        self.slider(1.0, lo, hi, lo)
    }
}

/// The parts of an edit the parity test draws, a bit each, so a
/// failing edit can be drawn again with one part left at its
/// default to see which part the difference is in.
const PARTS: [&str; 28] = [
    "light",
    "light switch",
    "point curves",
    "parametric curve",
    "color curves",
    "grading",
    "mixer",
    "color",
    "black and white",
    "tint",
    "vignette",
    "grain",
    "locals",
    "look table",
    "guide plane",
    "display source",
    "output space",
    "display curve",
    "local white",
    "local detail",
    "opacity",
    "refine edge",
    "output sharpen",
    "profile curve",
    "baseline",
    "local output sharpen",
    "local output sharpen own",
    "local grain",
];

fn part(name: &str) -> u32 {
    1 << PARTS.iter().position(|p| *p == name).expect("a part")
}

/// One random edit: the edit, and what the viewport and the
/// export are handed beside it.
struct Case {
    edit: greycard_edit::Edit,
    /// The rasters of each adjustment's components, by index.
    rasters: Vec<Vec<Option<RasterRef>>>,
    look: Option<lut::Look>,
    source: Source,
    /// Which guide plane, if any: 0 the picture's own, 1 a coarser
    /// one (the test's `guides`).
    guide: Option<usize>,
    space: greycard_render::export::Space,
    /// The detail planes are handed to both sides (the test's
    /// `planes`), for the masks' Detail to read.
    planes: bool,
    /// A camera profile's tone curve in the display curve's place, one
    /// of `profile_tones`, as `ProfileTone::of` hands the viewport and
    /// the export the profile's when `Camera::tone_curve` is on.
    profile_tone: Option<greycard_render::profile_tone::ProfileTone>,
}

/// The profile tone curves the cases draw from, made once: one of
/// Adobe's shape that ends at one, with an offset down; and one with a
/// toe that reaches one at 0.85, flat after, with no offset.
pub(super) fn profile_tones() -> Vec<greycard_render::profile_tone::ProfileTone> {
    use greycard_core::tone_curve::ToneCurve;
    use greycard_render::profile_tone::ProfileTone;
    let adobe: Vec<[f32; 2]> = (0..128)
        .map(|i| {
            let x = i as f32 / 127.0;
            let y = 1.0 - (1.0 - x).powf(2.2);
            [x, (0.85 * y + 0.15 * x * x * (3.0 - 2.0 * x)).min(1.0)]
        })
        .collect();
    let toe: Vec<[f32; 2]> = (0..64)
        .map(|i| {
            let x = i as f32 / 63.0;
            let t = (x / 0.85).min(1.0);
            [x, t * t * (3.0 - 2.0 * t)]
        })
        .collect();
    vec![
        ProfileTone::new(Arc::new(ToneCurve::new(&adobe).unwrap()), Some(-0.64)),
        ProfileTone::new(Arc::new(ToneCurve::new(&toe).unwrap()), None),
    ]
}

/// A point curve: the ends at x 0 and 1, up to three points
/// between them from `first` to 0.99 and at least `MIN_GAP` apart,
/// every y anywhere from 0 to 1, as the curve editor lets them be
/// dragged (`panel::curve`). A color curve's ends rest at 0.5, a
/// point curve's on the diagonal.
fn random_points(rng: &mut Rng, color: bool) -> Vec<greycard_edit::curve::Point> {
    use greycard_edit::curve::MIN_GAP;
    let n = rng.below(4);
    // A color curve's points start a twentieth of the way up, not
    // at the panel's 0.01: excluded. The color curves look their
    // shift up by Oklab lightness, a cube root, whose slope at zero
    // has no bound, so near black a point within a few hundredths
    // of the start turns a few billionths of light into a cast, and
    // the shader's fused multiply-adds in the point curves leave
    // such light where the CPU's separate roundings leave none
    // (seed 10, edit 117: 3 levels after a look table). That is the
    // export's own sensitivity, there on any device.
    let first = if color { 0.05 } else { 0.01 };
    let mut xs: Vec<f32> = (0..n).map(|_| rng.moved(first, 0.99)).collect();
    xs.sort_by(f32::total_cmp);
    let mut kept: Vec<f32> = Vec::new();
    for x in xs {
        if kept.last().is_none_or(|l| x - l >= MIN_GAP) {
            kept.push(x);
        }
    }
    let (rest0, rest1) = if color { (0.5, 0.5) } else { (0.0, 1.0) };
    let (y0, y1) = (
        rng.slider(0.4, 0.0, 1.0, rest0),
        rng.slider(0.4, 0.0, 1.0, rest1),
    );
    let mut points = vec![[0.0, y0]];
    points.extend(kept.into_iter().map(|x| [x, rng.moved(0.0, 1.0)]));
    points.push([1.0, y1]);
    points
}

/// A look, every slider over the range the panel gives it
/// (`edit.slint`, `color.slint`, `curve.slint`), each moved with
/// chance `p`; the parts in `skip` left at their defaults.
fn random_look(rng: &mut Rng, p: f32, skip: u32) -> Look {
    use greycard_edit::grading::Wheel;
    let has = |name: &str| skip & part(name) == 0;
    let mut look = Look::default();
    // Light: exposure ±5, contrast 0.5 to 2, highlights, midtones,
    // shadows, and whites ±2, blacks ±0.3; the section's switch.
    let mut light = Light {
        enabled: !rng.chance(0.15),
        exposure: rng.slider(p, -5.0, 5.0, 0.0),
        ..Light::default()
    };
    light.tone.contrast = rng.slider(p, 0.5, 2.0, 1.0);
    light.tone.highlights = rng.slider(p, -2.0, 2.0, 0.0);
    light.tone.midtones = rng.slider(p, -2.0, 2.0, 0.0);
    light.tone.shadows = rng.slider(p, -2.0, 2.0, 0.0);
    light.tone.whites = rng.slider(p, -2.0, 2.0, 0.0);
    light.tone.blacks = rng.slider(p, -0.3, 0.3, 0.0);
    if !has("light switch") {
        light.enabled = true;
    }
    if has("light") {
        look.light = light;
    }
    // The curves: the section's switch, the four channels' points,
    // the parametric's four amounts ±1 and its splits, the two
    // color curves.
    let mut curves = greycard_edit::Curves {
        enabled: !rng.chance(0.1),
        ..Default::default()
    };
    let channels = [
        &mut curves.rgb,
        &mut curves.red,
        &mut curves.green,
        &mut curves.blue,
    ];
    let mut drawn = Vec::new();
    for _ in 0..4 {
        let moved = rng.chance(p);
        let points = random_points(rng, false);
        drawn.push(moved.then_some(points));
    }
    if has("point curves") {
        for (c, d) in channels.into_iter().zip(drawn) {
            if let Some(points) = d {
                *c = points;
            }
        }
    }
    let mut para = greycard_edit::Parametric {
        highlights: rng.slider(p, -1.0, 1.0, 0.0),
        lights: rng.slider(p, -1.0, 1.0, 0.0),
        darks: rng.slider(p, -1.0, 1.0, 0.0),
        shadows: rng.slider(p, -1.0, 1.0, 0.0),
        ..Default::default()
    };
    for i in 0..3 {
        let moved = rng.chance(p);
        let x = rng.unit();
        if moved {
            para.set_split(i, x);
        }
    }
    if has("parametric curve") {
        curves.parametric = para;
    }
    let rg = rng.chance(p).then(|| random_points(rng, true));
    let by = rng.chance(p).then(|| random_points(rng, true));
    if has("color curves") {
        if let Some(points) = rg {
            curves.red_green = points;
        }
        if let Some(points) = by {
            curves.blue_yellow = points;
        }
    }
    look.curves = curves;
    // Grading: three wheels, hue 0 to 360 and strength 0 to 1, and
    // the balance ±1.
    let wheel = |rng: &mut Rng| {
        let moved = rng.chance(p);
        let w = Wheel {
            hue: rng.range(0.0, 360.0),
            saturation: rng.moved(0.0, 1.0),
        };
        if moved { w } else { Wheel::default() }
    };
    let grading = greycard_edit::Grading {
        enabled: !rng.chance(0.1),
        shadows: wheel(rng),
        midtones: wheel(rng),
        highlights: wheel(rng),
        balance: rng.slider(p, -1.0, 1.0, 0.0),
    };
    if has("grading") {
        look.grading = grading;
    }
    // The mixer: eight bands, hue ±30 degrees, saturation and
    // luminance ±1.
    let mut mixer = Mixer {
        enabled: !rng.chance(0.15),
        ..Mixer::default()
    };
    for b in 0..greycard_edit::mixer::BANDS {
        mixer.hue[b] = rng.slider(p * 0.6, -30.0, 30.0, 0.0);
        mixer.saturation[b] = rng.slider(p * 0.6, -1.0, 1.0, 0.0);
        mixer.luminance[b] = rng.slider(p * 0.6, -1.0, 1.0, 0.0);
    }
    if has("mixer") {
        look.mixer = mixer;
    }
    // Color: vibrance and saturation ±1.
    let color = Color {
        enabled: !rng.chance(0.15),
        saturation: rng.slider(p, -1.0, 1.0, 0.0),
        vibrance: rng.slider(p, -1.0, 1.0, 0.0),
    };
    if has("color") {
        look.color = color;
    }
    // The tint: its switch, hue 0 to 360, amount 0 to 1.
    let tint = Tint {
        enabled: !rng.chance(0.15),
        ..Tint::new(rng.range(0.0, 360.0), rng.slider(p, 0.0, 1.0, 0.0))
    };
    if has("tint") {
        look.tint = tint;
    }
    look
}

/// A brush's strokes, a few of them, adds and subtracts and an
/// erase. The radius is drawn from 0.02 to 0.15 of the width
/// rather than the panel's 0.002 to 0.5: painting a raster
/// 2048 texels wide in a debug build costs by the disc's area,
/// and what is checked is the raster's sampling, the same grid
/// of texels whatever the strokes were.
fn random_strokes(rng: &mut Rng, aspect: f32) -> Vec<greycard_edit::brush::Stroke> {
    use greycard_edit::brush::{Op, Stroke};
    let n = 1 + rng.below(3);
    (0..n)
        .map(|i| {
            let op = if i == 0 {
                Op::Add
            } else {
                Op::ALL[rng.below(Op::ALL.len())]
            };
            let mut s = Stroke::new(op, rng.range(0.02, 0.15), rng.unit(), rng.unit());
            let points = 2 + rng.below(3);
            s.points = (0..points)
                .map(|_| [rng.range(-0.1, 1.1), rng.range(-0.1, aspect + 0.1)])
                .collect();
            s
        })
        .collect()
}

/// The rasters the cases draw their raster shapes from, made once:
/// three brushes and a learned mask (a model's, here a pattern of
/// soft blobs and hard edges), each a raster of the picture's
/// aspect, all `RASTER_WIDTH` wide as the app's are.
fn raster_pool(seed: u64, aspect: f32) -> (Vec<(Shape, RasterRef)>, RasterRef) {
    use greycard_edit::brush::Raster;
    let mut rng = Rng::new(seed, u64::MAX);
    let brushes = (0..3)
        .map(|_| {
            let strokes = random_strokes(&mut rng, aspect);
            let raster = Raster::of(&strokes, aspect);
            (Shape::Brush { strokes }, RasterRef(Arc::new(raster)))
        })
        .collect();
    let w = RASTER_WIDTH;
    let h = ((w as f32 * aspect).round() as usize).max(1);
    let data = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (u, v) = (x as f32 / w as f32, y as f32 / w as f32);
            let blob = (0.5 + 0.5 * (u * 9.0).sin() * (v * 13.0).cos()).clamp(0.0, 1.0);
            let edge = if (u - 0.6).abs() < 0.15 && v > 0.3 {
                1.0
            } else {
                0.0
            };
            ((blob * 0.7 + edge * 0.3) * 255.0).round() as u8
        })
        .collect();
    let learned = RasterRef(Arc::new(Raster::from_data(aspect, w, data)));
    (brushes, learned)
}

/// A mask of one to three shapes, each of any kind in any mode,
/// on, off or inverted, with the raster each needs.
fn random_mask(
    rng: &mut Rng,
    aspect: f32,
    brushes: &[(Shape, RasterRef)],
    learned: &RasterRef,
) -> (Mask, Vec<Option<RasterRef>>) {
    let n = 1 + rng.below(3);
    let mut components = Vec::new();
    let mut rasters = Vec::new();
    for _ in 0..n {
        let (shape, raster) = match rng.below(7) {
            0 => (
                Shape::Linear {
                    from: [rng.range(-0.2, 1.2), rng.range(-0.2, aspect + 0.2)],
                    to: [rng.range(-0.2, 1.2), rng.range(-0.2, aspect + 0.2)],
                },
                None,
            ),
            1 => (
                Shape::Radial {
                    center: [rng.range(0.0, 1.0), rng.range(0.0, aspect)],
                    radius: [rng.range(0.02, 0.7), rng.range(0.02, 0.7)],
                    angle: rng.range(0.0, 360.0),
                    feather: rng.moved(0.0, 1.0),
                },
                None,
            ),
            2 => {
                let (shape, raster) = &brushes[rng.below(brushes.len())];
                (shape.clone(), Some(raster.clone()))
            }
            3 => {
                // A learned shape, its raster there or, now and
                // then, still on its way.
                let there = !rng.chance(0.2);
                (Shape::Subject {}, there.then(|| learned.clone()))
            }
            // The panel's ranges: low and high 0 to 1, their
            // fades 0 to 0.5 (`mask.slint`).
            4 => (
                Shape::Luminance {
                    low: rng.slider(0.8, 0.0, 1.0, 0.0),
                    high: rng.slider(0.8, 0.0, 1.0, 1.0),
                    low_feather: rng.moved(0.0, 0.5),
                    high_feather: rng.moved(0.0, 0.5),
                },
                None,
            ),
            // Hue 0 to 360, width 0 to 180, its fade 0 to 90,
            // chroma 0 to 0.2, its fade 0 to 0.1.
            _ => (
                Shape::Color {
                    hue: rng.range(0.0, 360.0),
                    width: rng.moved(0.0, 180.0),
                    hue_feather: rng.moved(0.0, 90.0),
                    chroma: rng.moved(0.0, 0.2),
                    chroma_feather: rng.moved(0.0, 0.1),
                },
                None,
            ),
        };
        components.push(Component {
            shape,
            mode: Mode::ALL[rng.below(Mode::ALL.len())],
            invert: rng.chance(0.2),
            enabled: !rng.chance(0.1),
        });
        rasters.push(raster);
    }
    let mask = Mask {
        components,
        invert: rng.chance(0.2),
        ..Default::default()
    };
    (mask, rasters)
}

/// Three look tables with a cross term, one channel's output
/// moved by the other two's product, so a lookup that read the
/// wrong corner of a cell would show: an sRGB one at 9 nodes, a
/// linear Rec.2020 one at 5 with a domain past one, and a gamma
/// 2.2 Display P3 one at 17.
pub(super) fn look_tables() -> Vec<Arc<lut::Lut3d>> {
    let table = |size: usize,
                 encoding: lut::Encoding,
                 primaries: lut::Primaries,
                 max: f32,
                 f: &dyn Fn([f32; 3]) -> [f32; 3]| {
        let mut t = lut::Lut3d::identity(size);
        t.encoding = encoding;
        t.primaries = primaries;
        t.domain_max = [max; 3];
        let last = (size - 1) as f32;
        let mut i = 0;
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    let c = [r, g, b].map(|v| v as f32 / last * max);
                    t.data[i] = f(c);
                    i += 1;
                }
            }
        }
        for px in &mut t.data {
            *px = px.map(|v| half::f16::from_f32(v).to_f32());
        }
        Arc::new(t)
    };
    vec![
        table(
            9,
            lut::Encoding::Srgb,
            lut::Primaries::Srgb,
            1.0,
            &|[r, g, b]| {
                [
                    0.9 * r + 0.1 * g * b,
                    g * g * 0.8 + 0.2 * r,
                    (b + 0.3 * r * g).min(1.2),
                ]
            },
        ),
        table(
            5,
            lut::Encoding::Linear,
            lut::Primaries::Rec2020,
            1.25,
            &|[r, g, b]| [r * 0.8 + 0.2 * g * b, g, b * 0.9 + 0.1 * r],
        ),
        table(
            17,
            lut::Encoding::Gamma(2.2),
            lut::Primaries::DisplayP3,
            1.0,
            &|[r, g, b]| {
                let m = (r + g + b) / 3.0;
                [
                    m + 1.2 * (r - m) + 0.05 * g * b,
                    m + 0.9 * (g - m),
                    b.sqrt(),
                ]
            },
        ),
    ]
}

/// Edit `k` of the run seeded `seed`, with the parts in `skip` at
/// their defaults.
fn random_case(
    seed: u64,
    k: u64,
    skip: u32,
    aspect: f32,
    pool: &(Vec<(Shape, RasterRef)>, RasterRef),
    tables: &[Arc<lut::Lut3d>],
    tones: &[greycard_render::profile_tone::ProfileTone],
) -> Case {
    use greycard_edit::grain::Kind;
    let has = |name: &str| skip & part(name) == 0;
    let mut rng = Rng::new(seed, k);
    let mut edit = greycard_edit::Edit::default();
    edit.set_look(random_look(&mut rng, 0.5, skip));
    // The black and white: eight weights ±1 and a strength 0 to 3.
    let mut bw = BlackWhite {
        enabled: rng.chance(0.3),
        weights: [0.0; 8],
        strength: rng.moved(0.0, greycard_edit::bw::STRENGTH_MAX),
    };
    for w in &mut bw.weights {
        *w = rng.slider(0.5, -1.0, 1.0, 0.0);
    }
    if has("black and white") {
        edit.bw = bw;
    }
    // The vignette: amount ±5 stops, midpoint and feather 0 to 1,
    // roundness ±1.
    let vignette = Vignette {
        enabled: !rng.chance(0.1),
        amount: rng.slider(0.5, -5.0, 5.0, 0.0),
        midpoint: rng.moved(0.0, 1.0),
        feather: rng.moved(0.0, 1.0),
        roundness: rng.moved(-1.0, 1.0),
        // Where it acts by the edit's number, not a draw, so the edits
        // drawn before the place came in are drawn as they were.
        place: if k % 3 == 1 {
            greycard_edit::vignette::Place::Display
        } else {
            greycard_edit::vignette::Place::Scene
        },
    };
    if has("vignette") {
        edit.vignette = vignette;
    }
    // The grain: amount 0 to 2, size 0.1 to 2, roughness 0 to 1, either
    // kind.
    let grain = Grain {
        enabled: !rng.chance(0.1),
        amount: rng.slider(0.4, 0.0, 2.0, 0.0),
        size: rng.moved(0.1, 2.0),
        roughness: rng.slider(0.5, 0.0, 1.0, 0.5),
        kind: Kind::ALL[rng.below(Kind::ALL.len())],
    };
    if has("grain") {
        edit.grain = grain;
    }
    // Two or three local adjustments, each its own look.
    let n = 2 + rng.below(2);
    let mut rasters = Vec::new();
    for id in 0..n {
        let (mask, r) = random_mask(&mut rng, aspect, &pool.0, &pool.1);
        let look = random_look(&mut rng, 0.35, skip);
        let enabled = !rng.chance(0.1);
        if has("locals") {
            edit.adjustments.push(greycard_edit::Adjustment {
                id: id as u64,
                enabled,
                mask,
                look,
                ..Default::default()
            });
            rasters.push(r);
        }
    }
    // A look table, at any strength.
    let which = rng.below(tables.len() + 1);
    let strength = rng.moved(0.0, 1.0);
    let look = (has("look table") && which < tables.len())
        .then(|| lut::Look::new(tables[which].clone(), strength).expect("a look"));
    let display = rng.chance(0.25);
    let guide = rng.chance(0.6);
    let coarse = rng.chance(0.5);
    let space =
        greycard_render::export::Space::ALL[rng.below(greycard_render::export::Space::ALL.len())];
    // AgX half the time: drawn last, so the draws before it are
    // the ones every seed had before.
    if rng.chance(0.5) && has("display curve") {
        edit.display_curve = greycard_edit::DisplayCurve::Agx;
    }
    // Each mask's own white balance half the time, over the
    // panel's ranges: after AgX, for the same reason.
    for a in &mut edit.adjustments {
        let on = rng.chance(0.5);
        let temperature = rng.range(2000.0, 12000.0) as f64;
        let tint = rng.range(-0.05, 0.05) as f64;
        if on && has("local white") {
            a.look.white_balance = greycard_edit::LocalWhite::Absolute { temperature, tint };
        }
    }
    // Each mask's Detail, over the panel's ranges, its switch off
    // now and then, and the planes there most of the time: after
    // the local white, for the same reason.
    for a in &mut edit.adjustments {
        let detail = greycard_edit::Detail {
            enabled: !rng.chance(0.15),
            texture: rng.slider(0.5, -1.0, 1.0, 0.0),
            clarity: rng.slider(0.5, -1.0, 1.0, 0.0),
            dehaze: rng.slider(0.5, -1.0, 1.0, 0.0),
            structure: rng.slider(0.5, -1.0, 1.0, 0.0),
            sharpen: rng.slider(0.4, -1.0, 1.0, 0.0),
            output_sharpen: rng.slider(0.4, -1.0, 1.0, 0.0),
            // Drawn last, below.
            output_sharpen_radius: None,
            output_sharpen_threshold: None,
        };
        if has("local detail") {
            a.look.detail = detail;
        }
        if !has("local output sharpen") {
            a.look.detail.output_sharpen = 0.0;
        }
    }
    let planes = !rng.chance(0.2) && has("local detail");
    // What follows was added after the draws above, and is drawn after
    // them for the same reason.
    // Each mask's Opacity, at its ends two fifths of the times it is
    // moved.
    for a in &mut edit.adjustments {
        let opacity = rng.slider(0.5, 0.0, 1.0, 1.0);
        if has("opacity") {
            a.opacity = opacity;
        }
    }
    // Each mask's Refine edge, 0 to 1, now and then: the refined
    // raster stands in for the mask's shapes on both sides.
    for a in &mut edit.adjustments {
        let refine = rng.slider(0.25, 0.0, 1.0, 0.0);
        if has("refine edge") {
            a.mask.refine = refine;
        }
    }
    // Each mask's white balance as an offset from the picture's, now
    // and then, over the panel's ranges, in place of whatever it was.
    for a in &mut edit.adjustments {
        use greycard_edit::white::{OFFSET_MIRED_RANGE, OFFSET_TINT_RANGE};
        let on = rng.chance(0.25);
        let mired = rng.range(-1.0, 1.0) as f64 * OFFSET_MIRED_RANGE;
        let tint = rng.range(-1.0, 1.0) as f64 * OFFSET_TINT_RANGE;
        if on && has("local white") {
            a.look.white_balance = greycard_edit::LocalWhite::Relative { mired, tint };
        }
    }
    // The output sharpen over the panel's ranges, its switch off now
    // and then.
    {
        use greycard_edit::output_sharpen::{AMOUNT_MAX, RADIUS_MAX, RADIUS_MIN, THRESHOLD_MAX};
        let sharpen = greycard_edit::OutputSharpen {
            enabled: !rng.chance(0.1),
            amount: rng.slider(0.4, 0.0, AMOUNT_MAX, 0.0),
            radius: rng.moved(RADIUS_MIN, RADIUS_MAX),
            threshold: rng.moved(0.0, THRESHOLD_MAX),
        };
        if has("output sharpen") {
            edit.output_sharpen = sharpen;
        }
    }
    // A camera profile's tone curve, a third of the time, with the
    // switch that asks for it.
    let toned = rng.chance(0.3);
    let tone = tones[rng.below(tones.len())].clone();
    let profile_tone = (toned && has("profile curve")).then_some(tone);
    edit.camera.tone_curve = profile_tone.is_some();
    // The baselines: the zero an older edit keeps, the body's, a
    // merge's headroom, and a DNG's own `BaselineExposure`, which only
    // the profile's curve reads.
    let mut either = |p: f32, lo: f32, hi: f32| {
        let on = rng.chance(p);
        let v = rng.range(lo, hi);
        on.then_some(v)
    };
    let kept = either(0.2, 0.0, 1.5);
    let body = either(0.5, 0.0, 1.5);
    let headroom = either(0.2, 0.0, 3.0);
    let dng = either(0.3, -1.0, 1.0);
    let mut baseline = greycard_render::finish::Baseline::DEFAULT;
    if has("baseline") {
        edit.light.baseline = kept;
        if let Some(stops) = body {
            baseline = greycard_render::finish::Baseline::of_stops(stops);
        }
        baseline = baseline
            .with_headroom(headroom.unwrap_or(0.0))
            .with_dng(dng);
    }
    // Each mask's Output sharpen at a Radius and a Threshold of its
    // own now and then, and past +100 to +200 a fifth of the times it
    // adds: drawn last, for the reason the rest after the first are.
    for a in &mut edit.adjustments {
        use greycard_edit::output_sharpen::{RADIUS_MAX, RADIUS_MIN, SHARE_MAX, THRESHOLD_MAX};
        let own_radius = rng.chance(0.35);
        let radius = rng.moved(RADIUS_MIN, RADIUS_MAX);
        let own_threshold = rng.chance(0.25);
        let threshold = rng.moved(0.0, THRESHOLD_MAX);
        let past = rng.chance(0.2);
        let more = rng.moved(1.0, SHARE_MAX);
        if has("local output sharpen own") && has("local output sharpen") {
            let d = &mut a.look.detail;
            d.output_sharpen_radius = own_radius.then_some(radius);
            d.output_sharpen_threshold = own_threshold.then_some(threshold);
            if past && d.output_sharpen > 0.0 {
                d.output_sharpen = more;
            }
        }
    }
    // Each mask's Grain, its switch off now and then, the picture's
    // grain on or off as drawn above: drawn last, for the same reason.
    for a in &mut edit.adjustments {
        let grain = greycard_edit::LocalGrain {
            enabled: !rng.chance(0.15),
            amount: rng.slider(0.5, -1.0, 1.0, 0.0),
        };
        if has("local grain") {
            a.look.grain = grain;
        }
    }
    Case {
        edit,
        rasters,
        look,
        source: if display && has("display source") {
            Source::Display
        } else {
            Source::Scene(baseline)
        },
        profile_tone,
        guide: (guide && has("guide plane")).then_some(usize::from(coarse)),
        space: if has("output space") {
            space
        } else {
            greycard_render::export::Space::Srgb
        },
        planes,
    }
}

/// Detail planes for the parity test: bands of a few stops either
/// way (Structure's within its knee), a haze from nothing to most
/// of the way, and a sharpen's delta of a third of a stop either way,
/// varying pixel to pixel, so a plane read at the wrong texel shows;
/// the airlight warm, and the clip at one, where the frame has
/// highlights past.
pub(super) fn parity_planes(w: usize, h: usize) -> greycard_render::detail::DetailPlanes {
    let mut rng = Rng::new(7, u64::MAX - 1);
    let data: Vec<half::f16> = (0..w * h)
        .flat_map(|_| {
            [
                rng.range(-1.5, 1.5),
                rng.range(-1.0, 1.0),
                rng.range(0.0, 0.9),
                rng.range(-0.3, 0.3),
            ]
        })
        .map(half::f16::from_f32)
        .collect();
    let delta: Vec<f32> = (0..w * h).map(|_| rng.range(-0.35, 0.35)).collect();
    greycard_render::detail::DetailPlanes {
        width: w,
        height: h,
        data: data.into(),
        sharpen: None,
        sample: None,
        meta: greycard_render::detail::DetailMeta {
            airlight: [0.9, 0.86, 0.8],
            clip_level: 1.0,
            sharpened: true,
            pedestal: greycard_core::develop::sharpen::BLACK_PEDESTAL,
        },
        wants: greycard_edit::DetailWants {
            texture: true,
            clarity: true,
            haze: true,
            structure: true,
            sharpen: false,
            sample: false,
        },
    }
    .with_sharpen(greycard_render::detail::sharpen_delta(&delta))
}

/// A small frame with the corners of what a picture holds: rows of
/// near black, an Oklab field from grey to chroma 0.3 at every
/// hue, the working space's primaries alone at a range of levels
/// (the other two channels exactly zero), and highlights past
/// white, some with one channel clipped high; a little noise over
/// all of it so the local mean has something to do.
pub(super) fn parity_frame() -> WorkingImage {
    let (w, h) = (48usize, 32usize);
    let ok = greycard_core::color::Oklab::for_working_space();
    let from_lms = greycard_core::color::invert3(ok.to_lms).unwrap();
    let hash = |x: usize, y: usize, c: usize| {
        let mut z = (x as u64) << 32 | (y as u64) << 8 | c as u64;
        z = (z ^ (z >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        z = (z ^ (z >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        ((z ^ (z >> 33)) >> 40) as f32 / (1u64 << 24) as f32
    };
    let lab_to = |lab: [f32; 3]| {
        let lms =
            greycard_core::color::apply3(&greycard_core::color::LAB_TO_LMS, lab).map(|v| v * v * v);
        greycard_core::color::apply3(&from_lms, lms).map(|v| v.max(0.0))
    };
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let n = |c| 1.0 + 0.06 * (hash(x, y, c) - 0.5);
            let px = match y {
                0..=3 => {
                    let level = [0.0, 2e-5, 3e-4, 4e-3][y];
                    [0, 1, 2].map(|c| level * hash(x, y, c) * 2.0)
                }
                4..=21 => {
                    let l = 0.12 + 0.85 * (y - 4) as f32 / 17.0;
                    let hue = (x as f32 * 7.5).to_radians();
                    let chroma = 0.3 * ((x % 4) as f32 / 3.0);
                    let c = lab_to([l, chroma * hue.cos(), chroma * hue.sin()]);
                    [0, 1, 2].map(|k| c[k] * n(k))
                }
                22..=25 => {
                    let level = 0.01 * 1.3f32.powi((x / 3) as i32 + 4 * (y - 22) as i32 % 16);
                    let mut c = [0.0; 3];
                    c[x % 3] = level;
                    c
                }
                _ => {
                    let over = 1.0 + 7.0 * x as f32 / w as f32;
                    let hue = (x as f32 * 31.0).to_radians();
                    let base = lab_to([0.8, 0.08 * hue.cos(), 0.08 * hue.sin()]);
                    let mut c = base.map(|v| v * over);
                    if y % 2 == 0 {
                        c[x % 3] = 6.0;
                    }
                    [0, 1, 2].map(|k| c[k] * n(k))
                }
            };
            data.extend(px);
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// What one edit came to: how far the GPU was at worst from the
/// nearest of the CPU's answers, where, the CPU's answer and the
/// GPU's there, how many pixels were steep (their answers spread
/// wider than `STEEP`), and how many channels' answers spread wider
/// than `WIDE`.
struct Outcome {
    worst: f32,
    at: (usize, usize, usize),
    cpu: [f32; 3],
    gpu: [f32; 3],
    steep: usize,
    /// The steep pixels among the lit ones (`lit`), which
    /// `STEEP_SHARE` holds.
    steep_lit: usize,
    /// The lit pixels of this edit: those of the frame, less, under an
    /// output sharpen, any within its reach of one that is not.
    lit: usize,
    wide: usize,
    /// Channels whose answers the finest nudges alone spread
    /// wider than the tolerance (`FINEST`).
    unsettled: usize,
    /// Channels checked again against the finer nudges (`REFINED`).
    refined: usize,
    /// The CPU's answers in the worst channel, as it is first.
    answers: Vec<f32>,
}

/// How far each channel of the picture is moved, up and then down,
/// as a share of the pixel's largest, for the CPU's answers: the
/// picture as it is and so moved, at each of `NUDGES` of this. The
/// GPU passes where it lies within the tolerance of one of them,
/// not merely between the least and the most, so a spread over the
/// whole scale cannot pass a black. Where the CPU's answer is flat,
/// they are one answer; where an error of the size the GPU's
/// arithmetic is allowed moves it far, they spread with it, and they
/// are graded rather than one step each way because such a pixel's
/// answer is a continuum the GPU can land anywhere on: at one step
/// of 1e-5 each way, five edits over seeds 1 to 10 on Mesa fell
/// between answers 50 to 250 levels apart, and none does graded.
/// What makes pixels steep, all found by this test:
///
/// - A large stacked gain into the white point, whose exponent runs
///   to tens of stops at the sliders' corners with the masks' added:
///   it carries a few ULP of the GPU's `log2` and `exp2` to 1e-5 of
///   the value and past, and a steep point curve, or the output
///   matrix's cancellation into a dark channel where the sRGB curve
///   is steepest, makes that whole levels.
/// - A contrast under one, a power with no bound on its slope at
///   zero, on a channel the Oklab pass leaves near zero.
///
/// The brush rasters and the guide plane are read by texel and
/// interpolated in f32 on both sides (`raster_at`, `guide_at` in
/// the shader), so neither needs a nudge: through the sampler,
/// lavapipe's filtered read of a raster came back a third of a
/// level off, and 45 of the default seed's 400 edits fell outside
/// the bracket.
///
/// A share of the pixel's largest channel, the nudge does not move
/// black; and a window's weight at no light can be 6e-8 on one side
/// and nothing on the other, which the point and color curves near
/// black make whole levels (default seed, edits 1324 and 2565, 35
/// and 12 levels, outside the bracket at 5 000 edits; not at 400).
const NUDGE: f32 = 1e-5;
const NUDGES: [f32; 4] = [1.0, 0.3, 0.1, 0.03];
/// The finest nudges' answers, the last of the run's: the smallest
/// step, both signs, each channel. That step, 3e-7 of the largest
/// channel, is two to five of its roundings; where it alone spreads
/// a channel's answers wider than the tolerance, the CPU's answer
/// there is not settled at f32's precision, and the GPU, whose
/// arithmetic is allowed about as much, is held to the range of
/// all the answers rather than to the nearest one. The answers
/// there are samples of a continuum steep enough that the GPU lands
/// between them: seed 55 edit 121, a channel the Oklab pass leaves
/// at a two-thousandth of the largest, taken by a contrast under one
/// and a point curve rising at zero, answers 57 to 242 levels and
/// lavapipe at 134, 25 levels from the nearest; and three more past
/// seed 10, by 2.7 to 4.5 levels, on one driver or two. A black
/// still fails inside a range that does not reach it, and a pixel
/// whose finest answers agree is held to the nearest as before.
const FINEST: usize = 2 * 3;
/// The most channels of an edit that may be unsettled, and the most
/// an edit may have on average over the run: the range they are
/// held to is a looser check than the nearest answer, nearly all of
/// them are in the frame's empty channels, which the steep cap
/// does not count, and a change that made those answers chaotic in
/// a few edits in a hundred would otherwise pass. Over seeds 1 to
/// 150 the most in one edit is 630 of the frame's 4608 channels
/// (seed 133, edit 81, every steep pixel of it empty), then 425
/// (seed 74, edit 395); the most in a run is 631, 1.6 an edit. The
/// caps are a half and three times over those.
const UNSETTLED_MAX: usize = 1000;
const UNSETTLED_MEAN: f64 = 5.0;
/// How many steps the finer nudges take from `NUDGE` down to the
/// finest, evenly in their logarithm, each channel alone and all
/// three together, both signs: run for an edit only where a channel
/// of the GPU's lies between two of the answers and within the
/// tolerance of none, which a continuous answer steep at the scale
/// of the nudges can do (seed 129 edit 102 on lavapipe: a channel
/// the Oklab pass takes from nothing to 0.055, which the blacks'
/// crush at 0.054 leaves at 9e-4 and a steep point curve lifts,
/// answers 186 to 255 levels and the GPU 7.9 from the nearest of
/// them). A value off every answer of the finer sampling still
/// fails, so an answer that jumps cannot pass between its sides.
const REFINED: usize = 64;
/// How far an encoded channel may be from the CPU's answers.
const TOLERANCE: f32 = 2.5 / 255.0;
/// The spread of a channel's answers past which it counts as wide,
/// a few of which every run has: the run prints how many.
const WIDE: f32 = 32.0 / 255.0;
/// The bracket's width from which a pixel counts as steep: wider
/// than the tolerance, so that the bracket loosens the check by
/// more than the tolerance itself does. A narrower width, a level,
/// put a few edits at the sliders' corners over `STEEP_SHARE`.
const STEEP: f32 = 2.5 / 255.0;
/// The most of an edit's lit pixels (`lit` in the test: every
/// channel holds more than the nudge puts in) that may be steep:
/// past it the bracket is checking too little of the picture for
/// the edit to count, and it fails. The frame's other pixels, 461
/// of its 1536 besides the black row (the rows of lone primaries
/// and the Oklab field's colors clipped at a channel), are steep
/// wherever the edit has a curve steep at zero, as a point at the
/// panel's 0.01 rising makes it: counted with them, the steepest
/// edit of seeds 1 to 10 was 11.1% and the cap of 15% set from it
/// failed five edits in 40 000 past seed 10 (seed 74 edit 395 at
/// 21.4%, and every steep pixel of the five with an empty channel,
/// none lit; the same on every device, since it is the CPU's own
/// spread). The lit share's steepest over seeds 1 to 150 is 0.78%
/// (seed 63, edit 133); a break that made answers jump shows in
/// many times that. `STEEP_MEAN` holds the run as a whole. Under an
/// output sharpen a pixel is lit only where every pixel its blur
/// reads is (`lit_within` in the test).
const STEEP_SHARE: f64 = 0.03;
/// The most of the pixels that may be steep over the whole run, so
/// that a change that made every answer jump cannot pass by
/// widening every bracket a little.
const STEEP_MEAN: f64 = 0.01;

/// A mask over everything (a luminance window from 0 to 1) with
/// `look` under it.
fn everywhere(look: Look) -> greycard_edit::Adjustment {
    greycard_edit::Adjustment {
        mask: Mask {
            components: vec![Component {
                shape: Shape::Luminance {
                    low: 0.0,
                    high: 1.0,
                    low_feather: 0.0,
                    high_feather: 0.0,
                },
                ..Default::default()
            }],
            invert: false,
            ..Default::default()
        },
        look,
        ..Default::default()
    }
}

/// `edit` over `image` through both sides, sRGB, eight bits: the
/// CPU's `finish_with` as the export calls it and the shader's
/// picture read back.
fn both_sides(
    device: &gpu::Device,
    queue: &gpu::Queue,
    image: &WorkingImage,
    edit: &greycard_edit::Edit,
) -> (Vec<u8>, Vec<u8>) {
    both_sides_with(device, queue, image, edit, None)
}

/// [`both_sides`] with the masks' detail planes handed to each.
fn both_sides_with(
    device: &gpu::Device,
    queue: &gpu::Queue,
    image: &WorkingImage,
    edit: &greycard_edit::Edit,
    planes: Option<&Arc<greycard_render::detail::DetailPlanes>>,
) -> (Vec<u8>, Vec<u8>) {
    let (w, h) = (image.width, image.height);
    let shift = greycard_render::testing::white_shift();
    let locals: Vec<Local> = edit
        .adjustments
        .iter()
        .map(|a| Local::of(a, vec![None; a.mask.components.len()], Some(&shift)))
        .collect();
    let mut renderer = Renderer::new(device, queue);
    renderer.upload(&Halves::from_image(image, None));
    renderer.set_detail(planes);
    let bands = planes.map(|p| p.to_image());
    let view = View {
        center: (w as f32 / 2.0, h as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_size: (w as f32, h as f32),
        locals: locals.clone(),
        ..View::with_look(edit)
    };
    let target = renderer.render(w as u32, h as u32, &view).0;
    let shown = renderer.read_back(&target).expect("read back");
    let gpu = shown.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let (iw, ih) = (w as f32, h as f32);
    let vignette = edit.vignette;
    let cpu = greycard_render::finish::finish_with(
        image,
        None,
        &Baked::global(edit, Source::SCENE),
        &locals,
        |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
        |x, y| {
            let (u, v) = ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / ih);
            let stops = if vignette.is_off() {
                0.0
            } else {
                vignette.amount * vignette.at(u, v, iw / ih)
            };
            (stops, None)
        },
        None,
        bands.as_ref().zip(planes.map(|p| &p.meta)),
        None,
        &greycard_render::export::Space::Srgb.matrix(),
        |v| (v * 255.0).round() as u8,
    );
    (cpu, gpu)
}

/// A mask's Detail timed on the GPU at 24 and 45 MP: the planes'
/// upload, and a 2000 by 1333 draw of the whole frame with and
/// without a mask asking, each read back so the time is the
/// device's. A measurement, so ignored.
#[test]
#[ignore = "a measurement"]
fn a_masks_detail_timed_on_the_gpu() {
    let Some((device, queue)) = device("the masks' Detail timing") else {
        return;
    };
    for (w, h) in [(6000usize, 4000usize), (8192, 5464)] {
        let image = WorkingImage {
            width: w,
            height: h,
            data: (0..w * h * 3)
                .map(|i| 0.05 + (i % 97) as f32 / 200.0)
                .collect(),
        };
        let planes = Arc::new(greycard_render::detail::DetailPlanes {
            width: w,
            height: h,
            data: (0..w * h * 4)
                .map(|i| half::f16::from_f32((i % 13) as f32 / 20.0 - 0.3))
                .collect(),
            sharpen: Some(
                (0..w * h)
                    .map(|i| half::f16::from_f32((i % 7) as f32 / 30.0 - 0.1))
                    .collect(),
            ),
            sample: None,
            meta: greycard_render::detail::DetailMeta {
                airlight: [0.9, 0.86, 0.8],
                clip_level: 1.0,
                sharpened: true,
                pedestal: greycard_core::develop::sharpen::BLACK_PEDESTAL,
            },
            wants: greycard_edit::DetailWants {
                texture: true,
                clarity: true,
                haze: true,
                structure: true,
                sharpen: true,
                sample: false,
            },
        });
        let mut renderer = Renderer::new(&device, &queue);
        // Timed as the window draws, through the variants.
        renderer.set_variant_build(VariantBuild::AtOnce);
        // Another cap on the taps below 1:1, to measure one.
        if let Some(most) = std::env::var("GREYCARD_MOST_TAPS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            renderer.most_taps = most;
        }
        renderer.upload(&Halves::from_image(&image, None));
        let look = Look {
            detail: greycard_edit::Detail {
                enabled: true,
                texture: -0.5,
                clarity: 0.3,
                structure: 0.4,
                dehaze: 0.3,
                sharpen: -0.6,
                output_sharpen: 0.0,
                output_sharpen_radius: None,
                output_sharpen_threshold: None,
            },
            ..Default::default()
        };
        let mut edit = greycard_edit::Edit::default();
        edit.adjustments.push(everywhere(look));
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .map(|a| Local::of(a, vec![None], None))
            .collect();
        let (vw, vh) = (2000u32, 1333u32);
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            zoom: (vw as f32 / w as f32).min(vh as f32 / h as f32),
            locals,
            ..View::with_look(&edit)
        };
        let draw = |renderer: &mut Renderer| {
            let mut best = f64::INFINITY;
            for _ in 0..5 {
                renderer.redraw = true;
                let started = std::time::Instant::now();
                let target = renderer.render(vw, vh, &view).0;
                renderer.read_back(&target).expect("read back");
                best = best.min(started.elapsed().as_secs_f64());
            }
            best
        };
        let without = draw(&mut renderer);
        let started = std::time::Instant::now();
        renderer.set_detail(Some(&planes));
        let target = renderer.render(1, 1, &view).0;
        renderer.read_back(&target).expect("read back");
        let upload = started.elapsed().as_secs_f64();
        let with = draw(&mut renderer);
        eprintln!(
            "{w}x{h}: the planes up in {:.0} ms; a {vw}x{vh} draw at {:.3} {:.1} ms without them, \
             {:.1} ms with a mask's five",
            upload * 1e3,
            view.zoom,
            without * 1e3,
            with * 1e3
        );
    }
}

/// A mask's Detail on both sides: Texture, Clarity, Structure, and
/// Dehaze over the whole frame from the planes of the picture, the
/// shader the CPU's to two levels; nothing without the planes, and
/// nothing with the section off; and Structure alone.
#[test]
fn a_masks_detail_on_both_sides() {
    let Some((device, queue)) = device("the masks' Detail check") else {
        return;
    };
    let image = parity_frame();
    let planes = greycard_render::detail::DetailPlanes::make(
        &image,
        None,
        1.0,
        greycard_edit::DetailWants {
            texture: true,
            clarity: true,
            haze: true,
            structure: true,
            sharpen: false,
            sample: false,
        },
    )
    .map(Arc::new)
    .expect("planes");
    let look = Look {
        detail: greycard_edit::Detail {
            enabled: true,
            texture: 0.8,
            clarity: -0.6,
            structure: 0.9,
            dehaze: 0.7,
            sharpen: 0.0,
            output_sharpen: 0.0,
            output_sharpen_radius: None,
            output_sharpen_threshold: None,
        },
        ..Default::default()
    };
    let mut edit = greycard_edit::Edit::default();
    edit.adjustments.push(everywhere(look));
    let (cpu, gpu) = both_sides_with(&device, &queue, &image, &edit, Some(&planes));
    let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(2), "{worst:?}");
    let (bare, bare_gpu) = both_sides_with(&device, &queue, &image, &edit, None);
    assert!(bare != cpu, "the Detail did nothing");
    let worst = bare
        .iter()
        .zip(&bare_gpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(worst <= Some(2), "{worst:?}");
    let mut alone = edit.clone();
    alone.adjustments[0].look.detail = greycard_edit::Detail {
        structure: -1.0,
        ..Default::default()
    };
    let (cpu, gpu) = both_sides_with(&device, &queue, &image, &alone, Some(&planes));
    assert!(cpu != bare, "Structure did nothing");
    let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(2), "Structure alone: {worst:?}");
    edit.adjustments[0].look.detail.enabled = false;
    let (off, off_gpu) = both_sides_with(&device, &queue, &image, &edit, Some(&planes));
    assert_eq!(off, bare);
    assert_eq!(off_gpu, bare_gpu);
}

/// The vignette on the picture as shown, on both sides: under both
/// display curves and at amounts both ways, the shader the CPU's to
/// two levels; on the display it is not the scene's, and at no amount
/// the two are one, to the bit, on each side.
#[test]
fn the_vignette_on_the_display_on_both_sides() {
    use greycard_edit::vignette::Place;
    let Some((device, queue)) = device("the display vignette check") else {
        return;
    };
    let image = parity_frame();
    for curve in [
        greycard_edit::DisplayCurve::Channels,
        greycard_edit::DisplayCurve::Agx,
    ] {
        for amount in [-4.0f32, -1.0, 0.0, 1.5] {
            let at = |place| {
                let mut edit = greycard_edit::Edit {
                    display_curve: curve,
                    ..Default::default()
                };
                edit.vignette = Vignette {
                    amount,
                    midpoint: 0.2,
                    feather: 0.6,
                    roundness: 0.3,
                    place,
                    ..Vignette::default()
                };
                both_sides(&device, &queue, &image, &edit)
            };
            let (cpu, gpu) = at(Place::Display);
            let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(2), "{curve:?} at {amount}: {worst:?}");
            let (scene_cpu, scene_gpu) = at(Place::Scene);
            if amount == 0.0 {
                assert_eq!(cpu, scene_cpu, "{curve:?}: none is none on the CPU");
                assert_eq!(gpu, scene_gpu, "{curve:?}: none is none on the GPU");
            } else {
                assert_ne!(gpu, scene_gpu, "{curve:?} at {amount}");
            }
        }
    }
}

/// A mask's Opacity on both sides: a look with every section moved,
/// its Detail from the planes, over an inverted feathered linear
/// shape, the shader the CPU's to two levels at every opacity; at none
/// each side is the mask switched off, to the bit.
#[test]
fn a_masks_opacity_on_both_sides() {
    let Some((device, queue)) = device("the masks' Opacity check") else {
        return;
    };
    let image = parity_frame();
    let planes = greycard_render::detail::DetailPlanes::make(
        &image,
        None,
        1.0,
        greycard_edit::DetailWants {
            texture: true,
            clarity: true,
            haze: true,
            structure: true,
            sharpen: false,
            sample: false,
        },
    )
    .map(Arc::new)
    .expect("planes");
    let mut look = Look::default();
    look.light.exposure = 0.7;
    look.light.tone.contrast = 1.2;
    look.light.tone.highlights = -0.4;
    look.light.tone.shadows = 0.5;
    look.white_balance = greycard_edit::LocalWhite::Relative {
        mired: -30.0,
        tint: 0.003,
    };
    look.curves.parametric.lights = 0.3;
    look.mixer.enabled = true;
    look.mixer.saturation[3] = 0.5;
    look.color.enabled = true;
    look.color.saturation = 0.3;
    look.tint.hue = 40.0;
    look.tint.amount = 0.3;
    look.detail = greycard_edit::Detail {
        enabled: true,
        texture: 0.6,
        clarity: 0.4,
        structure: 0.0,
        dehaze: 0.3,
        sharpen: 0.0,
        output_sharpen: 0.0,
        output_sharpen_radius: None,
        output_sharpen_threshold: None,
    };
    let mut edit = greycard_edit::Edit::default();
    edit.adjustments.push(greycard_edit::Adjustment {
        id: 1,
        mask: Mask {
            components: vec![Component {
                shape: Shape::Linear {
                    from: [0.3, 0.0],
                    to: [0.7, 0.0],
                },
                ..Default::default()
            }],
            invert: true,
            ..Default::default()
        },
        look,
        ..Default::default()
    });
    let mut off = edit.clone();
    off.adjustments[0].enabled = false;
    let (off_cpu, off_gpu) = both_sides_with(&device, &queue, &image, &off, Some(&planes));
    let mut last = 0.0f64;
    for opacity in [0.0f32, 0.3, 0.6, 1.0] {
        edit.adjustments[0].opacity = opacity;
        let (cpu, gpu) = both_sides_with(&device, &queue, &image, &edit, Some(&planes));
        let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(2), "at {opacity}: {worst:?}");
        let moved = gpu
            .iter()
            .zip(&off_gpu)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / gpu.len() as f64;
        eprintln!("opacity {opacity}: worst {worst:?}, mean moved {moved:.3}");
        if opacity == 0.0 {
            assert_eq!(cpu, off_cpu, "none is off on the CPU");
            assert_eq!(gpu, off_gpu, "none is off on the GPU");
        } else {
            assert!(moved > last, "at {opacity}: {moved} after {last}");
        }
        last = moved;
    }
}

/// A mask's Sharpen on both sides: the sharpen's delta of the picture
/// over the whole frame, taken off at -1 and put on again at +1, alone
/// and with the bands, the shader the CPU's to two levels; nothing
/// with the section off; and beside a picture never sharpened, nothing
/// below none.
#[test]
fn a_masks_sharpen_on_both_sides() {
    use greycard_core::develop::sharpen::{Radius, SharpenOptions, Threshold, sharpen_with_delta};
    let Some((device, queue)) = device("the masks' Sharpen check") else {
        return;
    };
    let mut image = parity_frame();
    let options = SharpenOptions {
        radius: Radius::Fixed(0.9),
        contrast: Threshold::Fixed(0.0),
        ..Default::default()
    };
    let (_, _, delta) = sharpen_with_delta(&mut image, None, &options, None, 1.0);
    let delta = greycard_render::detail::sharpen_delta(&delta);
    let (w, h) = (image.width, image.height);
    let alone = Arc::new(greycard_render::detail::DetailPlanes::sharpen_only(
        w,
        h,
        1.0,
        delta.clone(),
    ));
    let with_bands = Arc::new(
        greycard_render::detail::DetailPlanes::make(
            &image,
            None,
            1.0,
            greycard_edit::DetailWants {
                texture: true,
                ..Default::default()
            },
        )
        .expect("planes")
        .with_sharpen(delta),
    );
    let (bare, _) = both_sides_with(
        &device,
        &queue,
        &image,
        &greycard_edit::Edit::default(),
        None,
    );
    for (planes, texture) in [(&alone, 0.0), (&with_bands, -0.7)] {
        for amount in [-1.0, 1.0, -0.4] {
            let look = Look {
                detail: greycard_edit::Detail {
                    texture,
                    sharpen: amount,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut edit = greycard_edit::Edit::default();
            edit.adjustments.push(everywhere(look));
            let (cpu, gpu) = both_sides_with(&device, &queue, &image, &edit, Some(planes));
            assert!(cpu != bare, "the Sharpen at {amount} did nothing");
            let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(
                worst <= Some(2),
                "{amount} with Texture {texture}: {worst:?}"
            );
            edit.adjustments[0].look.detail.enabled = false;
            let (off, off_gpu) = both_sides_with(&device, &queue, &image, &edit, Some(planes));
            let (none, none_gpu) = both_sides_with(&device, &queue, &image, &edit, None);
            assert_eq!(off, none);
            assert_eq!(off_gpu, none_gpu);
        }
    }
    // Beside a picture never sharpened, a negative share is held at
    // none on both sides, and a positive one still sharpens.
    let unsharpened = Arc::new((*alone).clone().unsharpened());
    for amount in [-1.0, 0.8] {
        let mut edit = greycard_edit::Edit::default();
        edit.adjustments.push(everywhere(Look {
            detail: greycard_edit::Detail {
                sharpen: amount,
                ..Default::default()
            },
            ..Default::default()
        }));
        let (cpu, gpu) = both_sides_with(&device, &queue, &image, &edit, Some(&unsharpened));
        let (none, none_gpu) = both_sides_with(&device, &queue, &image, &edit, None);
        if amount < 0.0 {
            assert_eq!(cpu, none);
            assert_eq!(gpu, none_gpu);
        } else {
            assert!(cpu != none, "a positive share did nothing");
            let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(2), "{worst:?}");
        }
    }
}

/// The stacked corner the random draws found the shader's display
/// curve going black at: global exposure +5, contrast 2 and whites
/// +2, the vignette's +5 at the corners, and a mask over everything
/// at +5 more, on a pixel of 6. The scene comes to around 1e31, past
/// where the fit's squares overflow; both sides make it white.
#[test]
fn the_stacked_corner_is_white_on_both_sides() {
    let Some((device, queue)) = device("the stacked corner's check") else {
        return;
    };
    let (w, h) = (8usize, 6usize);
    let image = WorkingImage {
        width: w,
        height: h,
        data: vec![6.0; w * h * 3],
    };
    let mut edit = greycard_edit::Edit::default();
    edit.light.exposure = 5.0;
    edit.light.tone.contrast = 2.0;
    edit.light.tone.whites = 2.0;
    edit.vignette.amount = 5.0;
    let mut look = Look::default();
    look.light.exposure = 5.0;
    edit.adjustments.push(everywhere(look));
    let (cpu, gpu) = both_sides(&device, &queue, &image, &edit);
    assert!(cpu.iter().all(|&v| v == 255), "the CPU: {cpu:?}");
    assert!(gpu.iter().all(|&v| v == 255), "the GPU: {gpu:?}");
}

/// A mask's own white balance on both sides: a warm one over
/// everything with the mixer moved under it, so the mixer's mean
/// is taken with the pixel (`finish::rebalanced`), and a cool one
/// at part weight over half the frame, blended over the first.
#[test]
fn a_masks_white_balance_agrees_on_both_sides() {
    let Some((device, queue)) = device("the masks' white balance check") else {
        return;
    };
    let (w, h) = (24usize, 8usize);
    let image = WorkingImage {
        width: w,
        height: h,
        data: (0..w * h)
            .flat_map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let v = 0.02 + 0.03 * x;
                [v * (1.0 + 0.1 * y), v * 0.9, v * (1.2 - 0.1 * y)]
            })
            .collect(),
    };
    let mut edit = greycard_edit::Edit::default();
    let mut warm = Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 3200.0,
            tint: 0.004,
        },
        ..Look::default()
    };
    warm.mixer.hue[1] = 20.0;
    warm.mixer.saturation[5] = -0.6;
    edit.adjustments.push(everywhere(warm));
    let cool = Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 9000.0,
            tint: -0.01,
        },
        ..Look::default()
    };
    edit.adjustments.push(greycard_edit::Adjustment {
        id: 2,
        mask: Mask {
            components: vec![Component {
                shape: Shape::Linear {
                    from: [0.3, 0.0],
                    to: [0.7, 0.0],
                },
                ..Default::default()
            }],
            invert: false,
            ..Default::default()
        },
        look: cool,
        ..Default::default()
    });
    let (cpu, gpu) = both_sides(&device, &queue, &image, &edit);
    let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(1), "{worst:?}: {cpu:?} against {gpu:?}");
    // And it did something: without the whites the picture differs.
    let mut plain = edit.clone();
    for a in &mut plain.adjustments {
        a.look.white_balance = greycard_edit::LocalWhite::Off;
    }
    let (bare, _) = both_sides(&device, &queue, &image, &plain);
    let moved = cpu.iter().zip(&bare).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(moved >= Some(20), "{moved:?}");
}

/// Point curves with their ends slid in along their edges, on both
/// sides: the global master's black past 0.15 and white past 0.85,
/// red's white past 0.7, and a mask over everything whose blue curve
/// has its black past 0.3. Past an end both sides read the end's Out
/// from the same table. Each slid end is seen to bite: against the
/// same curves with their ends at the corners, more of the picture is
/// black and white, more red is white with red's end slid, and more
/// blue black with the mask's.
#[test]
fn slid_curve_ends_agree_on_both_sides() {
    let Some((device, queue)) = device("the slid curve ends' check") else {
        return;
    };
    let image = parity_frame();
    // The edit with the named curves' ends at the corners.
    let corners = |rgb: bool, red: bool, blue: bool| {
        let mut edit = greycard_edit::Edit::default();
        edit.curves.rgb = if rgb {
            vec![[0.0, 0.0], [0.5, 0.45], [1.0, 1.0]]
        } else {
            vec![[0.15, 0.0], [0.5, 0.45], [0.85, 1.0]]
        };
        edit.curves.red = if red {
            vec![[0.0, 0.0], [1.0, 1.0]]
        } else {
            vec![[0.0, 0.0], [0.7, 1.0]]
        };
        let mut look = Look::default();
        look.curves.blue = if blue {
            vec![[0.0, 0.0], [1.0, 1.0]]
        } else {
            vec![[0.3, 0.0], [1.0, 1.0]]
        };
        edit.adjustments.push(everywhere(look));
        edit
    };
    let (cpu, gpu) = both_sides(&device, &queue, &image, &corners(false, false, false));
    let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(1), "{worst:?}");
    // How many of channel `c` (all three for None) are at `v`.
    let count = |px: &[u8], c: Option<usize>, v: u8| {
        px.iter()
            .enumerate()
            .filter(|(i, p)| c.is_none_or(|c| i % 3 == c) && **p == v)
            .count()
    };
    let (cornered, _) = both_sides(&device, &queue, &image, &corners(true, true, true));
    let (red_cornered, _) = both_sides(&device, &queue, &image, &corners(false, true, false));
    let (blue_cornered, _) = both_sides(&device, &queue, &image, &corners(false, false, true));
    let pixels = cpu.len() / 3;
    let more = |slid: usize, at_corners: usize, what: &str| {
        eprintln!("{what}: {slid} slid, {at_corners} at the corners");
        assert!(
            slid > at_corners + pixels / 50,
            "{what}: {slid} against {at_corners}"
        );
    };
    more(count(&cpu, None, 0), count(&cornered, None, 0), "black");
    more(count(&cpu, None, 255), count(&cornered, None, 255), "white");
    more(
        count(&cpu, Some(0), 255),
        count(&red_cornered, Some(0), 255),
        "red's white",
    );
    more(
        count(&cpu, Some(2), 0),
        count(&blue_cornered, Some(2), 0),
        "the mask's blue black",
    );
}

/// A mask's own white balance while the global's slider is moving:
/// the view previews 6500 K over a develop at 5500 K, and a mask
/// over everything names 3200 K with the mixer moved under it. The
/// CPU is handed what the develop at 6500 K would be (the picture
/// through the preview's matrix) and the mask's matrix relative to
/// that (`Mᵢ · W⁻¹`), which is what the export makes once the
/// develop lands. The mixer's mean, read through the preview on the
/// GPU, must not take the preview twice.
#[test]
fn a_masks_white_balance_holds_under_a_moving_global() {
    let Some((device, queue)) = device("the masks' white under a preview check") else {
        return;
    };
    let (w, h) = (24usize, 8usize);
    let data: Vec<f32> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let v = 0.02 + 0.025 * x;
            [v * (1.2 + 0.1 * y), v * 0.9, v * (0.6 - 0.05 * y)]
        })
        .map(|v| half::f16::from_f32(v).to_f32())
        .collect();
    let image = WorkingImage {
        width: w,
        height: h,
        data,
    };
    let shift = greycard_render::testing::white_shift();
    let preview = shift
        .to_temp_tint(greycard_core::TempTint {
            cct: 6500.0,
            duv: 0.0,
        })
        .unwrap();
    let mut look = Look {
        white_balance: greycard_edit::LocalWhite::Absolute {
            temperature: 3200.0,
            tint: 0.0,
        },
        ..Look::default()
    };
    look.mixer.hue[1] = 25.0;
    look.mixer.saturation[1] = 0.8;
    look.mixer.saturation[0] = -0.5;
    let mut edit = greycard_edit::Edit::default();
    edit.adjustments.push(everywhere(look));
    // The GPU: the develop's picture, the preview's matrix, the
    // mask's made against the develop's white.
    let locals: Vec<Local> = edit
        .adjustments
        .iter()
        .map(|a| Local::of(a, vec![None], Some(&shift)))
        .collect();
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let view = View {
        center: (w as f32 / 2.0, h as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_size: (w as f32, h as f32),
        locals: locals.clone(),
        white: preview,
        ..View::with_look(&edit)
    };
    let target = renderer.render(w as u32, h as u32, &view).0;
    let shown = renderer.read_back(&target).expect("read back");
    let gpu: Vec<u8> = shown.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
    // The CPU: the develop at the preview's white, and the mask's
    // matrix against that.
    let developed = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .chunks(3)
            .flat_map(|px| greycard_core::color::apply3(&preview, [px[0], px[1], px[2]]))
            .collect(),
    };
    let inv = greycard_core::color::invert3(preview).unwrap();
    let cpu_locals: Vec<Local> = locals
        .iter()
        .map(|l| Local {
            baked: Baked {
                white: l.baked.white.map(|m| greycard_core::color::mul3(m, inv)),
                ..l.baked.clone()
            },
            ..l.clone()
        })
        .collect();
    let iw = w as f32;
    let cpu = |locals: &[Local]| {
        greycard_render::finish::finish_with(
            &developed,
            None,
            &Baked::global(&edit, Source::SCENE),
            locals,
            |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
            |_, _| (0.0, None),
            None,
            None,
            None,
            &greycard_render::export::Space::Srgb.matrix(),
            |v| (v * 255.0).round() as u8,
        )
    };
    let want = cpu(&cpu_locals);
    let worst = want.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(2), "{worst:?}: {want:?} against {gpu:?}");
}

/// Contrast summed to nothing and under: the picture's 0.5 and one
/// or two masks over everything at 0.5 sum to 0 and -0.5, which
/// both sides hold at `MIN_CONTRAST` (a power of zero took black to
/// mid grey on the CPU, and is undefined in the shader). Black
/// stays black, and the two sides agree over a ramp.
#[test]
fn stacked_flattenings_agree_on_both_sides() {
    let Some((device, queue)) = device("the stacked flattenings' check") else {
        return;
    };
    let (w, h) = (16usize, 2usize);
    let image = WorkingImage {
        width: w,
        height: h,
        data: (0..w * h)
            .flat_map(|i| {
                let v = if i % w == 0 {
                    0.0
                } else {
                    0.002 * 2f32.powf((i % w) as f32 * 0.6)
                };
                [v, v * 0.8, v * 1.1]
            })
            .collect(),
    };
    for n in [1, 2] {
        let mut edit = greycard_edit::Edit::default();
        edit.light.tone.contrast = 0.5;
        for _ in 0..n {
            let mut look = Look::default();
            look.light.tone.contrast = 0.5;
            edit.adjustments.push(everywhere(look));
        }
        let (cpu, gpu) = both_sides(&device, &queue, &image, &edit);
        assert_eq!(&cpu[..3], &[0, 0, 0], "{n}: the CPU's black");
        assert_eq!(&gpu[..3], &[0, 0, 0], "{n}: the GPU's black");
        let worst = cpu.iter().zip(&gpu).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(2), "{n}: {cpu:?} against {gpu:?}");
    }
}

/// The viewport's shader against the export's finish over a few
/// hundred random edits, over a small frame of saturated colors,
/// near black and clipped highlights. Each edit draws every look
/// slider the viewport previews over the range its panel gives it,
/// a fifth of the time at each end (the Light section and its
/// switch, the point, parametric and color curves, the grading,
/// the mixer, the color, the black and white, the tint, the
/// vignette and the grain), two or three local adjustments with
/// their own looks, half of them with a white balance of their own,
/// absolute or an offset (through `testing::white_shift`'s profile), under masks of
/// gradients, radials, brushes, a
/// learned raster (Subject) present or missing, and luminance and
/// color windows, in every mode, some refined; their opacities; a
/// look table, a source of a scene (at a body's baseline, an older
/// edit's, a merge's headroom, and a DNG's own) or a picture already
/// rendered, a camera profile's tone curve, the output sharpen, an
/// output space and a guide plane; and each mask's Detail, read from
/// a random set of detail planes. `the_sweep_names_every_field`
/// keeps the list whole.
///
/// Both sides are built from the edit the way the app builds them:
/// the locals by `Local::of` and refined, as the viewport and the
/// export bake them, the view's look by `View::with_look`, the guide handed to
/// the CPU only where `export::reads_guide` says the export reads
/// it, the vignette and the grain by frame position as
/// `export::render` has them. The CPU is handed the picture, the
/// guide and the look tables the GPU holds, rounded to half
/// floats. Every encoded channel of every pixel is held to 2.5
/// levels of the CPU's bracket (`NUDGE`).
///
/// Not covered: the white balance the viewport previews
/// (`View::white`), the geometry (zoom, turns, crop, perspective,
/// the cubic reader), the export's mask sample from before its
/// output sharpen (`sampled`), the Background, Sky and Object
/// shapes (rasters as Subject's is, not drawn), the mask and
/// clipping overlays, the display table and the soft proof, and
/// the encoded picture's path.
///
/// `GREYCARD_PARITY_SEED` and `GREYCARD_PARITY_EDITS` change the
/// run; `GREYCARD_PARITY_ONLY` replays one edit, and
/// `GREYCARD_PARITY_SKIP` (names from `PARTS`, by commas) leaves
/// parts at their defaults. The first three failing edits are drawn
/// again with each part left at its default in turn, and the parts
/// whose removal brings them within the tolerance are named; an
/// amplifier's removal does that as well as a cause's.
#[test]
fn the_shader_is_the_cpu_over_random_edits() {
    let Some((device, queue)) = device("the random parity check") else {
        return;
    };
    let env = |name: &str| {
        std::env::var(name).ok().and_then(|v| {
            let v = v.trim();
            match v.strip_prefix("0x") {
                Some(hex) => u64::from_str_radix(hex, 16).ok(),
                None => v.parse().ok(),
            }
        })
    };
    let seed = env("GREYCARD_PARITY_SEED").unwrap_or(0x6772_6579);
    let edits = env("GREYCARD_PARITY_EDITS").unwrap_or(400);
    let only = env("GREYCARD_PARITY_ONLY");
    let skip = std::env::var("GREYCARD_PARITY_SKIP")
        .map(|names| {
            names
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .fold(0, |s, n| {
                    assert!(
                        PARTS.contains(&n),
                        "GREYCARD_PARITY_SKIP: no part {n:?}; the parts are {PARTS:?}"
                    );
                    s | part(n)
                })
        })
        .unwrap_or(0);
    let started = std::time::Instant::now();
    let image = parity_frame();
    let (w, h) = (image.width, image.height);
    let aspect = h as f32 / w as f32;
    let seen = WorkingImage {
        width: w,
        height: h,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    // Two guide planes: the picture's own, which at this size is a
    // texel a pixel, so `guide_at` never falls between texels; and
    // its mean over blocks of four, as a frame larger than
    // `GUIDE_EDGE` has it, read between texels everywhere.
    // Half floats on the GPU (`set_guide`), so the CPU is handed
    // them rounded the same way, as it is the picture and the look
    // tables.
    let native = greycard_render::finish::guide_plane(&seen);
    let coarse = {
        let s = 4;
        let (gw, gh) = (w / s, h / s);
        let data: Vec<f32> = (0..gh)
            .flat_map(|y| (0..gw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let block = (0..s * s).map(|k| native.data[(y * s + k / s) * w + x * s + k % s]);
                block.sum::<f32>() / (s * s) as f32
            })
            .collect();
        greycard_render::finish::Guide {
            width: gw,
            height: gh,
            scale: s,
            range: greycard_render::finish::plane_range(&data),
            data,
            picture: None,
        }
    };
    let guides = [native, coarse].map(|mut g| {
        for v in &mut g.data {
            *v = half::f16::from_f32(*v).to_f32();
        }
        g
    });
    let pool = raster_pool(seed, aspect);
    let tables = look_tables();
    let tones = profile_tones();
    // What a mask's Refine edge is drawn onto: the picture, as the
    // export's guide carries it.
    let picture = greycard_render::refine::mask_picture(&seen);
    let shift = greycard_render::testing::white_shift();
    let planes = Arc::new(parity_planes(w, h));
    let planes_image = planes.to_image();
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    // The picture with each channel in turn moved by `NUDGE` of the
    // pixel's largest, up and down.
    // `FINEST` is the last step's answers: the steps run from the
    // largest down, both signs of each, three channels of each sign.
    assert!(NUDGES.windows(2).all(|p| p[0] > p[1]));
    let nudged: Vec<WorkingImage> = NUDGES
        .into_iter()
        .flat_map(|step| [step, -step])
        .flat_map(|step| (0..3).map(move |c| (step, c)))
        .map(|(step, c)| {
            let mut n = seen.clone();
            for px in n.data.chunks_mut(3) {
                let top = px.iter().fold(0.0f32, |a, &b| a.max(b));
                px[c] += step * NUDGE * top;
            }
            n
        })
        .collect();
    assert_eq!(nudged.len(), NUDGES.len() * FINEST);
    // The finer nudges, for a channel the GPU puts between two of
    // the answers and near none (`REFINED`).
    let fine: Vec<WorkingImage> = (0..REFINED)
        .map(|k| 0.03f32.powf(k as f32 / (REFINED - 1) as f32))
        .flat_map(|step| [step, -step])
        .flat_map(|step| (0..4).map(move |c| (step, c)))
        .map(|(step, c)| {
            let mut n = seen.clone();
            for px in n.data.chunks_mut(3) {
                let top = px.iter().fold(0.0f32, |a, &b| a.max(b));
                // Each channel alone, and all three together.
                for (k, v) in px.iter_mut().enumerate() {
                    if c == 3 || c == k {
                        *v += step * NUDGE * top;
                    }
                }
            }
            n
        })
        .collect();
    // The lit pixels: every channel holds more than the largest
    // nudge puts into it. In the others a channel is empty, or as
    // good as, and the nudge is not a small change of it but light
    // where there was none, which a curve steep at zero (a point at
    // the panel's 0.01, the encoding's 12.92 under it) makes whole
    // levels: an edit with such a curve makes every one of them
    // steep, the same on any device.
    let lit: Vec<bool> = seen
        .data
        .chunks(3)
        .map(|px| {
            let top = px.iter().fold(0.0f32, |a, &b| a.max(b));
            top > 0.0 && px.iter().all(|&v| v > NUDGE * top)
        })
        .collect();
    // The lit pixels under an output sharpen reaching `r` pixels: those
    // whose every pixel within `r` is lit. The sharpen's blur reads
    // them all, so an unlit pixel's spread reaches the lit ones about
    // it, and a lit pixel there is steep for its neighbor's sake, not
    // its own (seed 6 edit 56: no lit pixel steep without the sharpen,
    // 4.9% with it at 1.56 and a radius of 1.59, the GPU 0.6 levels
    // from the CPU at worst).
    let lit_within = |r: usize| -> Vec<bool> {
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                (y.saturating_sub(r)..(y + r + 1).min(h))
                    .all(|yy| (x.saturating_sub(r)..(x + r + 1).min(w)).all(|xx| lit[yy * w + xx]))
            })
            .collect()
    };
    let mut lit_by_reach: std::collections::HashMap<usize, Vec<bool>> =
        std::collections::HashMap::new();
    // One case through both sides.
    let mut run = |case: &Case| -> Outcome {
        let edit = &case.edit;
        let global = Baked::global(edit, case.source).with_profile_tone(case.profile_tone.clone());
        let stops = case.source.baseline(&edit.light) + edit.light.exposure;
        let locals: Vec<Local> = edit
            .adjustments
            .iter()
            .zip(&case.rasters)
            .take(MAX_LOCALS)
            // A raw's locals have their white balance; a picture
            // already rendered has none to move (`local_white_shift`).
            // Refined as `export::render` refines them.
            .map(|(a, rasters)| {
                let white = (case.source.is_scene()).then_some(&shift);
                let mut local = Local::of(a, rasters.clone(), white);
                if local.enabled {
                    local.refine(&picture, aspect, global.light.exposure, stops);
                }
                local
            })
            .collect();
        // The sharpen's blur runs for the picture's or a mask's share.
        let lit: &[bool] =
            match greycard_render::output_sharpen::Plan::finishing(&edit.output_sharpen, &locals) {
                None => &lit,
                Some(p) => lit_by_reach
                    .entry(p.reach())
                    .or_insert_with(|| lit_within(p.reach())),
            };
        renderer.set_look(case.look.as_ref());
        renderer.set_output(case.space.matrix());
        let guide = case.guide.map(|k| &guides[k]);
        renderer.set_guide(guide.unwrap_or(&greycard_render::finish::Guide::NONE));
        renderer.set_detail(case.planes.then_some(&planes));
        let detail = case.planes.then_some((&planes_image, &planes.meta));
        let view = View {
            center: (w as f32 / 2.0, h as f32 / 2.0),
            plane: (w as f32, h as f32),
            frame_size: (w as f32, h as f32),
            locals: locals.clone(),
            source: case.source,
            profile_tone: case.profile_tone.clone(),
            ..View::with_look(edit)
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        let shown = renderer.read_back(&target).expect("read back");
        // The export's side, as `export::render` sets it up: the
        // guide only where it says the export reads one.
        let reads = greycard_render::export::reads_guide(edit);
        let (iw, ih) = (w as f32, h as f32);
        let vignette = edit.vignette;
        let grain = greycard_render::finish::grain_drawn(&edit.grain, &locals).map(|(g, _)| g);
        let frame_at = |x: usize, y: usize| {
            let (u, v) = ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / ih);
            let stops = if vignette.is_off() {
                0.0
            } else {
                vignette.amount * vignette.at(u, v, iw / ih)
            };
            let noise = grain.map(|g| g.at(u, v, iw / ih));
            (stops, noise)
        };
        let look = case.look.as_ref().filter(|l| !l.is_off());
        let finish = |image: &WorkingImage, global: &Baked| {
            greycard_render::finish::finish_with(
                image,
                None,
                global,
                &locals,
                |x, y| ((x as f32 + 0.5) / iw, (y as f32 + 0.5) / iw),
                frame_at,
                guide.filter(|_| reads).map(|g| (g, iw)),
                detail,
                look,
                &case.space.matrix(),
                |v: f32| v,
            )
        };
        let cpu = finish(&seen, &global);
        // `GREYCARD_PARITY_AT=x,y`: what the output sharpen has at one
        // pixel on each side, for a replayed edit.
        if let Some((px, py)) = std::env::var("GREYCARD_PARITY_AT").ok().and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((
                a.trim().parse::<usize>().ok()?,
                b.trim().parse::<usize>().ok()?,
            ))
        }) {
            let i = (py * w + px) * 3;
            let g = shown.get_pixel(px as u32, py as u32);
            let (u, v) = ((px as f32 + 0.5) / iw, (py as f32 + 0.5) / iw);
            let on: Vec<(&greycard_render::finish::Baked, f32)> = locals
                .iter()
                .filter(|l| l.enabled && l.opacity > 0.0)
                .map(|l| (&l.baked, l.weight_sampled(u, v, None) * l.opacity))
                .collect();
            let finishing =
                greycard_render::output_sharpen::Plan::finishing(&edit.output_sharpen, &locals);
            // Each mask's weight there: the CPU's with the range masks'
            // sample as the finish takes it, and the GPU's read back
            // from the same view drawing that mask alone.
            let ab = greycard_render::finish::local_ab(&seen);
            let s = greycard_render::finish::sample(
                [seen.data[i], seen.data[i + 1], seen.data[i + 2]],
                Some(ab[py * w + px]),
                edit.light.exposure,
            );
            // The GPU's pixel with the sharpen's passes not run: every
            // share and the picture's amount at none. Where the amount
            // there is none, the passes should leave it as this.
            {
                let mut bare = view.clone();
                bare.output_sharpen.amount = 0.0;
                for l in &mut bare.locals {
                    l.baked.output_share = 0.0;
                }
                let t = renderer.render(w as u32, h as u32, &bare).0;
                let m = renderer.read_back(&t).expect("read back");
                let p = m.get_pixel(px as u32, py as u32);
                // And at an amount all but none everywhere: what the
                // passes make of a pixel they only just act on.
                let mut faint = bare.clone();
                faint.output_sharpen.amount = 1e-4;
                faint.output_sharpen.enabled = true;
                let t = renderer.render(w as u32, h as u32, &faint).0;
                let f = renderer.read_back(&t).expect("read back");
                let f = f.get_pixel(px as u32, py as u32);
                eprintln!(
                    "  gpu without the sharpen's passes {:?}, with them {:?}, at an amount of \
                     1e-4 everywhere {:?}",
                    [p[0], p[1], p[2]],
                    [g[0], g[1], g[2]],
                    [f[0], f[1], f[2]]
                );
            }
            for (k, l) in locals.iter().enumerate() {
                let alone = View {
                    show_mask: Some(k),
                    mask_alone: true,
                    ..view.clone()
                };
                let t = renderer.render(w as u32, h as u32, &alone).0;
                let m = renderer.read_back(&t).expect("read back");
                eprintln!(
                    "  mask {k}: share {}, opacity {}, enabled {}, weight cpu {:.4} (sampled), gpu {:.4}",
                    l.baked.output_share,
                    l.opacity,
                    l.enabled,
                    l.weight_sampled(u, v, Some(s)),
                    f32::from(m.get_pixel(px as u32, py as u32)[0]) / 255.0
                );
            }
            eprintln!(
                "at {px},{py}: cpu {:?}, gpu {:?} (levels); the picture's {:?}; finishing {finishing:?}; \
                 locals (share, weight without the range sample): {:?}; amount {:?}",
                [cpu[i], cpu[i + 1], cpu[i + 2]].map(|c| c * 255.0),
                [g[0], g[1], g[2]],
                edit.output_sharpen,
                on.iter()
                    .map(|(b, w)| (b.output_share, *w))
                    .collect::<Vec<_>>(),
                finishing.as_ref().map(|p| {
                    let mut out = vec![0.0; p.terms()];
                    p.amounts_at(&on, &mut out);
                    out
                }),
            );
        }
        let around: Vec<Vec<f32>> = nudged.iter().map(|n| finish(n, &global)).collect();
        let mut refined: Option<Vec<Vec<f32>>> = None;
        let mut out = Outcome {
            worst: 0.0,
            at: (0, 0, 0),
            cpu: [0.0; 3],
            gpu: [0.0; 3],
            steep: 0,
            steep_lit: 0,
            lit: lit.iter().filter(|l| **l).count(),
            wide: 0,
            unsettled: 0,
            refined: 0,
            answers: Vec::new(),
        };
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                let gpu = shown.get_pixel(x as u32, y as u32);
                let gpu = [0, 1, 2].map(|c| f32::from(gpu[c]) / 255.0);
                let here = [cpu[i], cpu[i + 1], cpu[i + 2]];
                let mut steep = false;
                for c in 0..3 {
                    // The CPU's answers: the picture as it is and
                    // nudged. The GPU is held to the nearest of
                    // them, not to anything between the least and
                    // the most, so a bracket spread over the whole
                    // scale cannot pass a black. A NaN in the CPU's
                    // own answer fails.
                    let answers =
                        || std::iter::once(here[c]).chain(around.iter().map(|a| a[i + c]));
                    let (lo, hi) =
                        answers().fold((here[c], here[c]), |(lo, hi), v| (lo.min(v), hi.max(v)));
                    steep |= hi - lo >= STEEP;
                    out.wide += usize::from(hi - lo > WIDE);
                    // Where the finest nudges alone, a few roundings
                    // of the largest channel, spread the answers
                    // wider than the tolerance, the CPU's own answer
                    // is not settled at f32's precision, and the GPU
                    // is held to their range instead (`FINEST`).
                    let (flo, fhi) = std::iter::once(here[c])
                        .chain(around[around.len() - FINEST..].iter().map(|a| a[i + c]))
                        .fold((here[c], here[c]), |(lo, hi), v| (lo.min(v), hi.max(v)));
                    let unsettled = fhi - flo > TOLERANCE;
                    out.unsettled += usize::from(unsettled);
                    let mut d = if here[c].is_nan() {
                        f32::NAN
                    } else if unsettled {
                        (lo - gpu[c]).max(gpu[c] - hi).max(0.0)
                    } else {
                        answers()
                            .map(|v| (v - gpu[c]).abs())
                            .fold(f32::INFINITY, f32::min)
                    };
                    // Between two answers and near none: the finer
                    // sampling of the same neighborhood decides
                    // (`REFINED`).
                    if d > TOLERANCE && gpu[c] > lo && gpu[c] < hi {
                        let refined = refined.get_or_insert_with(|| {
                            fine.iter().map(|n| finish(n, &global)).collect()
                        });
                        d = refined
                            .iter()
                            .map(|a| (a[i + c] - gpu[c]).abs())
                            .fold(d, f32::min);
                        out.refined += 1;
                    }
                    if d > out.worst || (d.is_nan() && !out.worst.is_nan()) {
                        out.worst = d;
                        out.at = (x, y, c);
                        out.cpu = here;
                        out.gpu = gpu;
                        out.answers = answers().collect();
                    }
                }
                out.steep += usize::from(steep);
                out.steep_lit += usize::from(steep && lit[y * w + x]);
            }
        }
        out
    };
    let tolerance = TOLERANCE;
    let pixels = (w * h) as f64;
    let mut failed = Vec::new();
    let mut overall = 0.0f32;
    let mut steep_sum = 0.0f64;
    let mut wide = 0usize;
    let mut steepest = (0.0f64, 0u64);
    let mut steepest_lit = (0.0f64, 0u64);
    let mut unsettled = 0usize;
    let mut most_unsettled = (0usize, 0u64);
    let mut refined = 0usize;
    let range = match only {
        Some(k) => k..k + 1,
        None => 0..edits,
    };
    for k in range {
        let case = random_case(seed, k, skip, aspect, &pool, &tables, &tones);
        let Outcome {
            worst: d,
            at: (x, y, c),
            cpu,
            gpu,
            steep,
            steep_lit,
            lit: lit_pixels,
            wide: n,
            unsettled: u,
            refined: r,
            answers,
        } = run(&case);
        // A replayed edit is shown whether it fails or not, so a
        // device it passes on can be read beside one it fails on.
        if only.is_some() && d <= tolerance {
            eprintln!("  {:#?}", case.edit);
        }
        wide += n;
        unsettled += u;
        if u > most_unsettled.0 {
            most_unsettled = (u, k);
        }
        refined += r;
        let share = steep as f64 / pixels;
        let share_lit = steep_lit as f64 / lit_pixels.max(1) as f64;
        steep_sum += share;
        if share > steepest.0 {
            steepest = (share, k);
        }
        if share_lit > steepest_lit.0 {
            steepest_lit = (share_lit, k);
        }
        if !d.is_nan() {
            overall = overall.max(d);
        }
        let too_steep = share_lit > STEEP_SHARE || u > UNSETTLED_MAX;
        if d <= tolerance && !too_steep {
            continue;
        }
        let i = (y * w + x) * 3;
        eprintln!(
            "seed {seed:#x} edit {k}: {:.1} levels from the CPU's answers at {x},{y} \
             channel {c} (cpu {cpu:.4?}, gpu {gpu:.4?}); the pixel {:?}; \
             {:.1}% of pixels steep, {:.1}% of the lit ones; {u} channels unsettled",
            d * 255.0,
            &seen.data[i..i + 3],
            100.0 * share,
            100.0 * share_lit
        );
        eprintln!(
            "  the CPU's answers there, in levels: {:?}",
            answers
                .iter()
                .map(|v| (v * 255.0 * 10.0).round() / 10.0)
                .collect::<Vec<_>>()
        );
        // Which part it is in, for the first few: drawn again
        // without each.
        let mut parts = Vec::new();
        if failed.len() < 3 {
            for (b, name) in PARTS.iter().enumerate() {
                let without = random_case(seed, k, skip | 1 << b, aspect, &pool, &tables, &tones);
                let o = run(&without);
                if o.worst <= tolerance
                    && o.steep_lit as f64 / o.lit.max(1) as f64 <= STEEP_SHARE
                    && o.unsettled <= UNSETTLED_MAX
                {
                    parts.push(*name);
                }
            }
            eprintln!("  within tolerance without: {parts:?}");
        }
        if only.is_some() {
            eprintln!("  {:#?}", case.edit);
            eprintln!(
                "  look {:?}, source {:?}, guide {:?}, space {:?}, profile curve {:?}",
                case.look.as_ref().map(|l| (l.lut.size, l.strength)),
                case.source,
                case.guide,
                case.space,
                case.profile_tone
                    .as_ref()
                    .map(|t| (t.table().len(), t.gain()))
            );
        }
        failed.push((k, d, share_lit, parts));
    }
    let count = if only.is_some() { 1 } else { edits };
    let mean = steep_sum / count as f64;
    eprintln!(
        "{count} edits, GPU against CPU: at most {:.2} levels from the CPU's answers, \
         {} failing; steep pixels {:.3}% on average, most {:.2}% (edit {}), \
         of the lit ones most {:.2}% (edit {}); {wide} channels' answers over {:.0} \
         levels apart, {unsettled} unsettled, most {} (edit {}), {refined} refined; \
         in {:.1} s",
        overall * 255.0,
        failed.len(),
        100.0 * mean,
        100.0 * steepest.0,
        steepest.1,
        100.0 * steepest_lit.0,
        steepest_lit.1,
        WIDE * 255.0,
        most_unsettled.0,
        most_unsettled.1,
        started.elapsed().as_secs_f64()
    );
    // A single edit replayed has no run to hold to the mean.
    assert!(
        only.is_some() || mean <= STEEP_MEAN,
        "seed {seed:#x}: {:.2}% of pixels steep over the run",
        100.0 * mean
    );
    let unsettled_mean = unsettled as f64 / count as f64;
    assert!(
        only.is_some() || unsettled_mean <= UNSETTLED_MEAN,
        "seed {seed:#x}: {unsettled_mean:.1} channels an edit unsettled over the run"
    );
    assert!(
        failed.is_empty(),
        "seed {seed:#x}: {} edits failing (over {:.1} levels, over {:.0}% of the lit pixels \
         steep, or over {UNSETTLED_MAX} channels unsettled): {:?}",
        failed.len(),
        tolerance * 255.0,
        STEEP_SHARE * 100.0,
        failed
            .iter()
            .map(|(k, d, s, p)| format!(
                "{k} ({:.1} levels, {:.1}% of the lit steep: {p:?})",
                d * 255.0,
                s * 100.0
            ))
            .collect::<Vec<_>>()
    );
}

/// Which fields the sweep has moved off their defaults, by name.
#[derive(Default)]
struct Moved(std::collections::BTreeMap<String, bool>);

impl Moved {
    fn mark(&mut self, name: impl Into<String>, moved: bool) {
        *self.0.entry(name.into()).or_default() |= moved;
    }
}

/// Each field named after the struct it is in has been moved off its
/// default (`$d`'s): the destructuring before it is what names every
/// field, and this marks them.
macro_rules! mark_off {
    ($seen:expr, $prefix:expr, $d:expr, $($f:ident),+ $(,)?) => {{
        let d = $d;
        $( $seen.mark(format!("{}.{}", $prefix, stringify!($f)), *$f != d.$f); )+
    }};
}

/// Every field of `case` and of what it holds that reaches the
/// finish, marked as moved or not; and every one that does not, or
/// that the sweep leaves alone, named here with the reason. Each
/// struct is destructured with no `..`, as `PrepareOptions`' equality
/// does, so a field added later does not compile here until it is
/// marked, which `the_sweep_names_every_field` then holds
/// `random_case` to moving, or put down as exempt.
fn case_fields(case: &Case, seen: &mut Moved) {
    use greycard_edit::{
        Adjustment, Camera, Detail, LocalWhite, OutputSharpen, Parametric, Tone, grading::Wheel,
    };
    let Case {
        edit,
        // What the brushes and the learned shape are painted into:
        // marked by the shapes that read them.
        rasters: _,
        look,
        source,
        guide,
        space,
        planes,
        profile_tone,
    } = case;
    seen.mark("look table", look.is_some());
    seen.mark("source display", !source.is_scene());
    if let Source::Scene(b) = source {
        let d = greycard_render::finish::Baseline::DEFAULT;
        seen.mark("baseline body", b.stops() != d.stops());
        seen.mark("baseline headroom", b.headroom() != 0.0);
        seen.mark("baseline dng", b.dng().is_some());
    }
    seen.mark("guide own", *guide == Some(0));
    seen.mark("guide coarse", *guide == Some(1));
    for s in greycard_render::export::Space::ALL {
        seen.mark(format!("space {s:?}"), *space == s);
    }
    seen.mark("detail planes", *planes);
    seen.mark("profile curve", profile_tone.is_some());
    let greycard_edit::Edit {
        // None reaches a pixel (`develop_key_by`): the process only
        // records while one exists.
        version: _,
        process: _,
        frame_pending: _,
        light,
        display_curve,
        // The develop's, before the finish; the viewport's preview of
        // it (`View::white`) is not covered.
        white_balance: _,
        // The develop's, before the finish.
        noise: _,
        detail: _,
        sharpen: _,
        output_sharpen,
        curves,
        mixer,
        color,
        bw,
        // Not covered: the negative conversion.
        negative: _,
        grading,
        tint,
        // A table by name, which the loader reads: the case hands both
        // sides the table itself (`Case::look`).
        look_lut: _,
        // The develop's, before the finish.
        lens: _,
        // Not covered: the geometry.
        geometry: _,
        vignette,
        grain,
        // The develop's, before the finish.
        demosaic: _,
        // The develop's, before the finish.
        highlight_fill: _,
        camera,
        adjustments,
        // The develop's, before the finish.
        retouch: _,
        // Reaches the finish through the source the edit lifts
        // (`Source::lifted`), as the window's view and the export both
        // take it; covered by `display_curve_parity`.
        lift: _,
        // Its map is the develop's, before the finish; its curve
        // reaches the finish as the case's profile tone, covered by
        // `the_files_own_render_on_the_gpu_is_the_cpus`.
        own_render: _,
        // Where a state as written was placed; a copy shown has none.
        placed_under: _,
        // A mark on a copy that waits on the frame's shape, never
        // developed.
        unturned: _,
    } = edit;
    light_fields(seen, "light", light, true);
    for c in greycard_edit::DisplayCurve::ALL {
        seen.mark(format!("display curve {c:?}"), *display_curve == c);
    }
    let OutputSharpen {
        enabled,
        amount,
        radius,
        threshold,
    } = output_sharpen;
    mark_off!(
        seen,
        "output sharpen",
        OutputSharpen::default(),
        enabled,
        amount,
        radius,
        threshold
    );
    curves_fields(seen, "curves", curves);
    mixer_fields(seen, "mixer", mixer);
    color_fields(seen, "color", color);
    let BlackWhite {
        enabled,
        weights,
        strength,
    } = bw;
    mark_off!(
        seen,
        "bw",
        BlackWhite::default(),
        enabled,
        weights,
        strength
    );
    grading_fields(seen, "grading", grading);
    tint_fields(seen, "tint", tint);
    let Vignette {
        enabled,
        amount,
        midpoint,
        feather,
        roundness,
        place,
    } = vignette;
    mark_off!(
        seen,
        "vignette",
        Vignette::default(),
        enabled,
        amount,
        midpoint,
        feather,
        roundness
    );
    for p in greycard_edit::vignette::Place::ALL {
        seen.mark(format!("vignette place {p:?}"), *place == p);
    }
    let Grain {
        enabled,
        amount,
        size,
        roughness,
        kind,
    } = grain;
    mark_off!(
        seen,
        "grain",
        Grain::default(),
        enabled,
        amount,
        size,
        roughness
    );
    for k in greycard_edit::grain::Kind::ALL {
        seen.mark(format!("grain kind {k:?}"), *kind == k);
    }
    let Camera {
        // The develop's: the matrix the sensor's color is taken through.
        profile: _,
        // The develop's: the profile's own look table, before the
        // finish.
        look_table: _,
        tone_curve,
    } = camera;
    seen.mark("camera.tone_curve", *tone_curve);
    assert_eq!(
        *tone_curve,
        profile_tone.is_some(),
        "the switch and the curve"
    );
    seen.mark("adjustments", !adjustments.is_empty());
    for a in adjustments {
        let Adjustment {
            // Neither reaches a pixel (`develop_key_by`).
            id: _,
            name: _,
            enabled,
            mask,
            look,
            opacity,
        } = a;
        mark_off!(seen, "local", Adjustment::default(), enabled, opacity);
        let Mask {
            components,
            invert,
            refine,
        } = mask;
        mark_off!(seen, "local.mask", Mask::default(), invert, refine);
        for c in components {
            let Component {
                shape,
                mode,
                invert,
                enabled,
            } = c;
            mark_off!(
                seen,
                "local.mask.component",
                Component::default(),
                invert,
                enabled
            );
            for m in Mode::ALL {
                seen.mark(format!("mode {m:?}"), *mode == m);
            }
            let kind = match shape {
                Shape::Linear { .. } => "linear",
                Shape::Radial { .. } => "radial",
                Shape::Brush { .. } => "brush",
                Shape::Subject {} => "subject",
                Shape::Luminance { .. } => "luminance",
                Shape::Color { .. } => "color",
                Shape::Depth { .. } => "depth",
                // Rasters read as Subject's is, not drawn.
                Shape::Background {}
                | Shape::Sky { .. }
                | Shape::Landscape { .. }
                | Shape::Object { .. }
                | Shape::Part { .. } => "a raster as Subject's",
                // Counted as nothing.
                Shape::Unknown => "unknown",
            };
            for k in ["linear", "radial", "brush", "subject", "luminance", "color"] {
                seen.mark(format!("shape {k}"), kind == k);
            }
        }
        let Look {
            light,
            curves,
            mixer,
            color,
            grading,
            tint,
            white_balance,
            detail,
            grain,
        } = look;
        light_fields(seen, "local.light", light, false);
        curves_fields(seen, "local.curves", curves);
        mixer_fields(seen, "local.mixer", mixer);
        color_fields(seen, "local.color", color);
        grading_fields(seen, "local.grading", grading);
        tint_fields(seen, "local.tint", tint);
        let white = match white_balance {
            LocalWhite::Absolute { .. } => "absolute",
            LocalWhite::Relative { .. } => "relative",
            // Kept for when it goes on again: off at the render
            // (`LocalWhite::acting`).
            LocalWhite::Kept { .. } | LocalWhite::KeptRelative { .. } | LocalWhite::Off => "off",
        };
        for k in ["absolute", "relative"] {
            seen.mark(format!("local white {k}"), white == k);
        }
        let Detail {
            enabled,
            texture,
            clarity,
            structure,
            dehaze,
            sharpen,
            output_sharpen,
            output_sharpen_radius,
            output_sharpen_threshold,
        } = detail;
        mark_off!(
            seen,
            "local.detail",
            Detail::default(),
            enabled,
            texture,
            clarity,
            structure,
            dehaze,
            sharpen,
            output_sharpen,
            output_sharpen_radius,
            output_sharpen_threshold
        );
        let greycard_edit::LocalGrain { enabled, amount } = grain;
        mark_off!(
            seen,
            "local.grain",
            greycard_edit::LocalGrain::default(),
            enabled,
            amount
        );
    }

    fn light_fields(seen: &mut Moved, prefix: &str, light: &Light, global: bool) {
        let Light {
            enabled,
            exposure,
            tone,
            baseline,
        } = light;
        mark_off!(seen, prefix, Light::default(), enabled, exposure);
        // A mask's look keeps no zero of its own: the edit's is the
        // one read (`Edit::set_look`, `Source::baseline`).
        if global {
            mark_off!(seen, prefix, Light::default(), baseline);
        }
        let Tone {
            contrast,
            highlights,
            midtones,
            shadows,
            whites,
            blacks,
        } = tone;
        mark_off!(
            seen,
            format!("{prefix}.tone"),
            Tone::default(),
            contrast,
            highlights,
            midtones,
            shadows,
            whites,
            blacks
        );
    }

    fn curves_fields(seen: &mut Moved, prefix: &str, curves: &greycard_edit::Curves) {
        let greycard_edit::Curves {
            enabled,
            parametric,
            rgb,
            red,
            green,
            blue,
            red_green,
            blue_yellow,
        } = curves;
        mark_off!(
            seen,
            prefix,
            greycard_edit::Curves::default(),
            enabled,
            rgb,
            red,
            green,
            blue,
            red_green,
            blue_yellow
        );
        let Parametric {
            highlights,
            lights,
            darks,
            shadows,
            splits,
        } = parametric;
        mark_off!(
            seen,
            format!("{prefix}.parametric"),
            Parametric::default(),
            highlights,
            lights,
            darks,
            shadows,
            splits
        );
    }

    fn mixer_fields(seen: &mut Moved, prefix: &str, mixer: &Mixer) {
        let Mixer {
            enabled,
            hue,
            saturation,
            luminance,
        } = mixer;
        mark_off!(
            seen,
            prefix,
            Mixer::default(),
            enabled,
            hue,
            saturation,
            luminance
        );
    }

    fn color_fields(seen: &mut Moved, prefix: &str, color: &Color) {
        let Color {
            enabled,
            saturation,
            vibrance,
        } = color;
        mark_off!(
            seen,
            prefix,
            Color::default(),
            enabled,
            saturation,
            vibrance
        );
    }

    fn grading_fields(seen: &mut Moved, prefix: &str, grading: &greycard_edit::Grading) {
        let greycard_edit::Grading {
            enabled,
            shadows,
            midtones,
            highlights,
            balance,
        } = grading;
        mark_off!(
            seen,
            prefix,
            greycard_edit::Grading::default(),
            enabled,
            balance
        );
        for (name, wheel) in [
            ("shadows", shadows),
            ("midtones", midtones),
            ("highlights", highlights),
        ] {
            let Wheel { hue, saturation } = wheel;
            mark_off!(
                seen,
                format!("{prefix}.{name}"),
                Wheel::default(),
                hue,
                saturation
            );
        }
    }

    fn tint_fields(seen: &mut Moved, prefix: &str, tint: &Tint) {
        let Tint {
            enabled,
            hue,
            amount,
        } = tint;
        mark_off!(seen, prefix, Tint::default(), enabled, hue, amount);
    }
}

/// The sweep moves every field it names (`case_fields`) off its
/// default in some edit of the default run: no part of an edit that
/// reaches the finish can be left at its default unseen, as a mask's
/// Opacity, the output sharpen, and the profile's tone curve were.
/// The CPU's side of the draw alone, so it needs no GPU.
#[test]
fn the_sweep_names_every_field() {
    let image = parity_frame();
    let aspect = image.height as f32 / image.width as f32;
    let seed = 0x6772_6579;
    let pool = raster_pool(seed, aspect);
    let tables = look_tables();
    let tones = profile_tones();
    let mut seen = Moved::default();
    for k in 0..400 {
        case_fields(
            &random_case(seed, k, 0, aspect, &pool, &tables, &tones),
            &mut seen,
        );
    }
    let never: Vec<&String> = seen
        .0
        .iter()
        .filter(|(_, m)| !**m)
        .map(|(n, _)| n)
        .collect();
    assert!(never.is_empty(), "never moved over 400 edits: {never:?}");
    // And a part left out leaves its fields alone: what the parts'
    // replay of a failing edit leans on.
    let mut quiet = Moved::default();
    let skip = part("opacity") | part("output sharpen") | part("profile curve");
    for k in 0..100 {
        case_fields(
            &random_case(seed, k, skip, aspect, &pool, &tables, &tones),
            &mut quiet,
        );
    }
    for name in ["local.opacity", "output sharpen.amount", "profile curve"] {
        assert_eq!(
            quiet.0.get(name),
            Some(&false),
            "{name} with its part left out"
        );
    }
}

/// A grey picture whose left half is a fine checker and whose right
/// half is the same checker blurred flat: what peaking must tell apart.
fn sharp_and_blurred(w: usize, h: usize) -> WorkingImage {
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 {
                if (x / 3 + y / 3) % 2 == 0 { 0.08 } else { 0.4 }
            } else {
                // The blur of the checker: its mean, and a slow ramp
                // so the half is not flat.
                0.2 + 0.05 * (y as f32 / h as f32)
            };
            data.extend_from_slice(&[v, v, v]);
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// The shader's peaking paints what the CPU reference paints, at 1:1
/// and at half, over a picture with a sharp half and a blurred one,
/// and the sharp half alone.
#[test]
fn peaking_on_the_device_is_the_cpus() {
    let Some((device, queue)) = device("peaking_on_the_device_is_the_cpus") else {
        return;
    };
    let (w, h) = (256usize, 160usize);
    let image = sharp_and_blurred(w, h);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    // A paint no pixel of the grey picture has.
    let paint = [1.0f32, 0.0, 1.0];
    for zoom in [1.0f32, 0.5] {
        let (vw, vh) = (240u32, 150u32);
        let shot = |r: &mut Renderer, v: &View| {
            let t = r.render(vw, vh, v).0;
            r.read_back(&t).unwrap()
        };
        let mut view = View::blank();
        view.zoom = zoom;
        view.center = (w as f32 / 2.0, h as f32 / 2.0);
        view.plane = (w as f32, h as f32);
        view.frame_size = (w as f32, h as f32);
        let off = shot(&mut renderer, &view);
        view.peaking = Some(paint);
        let on = shot(&mut renderer, &view);
        let base: Vec<[u8; 4]> = off.pixels().map(|p| p.0).collect();
        let rect = shown_rect(&view, (0, 0, vw, vh)).expect("the picture is shown");
        let want = crate::peaking::reference(&base, vw, vh, &[rect]);
        let got: Vec<bool> = on
            .pixels()
            .zip(off.pixels())
            .map(|(a, b)| a != b && a.0 == [255, 0, 255, 255])
            .collect();
        let differ = want.iter().zip(&got).filter(|(a, b)| a != b).count();
        let painted = got.iter().filter(|&&g| g).count();
        eprintln!("zoom {zoom}: {painted} painted, {differ} differ from the CPU");
        assert!(painted > 0, "zoom {zoom}: nothing painted");
        assert_eq!(differ, 0, "zoom {zoom}: pixels that differ from the CPU's");
        // The blurred half, past the smoothing's reach of the seam,
        // takes none of it.
        let seam = vw as f32 / 2.0 + (w as f32 / 2.0 - view.center.0) * zoom;
        let blurred = got
            .iter()
            .enumerate()
            .filter(|(i, g)| **g && (*i as u32 % vw) as f32 > seam + 4.0)
            .count();
        assert_eq!(blurred, 0, "zoom {zoom}: the blurred half painted");
        // Off again, the picture as it was.
        view.peaking = None;
        let again = shot(&mut renderer, &view);
        assert_eq!(again, off, "zoom {zoom}");
    }
}

/// A frame let past the picture's edge is in the window what the export
/// writes: the picture, the black beside it, and the edge between them,
/// pixel for pixel at 1:1 within a rounding of the edge's share.
#[test]
fn a_frame_past_the_edge_is_drawn_as_the_export_writes_it() {
    use greycard_edit::geometry::{Crop, Geometry};
    use greycard_render::export::{self, Format, Pixels, Settings};
    let Some((device, queue)) = device("the window against the export, past the edge") else {
        return;
    };
    let (w, h) = (48usize, 32usize);
    let image = WorkingImage {
        width: w,
        height: h,
        data: vec![0.18; w * h * 3],
    };
    let edit = greycard_edit::Edit {
        geometry: Geometry {
            angle: 10.0,
            crop: Some(Crop::of([0.0, 0.0, 1.0, 1.0])),
            past_edge: true,
            ..Geometry::default()
        },
        ..greycard_edit::Edit::default()
    };
    let g = &edit.geometry;
    let framed = greycard_render::geometry::apply(&image, g).unwrap();
    let written = export::render(
        &framed,
        &edit,
        &greycard_edit::NoStores,
        (w as u32, h as u32),
        &Settings {
            format: Format::Png,
            ..Settings::default()
        },
        &Default::default(),
        1.0,
        None,
        greycard_render::finish::Source::SCENE,
        None,
        None,
    );
    let Pixels::Eight(bytes) = &written.pixels else {
        panic!("eight bits asked for");
    };
    assert_eq!((written.width, written.height), (w as u32, h as u32));

    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (sw, sh) = (w as f32, h as f32);
    let frame = g.frame(sw, sh, None);
    let mut view = View::blank();
    view.center = (sw / 2.0, sh / 2.0);
    view.matrix = g.matrix();
    view.persp = g.perspective(sw, sh);
    view.plane = g.plane_size(sw, sh);
    view.cubic = g.resamples();
    view.frame_origin = frame.origin;
    view.frame_size = frame.size;
    view.empty_black = true;
    let drawn = analysis_shot(&mut renderer, w as u32, h as u32, &view);
    let (mut black, mut lit) = (0, 0);
    for (i, p) in drawn.pixels().enumerate() {
        let file = bytes[i * 3];
        // A sixteenth of the edge's share either way, and the dither.
        assert!(
            p[0].abs_diff(file) <= 8,
            "pixel {i}: {} drawn, {file} written",
            p[0]
        );
        black += usize::from(file == 0);
        lit += usize::from(file > 100);
    }
    assert!(black > 20 && lit > 500, "{black} black, {lit} lit");
}

/// The scopes of a frame let past the picture's edge count the picture
/// and not the black beside it: an even grey picture turned in its
/// frame has nothing at black, where the same draw unweighed would put
/// every empty pixel.
#[test]
fn the_scopes_of_a_frame_past_the_edge_count_the_picture_only() {
    use greycard_edit::geometry::{Crop, Geometry};
    let Some((device, queue)) = device("scopes past the picture's edge") else {
        return;
    };
    let (w, h) = (240usize, 160usize);
    let image = WorkingImage {
        width: w,
        height: h,
        data: vec![0.2; w * h * 3],
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (sw, sh) = (w as f32, h as f32);
    let g = Geometry {
        angle: 10.0,
        crop: Some(Crop::of([0.0, 0.0, 1.0, 1.0])),
        past_edge: true,
        ..Geometry::default()
    };
    let frame = g.frame(sw, sh, None);
    let mut view = View::blank();
    view.center = (sw / 2.0, sh / 2.0);
    view.matrix = g.matrix();
    view.persp = g.perspective(sw, sh);
    view.plane = g.plane_size(sw, sh);
    view.cubic = g.resamples();
    view.frame_origin = frame.origin;
    view.frame_size = frame.size;
    view.empty_black = true;
    let bins = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    let red = &bins[..scope::LEVELS];
    let lit: u32 = red[32..].iter().sum();
    let dark: u32 = red[..32].iter().sum();
    assert!(lit > 0 && dark == 0, "{lit} lit, {dark} dark");
}

/// Focus peaking over a frame let past the picture's edge
/// (`Geometry::past_edge`): the step from the picture to the black
/// beside it is not taken for the sharpest thing in the frame. A soft
/// picture with one sharp patch paints in the patch and nowhere along
/// the edge, and what the picture misses is still black under the
/// paint.
#[test]
fn peaking_does_not_take_the_edge_of_the_picture_for_focus() {
    use greycard_edit::geometry::{Crop, Geometry};
    let Some((device, queue)) = device("peaking past the picture's edge") else {
        return;
    };
    let (w, h) = (240usize, 160usize);
    // The patch: a checker in the middle of a slow ramp.
    let patch = |x: usize, y: usize| x.abs_diff(w / 2) < 30 && y.abs_diff(h / 2) < 24;
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let v = if patch(x, y) {
                if (x / 3 + y / 3) % 2 == 0 { 0.08 } else { 0.4 }
            } else {
                0.2 + 0.05 * (y as f32 / h as f32)
            };
            data.extend_from_slice(&[v, v, v]);
        }
    }
    let image = WorkingImage {
        width: w,
        height: h,
        data,
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (sw, sh) = (w as f32, h as f32);
    let g = Geometry {
        angle: 10.0,
        crop: Some(Crop::of([0.0, 0.0, 1.0, 1.0])),
        past_edge: true,
        ..Geometry::default()
    };
    let frame = g.frame(sw, sh, None);
    let mut view = View::blank();
    view.center = (sw / 2.0, sh / 2.0);
    view.matrix = g.matrix();
    view.persp = g.perspective(sw, sh);
    view.plane = g.plane_size(sw, sh);
    view.cubic = g.resamples();
    view.frame_origin = frame.origin;
    view.frame_size = frame.size;
    view.empty_black = true;
    let (vw, vh) = (w as u32, h as u32);
    let shot = |r: &mut Renderer, v: &View| {
        let t = r.render(vw, vh, v).0;
        r.read_back(&t).unwrap()
    };
    let off = shot(&mut renderer, &view);
    // A paint no pixel of the grey picture has.
    view.peaking = Some([1.0, 0.0, 1.0]);
    let on = shot(&mut renderer, &view);
    let share = |x: u32, y: u32, side: f32| {
        let at = (
            frame.origin.0 + x as f32 + 0.5,
            frame.origin.1 + y as f32 + 0.5,
        );
        greycard_render::geometry::covered(&g, (sw, sh), at, side)
    };
    let (mut painted, mut empty) = (0, 0);
    for y in 0..vh {
        for x in 0..vw {
            let (a, b) = (on.get_pixel(x, y), off.get_pixel(x, y));
            if a != b && a.0 == [255, 0, 255, 255] {
                painted += 1;
                // In the patch as turned, by the smoothing's reach.
                let s = g.to_source(
                    (
                        frame.origin.0 + x as f32 + 0.5,
                        frame.origin.1 + y as f32 + 0.5,
                    ),
                    sw,
                    sh,
                );
                assert!(
                    (s.0 - sw / 2.0).abs() < 38.0 && (s.1 - sh / 2.0).abs() < 32.0,
                    "painted at {x},{y}, off the patch"
                );
            } else {
                assert_eq!(a, b, "{x},{y}: the picture as without the paint");
            }
            // Whole or none by a margin: a point of the count a
            // rounding from the edge may fall either way on a card.
            if share(x, y, 0.9) <= 0.0 && share(x, y, 1.1) <= 0.0 {
                empty += 1;
                assert_eq!(a.0, [0, 0, 0, 255], "{x},{y}");
            }
        }
    }
    assert!(painted > 100 && empty > 1000, "{painted} {empty}");
}

/// The shadows' paint is for black, not for a color outside the
/// output space. A saturated green of the working space leaves the
/// gamut op, and the AgX rail, with a channel at or near zero at any
/// brightness: three ramps from nothing up, of that green, of a
/// grey, and of a red, are painted where the bare picture has a
/// channel at zero and none above level 2, and nowhere else. Under
/// both display curves, and with each side of the rule seen.
#[test]
fn the_shadows_paint_is_for_black_and_not_a_color_out_of_gamut() {
    let Some((device, queue)) = device("the shadows' paint and a color out of gamut") else {
        return;
    };
    let (w, h) = (512usize, 24usize);
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            // Black at the left edge, then seven decades up to 0.5.
            let v = if x == 0 {
                0.0
            } else {
                0.5 * 10f32.powf(-7.0 * (1.0 - x as f32 / (w - 1) as f32))
            };
            let px = match y * 3 / h {
                0 => [0.0, v, 0.0],
                1 => [v, v, v],
                _ => [v, 0.0, 0.0],
            };
            data.extend_from_slice(&px);
        }
    }
    let image = WorkingImage {
        width: w,
        height: h,
        data,
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let blue = [51u8, 102, 255, 255];
    for curve in greycard_edit::DisplayCurve::ALL {
        let mut view = View::blank();
        view.center = (w as f32 / 2.0, h as f32 / 2.0);
        view.plane = (w as f32, h as f32);
        view.frame_size = (w as f32, h as f32);
        view.display_curve = curve;
        let target = renderer.render(w as u32, h as u32, &view).0;
        let bare = renderer.read_back(&target).unwrap();
        view.warn = Warn {
            shadows: true,
            highlights: false,
        };
        let target = renderer.render(w as u32, h as u32, &view).0;
        let painted = renderer.read_back(&target).unwrap();
        // What the rule was seen to decide: black, black but for a
        // level or two in one channel, a channel at zero in a color
        // just past black, and one in a bright color. The target
        // rounds a value near half way between two levels on its
        // own, not as the shader does (three pixels of the grey ramp
        // differ on an RTX 5070 Ti, none on lavapipe), so the few
        // pixels of a ramp around where the rule's answer turns are
        // left to either; a level's run is twice that and more.
        let black_at = |x: u32, y: u32| {
            let p = bare.get_pixel(x, y);
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            (lo == 0 && hi <= 2, lo, hi)
        };
        let (mut black, mut nearly, mut past, mut bright) = (false, false, false, false);
        for y in 0..h as u32 {
            for x in 4..w as u32 - 4 {
                let (want, lo, hi) = black_at(x, y);
                if (x - 4..=x + 4).any(|n| black_at(n, y).0 != want) {
                    continue;
                }
                let (p, got) = (bare.get_pixel(x, y).0, painted.get_pixel(x, y).0);
                if want {
                    assert_eq!(got, blue, "{curve:?} at {x},{y}: {p:?} is black");
                    black |= hi == 0;
                    nearly |= hi > 0;
                } else {
                    assert_eq!(got, p, "{curve:?} at {x},{y}: no shadow");
                    past |= lo == 0 && hi <= 8;
                    // A bright color at zero in a channel: under AgX's
                    // rail, exactly; under the gamut op, which brings a
                    // saturated green to the output's edge at its hue,
                    // a few levels off zero, so the old case (a bright
                    // color the clamp left at zero) is AgX's to show.
                    bright |= hi > 64
                        && match curve {
                            greycard_edit::DisplayCurve::Agx => lo == 0,
                            _ => lo <= 8,
                        };
                }
            }
        }
        assert!(
            black && nearly && past && bright,
            "{curve:?}: black {black}, nearly {nearly}, just past {past}, bright {bright}"
        );
    }
}

/// Under the clipping paint, peaking measures the picture and not
/// the paint: it paints where it paints without it, and the clipping
/// paint still shows over it.
#[test]
fn peaking_measures_the_picture_under_the_clipping_paint() {
    let Some((device, queue)) = device("peaking_measures_the_picture_under_the_clipping_paint")
    else {
        return;
    };
    let (w, h) = (256usize, 160usize);
    let mut image = sharp_and_blurred(w, h);
    // A speckle of black in the blurred half, which the shadows'
    // paint turns blue.
    for y in (0..h).step_by(5) {
        for x in (w / 2 + 8..w).step_by(7) {
            image.data[(y * w + x) * 3..][..3].copy_from_slice(&[0.0; 3]);
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (vw, vh) = (w as u32, h as u32);
    let shot = |r: &mut Renderer, v: &View| {
        let t = r.render(vw, vh, v).0;
        r.read_back(&t).unwrap()
    };
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let bare = shot(&mut renderer, &view);
    view.peaking = Some([1.0, 0.0, 1.0]);
    let peaks = shot(&mut renderer, &view);
    view.warn = Warn {
        shadows: true,
        highlights: true,
    };
    let both = shot(&mut renderer, &view);
    view.peaking = None;
    let clipping = shot(&mut renderer, &view);
    let blue = [51u8, 102, 255, 255];
    let magenta = [255u8, 0, 255, 255];
    for (((b, p), c), x) in both
        .pixels()
        .zip(peaks.pixels())
        .zip(clipping.pixels())
        .zip(bare.pixels())
    {
        if c.0 == blue {
            assert_eq!(b.0, blue, "the clipping paint over the peaks");
        } else if p.0 == magenta {
            assert_eq!(b.0, magenta, "the peaks, as without the clipping paint");
        } else {
            assert_eq!(b, x, "the picture elsewhere");
        }
    }
    assert!(clipping.pixels().any(|p| p.0 == blue), "the speckle clips");
    assert!(peaks.pixels().any(|p| p.0 == magenta), "something peaks");
}

/// With peaking and the output sharpen on, the clipping paint is read
/// on the sharpened picture, as without peaking: a bright edge that
/// only the sharpen's overshoot pushes to white is painted, and the
/// picture unsharpened has nothing to paint.
#[test]
fn peaking_reads_the_clipping_paint_on_the_sharpened_picture() {
    let Some((device, queue)) = device("peaking_reads_the_clipping_paint_on_the_sharpened_picture")
    else {
        return;
    };
    let (w, h) = (128usize, 64usize);
    // A step from mid grey to a bright that stays under white: the
    // sharpen's overshoot on the bright side is what clips.
    let mut image = sharp_and_blurred(w, h);
    for y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 { 0.2 } else { 0.9 };
            image.data[(y * w + x) * 3..][..3].copy_from_slice(&[v; 3]);
        }
    }
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let (vw, vh) = (w as u32, h as u32);
    let shot = |r: &mut Renderer, v: &View| {
        let t = r.render(vw, vh, v).0;
        r.read_back(&t).unwrap()
    };
    let mut edit = greycard_edit::Edit::default();
    edit.output_sharpen.amount = 2.0;
    edit.output_sharpen.radius = 1.5;
    let mut view = View {
        center: (w as f32 / 2.0, h as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_size: (w as f32, h as f32),
        ..View::with_look(&edit)
    };
    let warn = Warn {
        shadows: false,
        highlights: true,
    };
    let sharp = shot(&mut renderer, &view);
    view.warn = warn;
    let painted = shot(&mut renderer, &view);
    let mut flat = view.clone();
    flat.output_sharpen = greycard_edit::Edit::default().output_sharpen;
    let unsharpened = shot(&mut renderer, &flat);
    flat.warn = Warn::default();
    let unsharpened_bare = shot(&mut renderer, &flat);
    assert_eq!(unsharpened, unsharpened_bare, "nothing clips unsharpened");
    let paint: Vec<bool> = painted
        .pixels()
        .zip(sharp.pixels())
        .map(|(p, s)| p != s)
        .collect();
    assert!(paint.iter().any(|p| *p), "the overshoot clips");
    view.peaking = Some([1.0, 0.0, 1.0]);
    let both = shot(&mut renderer, &view);
    for (i, ((b, c), p)) in both.pixels().zip(painted.pixels()).zip(&paint).enumerate() {
        if *p {
            assert_eq!(b, c, "the paint on the sharpened picture at {i}");
        }
    }
}

/// A frame for the sharpen masks under peaking: a fine checker of a
/// level or so on the left, in focus, and on the right a ramp of a
/// fraction of a level, near flat but not flat.
fn faint_checker_and_ramp(w: usize, h: usize) -> WorkingImage {
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 {
                if (x / 3 + y / 3) % 2 == 0 { 0.2 } else { 0.205 }
            } else {
                0.2 + 0.002 * (y as f32 / h as f32)
            };
            data.extend_from_slice(&[v, v, v]);
        }
    }
    WorkingImage {
        width: w,
        height: h,
        data,
    }
}

/// The pixels where two shots differ, `(x, y, a, b)`.
fn differing(a: &image::RgbaImage, b: &image::RgbaImage) -> Vec<(u32, u32, [u8; 4], [u8; 4])> {
    a.enumerate_pixels()
        .zip(b.pixels())
        .filter(|((_, _, p), q)| p != q)
        .map(|((x, y, p), q)| (x, y, p.0, q.0))
        .collect()
}

/// With peaking on and a sharpen's mask on show, a pixel the mask's
/// red cannot be seen on keeps its peaking paint. Both masks are above
/// zero nearly everywhere: the output sharpen's knee passes a little of
/// any difference, at its highest threshold too, and the capture
/// sharpen's sigmoid never reaches zero. Over a faint, in-focus checker
/// the red is under half a level, so the picture is the same with the
/// mask on or off, peaking on or off.
#[test]
fn peaking_stays_under_a_sharpen_mask_that_does_not_show() {
    let Some((device, queue)) = device("peaking_stays_under_a_sharpen_mask_that_does_not_show")
    else {
        return;
    };
    let (w, h) = (128usize, 64usize);
    let image = faint_checker_and_ramp(w, h);
    let (vw, vh) = (w as u32, h as u32);
    let shot = |r: &mut Renderer, v: &View| {
        let t = r.render(vw, vh, v).0;
        r.read_back(&t).unwrap()
    };
    let magenta = [255u8, 0, 255, 255];
    let peaking = Some([1.0, 0.0, 1.0]);
    // The output sharpen's, at its highest threshold.
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    let mut edit = greycard_edit::Edit::default();
    edit.output_sharpen.amount = 1.0;
    edit.output_sharpen.radius = 1.0;
    edit.output_sharpen.threshold = greycard_edit::output_sharpen::THRESHOLD_MAX;
    let mut view = View {
        center: (w as f32 / 2.0, h as f32 / 2.0),
        plane: (w as f32, h as f32),
        frame_size: (w as f32, h as f32),
        ..View::with_look(&edit)
    };
    let sharp = shot(&mut renderer, &view);
    view.show_output_sharpen = true;
    let shown = shot(&mut renderer, &view);
    let most = differing(&shown, &sharp)
        .iter()
        .map(|(.., p, q)| p.iter().zip(q).map(|(a, b)| a.abs_diff(*b)).max().unwrap())
        .max();
    assert!(
        most <= Some(1),
        "the output sharpen's red is not seen: {most:?} levels"
    );
    view.peaking = peaking;
    let both = shot(&mut renderer, &view);
    view.show_output_sharpen = false;
    let peaks = shot(&mut renderer, &view);
    assert!(
        peaks
            .enumerate_pixels()
            .any(|(x, _, p)| p.0 == magenta && (x as usize) < w / 2),
        "the checker peaks"
    );
    let off = differing(&both, &peaks);
    assert!(
        off.is_empty(),
        "the peaks under the output sharpen's mask: {} differ, first {:?}",
        off.len(),
        off.first()
    );
    // The capture sharpen's, its blend at the sigmoid's floor all over.
    let floor = greycard_core::develop::sharpen::blend_factor(0.0, 1.0);
    assert!(floor > 0.0, "the sigmoid's floor is above zero");
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, Some(&vec![floor; w * h])));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    let bare = shot(&mut renderer, &view);
    view.show_sharpen = true;
    let shown = shot(&mut renderer, &view);
    let most = differing(&shown, &bare)
        .iter()
        .map(|(.., p, q)| p.iter().zip(q).map(|(a, b)| a.abs_diff(*b)).max().unwrap())
        .max();
    assert!(
        most <= Some(1),
        "the capture sharpen's red is not seen: {most:?} levels"
    );
    view.peaking = peaking;
    let both = shot(&mut renderer, &view);
    view.show_sharpen = false;
    let peaks = shot(&mut renderer, &view);
    assert!(peaks.pixels().any(|p| p.0 == magenta), "the checker peaks");
    let off = differing(&both, &peaks);
    assert!(
        off.is_empty(),
        "the peaks under the capture sharpen's mask: {} differ, first {:?}",
        off.len(),
        off.first()
    );
}

/// With peaking on and an adjustment's mask on show, a pixel the mask's
/// red cannot be seen on keeps its peaking paint, as under a sharpen's
/// (above): a faint tail across the frame, here a mask over all of it
/// at an Opacity whose red is under half a level, hides no peaks. At a
/// full Opacity the red is drawn over the paint, as before.
#[test]
fn peaking_stays_under_an_adjustment_mask_that_does_not_show() {
    let Some((device, queue)) = device("peaking_stays_under_an_adjustment_mask_that_does_not_show")
    else {
        return;
    };
    let (w, h) = (128usize, 64usize);
    let image = faint_checker_and_ramp(w, h);
    let (vw, vh) = (w as u32, h as u32);
    let shot = |r: &mut Renderer, v: &View| {
        let t = r.render(vw, vh, v).0;
        r.read_back(&t).unwrap()
    };
    let magenta = [255u8, 0, 255, 255];
    let peaking = Some([1.0, 0.0, 1.0]);
    let mut renderer = Renderer::new(&device, &queue);
    renderer.upload(&Halves::from_image(&image, None));
    // A window on all of the picture's lightness: one everywhere.
    let all = Shape::Luminance {
        low: 0.0,
        high: 1.0,
        low_feather: 0.0,
        high_feather: 0.0,
    };
    let mut local = local_of(vec![(all, Mode::Add)]);
    // Its red at a fifth of a level: above zero, not seen.
    local.opacity = 0.2 / 255.0 / 0.6;
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    view.locals = vec![local];
    let bare = shot(&mut renderer, &view);
    view.show_mask = Some(0);
    let shown = shot(&mut renderer, &view);
    let most = differing(&shown, &bare)
        .iter()
        .map(|(.., p, q)| p.iter().zip(q).map(|(a, b)| a.abs_diff(*b)).max().unwrap())
        .max();
    assert!(
        most <= Some(1),
        "the mask's red is not seen: {most:?} levels"
    );
    view.peaking = peaking;
    let both = shot(&mut renderer, &view);
    view.show_mask = None;
    let peaks = shot(&mut renderer, &view);
    assert!(
        peaks
            .enumerate_pixels()
            .any(|(x, _, p)| p.0 == magenta && (x as usize) < w / 2),
        "the checker peaks"
    );
    let off = differing(&both, &peaks);
    assert!(
        off.is_empty(),
        "the peaks under the faint mask: {} differ, first {:?}",
        off.len(),
        off.first()
    );
    // At a full Opacity the red is seen, and drawn over the paint.
    view.locals[0].opacity = 1.0;
    view.show_mask = Some(0);
    let both = shot(&mut renderer, &view);
    view.peaking = None;
    let red = shot(&mut renderer, &view);
    assert!(
        red.pixels()
            .zip(bare.pixels())
            .all(|(r, b)| r.0[0] > b.0[0]),
        "the mask's red is seen everywhere"
    );
    let off = differing(&both, &red);
    assert!(
        off.is_empty(),
        "the red over the peaks: {} differ, first {:?}",
        off.len(),
        off.first()
    );
}

/// In the compare view each tile is measured on its own: the shader's
/// paint is the CPU's with a rectangle a tile.
#[test]
fn peaking_measures_each_compare_tile_on_its_own() {
    let Some((device, queue)) = device("peaking_measures_each_compare_tile_on_its_own") else {
        return;
    };
    let (w, h) = (160u32, 120u32);
    // One tile the checker at full contrast, the other at a tenth.
    let tile_picture = |contrast: f32| -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let v = if (x / 3 + y / 3) % 2 == 0 { 1.0 } else { -1.0 };
                let v = (128.0 + 100.0 * contrast * v * (x as f32 / w as f32)) as u8;
                [v, v, v, 255]
            })
            .collect()
    };
    let mut renderer = Renderer::new(&device, &queue);
    let loud = renderer.encoded_texture(w, h, &tile_picture(1.0));
    let soft = renderer.encoded_texture(w, h, &tile_picture(0.1));
    let (vw, vh) = (2 * w, h);
    let view = {
        let mut v = View::blank();
        v.center = (w as f32 / 2.0, h as f32 / 2.0);
        v.plane = (w as f32, h as f32);
        v.frame_size = (w as f32, h as f32);
        v
    };
    let tiles = [
        Tile {
            texture: &loud,
            full: (w, h),
            view: view.clone(),
            rect: (0, 0, w, h),
        },
        Tile {
            texture: &soft,
            full: (w, h),
            view: view.clone(),
            rect: (w, 0, w, h),
        },
    ];
    let off = renderer.render_encoded(vw, vh, [0.0; 3], &tiles, None);
    let off = renderer.read_back(&off).unwrap();
    let on = renderer.render_encoded(vw, vh, [0.0; 3], &tiles, Some([1.0, 0.0, 1.0]));
    let on = renderer.read_back(&on).unwrap();
    let base: Vec<[u8; 4]> = off.pixels().map(|p| p.0).collect();
    let rects: Vec<_> = tiles
        .iter()
        .filter_map(|t| shown_rect(&t.view, t.rect))
        .collect();
    let want = crate::peaking::reference(&base, vw, vh, &rects);
    let got: Vec<bool> = on
        .pixels()
        .zip(off.pixels())
        .map(|(a, b)| a != b && a.0 == [255, 0, 255, 255])
        .collect();
    assert_eq!(want.iter().zip(&got).filter(|(a, b)| a != b).count(), 0);
    let soft_painted = got
        .iter()
        .enumerate()
        .filter(|(i, g)| **g && *i as u32 % vw >= w)
        .count();
    assert!(soft_painted > 0, "the soft tile paints by its own top");
}

/// The rectangle a view's picture covers, a pixel in from its edges,
/// and none for a view of nothing.
#[test]
fn the_shown_rectangle_is_the_pictures() {
    let mut view = View::blank();
    view.zoom = 0.5;
    view.center = (100.0, 50.0);
    view.frame_size = (200.0, 100.0);
    // A 200 by 100 frame at half in a 300 by 100 target: 100 by 50,
    // centered.
    assert_eq!(
        shown_rect(&view, (0, 0, 300, 100)),
        Some([101, 26, 199, 74])
    );
    // In a tile, moved with it.
    assert_eq!(
        shown_rect(&view, (300, 0, 300, 100)),
        Some([401, 26, 499, 74])
    );
    // Zoomed past the target: the whole of it.
    view.zoom = 4.0;
    assert_eq!(shown_rect(&view, (0, 0, 300, 100)), Some([1, 1, 299, 99]));
    view.center = (-500.0, 50.0);
    assert_eq!(shown_rect(&view, (0, 0, 300, 100)), None);
}

/// What the peaking passes cost on this machine's GPU over a picture
/// at `GREYCARD_PEAKING_PICTURE` (a PNG, 24 megapixels for the notes)
/// in a 2560 by 1440 view, at Fit and at 1:1: each frame drawn and
/// waited for, plain, with the clipping paint, and with peaking.
#[test]
#[ignore = "a timing, not a test"]
fn timing_of_peaking() {
    let Some(path) = std::env::var_os("GREYCARD_PEAKING_PICTURE") else {
        return;
    };
    let Some((device, queue)) = device("timing_of_peaking") else {
        return;
    };
    let picture = image::open(path).unwrap().to_rgb32f();
    let (pw, ph) = picture.dimensions();
    let image = WorkingImage {
        width: pw as usize,
        height: ph as usize,
        data: picture.into_raw(),
    };
    let mut renderer = Renderer::new(&device, &queue);
    // Timed as the window draws, through the variants.
    renderer.set_variant_build(VariantBuild::AtOnce);
    renderer.upload(&Halves::from_image(&image, None));
    let (vw, vh) = (2560u32, 1440u32);
    for (name, zoom) in [
        ("Fit", (vw as f32 / pw as f32).min(vh as f32 / ph as f32)),
        ("1:1", 1.0),
    ] {
        let mut view = View::blank();
        view.zoom = zoom;
        view.center = (pw as f32 / 2.0, ph as f32 / 2.0);
        view.plane = (pw as f32, ph as f32);
        view.frame_size = (pw as f32, ph as f32);
        let mut time = |view: &mut View| {
            let mut spent = Vec::new();
            for k in 0..30 {
                // A new center each time, so each is a frame drawn.
                view.center.0 = pw as f32 / 2.0 + (k % 2) as f32;
                let t = std::time::Instant::now();
                renderer.render(vw, vh, view);
                crate::lost::poll(&device, gpu::PollType::wait_indefinitely()).unwrap();
                spent.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            spent.sort_by(f64::total_cmp);
            spent[spent.len() / 2]
        };
        let plain = time(&mut view);
        view.warn = Warn {
            shadows: true,
            highlights: true,
        };
        let clipping = time(&mut view);
        view.warn = Warn::default();
        view.peaking = Some([0.2, 1.0, 0.15]);
        let peaking = time(&mut view);
        view.warn = Warn {
            shadows: true,
            highlights: true,
        };
        let both = time(&mut view);
        println!(
            "{name}: a frame {plain:.2} ms, with the clipping paint {clipping:.2} ms, \
             with peaking {peaking:.2} ms, with both {both:.2} ms (medians of 30)"
        );
    }
}

/// A one-pixel checkerboard of two levels, `w` by `h`.
fn checkerboard(w: usize, h: usize, a: f32, b: f32) -> WorkingImage {
    WorkingImage {
        width: w,
        height: h,
        data: (0..w * h)
            .map(|i| (i % w + i / w).is_multiple_of(2))
            .flat_map(|even| [if even { a } else { b }; 3])
            .collect(),
    }
}

/// The whole of `image` drawn at `zoom` with `view`'s look into a
/// target its size times the zoom, read back as RGB bytes; `view`'s
/// center is an offset from the picture's.
fn drawn_at(renderer: &mut Renderer, image: &WorkingImage, zoom: f32, view: &View) -> Vec<u8> {
    let (w, h) = (image.width as f32, image.height as f32);
    let (tw, th) = ((w * zoom).round() as u32, (h * zoom).round() as u32);
    let v = View {
        zoom,
        center: (w / 2.0 + view.center.0, h / 2.0 + view.center.1),
        plane: (w, h),
        frame_size: (w, h),
        ..view.clone()
    };
    renderer.redraw = true;
    let target = renderer.render(tw, th, &v).0;
    let shown = renderer.read_back(&target).expect("read back");
    shown.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// The largest difference of two RGB pictures `width` across, in
/// levels, their last column and row left out.
fn worst_inside(a: &[u8], b: &[u8], width: usize) -> u8 {
    assert_eq!(a.len(), b.len());
    let rows = a.len() / (3 * width);
    (0..a.len())
        .filter(|i| i / 3 % width < width - 1 && i / (3 * width) < rows - 1)
        .map(|i| a[i].abs_diff(b[i]))
        .max()
        .unwrap_or(0)
}

/// A one-pixel checkerboard drawn at a quarter is its flat mean: the
/// picture, and the sharpen's plane beside it. One tap a pixel, as
/// the view drew it before, is a pixel of the board.
#[test]
fn a_checkerboard_at_a_quarter_is_its_flat_mean() {
    let Some((device, queue)) = device("the quarter's checkerboard") else {
        return;
    };
    let (w, h) = (256usize, 192usize);
    let board = checkerboard(w, h, 0.05, 0.45);
    let flat = WorkingImage {
        width: w,
        height: h,
        data: vec![0.25; w * h * 3],
    };
    let mut renderer = Renderer::new(&device, &queue);
    // A quarter of a source pixel off: on the board's corners each
    // bilinear tap would read a 2x2 mean by itself, and taps in the
    // wrong places would pass. Off them each tap weighs its four
    // pixels 9, 3, 3, and 1, and only the taps' spread makes the mean.
    // The last column and row reach past the edge, which clamps, so
    // they are left out.
    let view = View {
        center: (0.25, 0.25),
        ..View::blank()
    };
    renderer.upload(&Halves::from_image(&flat, None));
    let mean = drawn_at(&mut renderer, &flat, 0.25, &view);
    renderer.upload(&Halves::from_image(&board, None));
    let shown = drawn_at(&mut renderer, &board, 0.25, &view);
    let worst = worst_inside(&shown, &mean, w / 4);
    eprintln!("the board at a quarter: at most {worst} levels from its mean");
    assert!(
        worst <= 1,
        "the board at a quarter is {worst} levels off its mean"
    );
    renderer.most_taps = 1;
    let one = drawn_at(&mut renderer, &board, 0.25, &view);
    assert!(
        worst_inside(&one, &mean, w / 4) > 8,
        "one tap a pixel is the mean too"
    );
    renderer.most_taps = minify::MOST_TAPS;
    // The sharpen's delta as a board of plus and minus a stop: its
    // mean is nothing, so a mask's Sharpen at a quarter leaves the
    // flat picture as it is.
    renderer.upload(&Halves::from_image(&flat, None));
    let delta = greycard_render::detail::sharpen_delta(
        &(0..w * h)
            .map(|i| if (i % w + i / w) % 2 == 0 { 1.0 } else { -1.0 })
            .collect::<Vec<_>>(),
    );
    let planes = Arc::new(greycard_render::detail::DetailPlanes::sharpen_only(
        w, h, 1.0, delta,
    ));
    renderer.set_detail(Some(&planes));
    let mut edit = greycard_edit::Edit::default();
    edit.adjustments.push(everywhere(Look {
        detail: greycard_edit::Detail {
            sharpen: 1.0,
            ..Default::default()
        },
        ..Default::default()
    }));
    let locals: Vec<Local> = edit
        .adjustments
        .iter()
        .map(|a| Local::of(a, vec![None], None))
        .collect();
    let sharpened = View {
        locals,
        center: (0.25, 0.25),
        ..View::with_look(&edit)
    };
    let shown = drawn_at(&mut renderer, &flat, 0.25, &sharpened);
    renderer.most_taps = 1;
    let one = drawn_at(&mut renderer, &flat, 0.25, &sharpened);
    renderer.set_detail(None);
    let none = drawn_at(&mut renderer, &flat, 0.25, &sharpened);
    let worst = worst_inside(&shown, &none, w / 4);
    eprintln!("the sharpen's board at a quarter: at most {worst} levels from none");
    assert!(
        worst <= 1,
        "the sharpen's board at a quarter is {worst} levels off"
    );
    assert!(
        worst_inside(&one, &none, w / 4) > 4,
        "one tap of the plane is its mean too"
    );
}

/// A picture of fine noise over a ramp, `w` by `h`: detail at every
/// pixel for the taps to average.
fn fine_noise(w: usize, h: usize) -> WorkingImage {
    let hash = |x: usize, y: usize, c: usize| {
        let mut z = (x as u64) << 32 | (y as u64) << 8 | c as u64;
        z = (z ^ (z >> 33)).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        z = (z ^ (z >> 33)).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        ((z ^ (z >> 33)) >> 40) as f32 / (1u64 << 24) as f32
    };
    WorkingImage {
        width: w,
        height: h,
        data: (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let base = 0.05 + 0.4 * x as f32 / w as f32;
                [0, 1, 2].map(|c| base * (0.3 + 1.4 * hash(x, y, c)))
            })
            .collect(),
    }
}

/// A position, x and y.
type Point = (f32, f32);

/// The view's map from a target position to a position of the
/// texture, as the shader's `frame_at`, `source_of`, and `texel_at`
/// make it, for a `target` of that size; and the position in the
/// view's source, before the texture's turn, beside it.
fn texture_map(
    view: &View,
    target: (u32, u32),
    texture: (usize, usize),
) -> impl Fn(Point) -> (Point, Point) {
    let v = view.clone();
    let (tw, th) = (texture.0 as f32, texture.1 as f32);
    let image = if v.source_turn % 2 == 1 {
        (th, tw)
    } else {
        (tw, th)
    };
    move |(x, y)| {
        let q = (
            (x - target.0 as f32 / 2.0) / v.zoom + v.center.0,
            (y - target.1 as f32 / 2.0) / v.zoom + v.center.1,
        );
        // Drawn as blocks, the center of the picture pixel there, and
        // with nothing resampled, of the source pixel that falls in.
        let past = magnify::blocked(v.zoom, v.pixel, v.blocks);
        let q = if past { magnify::snap(q, v.pixel) } else { q };
        let r0 = (
            v.frame_origin.0 + q.0 - v.plane.0 / 2.0,
            v.frame_origin.1 + q.1 - v.plane.1 / 2.0,
        );
        let d = (1.0 + v.persp[0] * r0.0 + v.persp[1] * r0.1).max(1e-4);
        let r = (r0.0 / d, r0.1 / d);
        let [m0, m1] = v.matrix;
        let at = (
            image.0 / 2.0 + m0[0] * r.0 + m0[1] * r.1,
            image.1 / 2.0 + m1[0] * r.0 + m1[1] * r.1,
        );
        let at = if past && !v.cubic {
            magnify::whole(at, v.pixel)
        } else {
            at
        };
        let tex = match v.source_turn % 4 {
            1 => (at.1, image.0 - at.0),
            2 => (image.0 - at.0, image.1 - at.1),
            3 => (image.1 - at.1, at.0),
            _ => at,
        };
        (tex, at)
    }
}

/// How far the shader's draw of `image` through `view` into a
/// `target` is from the reference's: `minify::footprint_mean` of the
/// picture as the GPU holds it, at the taps the zoom takes, drawn at
/// 1:1 with `look`, which must read each pixel alone (no mixer, no
/// range mask, no vignette), so the difference is the sampling's.
/// Over the pixels whose footprint is well inside the source: the
/// largest difference in levels, the mean, one tap's mean for scale,
/// and how many pixels.
fn against_reference(
    renderer: &mut Renderer,
    image: &WorkingImage,
    view: &View,
    look: &View,
    target: (u32, u32),
) -> (u8, f64, f64, usize) {
    let (tw, th) = target;
    renderer.upload(&Halves::from_image(image, None));
    renderer.most_taps = minify::MOST_TAPS;
    renderer.redraw = true;
    let t = renderer.render(tw, th, view).0;
    let shown = renderer.read_back(&t).expect("read back");
    renderer.most_taps = 1;
    renderer.redraw = true;
    let t = renderer.render(tw, th, view).0;
    let one = renderer.read_back(&t).expect("read back");
    renderer.most_taps = minify::MOST_TAPS;
    let seen = WorkingImage {
        width: image.width,
        height: image.height,
        data: image
            .data
            .iter()
            .map(|v| half::f16::from_f32(*v).to_f32())
            .collect(),
    };
    let map = texture_map(view, target, (image.width, image.height));
    let n = minify::taps(view.zoom);
    let mean = WorkingImage {
        width: tw as usize,
        height: th as usize,
        data: (0..tw * th)
            .flat_map(|i| {
                let at = ((i % tw) as f32 + 0.5, (i / tw) as f32 + 0.5);
                minify::footprint_mean(&seen, at, n, |p| map(p).0)
            })
            .collect(),
    };
    renderer.upload(&Halves::from_image(&mean, None));
    let reference = drawn_at(renderer, &mean, 1.0, look);
    let (sw, sh) = if view.source_turn % 2 == 1 {
        (image.height as f32, image.width as f32)
    } else {
        (image.width as f32, image.height as f32)
    };
    // Generous: a perspective stretches the footprint on one side.
    let reach = 1.0 / view.zoom.min(1.0) + 2.0;
    let (mut worst, mut sum, mut one_sum, mut pixels) = (0u8, 0u64, 0u64, 0usize);
    for y in 0..th {
        for x in 0..tw {
            let (_, (sx, sy)) = map((x as f32 + 0.5, y as f32 + 0.5));
            if sx < reach || sy < reach || sx > sw - reach || sy > sh - reach {
                continue;
            }
            pixels += 1;
            for k in 0..3 {
                let r = reference[(y * tw + x) as usize * 3 + k];
                let d = shown.get_pixel(x, y)[k].abs_diff(r);
                worst = worst.max(d);
                sum += u64::from(d);
                one_sum += u64::from(one.get_pixel(x, y)[k].abs_diff(r));
            }
        }
    }
    let channels = 3.0 * pixels as f64;
    (
        worst,
        sum as f64 / channels,
        one_sum as f64 / channels,
        pixels,
    )
}

/// The look the reference checks draw with: exposure, contrast, and
/// the curve, all read per pixel.
fn per_pixel_look() -> View {
    let mut look = View::blank();
    look.light.exposure = 0.7;
    look.light.tone.contrast = 1.3;
    look
}

/// At 1:1 and above the view is the single bilinear tap at the
/// pixel's center, by default at 125% and 200% too, and with the
/// blocks asked for at 200% the center of the picture pixel there but
/// at 125% still the pixel's own (`magnify::blocked`), against the
/// reference's one tap there: straight at
/// 1:1, where the tap lands on a texel's center and the two are the
/// same bytes, and at 1:1 and at 2 turned between pixels. Turned, a
/// card's sampler weighs the tap with 8-bit sub-texel precision, so
/// one tap between two texels of contrasting value can land 11 levels
/// from the CPU's float tap (measured on a GeForce; lavapipe is within
/// one), and the bound there is the sampler's, with the mean tight.
#[test]
fn at_1_to_1_and_above_the_view_is_the_single_tap() {
    let Some((device, queue)) = device("the single tap at 1:1") else {
        return;
    };
    let image = fine_noise(480, 320);
    let (w, h) = (image.width as f32, image.height as f32);
    let look = per_pixel_look();
    let mut renderer = Renderer::new(&device, &queue);
    for (zoom, turn, blocks, target) in [
        (1.0f32, 0.0f32, false, (480u32, 320u32)),
        (1.0, 0.1, false, (400, 260)),
        (1.25, 0.0, false, (400, 260)),
        (2.0, 0.0, false, (400, 260)),
        (2.0, 0.2, false, (400, 260)),
        (1.25, 0.0, true, (400, 260)),
        (2.0, 0.0, true, (400, 260)),
        (2.0, 0.2, true, (400, 260)),
    ] {
        assert_eq!(minify::taps(zoom), 1);
        let (s, c) = turn.sin_cos();
        let view = View {
            zoom,
            blocks,
            center: (w / 2.0, h / 2.0),
            plane: (w, h),
            frame_size: (w, h),
            matrix: [[c, -s], [s, c]],
            ..look.clone()
        };
        let (worst, mean, _, pixels) =
            against_reference(&mut renderer, &image, &view, &look, target);
        let what = format!("{zoom}, turned {turn}, blocks {blocks}");
        eprintln!(
            "one tap at {what}: at most {worst} levels from the reference, \
             {mean:.3} on average, over {pixels} pixels"
        );
        assert!(
            pixels > (target.0 * target.1 / 2) as usize,
            "too few pixels inside"
        );
        if turn == 0.0 && zoom == 1.0 {
            assert_eq!(worst, 0, "{what}: the tap is not the texel");
        }
        assert!(worst <= 16, "{worst} levels off at {what}");
        assert!(mean < 0.3, "{mean} levels off on average at {what}");
    }
}

/// Below 1:1 the shader is its reference, `minify::footprint_mean`:
/// fine noise at 0.3 turned a little between pixels, and again with a
/// perspective and the texture a quarter turn behind, against the
/// reference's mean of it drawn at 1:1 with the same look.
#[test]
fn below_1_to_1_the_shader_is_its_reference() {
    let Some((device, queue)) = device("the taps' reference check") else {
        return;
    };
    let image = fine_noise(480, 320);
    let look = per_pixel_look();
    let mut renderer = Renderer::new(&device, &queue);
    let zoom = 0.3f32;
    let (s, c) = 0.05f32.sin_cos();
    // The view's source is the texture stood on end for the lagging
    // turn.
    let cases = [
        (
            "turned",
            0u8,
            [0.0f32, 0.0f32],
            (480.0f32, 320.0f32),
            (144u32, 96u32),
        ),
        (
            "in perspective, a quarter behind",
            1,
            [3e-4, -2e-4],
            (320.0, 480.0),
            (96, 144),
        ),
        (
            "in perspective, three quarters behind",
            3,
            [-2e-4, 3e-4],
            (320.0, 480.0),
            (96, 144),
        ),
    ];
    for (what, lag, persp, (w, h), target) in cases {
        let view = View {
            zoom,
            center: (w / 2.0, h / 2.0),
            plane: (w, h),
            frame_size: (w, h),
            matrix: [[c, -s], [s, c]],
            persp,
            source_turn: lag,
            ..look.clone()
        };
        let (worst, mean, one, pixels) =
            against_reference(&mut renderer, &image, &view, &look, target);
        let n = minify::taps(zoom);
        eprintln!(
            "{n} taps a side at {zoom}, {what}: at most {worst} levels from the reference, \
             {mean:.3} on average; one tap {one:.2} on average; {pixels} pixels"
        );
        assert!(
            pixels > (target.0 * target.1 / 2) as usize,
            "{what}: too few pixels inside"
        );
        assert!(
            worst <= 2,
            "{what}: the taps are {worst} levels off their reference"
        );
        assert!(
            mean < 0.3,
            "{what}: the taps are {mean} levels off on average"
        );
        assert!(
            one > 4.0 * mean.max(0.25),
            "{what}: one tap is as near: {one}"
        );
    }
}

/// How much softer the view's mean is than the export's Lanczos3, at
/// a quarter and a third: what each keeps of a grating at half the
/// view's own limit, and how far apart the two are on fine noise, in
/// encoded levels. Printed, for the notes.
#[test]
#[ignore = "a measurement"]
fn the_taps_against_the_exports_resize() {
    let encode = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let e = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        e * 255.0
    };
    for (w, out) in [(1024usize, 256usize), (1200, 396)] {
        let zoom = out as f32 / w as f32;
        let n = minify::taps(zoom);
        let to_source = |(x, y): (f32, f32)| (x / zoom, y / zoom);
        let h = w / 2;
        let oh = (h as f32 * zoom).round() as usize;
        let ours = |image: &WorkingImage| -> Vec<f32> {
            (0..out * oh)
                .map(|i| {
                    let at = ((i % out) as f32 + 0.5, (i / out) as f32 + 0.5);
                    minify::footprint_mean(image, at, n, to_source)[0]
                })
                .collect()
        };
        let theirs = |image: &WorkingImage| -> Vec<f32> {
            greycard_render::export::fit_exact(image, out as u32, oh as u32)
                .expect("a resize")
                .data
                .chunks(3)
                .map(|p| p[0])
                .collect()
        };
        // A grating at half the view's limit, a quarter cycle a target
        // pixel: the swing each keeps, away from the edges.
        let f = zoom / 4.0;
        let grating = WorkingImage {
            width: w,
            height: h,
            data: (0..w * h)
                .flat_map(|i| {
                    let x = (i % w) as f32;
                    [0.5 + 0.4 * (std::f32::consts::TAU * f * x).cos(); 3]
                })
                .collect(),
        };
        let swing = |v: &[f32]| {
            let row = &v[(oh / 2) * out + 8..(oh / 2) * out + out - 8];
            let (lo, hi) = row
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, h), x| {
                    (l.min(*x), h.max(*x))
                });
            (hi - lo) / 0.8
        };
        let (kept_ours, kept_theirs) = (swing(&ours(&grating)), swing(&theirs(&grating)));
        // Fine noise: the mean difference, and each one's own spread
        // about its local level, in encoded levels.
        let noise = fine_noise(w, h);
        let (a, b) = (ours(&noise), theirs(&noise));
        let inside = |i: &usize| {
            let (x, y) = (i % out, i / out);
            x >= 4 && y >= 4 && x < out - 4 && y < oh - 4
        };
        let idx: Vec<usize> = (0..out * oh).filter(inside).collect();
        let apart = idx
            .iter()
            .map(|&i| (encode(a[i]) - encode(b[i])).abs() as f64)
            .sum::<f64>()
            / idx.len() as f64;
        let spread = |v: &[f32]| {
            idx.iter()
                .map(|&i| {
                    let local = (v[i - 1] + v[i + 1] + v[i - out] + v[i + out]) / 4.0;
                    (encode(v[i]) - encode(local)).powi(2) as f64
                })
                .sum::<f64>()
                .sqrt()
                / (idx.len() as f64).sqrt()
        };
        eprintln!(
            "at {zoom:.3} ({n} taps a side): a grating at half the view's limit keeps {:.0}% \
             through the taps, {:.0}% through Lanczos3; on fine noise the two are {apart:.2} \
             levels apart on average, the detail {:.2} against {:.2} levels (RMS about the \
             local mean)",
            100.0 * kept_ours,
            100.0 * kept_theirs,
            spread(&a),
            spread(&b)
        );
    }
}

/// The histogram where the curves take the picture in, as
/// `histogram_at` reads it back: its call again until a read back
/// lands with none behind it.
fn tapped_bins(renderer: &mut Renderer, view: &View, tap: Tap) -> Vec<u32> {
    let mut last = None;
    for _ in 0..100 {
        let (bins, in_flight) = renderer.histogram_at(view, tap, None);
        if let Some(bins) = bins {
            last = Some(bins.to_vec());
        }
        if !in_flight && let Some(bins) = last.take() {
            return bins;
        }
        let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    }
    panic!("the tapped histogram's read back never landed");
}

/// A strong master curve: the shadows lifted hard.
fn strong_curve() -> CurveLut {
    let curves = greycard_edit::Curves {
        rgb: vec![[0.0, 0.0], [0.2, 0.55], [0.6, 0.92], [1.0, 1.0]],
        ..Default::default()
    };
    curves.bake()
}

/// The field, uploaded, and a view of all of it.
fn field_view(renderer: &mut Renderer) -> View {
    let image = field();
    let (w, h) = (image.width, image.height);
    renderer.upload(&Halves::from_image(&image, None));
    let mut view = View::blank();
    view.center = (w as f32 / 2.0, h as f32 / 2.0);
    view.plane = (w as f32, h as f32);
    view.frame_size = (w as f32, h as f32);
    view
}

/// Where nothing follows the curves (a picture already rendered, which
/// the gamut op leaves alone inside its output; no look table, the
/// export space the working space, no grain, no output sharpen) and the
/// curves do
/// nothing, the histogram where they take the picture in is the
/// scopes' own, at either tap: the same picture binned, short of a
/// level's rounding in the encode and decode about the curve. So the
/// tap reads what the scopes, which are checked against the CPU's
/// reference, read there.
#[test]
fn the_histogram_before_the_curves_is_the_scopes_where_nothing_follows() {
    let Some((device, queue)) = device("the tapped histogram's check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.set_output([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    // A picture already rendered: the gamut op leaves its colors inside
    // its own output alone, where a scene's rail under sRGB's top would
    // follow the curves into the working space too.
    let view = View {
        source: Source::Display,
        ..field_view(&mut renderer)
    };
    let scopes = gpu_bins(&mut renderer, &view, Scope::Rgb, None)[..scope::HIST].to_vec();
    let total: u32 = scopes.iter().sum();
    for tap in [Tap::BeforeCurves, Tap::BeforeGlobalCurves] {
        let tapped = tapped_bins(&mut renderer, &view, tap);
        assert_eq!(tapped.len(), scope::HIST);
        assert_eq!(tapped.iter().sum::<u32>(), total, "{tap:?}: every pixel");
        let apart: u32 = tapped
            .iter()
            .zip(&scopes)
            .map(|(a, b)| a.abs_diff(*b))
            .sum();
        eprintln!("{tap:?}: {apart} of {total} counts apart from the scopes'");
        assert!(apart <= total / 500, "{tap:?}: {apart} of {total} apart");
    }
}

/// The histogram before the curves stays where it is while the curves
/// move, and dispatches nothing for them: the global curve is past
/// either tap, and a local's is past the one before every curve. The
/// global curves' tap takes in what the locals' curves make of the
/// picture where their masks are.
#[test]
fn the_histogram_before_the_curves_is_unmoved_by_them() {
    let Some((device, queue)) = device("the tapped histogram's curves check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    view.locals = vec![local_of(vec![(
        Shape::Linear {
            from: [0.2, 0.0],
            to: [0.8, 0.0],
        },
        Mode::Add,
    )])];
    let (w, h) = (view.frame_size.0 as u32, view.frame_size.1 as u32);
    let _ = renderer.render(w, h, &view);
    let before = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    let global = tapped_bins(&mut renderer, &view, Tap::BeforeGlobalCurves);
    // No local's curve acts yet: the same, short of a level's rounding
    // where the local's line adds its nothing (lavapipe rounds a few
    // pixels over; the cards here none).
    let total: u32 = before.iter().sum();
    let apart: u32 = before
        .iter()
        .zip(&global)
        .map(|(a, b)| a.abs_diff(*b))
        .sum();
    eprintln!("no local's curve: {apart} of {total} counts apart");
    assert!(apart <= total / 1000, "{apart} of {total} apart");
    let scopes = gpu_bins(&mut renderer, &view, Scope::Rgb, None);

    // The global curve: neither tap sends a thing, and the scopes move.
    let mut curved = view.clone();
    curved.curves = strong_curve();
    for tap in [Tap::BeforeCurves, Tap::BeforeGlobalCurves] {
        let _ = tapped_bins(&mut renderer, &view, tap);
        let (bins, in_flight) = renderer.histogram_at(&curved, tap, None);
        assert!(
            bins.is_none() && !in_flight,
            "{tap:?}: sent for the global curve"
        );
    }
    assert_ne!(
        gpu_bins(&mut renderer, &curved, Scope::Rgb, None),
        scopes,
        "the scopes follow the curve"
    );

    // The local's curve: before every curve nothing is sent; the
    // global curves' tap takes it in, lifted where the mask is.
    curved.locals[0].baked.curves = strong_curve();
    let _ = renderer.render(w, h, &curved);
    let _ = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    let (bins, in_flight) = renderer.histogram_at(&curved, Tap::BeforeCurves, None);
    assert!(bins.is_none() && !in_flight, "sent for a local's curve");
    let after_local = tapped_bins(&mut renderer, &curved, Tap::BeforeGlobalCurves);
    assert_ne!(
        after_local, before,
        "the local's curve is before the global's"
    );
    let above = |bins: &[u32]| -> u32 {
        (0..3)
            .map(|c| bins[c * 256 + 128..c * 256 + 256].iter().sum::<u32>())
            .sum()
    };
    assert!(above(&after_local) > above(&before), "not lifted");
}

/// A tapped read back whose map callback wgpu dropped is let go and
/// made again, as the scopes' is
/// (`a_lost_scopes_read_back_is_made_again`).
#[test]
fn a_lost_tapped_read_back_is_made_again() {
    let Some((device, queue)) = device("the lost tapped read back's check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    let first = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    view.light.exposure = 0.5;
    let (_, in_flight) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(in_flight, "a read back under way");
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let (tx, rx) = std::sync::mpsc::channel();
    drop(tx);
    renderer.scopes.tap.in_flight = Some(rx);
    let (bins, in_flight) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(bins.is_none(), "nothing read from the lost one");
    assert!(in_flight, "made again");
    let again = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    assert_ne!(again, first, "the bins of the brighter edit");
    let (_, in_flight) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(!in_flight, "idle once it has landed");
}

/// Bins taken of the last frame and landing after another is opened
/// are let go by the tap: a new frame's curve never stands over the
/// last frame's histogram, and its own follows. The scopes show them,
/// as they always have: they are of the picture on screen.
#[test]
fn bins_of_another_picture_are_let_go() {
    let Some((device, queue)) = device("the stale bins' check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let view = field_view(&mut renderer);
    let tapped = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    let _ = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    let mut darker = field();
    for v in &mut darker.data {
        *v *= 0.25;
    }
    let mut edited = view.clone();
    edited.light.exposure = 0.3;
    let (_, scopes_out) = renderer.analyze(&edited, Scope::Rgb, None);
    let (_, tap_out) = renderer.histogram_at(&edited, Tap::BeforeCurves, None);
    assert!(scopes_out && tap_out, "both sent for the edit");
    renderer.another_picture();
    renderer.upload(&Halves::from_image(&darker, None));
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let (bins, _) = renderer.analyze(&edited, Scope::Rgb, None);
    assert!(bins.is_some(), "the scopes let go of what they read");
    let (bins, in_flight) = renderer.histogram_at(&edited, Tap::BeforeCurves, None);
    assert!(bins.is_none(), "the tap showed the last frame's bins");
    assert!(in_flight, "the tap sent for the new frame");
    assert_ne!(
        tapped_bins(&mut renderer, &edited, Tap::BeforeCurves),
        tapped
    );
}

/// Another frame opened, its develop not yet in: the source is still
/// the last frame's, so the tap sends nothing over it, and a read back
/// on its way is let go when it lands. Once the new frame's develop
/// comes in, the tap sends for it, and that is what it shows.
#[test]
fn nothing_is_tapped_over_the_last_frame_before_its_develop() {
    let Some((device, queue)) = device("the waiting frame's check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let view = field_view(&mut renderer);
    let before = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    let mut edited = view.clone();
    edited.light.exposure = 0.3;
    let (_, out) = renderer.histogram_at(&edited, Tap::BeforeCurves, None);
    assert!(out, "sent for the edit");
    renderer.another_picture();
    // The window draws its next frames before the develop lands.
    for _ in 0..3 {
        let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
        let (bins, out) = renderer.histogram_at(&edited, Tap::BeforeCurves, None);
        assert!(
            bins.is_none(),
            "the last frame's bins drawn behind the new one's curve"
        );
        assert!(!out, "sent over the last frame's source");
        let mut moved = edited.clone();
        moved.light.exposure = 0.6;
        let (bins, out) = renderer.histogram_at(&moved, Tap::BeforeCurves, None);
        assert!(
            bins.is_none() && !out,
            "sent for an edit over the last frame's source"
        );
    }
    let mut darker = field();
    for v in &mut darker.data {
        *v *= 0.25;
    }
    renderer.upload(&Halves::from_image(&darker, None));
    let after = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    assert_ne!(after, before, "the new frame's own histogram");
}

/// A tapped analysis leaves the viewport's output-sharpen targets as
/// they are: its view has the sharpen off only because it stops
/// before it, and letting them go would have the next viewport draw
/// make them again at full size.
#[test]
fn a_tapped_histogram_keeps_the_output_sharpens_targets() {
    let Some((device, queue)) = device("the sharpen targets' tap check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    view.output_sharpen.amount = 1.0;
    let (w, h) = (view.frame_size.0 as u32, view.frame_size.1 as u32);
    let _ = renderer.render(w, h, &view);
    let kept = renderer.osharp.kept();
    assert!(!kept.is_empty(), "the viewport keeps its targets");
    let (_, out) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(out, "the tap sent");
    assert_eq!(renderer.osharp.kept(), kept);
}

/// A stream of develops of the same frame, each landing before the
/// last analysis's read back, holds nothing back: the scopes show
/// each read back as it lands and send again for the next.
#[test]
fn a_stream_of_develops_still_shows_the_scopes() {
    let Some((device, queue)) = device("the develop stream's check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    let image = field();
    let halves = Halves::from_image(&image, None);
    let _ = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    let mut shown = 0;
    for i in 0..6 {
        view.light.exposure = 0.05 * (i + 1) as f32;
        let (bins, _) = renderer.analyze(&view, Scope::Rgb, None);
        shown += usize::from(bins.is_some());
        // The next develop lands before this read back is collected.
        renderer.upload(&halves);
        let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    }
    let (bins, _) = renderer.analyze(&view, Scope::Rgb, None);
    shown += usize::from(bins.is_some());
    assert!(shown >= 5, "{shown} of 7 read backs shown under the stream");
}

/// Bins taken at another tap, or under another weighing, are another
/// editor's histogram: switching between the global look's editor and
/// a mask's draws none of them, and the new one's follows.
#[test]
fn bins_of_another_tap_are_let_go() {
    let Some((device, queue)) = device("the tap switch's check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let view = field_view(&mut renderer);
    let _ = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    let mut edited = view.clone();
    edited.light.exposure = 0.4;
    let (_, out) = renderer.histogram_at(&edited, Tap::BeforeCurves, None);
    assert!(out);
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let (bins, out) = renderer.histogram_at(&edited, Tap::AfterCurves, None);
    assert!(bins.is_none(), "drew the other tap's bins");
    assert!(out, "sent for its own");
    let _ = tapped_bins(&mut renderer, &edited, Tap::AfterCurves);
}

/// A tapped histogram let go while its read back is out (the editor
/// hidden) draws nothing of it when it is wanted again: it sends
/// afresh and that one is what shows.
#[test]
fn a_histogram_let_go_draws_nothing_taken_before() {
    let Some((device, queue)) = device("the let-go check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    let _ = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    view.light.exposure = 0.4;
    let (_, out) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(out);
    renderer.let_histogram_go();
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    view.light.exposure = 0.8;
    let (bins, out) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(bins.is_none(), "drew bins taken before it was let go");
    assert!(out, "sent afresh");
}

/// The taps stop where the curves take the picture in: a look table,
/// another export space, and grain, all past them, leave the tapped
/// bins as they are with those off, at every tap, while they move the
/// scopes'. Each renderer is fresh, so nothing is carried over.
#[test]
fn the_histogram_before_the_curves_ignores_what_follows() {
    let Some((device, queue)) = device("the tap's stop check") else {
        return;
    };
    let look = lut::Look::new(look_tables()[0].clone(), 1.0).expect("a look");
    let p3 = greycard_render::export::Space::DisplayP3.matrix();
    for tap in [Tap::BeforeCurves, Tap::BeforeGlobalCurves, Tap::AfterCurves] {
        let mut plain = Renderer::new(&device, &queue);
        let view = field_view(&mut plain);
        let bare = tapped_bins(&mut plain, &view, tap);
        let bare_scopes = gpu_bins(&mut plain, &view, Scope::Rgb, None);
        let mut followed = Renderer::new(&device, &queue);
        let mut view = field_view(&mut followed);
        followed.set_look(Some(&look));
        followed.set_output(p3);
        view.grain = Grain {
            amount: 0.8,
            ..Grain::default()
        };
        let tapped = tapped_bins(&mut followed, &view, tap);
        let scopes = gpu_bins(&mut followed, &view, Scope::Rgb, None);
        assert_ne!(scopes, bare_scopes, "{tap:?}: the scopes did not move");
        let total: u32 = bare.iter().sum();
        let apart: u32 = tapped.iter().zip(&bare).map(|(a, b)| a.abs_diff(*b)).sum();
        eprintln!("{tap:?}: {apart} of {total} counts apart with what follows on");
        assert!(apart <= total / 1000, "{tap:?}: {apart} of {total} apart");
        assert_ne!(
            tapped,
            scopes[..scope::HIST].to_vec(),
            "{tap:?}: the scopes' bins"
        );
    }
}

/// What follows the curves sends no tapped analysis: the grain and
/// the output sharpen in the view, a look table, and another export
/// space. The scopes, which read past them, send one for each.
#[test]
fn what_follows_the_curves_sends_no_tapped_histogram() {
    let Some((device, queue)) = device("the tap's key check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let mut view = field_view(&mut renderer);
    let look = lut::Look::new(look_tables()[0].clone(), 1.0).expect("a look");
    type Change<'a> = &'a dyn Fn(&mut Renderer, &mut View);
    let changes: [(&str, Change); 4] = [
        ("grain", &|_, v| v.grain.amount = 0.6),
        ("output sharpen", &|_, v| v.output_sharpen.amount = 1.0),
        ("look table", &|r, _| r.set_look(Some(&look))),
        ("export space", &|r, _| {
            r.set_output(greycard_render::export::Space::DisplayP3.matrix())
        }),
    ];
    for (what, change) in changes {
        // Both read backs landed and nothing more to send.
        for _ in 0..100 {
            let (_, a) = renderer.histogram_at(&view, Tap::BeforeGlobalCurves, None);
            let (_, b) = renderer.analyze(&view, Scope::Rgb, None);
            if !a && !b {
                break;
            }
            let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
        }
        change(&mut renderer, &mut view);
        let (bins, out) = renderer.histogram_at(&view, Tap::BeforeGlobalCurves, None);
        assert!(bins.is_none() && !out, "the tap sent for the {what}");
        let (_, out) = renderer.analyze(&view, Scope::Rgb, None);
        assert!(out, "the scopes sent nothing for the {what}");
    }
}

/// The global curves' tap against the scopes, which are checked
/// against the CPU's reference: with nothing past the global curves
/// (a picture already rendered, no global curve, the export space the
/// working space, no look table, no grain), the scopes read what that tap reads, a local's
/// strong curve in both. And past every point curve, with a strong
/// global curve and nothing past it, the last tap reads what the
/// scopes read; a color curve, past it, sends nothing.
#[test]
fn the_curve_taps_are_the_scopes_where_nothing_follows_them() {
    let Some((device, queue)) = device("the taps' reference check") else {
        return;
    };
    let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let apart = |a: &[u32], b: &[u32]| -> (u32, u32) {
        let total: u32 = b.iter().sum();
        (a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).sum(), total)
    };
    let mut renderer = Renderer::new(&device, &queue);
    renderer.set_output(identity);
    // A picture already rendered, as the histogram's check above.
    let mut view = View {
        source: Source::Display,
        ..field_view(&mut renderer)
    };
    let mut local = local_of(vec![(
        Shape::Linear {
            from: [0.2, 0.0],
            to: [0.8, 0.0],
        },
        Mode::Add,
    )]);
    local.baked.curves = strong_curve();
    view.locals = vec![local];
    let (w, h) = (view.frame_size.0 as u32, view.frame_size.1 as u32);
    let _ = renderer.render(w, h, &view);
    let global_in = tapped_bins(&mut renderer, &view, Tap::BeforeGlobalCurves);
    let scopes = gpu_bins(&mut renderer, &view, Scope::Rgb, None)[..scope::HIST].to_vec();
    let (d, total) = apart(&global_in, &scopes);
    eprintln!("the global curves' tap: {d} of {total} counts apart from the scopes'");
    assert!(d <= total / 500, "{d} of {total}");
    assert_ne!(
        global_in,
        tapped_bins(&mut renderer, &view, Tap::BeforeCurves),
        "the local's curve acts"
    );

    view.curves = strong_curve();
    let after = tapped_bins(&mut renderer, &view, Tap::AfterCurves);
    let scopes = gpu_bins(&mut renderer, &view, Scope::Rgb, None)[..scope::HIST].to_vec();
    let (d, total) = apart(&after, &scopes);
    eprintln!("past every point curve: {d} of {total} counts apart from the scopes'");
    assert!(d <= total / 500, "{d} of {total}");
    assert_ne!(
        after, global_in,
        "the global curve acts before the last tap"
    );
    let shifted = greycard_edit::Curves {
        red_green: vec![[0.0, 0.8], [1.0, 0.8]],
        ..Default::default()
    };
    let mut colored = view.clone();
    let mut lut = shifted.bake();
    lut.tone = view.curves.tone;
    colored.curves = lut;
    let (bins, out) = renderer.histogram_at(&colored, Tap::AfterCurves, None);
    assert!(
        bins.is_none() && !out,
        "the last tap sent for a color curve"
    );
    assert_ne!(
        gpu_bins(&mut renderer, &colored, Scope::Rgb, None)[..scope::HIST].to_vec(),
        scopes,
        "the scopes follow the color curve"
    );
}

/// A change to the image under both read backs sends each once: the
/// tap does not send again while the scopes' read back is still out,
/// as it did when it took the change from the scopes' own flag.
#[test]
fn an_image_change_sends_each_read_back_once() {
    let Some((device, queue)) = device("the read backs' change check") else {
        return;
    };
    let mut renderer = Renderer::new(&device, &queue);
    let view = field_view(&mut renderer);
    let _ = gpu_bins(&mut renderer, &view, Scope::Rgb, None);
    let _ = tapped_bins(&mut renderer, &view, Tap::BeforeCurves);
    renderer.scopes.image_changed();
    let (_, scopes_out) = renderer.analyze(&view, Scope::Rgb, None);
    assert!(scopes_out, "the scopes sent for the change");
    let (_, tap_out) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(tap_out, "the tap sent for the change");
    // The tap's lands; the scopes' is left out, uncollected.
    let _ = renderer.device.poll(gpu::PollType::wait_indefinitely());
    let (bins, in_flight) = renderer.histogram_at(&view, Tap::BeforeCurves, None);
    assert!(bins.is_some(), "the tap's landed");
    assert!(!in_flight, "the tap sent again for the same change");
    assert!(renderer.scopes.main.in_flight.is_some());
}

/// A NaN, an infinity either way, a channel past a half float's
/// largest, and channels under zero, each alone in a flat field, render
/// on the GPU what the CPU renders of them, and nothing of them reaches
/// the pixels beside them: at 1:1, through the cubic, minified, and
/// magnified. Before the picture was let in finite (`image::admit`),
/// the GPU drew the first four black where the CPU drew a NaN as a
/// color, and its texture filter took the black to the neighbors.
#[test]
fn a_samples_not_finite_and_under_zero_render_as_the_cpus_and_stay_put() {
    let Some((device, queue)) = device("the non-finite samples' check") else {
        return;
    };
    let (w, h) = (10usize, 10usize);
    let base = [0.05f32, 0.12, 0.3];
    let odd: [[f32; 3]; 8] = [
        [f32::NAN, 0.12, 0.3],
        [f32::INFINITY, 0.12, 0.3],
        [f32::NEG_INFINITY, 0.12, 0.3],
        [0.05, f32::NAN, f32::INFINITY],
        [1e6, 0.12, 0.3],
        [-0.05, 0.12, 0.3],
        [-2.0, 0.5, 0.3],
        [-0.05, -0.02, -0.01],
    ];
    let to_out = greycard_render::export::Space::Srgb.matrix();
    let (bx, by) = (5usize, 5usize);
    let mut worst = (0.0f32, String::new());
    for v in odd {
        let mut data = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(if (x, y) == (bx, by) { &v } else { &base });
            }
        }
        let image = WorkingImage {
            width: w,
            height: h,
            data,
        };
        let mut renderer = Renderer::new(&device, &queue);
        renderer.upload(&Halves::from_image(&image, None));
        let halved =
            |c: [f32; 3]| c.map(|v| half::f16::from_f32(greycard_core::image::admit(v)).to_f32());
        for curve in [
            greycard_edit::DisplayCurve::Channels,
            greycard_edit::DisplayCurve::Agx,
        ] {
            for (contrast, whites) in [(1.0f32, 0.0f32), (1.4, -1.0)] {
                let mut edit = greycard_edit::Edit {
                    display_curve: curve,
                    ..Default::default()
                };
                edit.light.tone.contrast = contrast;
                edit.light.tone.whites = whites;
                let global = Baked::global(&edit, Source::SCENE);
                let cpu = |c: [f32; 3]| {
                    greycard_render::finish::finish_pixel(halved(c), &global, &[], &to_out)
                };
                let (want_odd, want_base) = (cpu(v), cpu(base));
                for (cubic, zoom) in [(false, 1.0f32), (true, 1.0), (false, 0.5), (true, 2.0)] {
                    let view = View {
                        center: (w as f32 / 2.0, h as f32 / 2.0),
                        plane: (w as f32, h as f32),
                        frame_size: (w as f32, h as f32),
                        cubic,
                        zoom,
                        ..View::with_look(&edit)
                    };
                    let (tw, th) = ((w as f32 * zoom) as u32, (h as f32 * zoom) as u32);
                    let target = renderer.render(tw, th, &view).0;
                    let shown = renderer.read_back(&target).expect("read back");
                    for ty in 0..th {
                        for tx in 0..tw {
                            // The source pixel under this one; minified,
                            // the two by two block's corner.
                            let (sx, sy) =
                                ((tx as f32 / zoom) as usize, (ty as f32 / zoom) as usize);
                            let reach = if cubic { 2 } else { 1 };
                            let near = sx.abs_diff(bx).max(sy.abs_diff(by));
                            let want = if (sx, sy) == (bx, by) && !cubic && zoom == 1.0 {
                                want_odd
                            } else if near > reach {
                                want_base
                            } else {
                                continue;
                            };
                            let got = shown.get_pixel(tx, ty);
                            for k in 0..3 {
                                let d = (want[k] - f32::from(got[k]) / 255.0).abs();
                                if d > worst.0 {
                                    worst = (
                                        d,
                                        format!(
                                            "{v:?} {curve:?} contrast {contrast} whites {whites} \
                                             cubic {cubic} zoom {zoom} at ({tx}, {ty}): \
                                             {want:?} against {got:?}"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    eprintln!("the odd samples, GPU against CPU: {worst:?}");
    assert!(worst.0 < 1.5 / 255.0, "{worst:?}");
}

/// A depth map over `image`'s shape at the rasters' width: the top
/// sixth the sky at exactly 1, the bottom tenth the nearest at 0, and
/// between a smooth field of every depth with fine detail in it, so a
/// window's fades fall on texels between two levels.
fn depth_map_for(image: &WorkingImage) -> Arc<greycard_edit::brush::Raster16> {
    let aspect = image.height as f32 / image.width as f32;
    let w = greycard_edit::brush::RASTER_WIDTH;
    let h = greycard_edit::brush::raster_height(w, aspect);
    let data = (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            let v = if y < 1.0 / 6.0 {
                1.0
            } else if y > 0.9 {
                0.0
            } else {
                0.5 + 0.45 * (x * 9.0 + y * 4.0).sin() * (y * 7.0).cos()
            };
            (v * 65535.0).round() as u16
        })
        .collect();
    Arc::new(greycard_edit::brush::Raster16::from_data(aspect, w, data))
}

fn depth(near: f32, far: f32, near_feather: f32, far_feather: f32) -> Shape {
    Shape::Depth {
        near,
        far,
        near_feather,
        far_feather,
    }
}

/// The depth masks the check runs, each holding `map`: a window from
/// the nearest, one to the sky, a band intersected with a gradient, a
/// band inverted and subtracted from a disc, and two windows joined in
/// one mask, the second written far before near.
fn depth_locals(map: &Arc<greycard_edit::brush::Raster16>) -> Vec<Local> {
    let disc = Shape::Radial {
        center: [0.5, 0.33],
        radius: [0.3, 0.2],
        angle: 0.0,
        feather: 0.5,
    };
    let line = Shape::Linear {
        from: [0.2, 0.0],
        to: [0.8, 0.0],
    };
    let mut inverted = local_of(vec![
        (disc, Mode::Add),
        (depth(0.4, 0.6, 0.1, 0.1), Mode::Subtract),
    ]);
    inverted.mask.components[1].invert = true;
    [
        local_of(vec![(depth(0.0, 0.3, 0.0, 0.1), Mode::Add)]),
        local_of(vec![(depth(0.9, 1.0, 0.05, 0.0), Mode::Add)]),
        local_of(vec![
            (line, Mode::Add),
            (depth(0.35, 0.55, 0.08, 0.02), Mode::Intersect),
        ]),
        inverted,
        local_of(vec![
            (depth(0.1, 0.2, 0.05, 0.05), Mode::Add),
            (depth(0.8, 0.7, 0.03, 0.0), Mode::Add),
        ]),
    ]
    .into_iter()
    .map(|l| l.with_depth(Some(map)))
    .collect()
}

/// The depth window on the GPU is the CPU's (`Local::weight_sampled`
/// over `Raster16::at`): the map split into two eight-bit layers and
/// put together again in the shader, read at every pixel of the field
/// for every mask above, each of which takes in part of the picture.
#[test]
fn the_shaders_depth_masks_are_the_cpus() {
    let image = field();
    let map = depth_map_for(&image);
    let locals = depth_locals(&map);
    let packed = super::locals::locals_gpu(&locals, 8192, None);
    assert_eq!(packed.rasters.len(), 2, "one map, two layers, shared");
    let Some((device, queue)) = device("the depth masks' GPU check") else {
        return;
    };
    let (worst, mean) = gpu_against_cpu(&device, &queue, &image, &locals, 0.0, true);
    eprintln!("depth masks, GPU against CPU: max {worst:.4}, mean {mean:.5}");
    assert!(worst <= 1.5 / 255.0, "max {worst}");
    assert!(mean <= 0.5 / 255.0, "mean {mean}");
}
