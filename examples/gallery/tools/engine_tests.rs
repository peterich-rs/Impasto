use super::*;
use crate::session::JsSession;
use impasto::session::InputEvent;
use impasto::ui::input::{Phase, PointerEvent};

fn phone() -> Metrics {
    Metrics::new(360.0, 640.0, 2.0)
}

fn text_spot(frame: &session::FrameOutput, utf8: &str) -> (f32, f32) {
    let mut found = None;
    visit_commands(frame, &mut |command, origin_x, origin_y| {
        if let Command::Text {
            shaped: Some(shaped),
            x,
            y,
            ..
        } = command
            && mono_text(shaped) == utf8
        {
            found = Some((*x + origin_x + 1.0, *y + origin_y + 1.0));
        }
    });
    found.unwrap_or_else(|| panic!("missing text {utf8}"))
}

fn redraws(frame: &session::FrameOutput) -> u32 {
    frame.phases.expect("frame phases").trace.canvas_redraws
}

fn click(session: &mut dyn Session, x: f32, y: f32) {
    session.pointer(PointerEvent::new(Phase::Down, x, y, 0.0));
    session.pointer(PointerEvent::new(Phase::Up, x, y, 0.0));
}

/// The gallery bundle is a build artifact and not committed. Tests that
/// need it fail with instructions when it has not been built.
fn gallery_source() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/gallery/dist/quotes.js");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("run `just gallery-dist` to build the gallery bundle"))
}

fn chart_pictures(frame: &session::FrameOutput, height: f32) -> Vec<(u64, usize)> {
    let Some(tree) = frame.layers.as_deref() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for picture in &tree.pictures {
        for command in picture.commands().iter() {
            if let Command::Canvas {
                height: canvas_height,
                list,
                ..
            } = command
                && (canvas_height - height).abs() < 0.5
            {
                found.push((
                    picture.generation,
                    std::sync::Arc::as_ptr(&list.body) as usize,
                ));
            }
        }
    }
    found
}

fn chart_origin(frame: &session::FrameOutput, height: f32) -> Option<(f32, f32)> {
    let mut found = None;
    visit_commands(frame, &mut |command, tx, ty| {
        if let Command::Canvas {
            x,
            y,
            height: canvas_height,
            ..
        } = command
            && (canvas_height - height).abs() < 0.5
        {
            found = Some((tx + *x, ty + *y));
        }
    });
    found
}

fn volume_readout(frame: &session::FrameOutput) -> bool {
    texts(frame).iter().any(|text| text.starts_with("成交量 "))
}

fn chart_recorded_volume(frame: &session::FrameOutput, height: f32) -> bool {
    let mut found = false;
    visit_commands(frame, &mut |command, _, _| {
        if let Command::Canvas {
            height: canvas_height,
            list,
            ..
        } = command
            && (canvas_height - height).abs() < 0.5
        {
            found |= list.ops().iter().any(
                |op| matches!(op, impasto::ui::scene::CanvasOp::Text(text) if text.utf8.contains("成交量")),
            );
        }
    });
    found
}

/// Center of the first button or tab whose accessible label matches exactly.
/// Icon controls have no text to spot, so the tests reach them by label.
fn label_spot(session: &mut JsSession, label: &str) -> Option<(f32, f32)> {
    let update = session.semantics()?;
    update
        .nodes
        .iter()
        .find(|node| {
            matches!(
                node.role,
                impasto::ui::semantics::SemanticsRole::Button
                    | impasto::ui::semantics::SemanticsRole::Tab
            ) && node.label == label
        })
        .map(|node| {
            (
                node.rect.x + node.rect.w / 2.0,
                node.rect.y + node.rect.h / 2.0,
            )
        })
}

fn wait_for_label(session: &mut JsSession, time: &mut f64, expected: &str) -> session::FrameOutput {
    for _ in 0..48 {
        *time += 16.0;
        let frame = session.frame(session::FrameTime::at(*time));
        let errors = session.take_faults();
        assert!(errors.is_empty(), "waiting for {expected}: {errors:?}");
        if frame.layers.is_some() && label_spot(session, expected).is_some() {
            return frame;
        }
    }
    panic!("missing label {expected}");
}

fn click_label(session: &mut JsSession, label: &str) {
    let (x, y) = label_spot(session, label).unwrap_or_else(|| panic!("missing label {label}"));
    click(session, x, y);
}

fn wait_for_text(
    session: &mut dyn Session,
    time: &mut f64,
    expected: &str,
) -> session::FrameOutput {
    let mut seen = Vec::new();
    for _ in 0..48 {
        *time += 16.0;
        let frame = session.frame(session::FrameTime::at(*time));
        let errors = session.take_faults();
        assert!(errors.is_empty(), "waiting for {expected}: {errors:?}");
        if frame.layers.is_some() {
            let labels = texts(&frame);
            if labels.iter().any(|text| text == expected) {
                return frame;
            }
            seen = labels;
        }
    }
    panic!("missing {expected} in {seen:?}");
}

fn gallery_native_modules() -> Vec<Module> {
    vec![
        Module {
            name: "Storage",
            exports: session::ModuleExports::default(),
            specifier: "@impasto/storage/native",
            methods: vec![
                Method::sync("openStorage", |_| Err("unlinked scene".into())),
                Method::sync("openSecureStorage", |_| Err("unlinked scene".into())),
                Method::sync("openTestStorage", |_| Err("unlinked scene".into())),
                Method::sync("deleteStorage", |_| Ok(PluginValue::Bool(false))),
                Method::sync("deleteSecureStorage", |_| Ok(PluginValue::Bool(false))),
                Method::sync("isSecureHostAvailable", |_| Ok(PluginValue::Bool(false))),
                Method::sync("secureGet", |_| Err("unlinked scene".into())),
                Method::sync("secureSet", |_| Err("unlinked scene".into())),
                Method::sync("secureRemove", |_| Err("unlinked scene".into())),
                Method::sync("secureContains", |_| Err("unlinked scene".into())),
                Method::sync("secureClear", |_| Err("unlinked scene".into())),
            ],
        },
        Module {
            name: "Linking",
            exports: session::ModuleExports {
                object: true,
                events: LINKING_EVENTS,
                ..Default::default()
            },
            specifier: "@impasto/linking/native",
            methods: vec![
                Method::sync("getInitialURL", |_| Ok(PluginValue::Null)),
                Method::sync("openURL", |_| Ok(PluginValue::Null)),
                Method::sync("canOpenURL", |_| Ok(PluginValue::Bool(false))),
            ],
        },
        Module {
            name: "Clipboard",
            exports: session::ModuleExports {
                object: true,
                ..Default::default()
            },
            specifier: "@impasto/clipboard/native",
            methods: vec![
                Method::sync("getString", |_| Ok(PluginValue::Str(String::new()))),
                Method::sync("setString", |_| Ok(PluginValue::Null)),
            ],
        },
        Module {
            name: "Devtools",
            exports: Default::default(),
            specifier: "@impasto/devtools/native",
            methods: vec![
                Method::sync("enabled", |_| Ok(PluginValue::Bool(false))),
                Method::sync("openSource", |_| Ok(PluginValue::Bool(false))),
            ],
        },
    ]
}

fn gallery_plugin_manifest(
    framework: &std::path::Path,
    modules: &[Module],
) -> crate::bundler::PluginManifest {
    let packages = framework.join("packages");
    let entries = [
        ("@impasto/storage", "storage/src/index.ts"),
        ("@impasto/clipboard", "clipboard/src/index.ts"),
        ("@impasto/devtools", "devtools/src/index.ts"),
        ("@impasto/linking", "linking/src/index.ts"),
    ]
    .into_iter()
    .map(|(spec, rel)| (spec.to_owned(), packages.join(rel)))
    .collect();
    let native_modules = modules.iter().map(|module| {
        (
            module.specifier.to_owned(),
            module
                .methods
                .iter()
                .map(|method| method.name.to_owned())
                .collect(),
        )
    });
    crate::bundler::PluginManifest::new(
        "headless".to_owned(),
        entries,
        Default::default(),
        native_modules,
    )
}

/// Host modules the gallery bundle imports. Devtools stays off so the
/// panel does not change the page the assertions read.
fn gallery_host() -> ModuleConfig {
    ModuleConfig {
        asset_reader: None,
        registry: std::sync::Arc::new(ModuleRegistry::new(gallery_native_modules())),
        exec: std::sync::Arc::new(ImmediateExec),
        settle: std::sync::Arc::new(|_token| session::Settle::new(|_result| {})),
        post_delivery: None,
        transport_clock: None,
        script_execution: Default::default(),
        platform_view_capabilities: None,
    }
}

/// The gallery bundle is a build artifact and not committed. Tests that
/// need it fail with instructions when it has not been built. Returns
/// `None` when the interpreter is not linked; callers already early-return.
fn open_gallery() -> Option<Box<JsSession>> {
    open_gallery_source(&gallery_source())
}

/// The concrete session type keeps `semantics()` reachable for the label-based helpers.
fn open_gallery_source(source: &str) -> Option<Box<JsSession>> {
    {
        match JsSession::open_with(
            source,
            "test.js",
            impasto::ui::text::MonoShaper::default(),
            Box::new(|level, line| eprintln!("[js {level}] {line}")),
            gallery_host(),
        ) {
            Ok(session) => Some(Box::new(session)),
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn watchlist_page_shows_prices() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let shown = texts(&first);
    assert!(
        shown.iter().any(|text| text == "综合指数"),
        "{shown:?} error={:?} faults={:?}",
        session.take_script_error(),
        session.take_faults()
    );
    assert!(shown.iter().any(|text| text == "腾讯控股"), "{shown:?}");
    assert!(
        shown.iter().any(|text| text == "42"),
        "the default watchlist should show all 42 stocks: {shown:?}"
    );
    let mut sparks = 0;
    visit_commands(&first, &mut |command, _, _| {
        if matches!(command, Command::Canvas { list, .. } if !list.ops().is_empty()) {
            sparks += 1;
        }
    });
    assert!(sparks > 0, "no sparklines: {:?}", session.take_faults());
    // Binder write-on-bind: price cells carry formatted numbers already.
    assert!(
        shown.iter().any(|text| text.ends_with(".00")
            || text.ends_with(".20")
            || text.ends_with(".40")
            || text.ends_with(".60")
            || text.ends_with(".80")
            || text.chars().any(|c| c == '.')),
        "no formatted price in {shown:?}"
    );
}

#[test]
fn account_tab_renders_equity_and_positions() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let first = pump_first(session.as_mut());
    assert!(
        texts(&first).iter().any(|text| text == "综合指数"),
        "{:?}",
        texts(&first)
    );
    assert!(
        !texts(&first)
            .iter()
            .any(|text| text.contains("not a function")),
        "{:?}",
        texts(&first)
    );
    click_label(session.as_mut(), "账户");
    let mut shown = session.frame(session::FrameTime::at(16.0));
    for step in 0..6 {
        let next = session.frame(session::FrameTime::at(32.0 + f64::from(step) * 16.0));
        if next.layers.is_some() {
            shown = next;
        }
    }
    let labels = texts(&shown);
    for expected in [
        "总资产",
        "可用资金",
        "持仓市值",
        "累计盈亏",
        "成本价",
        "仓位",
        "今日盈亏",
    ] {
        assert!(
            labels.iter().any(|text| text == expected),
            "{expected} missing {labels:?}"
        );
    }
    // Seed positions are present with a formatted price badge.
    assert!(labels.iter().any(|text| text == "00700"), "{labels:?}");
    assert!(!labels.iter().any(|text| text.contains("not a function")));
    assert!(
        !labels.iter().any(|text| text == "综合指数"),
        "account tab replaced the board {labels:?}"
    );
}

fn visible_watch_rows(frame: &session::FrameOutput) -> Vec<(String, f32)> {
    let mut rows = Vec::new();
    visit_commands(frame, &mut |command, _, origin_y| {
        if let Command::Text {
            shaped: Some(shaped),
            y,
            ..
        } = command
        {
            let text = mono_text(shaped);
            if IN_WATCHLIST_NAMES.contains(&text.as_str()) {
                rows.push((text, *y + origin_y));
            }
        }
    });
    rows.sort_by(|left, right| left.1.total_cmp(&right.1));
    rows
}

const IN_WATCHLIST_NAMES: &[&str] = &[
    "腾讯控股",
    "阿里巴巴",
    "美团",
    "中国移动",
    "小米集团",
    "中国平安",
    "友邦保险",
    "理想汽车",
    "小鹏汽车",
    "京东集团",
    "Apple",
    "NVIDIA",
    "贵州茅台",
    "宁德时代",
    "Tesla",
];

#[test]
fn watchlist_publishes_quotes_during_drag_and_coast() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let start = visible_watch_rows(&first);
    let (x, y) = text_spot(&first, "小米集团");
    session.pointer(PointerEvent::new(Phase::Down, x, y, time));
    let mut dragged = first;
    for step in 1u16..=3 {
        time += 16.0;
        session.pointer(PointerEvent::new(
            Phase::Move,
            x,
            y - 20.0 * f32::from(step),
            time,
        ));
        let frame = session.frame(session::FrameTime::at(time));
        if frame.layers.is_some() {
            dragged = frame;
        }
    }
    let moved = visible_watch_rows(&dragged);
    assert!(
        start.iter().any(|(name, y)| moved
            .iter()
            .any(|(row, offset)| name == row && y - offset > 8.0)),
        "the gesture at ({x}, {y}) did not scroll the watchlist: {start:?} -> {moved:?}"
    );
    let clock = |frame: &session::FrameOutput| {
        texts(frame).into_iter().find(|text| {
            text.len() == 8 && text.as_bytes()[2] == b':' && text.as_bytes()[5] == b':'
        })
    };
    let mut last_clock = clock(&dragged).expect("market clock");
    let mut updated_while_dragging = false;
    let mut drag_sparks_redrawn = false;
    for step in 1u16..=40 {
        time += 16.0;
        session.pointer(PointerEvent::new(
            Phase::Move,
            x,
            y - 60.0 - f32::from(step),
            time,
        ));
        let frame = session.frame(session::FrameTime::at(time));
        assert!(session.take_faults().is_empty(), "watchlist frame failed");
        if let Some(next) = clock(&frame) {
            if next != last_clock {
                updated_while_dragging = true;
                drag_sparks_redrawn |= redraws(&frame) > 0;
                last_clock = next;
            }
            dragged = frame;
        }
    }
    assert!(
        updated_while_dragging,
        "market clock stalled during the drag"
    );
    assert!(drag_sparks_redrawn, "sparklines stalled during the drag");

    let mut last_rows = visible_watch_rows(&dragged);
    for step in 1u16..=4 {
        time += 16.0;
        session.pointer(PointerEvent::new(
            Phase::Move,
            x,
            y - 100.0 - 20.0 * f32::from(step),
            time,
        ));
        let frame = session.frame(session::FrameTime::at(time));
        if let Some(next) = clock(&frame) {
            last_clock = next;
            last_rows = visible_watch_rows(&frame);
        }
    }
    time += 16.0;
    session.pointer(PointerEvent::new(Phase::Up, x, y - 180.0, time));
    let mut coasting = false;
    let mut updated_while_coasting = false;
    for _ in 0..40 {
        let frame = session.frame(session::FrameTime::at(time));
        assert!(session.take_faults().is_empty(), "watchlist frame failed");
        if let Some(next) = clock(&frame) {
            let rows = visible_watch_rows(&frame);
            let moved = !rows.is_empty() && rows != last_rows;
            coasting |= moved;
            updated_while_coasting |= moved && next != last_clock && redraws(&frame) > 0;
            last_clock = next;
            last_rows = rows;
        }
        time += 16.0;
    }
    assert!(coasting, "the gesture did not start inertial scrolling");
    assert!(
        updated_while_coasting,
        "quotes did not update while the list was coasting"
    );
}

#[test]
fn scrolled_watch_rows_stay_in_order() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut shown = pump_first(session.as_mut());
    let next = session.frame(session::FrameTime::at(16.0));
    if next.layers.is_some() {
        shown = next;
    }
    for step in 0..6 {
        let next = session.frame(session::FrameTime::at(32.0 + f64::from(step) * 16.0));
        if next.layers.is_some() {
            shown = next;
        }
    }
    let start = visible_watch_rows(&shown);
    assert!(
        start.len() >= 2,
        "need visible rows, texts {:?}",
        texts(&shown)
    );
    let (x, y) = text_spot(&shown, "小米集团");
    for step in 0..6 {
        let time = 200.0 + f64::from(step) * 80.0;
        session.pointer(PointerEvent::new(Phase::Down, x, y, time));
        session.pointer(PointerEvent::new(Phase::Move, x, y - 120.0, time + 16.0));
        session.pointer(PointerEvent::new(Phase::Up, x, y - 120.0, time + 32.0));
        for tick in 0..4 {
            let frame = session.frame(session::FrameTime::at(time + 48.0 + f64::from(tick) * 16.0));
            if frame.layers.is_some() {
                shown = frame;
            }
        }
        let rows = visible_watch_rows(&shown);
        assert!(
            rows.len() >= 2,
            "rows disappeared {:?} after drag {step}",
            texts(&shown)
        );
    }
}

#[test]
fn settings_tab_renders_preferences_and_returns_to_the_watchlist() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let _first = pump_first(session.as_mut());
    click_label(session.as_mut(), "设置");
    let mut shown = session.frame(session::FrameTime::at(16.0));
    for step in 0..6 {
        let next = session.frame(session::FrameTime::at(32.0 + f64::from(step) * 16.0));
        if next.layers.is_some() {
            shown = next;
        }
    }
    let labels = texts(&shown);
    for expected in ["涨跌配色", "语言", "行情速度", "重置模拟账户"] {
        assert!(
            labels.iter().any(|text| text == expected),
            "{expected} missing {labels:?}"
        );
    }
    click_label(session.as_mut(), "行情");
    let mut back = session.frame(session::FrameTime::at(160.0));
    for step in 0..6 {
        let next = session.frame(session::FrameTime::at(176.0 + f64::from(step) * 16.0));
        if next.layers.is_some() {
            back = next;
        }
    }
    assert!(
        texts(&back).iter().any(|text| text == "综合指数"),
        "{:?}",
        texts(&back)
    );
}

#[test]
fn stocks_desktop_switches_symbols_and_keeps_chart_and_book_inline() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&Metrics::new(1360.0, 820.0, 1.0));
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "价格区间");
    let shown = texts(&first);
    assert!(
        shown.iter().any(|text| text == "综合指数") && shown.iter().any(|text| text == "盘口"),
        "{shown:?}"
    );
    let (chart_x, _) = text_spot(&first, "分时");
    let (book_x, _) = text_spot(&first, "盘口");
    assert!(
        chart_x > 300.0 && book_x > chart_x + 400.0,
        "chart {chart_x}, book {book_x}"
    );

    // Alibaba sits near the top of the markets list so it stays mounted at this height.
    let (x, y) = text_spot(&first, "阿里巴巴");
    click(session.as_mut(), x, y);
    let changed = wait_for_text(session.as_mut(), &mut time, "阿里巴巴");
    assert_eq!(
        texts(&changed)
            .iter()
            .filter(|text| **text == "09988")
            .count(),
        2,
        "selected symbol should appear in both panes"
    );
    let (x, y) = text_spot(&changed, "5 → 10");
    click(session.as_mut(), x, y);
    let ten = wait_for_text(session.as_mut(), &mut time, "A10");
    assert!(
        texts(&ten).iter().any(|text| text == "A10")
            && texts(&ten).iter().any(|text| text == "B10")
    );
    let (x, y) = text_spot(&ten, "1D");
    click(session.as_mut(), x, y);
    let candles = wait_for_text(session.as_mut(), &mut time, "MA20");
    let mut plot = None;
    visit_commands(&candles, &mut |command, tx, ty| {
        if let Command::Canvas { x, y, height, .. } = command
            && *height == 320.0
        {
            plot = Some((tx + *x, ty + *y));
        }
    });
    let (x, y) = plot.expect("daily candle plot");
    session.pointer(PointerEvent::new(Phase::Down, x + 120.0, y + 40.0, time));
    time += 16.0;
    session.pointer(PointerEvent::new(Phase::Move, x + 144.0, y + 40.0, time));
    time += 16.0;
    let mut focus = session.frame(session::FrameTime::at(time));
    for _ in 0..3 {
        if volume_readout(&focus) {
            break;
        }
        time += 16.0;
        let next = session.frame(session::FrameTime::at(time));
        if next.layers.is_some() {
            focus = next;
        }
    }
    assert!(
        volume_readout(&focus),
        "crosshair should show a candle readout, got {:?}",
        texts(&focus)
    );
    assert!(
        !chart_recorded_volume(&focus, 320.0),
        "main chart should not record the crosshair readout"
    );
    let errors = session.take_faults();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn stocks_phone_crosshair_keeps_the_chart_picture() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let (x, y) = text_spot(&first, "腾讯控股");
    click(session.as_mut(), x, y);
    let _opening = wait_for_label(session.as_mut(), &mut time, "返回");
    let detail = wait_for_text(session.as_mut(), &mut time, "价格区间");
    let (daily_x, daily_y) = text_spot(&detail, "1D");
    click(session.as_mut(), daily_x, daily_y);
    wait_for_text(session.as_mut(), &mut time, "MA5");
    click_label(session.as_mut(), "暂停行情");
    // A quiet frame did not re-record a canvas. The chart box from the last
    // submitted tree is still where the pointer hits.
    let mut baseline = None;
    let mut point = None;
    let mut last_spot = None;
    let mut held_spot = None;
    let mut held_pictures = None;
    for _ in 0..8 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        let errors = session.take_faults();
        assert!(errors.is_empty(), "{errors:?}");
        if let Some(spot) = chart_origin(&frame, 204.0) {
            let pictures = chart_pictures(&frame, 204.0);
            if pictures.len() == 1 {
                held_spot = Some(spot);
                held_pictures = Some(pictures);
            }
        }
        let (Some((plot_x, plot_y)), Some(pictures)) = (held_spot, held_pictures.clone()) else {
            continue;
        };
        last_spot = Some((plot_x, plot_y));
        let x = plot_x + 16.0;
        let y = plot_y + 30.0;
        let placed = (8.0..302.0).contains(&x) && (8.0..600.0).contains(&y);
        if redraws(&frame) == 0 && placed {
            baseline = Some(pictures);
            point = Some((x, y));
            break;
        }
    }
    let baseline = baseline.unwrap_or_else(|| panic!("chart canvas spot={last_spot:?}"));
    let (x, y) = point.expect("chart point");

    session.pointer(PointerEvent::new(Phase::Down, x, y, time));
    time += 16.0;
    session.pointer(PointerEvent::new(Phase::Move, x + 24.0, y, time));
    time += 16.0;
    let mut dragged = session.frame(session::FrameTime::at(time));
    for _ in 0..3 {
        if volume_readout(&dragged) {
            break;
        }
        time += 16.0;
        let next = session.frame(session::FrameTime::at(time));
        if next.layers.is_some() {
            dragged = next;
        }
    }
    assert!(
        volume_readout(&dragged),
        "crosshair tooltip missing {:?}",
        texts(&dragged)
    );
    let same_chart = |frame: &session::FrameOutput, step: &str| {
        if frame.layers.is_none() {
            assert_eq!(redraws(frame), 0, "{step}");
            return;
        }
        assert_eq!(
            chart_pictures(frame, 204.0),
            baseline,
            "{step} redraws={}",
            redraws(frame)
        );
        assert!(!chart_recorded_volume(frame, 204.0), "{step}");
    };
    same_chart(&dragged, "crosshair opens");
    assert_eq!(redraws(&dragged), 0, "press and drag must skip Canvas draw");
    let first_readout = texts(&dragged);
    session.pointer(PointerEvent::new(Phase::Move, x + 48.0, y, time));
    time += 16.0;
    let dragged = session.frame(session::FrameTime::at(time));
    same_chart(&dragged, "horizontal drag again");
    assert!(volume_readout(&dragged));
    assert_ne!(texts(&dragged), first_readout);
    assert_eq!(
        dragged
            .phases
            .expect("timed gallery frame")
            .trace
            .root_layouts,
        0,
        "changing the selected daily bar should keep ancestor layout"
    );

    session.pointer(PointerEvent::new(Phase::Cancel, x + 48.0, y, time));
    time += 16.0;
    let mut cancelled = session.frame(session::FrameTime::at(time));
    for _ in 0..3 {
        if !volume_readout(&cancelled) && cancelled.layers.is_some() {
            break;
        }
        time += 16.0;
        let next = session.frame(session::FrameTime::at(time));
        if next.layers.is_some() {
            cancelled = next;
        }
    }
    assert!(
        !volume_readout(&cancelled),
        "cancel should clear the crosshair {:?}",
        texts(&cancelled)
    );
    same_chart(&cancelled, "crosshair cancels");
    assert_eq!(redraws(&cancelled), 0, "cancel must skip Canvas draw");

    let (_, before_y) = text_spot(&dragged, "分时");
    session.pointer(PointerEvent::new(Phase::Down, x, y, time));
    time += 16.0;
    session.pointer(PointerEvent::new(Phase::Move, x, y - 80.0, time));
    time += 16.0;
    let mut scrolled = None;
    for _ in 0..4 {
        let frame = session.frame(session::FrameTime::at(time));
        time += 16.0;
        let errors = session.take_faults();
        assert!(errors.is_empty(), "{errors:?}");
        if frame.layers.is_some() {
            assert!(!chart_recorded_volume(&frame, 204.0), "vertical scroll");
        }
        if texts(&frame).iter().any(|text| text == "分时") {
            scrolled = Some(text_spot(&frame, "分时").1);
            break;
        }
    }
    let after_y = scrolled.expect("分时 stayed visible");
    assert_ne!(after_y, before_y, "vertical drag should scroll the page");
    session.pointer(PointerEvent::new(Phase::Cancel, x, y - 80.0, time));
    time += 16.0;
    let ended = session.frame(session::FrameTime::at(time));
    assert!(ended.phases.is_some(), "scroll cancel");
    assert!(!chart_recorded_volume(&ended, 204.0), "scroll cancel");
}

#[test]
fn stock_detail_coasts_between_live_market_updates() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let (x, y) = text_spot(&first, "腾讯控股");
    click(session.as_mut(), x, y);
    let detail = wait_for_text(session.as_mut(), &mut time, "价格区间");
    let (x, y) = text_spot(&detail, "分时");
    let y = y + 80.0;
    session.pointer(PointerEvent::new(Phase::Down, x, y, time));
    for distance in [30.0, 70.0] {
        time += 16.0;
        session.pointer(PointerEvent::new(Phase::Move, x, y - distance, time));
        session.frame(session::FrameTime::at(time));
    }
    time += 16.0;
    session.pointer(PointerEvent::new(Phase::Up, x, y - 70.0, time));

    let mut layers = None;
    let mut eligibility = None;
    for _ in 0..8 {
        let frame = session.frame(session::FrameTime::at(time));
        time += 16.0;
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if let Some(next) = frame.layers {
            layers = Some(next);
        }
        let Some(scene) = &layers else {
            continue;
        };
        if scene.tracks.iter().any(|track| {
            track.prop == impasto::ui::scene::CompositorProp::ScrollY
                && track.threshold_window.is_some()
        }) {
            let result = session.compositor_eligibility(&scene.tracks);
            if result.is_ok() {
                return;
            }
            eligibility = Some(result);
        }
    }
    panic!(
        "stock detail should coast with a section threshold window, eligibility: {eligibility:?}"
    );
}

#[test]
fn stocks_phone_opens_detail_and_order_ticket() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let (x, y) = text_spot(&first, "腾讯控股");
    click(session.as_mut(), x, y);
    let opening = wait_for_label(session.as_mut(), &mut time, "返回");
    assert!(texts(&opening).iter().any(|text| text == "买入"));
    assert!(!texts(&opening).iter().any(|text| text == "盘口"));
    let mut detail = wait_for_text(session.as_mut(), &mut time, "价格区间");
    for _ in 0..20 {
        time += 16.0;
        let next = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if next.layers.is_some() {
            detail = next;
        }
    }
    let (x, y) = text_spot(&detail, "买入");
    click(session.as_mut(), x, y);
    wait_for_text(session.as_mut(), &mut time, "模拟下单");
}

#[test]
fn stocks_phone_reopens_during_exit_without_leaving_a_detail() {
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let home = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let (x, y) = text_spot(&home, "腾讯控股");
    let (other_x, other_y) = text_spot(&home, "阿里巴巴");
    click(session.as_mut(), x, y);
    wait_for_label(session.as_mut(), &mut time, "返回");
    click(session.as_mut(), other_x, other_y);
    let detail = wait_for_text(session.as_mut(), &mut time, "价格区间");
    let (settled_x, _) = text_spot(&detail, "价格区间");
    click_label(session.as_mut(), "返回");
    // Let the exit slide run for a few frames before re-tapping the home row.
    let mut exiting = detail;
    for _ in 0..9 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        if frame.layers.is_some() {
            exiting = frame;
        }
    }
    // The leaving page has travelled right of the home row it covers.
    let (leaving_x, _) = text_spot(&exiting, "价格区间");
    assert!(
        leaving_x > settled_x && leaving_x > other_x,
        "exit slide did not move the detail: {settled_x} -> {leaving_x}, home row at {other_x}"
    );
    click(session.as_mut(), other_x, other_y);
    let mut reopened = wait_for_text(session.as_mut(), &mut time, "价格区间");
    let labels = texts(&reopened);
    assert_eq!(labels.iter().filter(|label| **label == "09988").count(), 1);
    assert!(!labels.iter().any(|label| label == "00700"), "{labels:?}");
    session.input(InputEvent::Back);
    for _ in 0..48 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if frame.layers.is_some() {
            reopened = frame;
        }
    }
    let shown = texts(&reopened);
    assert!(shown.iter().any(|text| text == "综合指数"), "{shown:?}");
    assert!(label_spot(session.as_mut(), "返回").is_none(), "{shown:?}");

    // Re-measure: the home row sits higher now that the detail has gone.
    let (x, y) = text_spot(&reopened, "腾讯控股");
    click(session.as_mut(), x, y);
    wait_for_text(session.as_mut(), &mut time, "买入");
    session.input(InputEvent::Back);
    let mut landed = session.frame(session::FrameTime::at(time));
    for _ in 0..48 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        assert!(session.take_faults().is_empty());
        if frame.layers.is_some() {
            landed = frame;
            if texts(&landed).iter().any(|text| text == "综合指数")
                && label_spot(session.as_mut(), "返回").is_none()
            {
                break;
            }
        }
    }
    assert!(
        texts(&landed).iter().any(|text| text == "综合指数"),
        "back from the detail should land on the watchlist: {:?}",
        texts(&landed).iter().take(20).collect::<Vec<_>>()
    );
}

#[test]
fn repeated_stock_navigation_releases_reactive_nodes_and_quickjs_heap() {
    let framework = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let plugins = gallery_plugin_manifest(&framework, &gallery_native_modules());
    let source = crate::bundler::bundle(crate::bundler::BundleOptions {
        entry: framework.join("examples/gallery/tools/fixtures/paused-quotes.ts"),
        root: framework.clone(),
        framework,
        plugins: Some(plugins),
        ..Default::default()
    })
    .expect("bundle paused market fixture")
    .code;
    let mut session = open_gallery_source(&source).expect("open paused market");
    session.metrics(&phone());
    let mut time = 0.;
    let home = wait_for_text(session.as_mut(), &mut time, "腾讯控股");
    let (x, y) = text_spot(&home, "腾讯控股");

    let mut round_trip = |session: &mut JsSession| {
        click(session, x, y);
        wait_for_text(session, &mut time, "价格区间");
        click_label(session, "返回");
        for _ in 0..60 {
            time += 16.0;
            session.frame(session::FrameTime::at(time));
            let faults = session.take_faults();
            assert!(faults.is_empty(), "{faults:?}");
        }
    };
    round_trip(session.as_mut());
    let before = session
        .run_js_gc()
        .expect("initial garbage collection")
        .after;
    let counts_before = session.test_live_counts();
    for _ in 0..24 {
        round_trip(session.as_mut());
    }
    let after = session.run_js_gc().expect("final garbage collection").after;
    let counts_after = session.test_live_counts();
    eprintln!(
        "Gallery 24 stock round trips at paused market: malloc {} -> {} bytes, live {} -> {} bytes, graph/scene {counts_before:?} -> {counts_after:?}",
        before.malloc_size, after.malloc_size, before.memory_used_size, after.memory_used_size,
    );
    assert_eq!(counts_after, counts_before);
    assert!(
        after.malloc_size <= before.malloc_size + (512 << 10),
        "heap grew from {} to {} bytes",
        before.malloc_size,
        after.malloc_size,
    );
}

#[test]
fn stock_chart_horizontal_wheel_pans_immediately_without_vertical_scroll_and_settles_scale() {
    use impasto::ui::input::ScrollPhase;
    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&Metrics::new(1280.0, 800.0, 2.0));
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "分时");
    let (daily_x, daily_y) = text_spot(&first, "1D");
    click(session.as_mut(), daily_x, daily_y);
    wait_for_text(session.as_mut(), &mut time, "MA5");
    click_label(session.as_mut(), "暂停行情");

    // Settle initial frame after switching to 1D and pausing quotes.
    let mut chart_spot = None;
    let mut baseline_pictures = None;
    let mut before_y = None;
    for _ in 0..10 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if let Some(spot) = chart_origin(&frame, 320.0) {
            chart_spot = Some(spot);
            baseline_pictures = Some(chart_pictures(&frame, 320.0));
            if texts(&frame).iter().any(|t| t == "分时") {
                before_y = Some(text_spot(&frame, "分时").1);
            }
        }
        if chart_spot.is_some() && redraws(&frame) == 0 {
            break;
        }
    }
    let (plot_x, plot_y) = chart_spot.expect("desktop 1D chart canvas origin");
    let baseline_pictures = baseline_pictures.expect("baseline chart picture");
    let before_y = before_y.expect("分时 tab y before wheel");
    let cx = plot_x + 120.0;
    let cy = plot_y + 100.0;

    // Small trackpad horizontal swipe (< slot/2 per sample) with minor vertical noise:
    // must immediately redraw/pan on the very first sample and must NOT scroll vertically.
    session.pointer(PointerEvent::wheel_with_phase(
        cx,
        cy,
        time,
        -1.6,
        0.5,
        ScrollPhase::Began,
    ));
    time += 16.0;
    let first_pan = session.frame(session::FrameTime::at(time));
    let faults = session.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
    assert!(
        redraws(&first_pan) > 0,
        "small horizontal wheel delta (-1.6pt) must pan immediately without waiting for slot/2 threshold"
    );
    assert_ne!(
        chart_pictures(&first_pan, 320.0),
        baseline_pictures,
        "chart picture should update immediately on first horizontal wheel sample"
    );
    let after_first_y = text_spot(&first_pan, "分时").1;
    assert!(
        (after_first_y - before_y).abs() < 0.5,
        "horizontal chart wheel must not scroll page vertically: before={before_y}, after={after_first_y}"
    );

    // Continue panning left into historical bars with different price range, then end gesture.
    for _ in 0..18 {
        session.pointer(PointerEvent::wheel_with_phase(
            cx,
            cy,
            time,
            -12.0,
            0.8,
            ScrollPhase::Changed,
        ));
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if texts(&frame).iter().any(|t| t == "分时") {
            let y = text_spot(&frame, "分时").1;
            assert!(
                (y - before_y).abs() < 0.5,
                "page scrolled vertically mid-horizontal pan: before={before_y}, after={y}"
            );
        }
    }
    session.pointer(PointerEvent::wheel_with_phase(
        cx,
        cy,
        time,
        0.0,
        0.0,
        ScrollPhase::Ended,
    ));

    // Scale micro-animation should run across multiple frames after panning ends,
    // actually update the rendered chart picture to the new price range, and settle cleanly.
    let mut animating_frames = 0u32;
    let mut settled = false;
    let mut settled_pictures = None;
    let mut pan_end_pictures = None;
    for step in 0..80 {
        time += 16.0;
        let frame = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if step == 0 {
            pan_end_pictures = Some(chart_pictures(&frame, 320.0));
        }
        if redraws(&frame) > 0 {
            animating_frames += 1;
            settled_pictures = Some(chart_pictures(&frame, 320.0));
        } else {
            settled = true;
            break;
        }
    }
    assert!(
        animating_frames >= 2,
        "Y-axis scale micro-animation should ease across multiple frames after pan ends, got {animating_frames}"
    );
    assert_ne!(
        settled_pictures, pan_end_pictures,
        "animated Y-axis scale must converge to the new visible high/low instead of freezing"
    );
    assert!(
        settled,
        "animated chart scale should settle cleanly to 0 redraws when idle"
    );
}

#[test]
fn gallery_market_tick_scene_delta_distribution() {
    use impasto::ui::scene::SceneChanges;

    let Some(mut session) = open_gallery() else {
        return;
    };
    session.metrics(&phone());
    let mut time = 0.0;
    let first = wait_for_text(session.as_mut(), &mut time, "综合指数");
    let faults = session.take_faults();
    assert!(faults.is_empty(), "{faults:?}");

    let mut total_layers = 0usize;
    let mut total_pictures = 0usize;
    let mut cacheable_pictures = 0usize;
    if let Some(tree) = first.layers.as_deref() {
        total_layers = tree.layers.len();
        total_pictures = tree.pictures.len();
        cacheable_pictures = tree
            .pictures
            .iter()
            .filter(|p| p.cache_meta().is_phase1_cacheable())
            .count();
    }

    let mut submitted_frames = 0u32;
    let mut pictures_deltas = 0u32;
    let mut layer_value_deltas = 0u32;
    let mut topology_deltas = 0u32;
    let mut no_delta_frames = 0u32;
    let mut changed_layers_sum = 0usize;
    let mut changed_layers_max = 0usize;
    let mut updated_pics_sum = 0usize;

    // Step 25 ticks at 200ms intervals (~5s of live market updates on Watchlist).
    for _ in 0..25 {
        time += 200.0;
        let frame = session.frame(session::FrameTime::at(time));
        let faults = session.take_faults();
        assert!(faults.is_empty(), "{faults:?}");
        if let Some(tree) = frame.layers.as_deref() {
            submitted_frames += 1;
            total_layers = tree.layers.len();
            total_pictures = tree.pictures.len();
            match frame.scene_delta.as_ref() {
                None => no_delta_frames += 1,
                Some(delta) => {
                    let changed = delta
                        .removed_or_changed
                        .len()
                        .max(delta.inserted_or_changed.len());
                    changed_layers_sum += changed;
                    changed_layers_max = changed_layers_max.max(changed);
                    match &delta.changes {
                        SceneChanges::Pictures(updates) => {
                            pictures_deltas += 1;
                            updated_pics_sum += updates.len();
                        }
                        SceneChanges::LayerValues => layer_value_deltas += 1,
                        SceneChanges::Topology => topology_deltas += 1,
                    }
                }
            }
        }
    }

    eprintln!(
        "GALLERY_BASELINE: total_layers={total_layers} total_pictures={total_pictures} \
         cacheable_pictures={cacheable_pictures} submitted={submitted_frames} \
         pictures_deltas={pictures_deltas} layer_value_deltas={layer_value_deltas} \
         topology_deltas={topology_deltas} no_delta={no_delta_frames} \
         changed_layers_sum={changed_layers_sum} changed_layers_max={changed_layers_max} \
         updated_pics_sum={updated_pics_sum}"
    );
    assert!(
        submitted_frames > 0,
        "expected live market ticks to submit frames"
    );
    assert_eq!(
        no_delta_frames, 0,
        "live market ticks should produce SceneDelta"
    );
}
