use std::{path::PathBuf, time::Duration};

use bloom_native::{
    model::{
        quota::{QuotaAgent, QuotaSnapshot, QuotaState, QuotaWindow},
        taskbar::{TaskbarBox, TaskbarEdge, TaskbarHostSnapshot},
    },
    platform::shot,
    ui::{
        assets::{register_inter_fonts, Assets},
        taskbar::{pill::desired_width, window_options, PillState, TaskbarPill, Tween},
    },
};
use gpui::{px, size, App, AppContext, Application, Bounds, Point};

fn main() {
    let out = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mut single = QuotaAgent::waiting("opencode");
    single.state = QuotaState::Ok;
    single.used = Some(6.0);
    let mut pair = QuotaAgent::waiting("codex");
    pair.state = QuotaState::Ok;
    pair.buckets = vec![
        QuotaWindow {
            label: "5h".into(),
            used: 9.0,
        },
        QuotaWindow {
            label: "week".into(),
            used: 40.0,
        },
    ];
    let snapshot = QuotaSnapshot {
        readings: vec![single, pair],
    };
    let mut state = PillState::from_snapshot(&snapshot);
    state.host = TaskbarHostSnapshot {
        edge: TaskbarEdge::Bottom,
        bar_rect: TaskbarBox::new(0, 60, 1920, 48),
        slot: Some(TaskbarBox::new(0, 60, 900, 48)),
        monitor: TaskbarBox::new(0, 0, 1920, 1080),
        scale: 1.0,
        ..TaskbarHostSnapshot::default()
    };
    state.reduced_motion = true;
    state.hovered_id = Some("opencode".to_string());
    state.capsule_id = Some("opencode".to_string());
    state.hover_t = Tween::settled(1.0);
    let width = desired_width(&state, 900.0);
    println!("single-column hover width: {width}");
    assert!((width - (8.0 + 36.0 * 2.0 + 76.0)).abs() < 0.01);
    let bounds = Bounds {
        origin: Point {
            x: px(0.0),
            y: px(0.0),
        },
        size: size(px(940.0), px(200.0)),
    };
    let mut options = window_options(bounds);
    options.show = true;
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            register_inter_fonts(cx);
            let window = cx
                .open_window(options, |_, cx| cx.new(|_| TaskbarPill::new(state)))
                .unwrap();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                cx.update(|cx| {
                    window
                        .update(cx, |_, window, _| {
                            let target = shot::Target::of(window).unwrap();
                            shot::capture_target(target, &out.join("pill-single.png")).unwrap();
                        })
                        .unwrap();
                    println!("captured single-column hover");
                    cx.quit();
                })
                .unwrap();
            })
            .detach();
        });
}
