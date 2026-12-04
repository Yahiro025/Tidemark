//! P7 hardening: pixel diff, soak evidence parsing, the taskbar slot matrix,
//! and the capture fallback.
//!
//! Every helper here is a small, dependency-free stand-in for the checks the
//! verification scripts run, so a regression fails `cargo test` before a desk
//! run is needed. The soak parser is strict on purpose: an incomplete or
//! truncated run must be rejected, never averaged into a pass.

use std::cell::Cell;

use serde::{Deserialize, Serialize};
use tidemark_native::model::geometry::{HitMap, Rect, MAX_HOVER_SEAM_PX};
use tidemark_native::model::taskbar::{
    clamp_to_box, fit_taskbar_stack, popup_side, strip_layout, taskbar_idle_hidden, Alignment,
    Interaction, Orientation, PopupSide, StackStage, TaskbarBox, TaskbarEdge, TASKBAR_ROW_HEIGHT,
};
use tidemark_native::platform::shot::{is_all_black_bgra, select_capture_frame};
use tidemark_native::ui::taskbar::painted_regions;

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
fn dirty_rects(a: &image::RgbaImage, b: &image::RgbaImage) -> Vec<DirtyRect> {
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

/// A deterministic pill-shaped source image: the same code path the real
/// capture takes, without depending on a committed PNG.
fn synthetic_pill(width: u32, height: u32) -> image::RgbaImage {
    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([250, 248, 245, 255]));
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 - width as f32 * 0.5;
            let dy = y as f32 - height as f32 * 0.5;
            if (dx * dx + dy * dy).sqrt() > height as f32 * 0.45 {
                image.put_pixel(x, y, image::Rgba([28, 25, 23, 255]));
            }
        }
    }
    image
}

#[test]
fn pixel_diff_reports_every_changed_rect() {
    let baseline = synthetic_pill(240, 48);
    assert!(dirty_rects(&baseline, &baseline).is_empty());

    let mut edited = baseline.clone();
    let first = DirtyRect::new(20, 10, 30, 12);
    let second = DirtyRect::new(150, 20, 40, 20);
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

/// One JSONL line written by `tidemark-native/scripts/soak-run.ps1`.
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
// 3. Taskbar slot matrix
// ---------------------------------------------------------------------------

const SCALES: [(f32, &str); 4] = [(1.0, "100%"), (1.25, "125%"), (1.5, "150%"), (2.0, "200%")];
const EDGES: [(TaskbarEdge, &str); 4] = [
    (TaskbarEdge::Bottom, "bottom"),
    (TaskbarEdge::Top, "top"),
    (TaskbarEdge::Left, "left"),
    (TaskbarEdge::Right, "right"),
];

fn bar_thickness(scale: f32) -> i32 {
    (48.0 * scale).round() as i32
}

fn slot_for(edge: TaskbarEdge, scale: f32, monitor: TaskbarBox) -> TaskbarBox {
    let thickness = bar_thickness(scale);
    match edge {
        TaskbarEdge::Bottom => TaskbarBox::new(
            monitor.x + monitor.w / 4,
            monitor.y + monitor.h - thickness,
            monitor.w / 2,
            thickness,
        ),
        TaskbarEdge::Top => TaskbarBox::new(
            monitor.x + monitor.w / 4,
            monitor.y,
            monitor.w / 2,
            thickness,
        ),
        TaskbarEdge::Left => TaskbarBox::new(
            monitor.x,
            monitor.y + monitor.h / 4,
            thickness,
            monitor.h / 2,
        ),
        TaskbarEdge::Right => TaskbarBox::new(
            monitor.x + monitor.w - thickness,
            monitor.y + monitor.h / 4,
            thickness,
            monitor.h / 2,
        ),
    }
}

#[test]
fn the_strip_matrix_covers_four_scales_and_four_edges() {
    assert_eq!(SCALES.len() * EDGES.len(), 16);

    for (scale, scale_label) in SCALES {
        for (edge, edge_label) in EDGES {
            let monitor = TaskbarBox::new(0, 0, (1920.0 * scale) as i32, (1080.0 * scale) as i32);
            let slot = slot_for(edge, scale, monitor);
            let laid = strip_layout(
                edge,
                slot,
                (slot.w as f32, slot.h as f32),
                Alignment::Center,
            );

            // The pill never leaves its slot, on any edge or scale.
            assert!(
                laid.anchor.x >= slot.x && laid.anchor.y >= slot.y,
                "{edge_label}@{scale_label}"
            );
            assert!(
                laid.anchor.right() <= slot.right() && laid.anchor.bottom() <= slot.bottom(),
                "{edge_label}@{scale_label}"
            );
            assert!(laid.anchor.w > 0 && laid.anchor.h > 0, "{edge_label}");

            // Horizontal bars lay the pill along x and open away vertically.
            match edge {
                TaskbarEdge::Bottom | TaskbarEdge::Top => {
                    assert_eq!(laid.orientation, Orientation::Horizontal);
                    assert!(matches!(laid.popup, PopupSide::Up | PopupSide::Down));
                }
                TaskbarEdge::Left | TaskbarEdge::Right => {
                    assert_eq!(laid.orientation, Orientation::Vertical);
                    assert!(matches!(laid.popup, PopupSide::Left | PopupSide::Right));
                }
            }
            assert_eq!(laid.popup, popup_side(edge));

            // Content much wider than the slot clamps instead of overflowing.
            let huge = strip_layout(
                edge,
                slot,
                (slot.w as f32 * 4.0, slot.h as f32 * 4.0),
                Alignment::Center,
            );
            assert!(huge.anchor.w <= slot.w && huge.anchor.h <= slot.h);

            // A stacked side bar fits whole rows at this thickness.
            if !edge.is_horizontal() {
                let fit = fit_taskbar_stack(11, slot.h as f32);
                assert!(
                    matches!(
                        fit.stage,
                        StackStage::Rows | StackStage::Count | StackStage::Dot
                    ),
                    "{edge_label}@{scale_label}: {fit:?}"
                );
                assert!(fit.shown + fit.hidden == 11);
            }
        }
    }
}

#[test]
fn the_pill_region_is_inside_its_slot_and_opens_a_card_toward_the_desktop() {
    use tidemark_native::model::quota::QuotaAgent;
    use tidemark_native::ui::taskbar::PillState;

    let monitor = TaskbarBox::new(0, 0, 1920, 1080);
    let slot = TaskbarBox::new(480, 1032, 960, 48);
    let state = PillState {
        agents: vec![QuotaAgent::waiting("claude")],
        host: tidemark_native::model::taskbar::TaskbarHostSnapshot {
            edge: TaskbarEdge::Bottom,
            bar_rect: TaskbarBox::new(0, 1032, 1920, 48),
            slot: Some(slot),
            scale: 1.0,
            ..Default::default()
        },
        ..PillState::default()
    };

    let regions = painted_regions(&state, 1.0);
    assert_eq!(regions.len(), 1, "a closed popover paints one capsule");
    let pill = regions[0];
    assert!(pill.y >= slot.y as f32 && pill.bottom() <= slot.bottom() as f32);
    assert!(pill.x >= slot.x as f32 && pill.right() <= slot.right() as f32);

    let mut open = state.clone();
    open.expanded = true;
    let regions = painted_regions(&open, 1.0);
    assert_eq!(regions.len(), 2, "an open popover adds its card");
    let card = regions[1];
    assert!(
        card.bottom() <= slot.y as f32,
        "a bottom bar's card opens upward, clear of the bar"
    );
    assert!(card.y >= 0.0 && card.right() <= monitor.right() as f32);

    // A hidden pill paints nothing at all, so the whole window is click-through.
    let mut hidden = state.clone();
    hidden.host.fullscreen = true;
    assert!(painted_regions(&hidden, 1.0).is_empty());

    // The published hit map agrees with the painted regions.
    let hit = HitMap::new(regions.clone(), MAX_HOVER_SEAM_PX);
    assert!(hit.paints(tidemark_native::model::geometry::Point::new(
        pill.x + 1.0,
        pill.y + 1.0
    )));
    // A point clear of the card, which is centred over the pill and overlaps
    // the pill's own left flank on a wide slot.
    assert!(!hit.paints(tidemark_native::model::geometry::Point::new(
        card.x - 40.0,
        card.y - 40.0
    )));
    let _ = Rect::new(0.0, 0.0, 1.0, 1.0);
}

#[test]
fn a_hover_seam_cannot_swallow_the_taskbar() {
    // The seam is a hover allowance only; a click outside the painted capsule
    // must reach whatever the window region excluded.
    let painted = Rect::new(700.0, 1036.0, 240.0, 40.0);
    let hit = HitMap::new(vec![painted], MAX_HOVER_SEAM_PX);
    assert!(hit.owns_hover(tidemark_native::model::geometry::Point::new(
        700.0,
        1036.0 - 20.0
    )));
    assert!(!hit.paints(tidemark_native::model::geometry::Point::new(
        700.0,
        1036.0 - 20.0
    )));
}

#[test]
fn a_pinned_pill_survives_fullscreen_and_auto_hide() {
    assert!(taskbar_idle_hidden(true, true, Interaction::None, false));
    assert!(!taskbar_idle_hidden(true, true, Interaction::None, true));
    assert!(!taskbar_idle_hidden(true, true, Interaction::Active, false));
}

#[test]
fn a_slot_outside_the_monitor_keeps_only_its_visible_part() {
    let monitor = TaskbarBox::new(0, 0, 1920, 1080);
    let clamped = clamp_to_box(TaskbarBox::new(1900, 1032, 48, 60), monitor)
        .expect("a partly visible slot survives");
    assert_eq!(clamped, TaskbarBox::new(1900, 1032, 20, 48));
    assert_eq!(
        clamp_to_box(TaskbarBox::new(2000, 0, 50, 50), monitor),
        None
    );

    // A slot too short for even one row plus its counter shows a dot.
    let fit = fit_taskbar_stack(3, TASKBAR_ROW_HEIGHT / 2.0);
    assert_eq!(fit.stage, StackStage::Dot);
    assert_eq!(fit.hidden, 3);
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
