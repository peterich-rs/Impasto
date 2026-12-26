use engine::input::{Phase, PointerEvent};
use engine::scene::{CanvasComposite, CanvasOp, Gradient, LayerKind};
use engine::session::{
    Brightness, FrameOutput, FrameTime, ImeUpdate, InputEvent, Key, KeyPress, PlatformSettings,
};
use engine::text::MonoShaper;

use super::*;
use impasto_runtime_js::JsSession;

fn launch(source: &str) -> JsSession {
    let mut app = JsSession::open(
        &tsx(source),
        "regressions.js",
        MonoShaper::default(),
        no_log(),
    )
    .expect("open regression fixture");
    app.metrics(&metrics());
    app
}

fn key(app: &mut JsSession, key: Key) {
    app.input(InputEvent::Key(KeyPress::new(key)));
}

mod dom_input_overlay;
mod list_and_focus;
mod scroll_and_ranges;
mod spread_canvas_errors;
