//! P7 hardening: pixel diff, soak evidence parsing, the DPI × mode matrix, and
//! the capture fallback.
//!
//! Every helper here is a small, dependency-free stand-in for the checks the
//! verification scripts run, so a regression fails `cargo test` before a desk
//! run is needed. The soak parser is strict on purpose: an incomplete or
//! truncated run must be rejected, never averaged into a pass.

use std::cell::Cell;
use std::path::Path;

use bloom_native::model::host::{
    resolve_host_anchor, BarEdge, BarSlot, HostAnchorInput, HostSurface,
};
use bloom_native::model::layout::{ContentExtent, LayoutInput, NotchLayout, Point, Rect};
use bloom_native::model::notch::NotchMode;
use bloom_native::platform::shot::{is_all_black_bgra, select_capture_frame};
use bloom_native::ui::notch::rounding::TopRoundingPlan;
use image::RgbaImage;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 1. Pixel diff
// ---------------------------------------------------------------------------

/// One changed region, in pixels, inclusive top-left and exclusive bottom-right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DirtyRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl DirtyRect {
    const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
}

/// Groups every changed pixel into 4-connected components and returns the exact
/// bounding rectangle of each one. Two disjoint edits therefore produce two
/// rectangles, and identical images produce none.
fn dirty_rects(a: &RgbaImage, b: &RgbaImage) -> Vec<DirtyRect> {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "images must be the same size"
    );
    let (w, h) = a.dimensions();
    let mut changed = vec![false; (w * h) as usize];
    for (index, (left, right)) in a.pixels().zip(b.pixels()).enumerate() {
        if left != right {
            changed[index] = true;
        }
    }
    if !changed.iter().any(|dirty| *dirty) {
        return Vec::new();
    }

    let mut seen = vec![false; changed.len()];
    let mut rects = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let start = (y * w + x) as usize;
            if !changed[start] || seen[start] {
                continue;
            }
            let mut stack = vec![(x, y)];
            seen[start] = true;
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (x, y, x, y);
            while let Some((cx, cy)) = stack.pop() {
                min_x = min_x.min(cx);
                min_y = min_y.min(cy);
                max_x = max_x.max(cx);
                max_y = max_y.max(cy);
                let neighbours = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbours {
                    if nx >= w || ny >= h {
                        continue;
                    }
                    let index = (ny * w + nx) as usize;
                    if changed[index] && !seen[index] {
                        seen[index] = true;
                        stack.push((nx, ny));
                    }
                }
            }
            rects.push(DirtyRect::new(
                min_x,
                min_y,
                max_x - min_x + 1,
                max_y - min_y + 1,
            ));
        }
    }
    rects.sort();
    rects
}

/// The committed P6 pill capture is the P7 baseline: real pixels, real edges.
fn baseline_pill() -> RgbaImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/verification/bloom-native/p6/pill-100.png");
    let image = image::open(&path)
        .unwrap_or_else(|err| panic!("baseline {} must load: {err}", path.display()));
    image.to_rgba8()
}

#[test]
fn pixel_diff_reports_every_changed_rect() {
    let baseline = baseline_pill();
    assert!(dirty_rects(&baseline, &baseline).is_empty());

    let mut edited = baseline.clone();
    let first = DirtyRect::new(20, 10, 30, 12);
    let second = DirtyRect::new(200, 30, 40, 20);
    for (rect, colour) in [(&first, [255, 0, 0, 255]), (&second, [0, 255, 0, 255])] {
        for y in rect.y..rect.y + rect.h {
            for x in rect.x..rect.x + rect.w {
                edited.put_pixel(x, y, image::Rgba(colour));
            }
        }
    }

    let reported = dirty_rects(&baseline, &edited);
    assert_eq!(reported.len(), 2, "two disjoint edits must stay two rects");
    assert_eq!(
        reported,
        vec![first, second],
        "each edit must be reported at its exact bounds"
    );

    // Reverting one edit leaves exactly the other rectangle.
    for y in first.y..first.y + first.h {
        for x in first.x..first.x + first.w {
            edited.put_pixel(x, y, *baseline.get_pixel(x, y));
        }
    }
    assert_eq!(dirty_rects(&baseline, &edited), vec![second]);
}

// ---------------------------------------------------------------------------
// 2. Soak evidence parser
// ---------------------------------------------------------------------------

/// One JSONL line written by `bloom-native/scripts/soak-run.ps1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SoakSample {
    ts_unix_s: u64,
    elapsed_s: f64,
    private_ws_mb: f64,
    private_commit_mb: f64,
    handles: u64,
    threads: u64,
    cpu_pct: f64,
    webview2_count: u32,
    alive: bool,
}

/// The P7 gates. Defaults are the plan thresholds so no caller can loosen them
/// by accident.
#[derive(Clone, Copy, Debug)]
struct SoakConfig {
    expected_interval_s: f64,
    min_samples: usize,
    max_ws_drift_mb: f64,
    max_handle_drift: i64,
    max_cpu_pct: f64,
    max_ws_mb: f64,
    max_commit_mb: f64,
}

impl Default for SoakConfig {
    fn default() -> Self {
        Self {
            expected_interval_s: 60.0,
            min_samples: 12,
            max_ws_drift_mb: 2.0,
            max_handle_drift: 20,
            max_cpu_pct: 0.2,
            max_ws_mb: 40.0,
            max_commit_mb: 120.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SoakReport {
    samples: usize,
    ws_drift_mb: f64,
    handle_drift: i64,
    last_hour_cpu_pct: f64,
}

/// Rejects anything an honest 12-hour soak report cannot contain: a missing
/// sample gap, a truncated run, a dead process, a WebView2 child, a footprint
/// over its cap, growth past the drift budgets, or idle CPU over 0.2% of a core.
fn validate_soak(text: &str, config: &SoakConfig) -> Result<SoakReport, String> {
    let mut samples = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let sample: SoakSample = serde_json::from_str(line)
            .map_err(|err| format!("line {}: invalid soak sample: {err}", index + 1))?;
        if !sample.cpu_pct.is_finite() || sample.cpu_pct < 0.0 {
            return Err(format!(
                "line {}: cpu_pct must be finite and non-negative",
                index + 1
            ));
        }
        samples.push(sample);
    }

    if samples.len() < config.min_samples {
        return Err(format!(
            "soak run has {} samples; at least {} are required for a complete run",
            samples.len(),
            config.min_samples
        ));
    }

    for pair in samples.windows(2) {
        let (previous, current) = (&pair[0], &pair[1]);
        let step = current.elapsed_s - previous.elapsed_s;
        if step <= 0.0 {
            return Err(format!(
                "sample at {:.1} s does not advance from {:.1} s",
                current.elapsed_s, previous.elapsed_s
            ));
        }
        let allowed = config.expected_interval_s * 1.5;
        if step > allowed {
            return Err(format!(
                "sample gap of {step:.1} s between {:.1} s and {:.1} s exceeds {allowed:.1} s; \
                 the soak was interrupted",
                previous.elapsed_s, current.elapsed_s
            ));
        }
    }

    for sample in &samples {
        if !sample.alive {
            return Err(format!("process was dead at {:.1} s", sample.elapsed_s));
        }
        if sample.webview2_count > 0 {
            return Err(format!(
                "{} WebView2 child process(es) at {:.1} s",
                sample.webview2_count, sample.elapsed_s
            ));
        }
        if sample.private_ws_mb > config.max_ws_mb {
            return Err(format!(
                "private working set {:.1} MB at {:.1} s exceeds {:.1} MB",
                sample.private_ws_mb, sample.elapsed_s, config.max_ws_mb
            ));
        }
        if sample.private_commit_mb > config.max_commit_mb {
            return Err(format!(
                "private commit {:.1} MB at {:.1} s exceeds {:.1} MB",
                sample.private_commit_mb, sample.elapsed_s, config.max_commit_mb
            ));
        }
    }

    let first = &samples[0];
    let last = &samples[samples.len() - 1];
    let ws_drift_mb = last.private_ws_mb - first.private_ws_mb;
    if ws_drift_mb > config.max_ws_drift_mb {
        return Err(format!(
            "private working set grew {ws_drift_mb:.2} MB, over the {:.1} MB drift budget",
            config.max_ws_drift_mb
        ));
    }
    let handle_drift = last.handles as i64 - first.handles as i64;
    if handle_drift > config.max_handle_drift {
        return Err(format!(
            "handle count grew {handle_drift}, over the {} handle drift budget",
            config.max_handle_drift
        ));
    }

    let hour_start = last.elapsed_s - 3_600.0;
    let last_hour: Vec<f64> = samples
        .iter()
        .filter(|sample| sample.elapsed_s >= hour_start)
        .map(|sample| sample.cpu_pct)
        .collect();
    let last_hour_cpu_pct = last_hour.iter().sum::<f64>() / last_hour.len() as f64;
    if last_hour_cpu_pct > config.max_cpu_pct {
        return Err(format!(
            "idle CPU averaged {last_hour_cpu_pct:.3}%, over the {:.1}% budget",
            config.max_cpu_pct
        ));
    }

    Ok(SoakReport {
        samples: samples.len(),
        ws_drift_mb,
        handle_drift,
        last_hour_cpu_pct,
    })
}

fn soak_line(elapsed_s: f64, ws_mb: f64, handles: u64, cpu_pct: f64) -> String {
    let sample = SoakSample {
        ts_unix_s: 1_760_000_000 + elapsed_s as u64,
        elapsed_s,
        private_ws_mb: ws_mb,
        private_commit_mb: 70.0,
        handles,
        threads: 24,
        cpu_pct,
        webview2_count: 0,
        alive: true,
    };
    serde_json::to_string(&sample).expect("sample serializes")
}

fn clean_soak(samples: usize) -> Vec<String> {
    (0..samples)
        .map(|index| {
            let elapsed = index as f64 * 10.0;
            soak_line(elapsed, 30.0, 400, 0.05)
        })
        .collect()
}

#[test]
fn soak_parser_rejects_missing_samples() {
    let config = SoakConfig {
        expected_interval_s: 10.0,
        min_samples: 6,
        ..SoakConfig::default()
    };

    // a) A complete clean run passes and reports its drift.
    let clean = clean_soak(18).join("\n");
    let report = validate_soak(&clean, &config).expect("a clean run must pass");
    assert_eq!(report.samples, 18);
    assert!(report.ws_drift_mb.abs() < f64::EPSILON);
    assert_eq!(report.handle_drift, 0);
    assert!(report.last_hour_cpu_pct < 0.2, "{report:?}");

    // b) A gap larger than 1.5x the interval means the soak was interrupted.
    let mut gapped = clean_soak(18);
    gapped[8] = soak_line(150.0, 30.0, 400, 0.05);
    let err = validate_soak(&gapped.join("\n"), &config).expect_err("a gap must be rejected");
    assert!(err.contains("gap"), "{err}");

    // c) A truncated run cannot pass on its few samples.
    let truncated = clean_soak(3).join("\n");
    let err = validate_soak(&truncated, &config).expect_err("a short run must be rejected");
    assert!(err.contains("at least"), "{err}");

    // d) Each budget breach is rejected on its own.
    let mut leaking = clean_soak(18);
    leaking[17] = soak_line(170.0, 32.5, 400, 0.05);
    assert!(validate_soak(&leaking.join("\n"), &config)
        .expect_err("WS drift must fail")
        .contains("working set grew"));

    let mut handle_leak = clean_soak(18);
    handle_leak[17] = soak_line(170.0, 30.0, 425, 0.05);
    assert!(validate_soak(&handle_leak.join("\n"), &config)
        .expect_err("handle drift must fail")
        .contains("handle count grew"));

    let mut webview = clean_soak(18);
    webview[9] =
        soak_line(90.0, 30.0, 400, 0.05).replace("\"webview2_count\":0", "\"webview2_count\":2");
    assert!(validate_soak(&webview.join("\n"), &config)
        .expect_err("a WebView2 child must fail")
        .contains("WebView2"));

    let mut dead = clean_soak(18);
    dead[12] = soak_line(120.0, 30.0, 400, 0.05).replace("\"alive\":true", "\"alive\":false");
    assert!(validate_soak(&dead.join("\n"), &config)
        .expect_err("a dead process must fail")
        .contains("dead"));

    let mut busy = clean_soak(18);
    for (index, line) in busy.iter_mut().enumerate() {
        *line = soak_line(index as f64 * 10.0, 30.0, 400, 0.9);
    }
    assert!(validate_soak(&busy.join("\n"), &config)
        .expect_err("idle CPU must stay under the budget")
        .contains("idle CPU"));

    let mut huge = clean_soak(18);
    huge[4] = soak_line(40.0, 45.0, 400, 0.05);
    assert!(validate_soak(&huge.join("\n"), &config)
        .expect_err("a footprint over 40 MB must fail")
        .contains("exceeds 40.0 MB"));
}

// ---------------------------------------------------------------------------
// 3. DPI × mode matrix
// ---------------------------------------------------------------------------

const SCALES: [(f32, &str); 4] = [(1.0, "100%"), (1.25, "125%"), (1.5, "150%"), (2.0, "200%")];
const MODES: [(NotchMode, &str); 3] = [
    (NotchMode::Fixed, "fixed"),
    (NotchMode::Smart, "smart"),
    (NotchMode::Peek, "peek"),
];
const HOSTS: [HostSurface; 3] = [
    HostSurface::MyFinder,
    HostSurface::Taskbar,
    HostSurface::Standalone,
];

/// A matrix is the run set, not the results: exactly four scales times three
/// modes, every pair present exactly once.
fn validate_matrix(cells: &[(f32, NotchMode)]) -> Result<(), String> {
    if cells.len() != SCALES.len() * MODES.len() {
        return Err(format!(
            "matrix has {} cells; {} are required",
            cells.len(),
            SCALES.len() * MODES.len()
        ));
    }
    for (scale, label) in SCALES {
        for (mode, mode_label) in MODES {
            let hits = cells
                .iter()
                .filter(|(cell_scale, cell_mode)| {
                    (*cell_scale - scale).abs() < 1e-6 && *cell_mode == mode
                })
                .count();
            if hits != 1 {
                return Err(format!(
                    "matrix must cover {mode_label} at {label} exactly once, found {hits}"
                ));
            }
        }
    }
    Ok(())
}

fn assert_inside(inner: Rect, outer: Rect, label: &str) {
    let eps = 0.01;
    assert!(
        inner.x >= outer.x - eps
            && inner.y >= outer.y - eps
            && inner.right() <= outer.right() + eps
            && inner.bottom() <= outer.bottom() + eps,
        "{label}: {inner:?} escapes {outer:?}"
    );
}

fn work_area(scale: f32) -> Rect {
    // The same 1920x1040 logical work area at every scale (1080 tall desktop
    // minus a 40 px taskbar), expressed in physical pixels.
    Rect::new(0.0, 0.0, 1920.0 * scale, 1040.0 * scale)
}

fn slots(work: Rect, scale: f32) -> (BarSlot, BarSlot) {
    let myfinder = BarSlot::new(
        BarEdge::Top,
        work.x + work.w * 0.1,
        work.right() - work.w * 0.1,
        30.0 * scale,
    );
    let taskbar = BarSlot::new(
        BarEdge::Bottom,
        work.x + work.w * 0.1,
        work.right() - work.w * 0.1,
        48.0 * scale,
    );
    (myfinder, taskbar)
}

#[test]
fn matrix_covers_four_scales_and_three_modes() {
    let cells: Vec<(f32, NotchMode)> = SCALES
        .iter()
        .flat_map(|(scale, _)| MODES.iter().map(move |(mode, _)| (*scale, *mode)))
        .collect();
    validate_matrix(&cells).expect("the required matrix is complete");

    let three_scales: Vec<(f32, NotchMode)> = SCALES[..3]
        .iter()
        .flat_map(|(scale, _)| MODES.iter().map(move |(mode, _)| (*scale, *mode)))
        .collect();
    assert!(
        validate_matrix(&three_scales).is_err(),
        "3 DPIs must be rejected"
    );

    let two_modes: Vec<(f32, NotchMode)> = SCALES
        .iter()
        .flat_map(|(scale, _)| MODES[..2].iter().map(move |(mode, _)| (*scale, *mode)))
        .collect();
    assert!(
        validate_matrix(&two_modes).is_err(),
        "2 modes must be rejected"
    );

    let content = ContentExtent { w: 340.0, h: 40.0 };
    for (scale, scale_label) in SCALES {
        for (mode, mode_label) in MODES {
            let work = work_area(scale);
            let (myfinder, taskbar) = slots(work, scale);
            let label = format!("{mode_label}@{scale_label}");

            for host in HOSTS {
                let layout = NotchLayout::solve(LayoutInput {
                    work_area: work,
                    mode,
                    content,
                    scale,
                    host,
                });
                assert_inside(layout.frame, work, &format!("{label} frame {host:?}"));
                assert_inside(layout.pill, layout.frame, &format!("{label} pill {host:?}"));
                assert!(
                    layout.pill.w > 0.0 && layout.pill.h > 0.0,
                    "{label} {host:?}: empty pill"
                );

                // Hit map equals the painted pill within one pixel.
                let painted = layout.hit.painted();
                assert!(!painted.is_empty(), "{label} {host:?}: no painted rect");
                let min_x = painted.iter().map(|rect| rect.x).fold(f32::MAX, f32::min);
                let min_y = painted.iter().map(|rect| rect.y).fold(f32::MAX, f32::min);
                let max_x = painted.iter().map(Rect::right).fold(f32::MIN, f32::max);
                let max_y = painted.iter().map(Rect::bottom).fold(f32::MIN, f32::max);
                for (actual, expected, axis) in [
                    (min_x, layout.pill.x, "left"),
                    (min_y, layout.pill.y, "top"),
                    (max_x, layout.pill.right(), "right"),
                    (max_y, layout.pill.bottom(), "bottom"),
                ] {
                    assert!(
                        (actual - expected).abs() <= 1.0,
                        "{label} {host:?}: hit map {axis} {actual} vs pill {expected}"
                    );
                }

                // Inside the pill paints; one pixel outside does not.
                let mid_y = layout.pill.y + layout.pill.h * 0.5;
                let mid_x = layout.pill.x + layout.pill.w * 0.5;
                assert!(
                    layout.hit.paints(Point::new(mid_x, mid_y)),
                    "{label} {host:?}"
                );
                assert!(
                    !layout.hit.paints(Point::new(layout.pill.x - 1.0, mid_y)),
                    "{label} {host:?}: geometry claims a pixel left of the pill"
                );
                assert!(
                    !layout
                        .hit
                        .paints(Point::new(layout.pill.right() + 1.0, mid_y)),
                    "{label} {host:?}: geometry claims a pixel right of the pill"
                );

                let anchor = resolve_host_anchor(HostAnchorInput {
                    myfinder: Some(myfinder),
                    taskbar: Some(taskbar),
                    ..HostAnchorInput::new(work, scale, 340.0, 40.0)
                });
                assert_eq!(anchor.surface, HostSurface::MyFinder, "{label}");
                assert_inside(anchor.frame, work, &format!("{label} anchor"));

                let standalone =
                    resolve_host_anchor(HostAnchorInput::new(work, scale, 340.0, 40.0));
                assert_eq!(standalone.surface, HostSurface::Standalone, "{label}");
                assert_inside(standalone.frame, work, &format!("{label} standalone"));
            }

            // Top-only rounding in every cell; bottoms never round.
            let radii = TopRoundingPlan::solve(mode, scale, true);
            assert!(radii.top_left > 0.0, "{label}: top-left must round");
            assert!(radii.top_right > 0.0, "{label}: top-right must round");
            assert_eq!(
                radii.bottom_left, 0.0,
                "{label}: bottom-left must stay square"
            );
            assert_eq!(
                radii.bottom_right, 0.0,
                "{label}: bottom-right must stay square"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Capture fallback
// ---------------------------------------------------------------------------

#[test]
fn shot_fallback_uses_desktop_crop_when_printwindow_is_black() {
    const WIDTH: i32 = 4;
    const HEIGHT: i32 = 4;

    assert!(
        is_all_black_bgra(&[]),
        "an empty buffer is a failed capture"
    );
    assert!(is_all_black_bgra(&[0u8; 16]));
    // An alpha-only frame paints black; saving it would pass off a failed
    // layered capture as a real screenshot.
    assert!(is_all_black_bgra(&[0, 0, 0, 1]));
    assert!(!is_all_black_bgra(&[0, 0, 1, 0]));

    let black = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    // BGRA: blue 10, green 20, red 30. Saved RGBA must be (30, 20, 10, 255).
    let mut desktop = Vec::new();
    for _ in 0..WIDTH * HEIGHT {
        desktop.extend_from_slice(&[10, 20, 30, 0]);
    }

    let cropped = Cell::new(false);
    let image = select_capture_frame(
        Some(black.clone()),
        || {
            cropped.set(true);
            Some(desktop)
        },
        WIDTH,
        HEIGHT,
    )
    .expect("a black PrintWindow result must fall back to the desktop crop");
    assert!(cropped.get(), "the desktop crop must be taken");
    assert_eq!(image.dimensions(), (4, 4));
    assert_eq!(image.get_pixel(0, 0).0, [30, 20, 10, 255]);
    assert_eq!(image.get_pixel(3, 3).0, [30, 20, 10, 255]);

    // A usable PrintWindow result wins and the fallback is never invoked.
    let mut printed = Vec::new();
    for _ in 0..WIDTH * HEIGHT {
        printed.extend_from_slice(&[1, 2, 3, 0]);
    }
    let fallback = Cell::new(false);
    let image = select_capture_frame(
        Some(printed),
        || {
            fallback.set(true);
            None
        },
        WIDTH,
        HEIGHT,
    )
    .expect("non-black PrintWindow pixels must be used");
    assert!(!fallback.get(), "the desktop crop must not run");
    assert_eq!(image.get_pixel(0, 0).0, [3, 2, 1, 255]);

    // Both sources black is a real failure, not a black screenshot.
    assert!(select_capture_frame(Some(black.clone()), || Some(black), WIDTH, HEIGHT).is_none());
    assert!(select_capture_frame(None, || None, WIDTH, HEIGHT).is_none());
}
