//! Persistent references owned by the render-thread reactive graph.
use super::{Inner, vm::Host};
use crate::reactive::{CallResult, Eval, Graph as Arena, Id};
use rquickjs::{Ctx, Persistent, Value as JsValue};
use std::rc::Weak;

#[derive(Clone)]
pub(super) struct Value {
    host: Weak<Host>,
    saved: Persistent<JsValue<'static>>,
}
impl Value {
    pub(super) fn save<'js>(ctx: &Ctx<'js>, host: &Host, value: JsValue<'js>) -> Self {
        Self {
            host: host.downgrade(),
            saved: Persistent::save(ctx, value),
        }
    }
    pub(super) fn restore<'js>(self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        self.saved.restore(ctx)
    }
}
#[derive(Clone, Copy)]
pub(super) struct JsEval;

pub(super) enum Cleanup {
    Script(Value),
    UnattachedNode(Weak<Host>, crate::tree::NodeId),
}

enum CallReturn {
    Value,
    Cleanup,
    Discard,
}

impl JsEval {
    fn invoke(
        self,
        graph: &Arena<Self>,
        func: &Value,
        prev: Option<Value>,
        mode: CallReturn,
    ) -> CallResult<Value, Cleanup> {
        let Some(host) = func.host.upgrade() else {
            return CallResult::Failed;
        };
        if matches!(mode, CallReturn::Discard) && host.is_closing() && host.past_deadline() {
            return CallResult::Failed;
        }
        let marks = &host.inner().marks;
        let started = if marks.trace_enabled.get() {
            super::frame::bump(&marks.callbacks);
            (!marks.callback_active.replace(true)).then(std::time::Instant::now)
        } else {
            None
        };
        let result = host.with(|ctx| {
            let result = (|| {
                let function = rquickjs::Function::from_value(func.saved.clone().restore(&ctx)?)?;
                let mut args =
                    rquickjs::function::Args::new(ctx.clone(), usize::from(prev.is_some()));
                if let Some(prev) = prev {
                    args.push_arg(prev.restore(&ctx)?)?;
                }
                function.call_arg::<JsValue>(args)
            })();
            match result {
                Ok(value) => match mode {
                    CallReturn::Value => CallResult::Value {
                        value: Some(Value::save(&ctx, &host, value)),
                        cleanup: None,
                    },
                    CallReturn::Cleanup => CallResult::Value {
                        value: None,
                        cleanup: value
                            .is_function()
                            .then(|| Cleanup::Script(Value::save(&ctx, &host, value))),
                    },
                    CallReturn::Discard => CallResult::Value {
                        value: None,
                        cleanup: None,
                    },
                },
                Err(error) => {
                    if !error.is_exception() {
                        rquickjs::Exception::throw_type(&ctx, &error.to_string());
                    }
                    host.reactive_error(&ctx, graph.owner().map_or(0, Id::to_raw));
                    CallResult::Failed
                }
            }
        });
        if let Some(started) = started {
            marks.callback_active.set(false);
            marks
                .callback_time
                .set(marks.callback_time.get() + started.elapsed());
        }
        result
    }
}
impl Eval for JsEval {
    type Value = Value;
    type Func = Value;
    type Cleanup = Cleanup;
    fn dup(self, value: &Value) -> Value {
        value.clone()
    }
    fn free(self, value: Value) {
        drop(value);
    }
    fn call(
        self,
        graph: &Arena<Self>,
        func: &Value,
        prev: Option<Value>,
    ) -> CallResult<Value, Cleanup> {
        self.invoke(graph, func, prev, CallReturn::Value)
    }
    fn effect(
        self,
        graph: &Arena<Self>,
        func: &Value,
        prev: Option<Value>,
    ) -> CallResult<Value, Cleanup> {
        self.invoke(graph, func, prev, CallReturn::Cleanup)
    }
    fn same(self, a: &Value, b: &Value) -> bool {
        a.host
            .upgrade()
            .is_some_and(|host| host.same_saved(&a.saved, &b.saved))
    }

    fn run_cleanup(self, graph: &Arena<Self>, cleanup: Cleanup) {
        match cleanup {
            Cleanup::Script(cleanup) => {
                drop(
                    graph.untrack(|graph| self.invoke(graph, &cleanup, None, CallReturn::Discard)),
                );
            }
            Cleanup::UnattachedNode(host, id) => {
                if let Some(host) = host.upgrade() {
                    host.discard_if_unattached(id);
                }
            }
        }
    }
}

pub(super) type Graph = Arena<JsEval>;

pub(super) fn release_all(inner: &Inner) {
    // A cleanup may allocate another root. Retire it before releasing the VM.
    while inner.graph.node_count() != 0 {
        inner.graph.clear(JsEval);
    }
}
