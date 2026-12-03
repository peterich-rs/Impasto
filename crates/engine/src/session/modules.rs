//! Native module ABI. Sync runs inline; Promise methods pick a [`MethodExec`].

use std::sync::{Arc, RwLock};

pub use javascript::host::{
    CancelToken, EventType, HostFuture, ImmediateExec, Invoke, Method, MethodExec, MethodTypes,
    Module, ModuleExports, ModuleRegistry, NativeExtension, NativeResource, PromiseFn, Settle,
    StreamSendError, StreamSink, SyncFn, Work,
};

#[derive(Clone, Copy, Debug, Default)]
pub enum ScriptExecution {
    #[default]
    DedicatedUi,
    PlatformUi,
    /// Developer tests may exercise large fixtures and drain longer promise chains.
    HeadlessTest,
}

/// Read a validated package-relative asset with a byte limit.
pub type AssetReader = Arc<dyn Fn(&str, usize) -> Result<Arc<[u8]>, String> + Send + Sync>;

/// Composition capabilities reported by the embedder for a platform view kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformViewCapabilities {
    pub rect_overlay: bool,
    pub scene_composited: bool,
    pub accessible: bool,
    pub interactive: bool,
}

impl Default for PlatformViewCapabilities {
    fn default() -> Self {
        Self {
            rect_overlay: true,
            scene_composited: false,
            accessible: true,
            interactive: true,
        }
    }
}

/// Closure returning embedder composition capabilities for a platform view kind.
pub type PlatformViewCapabilitiesFn = Arc<dyn Fn(&str) -> PlatformViewCapabilities + Send + Sync>;

/// Registry, executor, and shared slots installed on a language session.
#[derive(Clone)]
pub struct ModuleConfig {
    pub registry: Arc<ModuleRegistry>,
    pub exec: Arc<dyn MethodExec>,
    pub settle: Arc<dyn Fn(u64) -> Settle + Send + Sync>,
    pub post_delivery: Option<Arc<dyn Fn(javascript::host::Delivery) + Send + Sync>>,
    /// Current host monotonic time in milliseconds, in the same domain as frame times.
    /// Without a host clock the session uses its explicitly driven frame clock.
    pub transport_clock: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub script_execution: ScriptExecution,
    pub asset_reader: Option<AssetReader>,
    pub platform_view_capabilities: Option<PlatformViewCapabilitiesFn>,
}

impl ModuleConfig {
    pub fn restrict(mut self, packages: &[String]) -> Self {
        self.registry = Arc::new(self.registry.filtered(|module| {
            self.registry.is_extension(module.specifier)
                || module
                    .specifier
                    .strip_prefix("@impasto/")
                    .map(|name| name.strip_suffix("/native").unwrap_or(name))
                    .is_some_and(|name| packages.iter().any(|package| package == name))
        }));
        self
    }

    /// Empty registry. Promise results are discarded.
    pub fn disconnected() -> Self {
        Self {
            registry: Arc::new(ModuleRegistry::new(Vec::new())),
            exec: Arc::new(ImmediateExec),
            settle: Arc::new(|_token| Settle::new(|_result| {})),
            post_delivery: None,
            transport_clock: None,
            script_execution: ScriptExecution::default(),
            asset_reader: None,
            platform_view_capabilities: None,
        }
    }
}

pub type Shared<T> = Arc<RwLock<T>>;

pub fn shared<T>(value: T) -> Shared<T> {
    Arc::new(RwLock::new(value))
}

pub fn shared_read<T: Clone>(slot: &Shared<T>) -> T {
    slot.read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub fn shared_write<T>(slot: &Shared<T>, value: T) {
    *slot
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
}

#[cfg(test)]
mod tests {
    use super::*;
    use javascript::host::{PluginResult, PluginValue};

    #[test]
    fn settle_drop_sends_failed() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(Settle::new(move |result| {
            let _ = tx.send(result);
        }));
        match rx.recv() {
            Ok(PluginResult::Failed { message }) => assert_eq!(message, "settle dropped"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn settle_send_does_not_drop_twice() {
        let (tx, rx) = std::sync::mpsc::channel();
        Settle::new(move |result| {
            let _ = tx.send(result);
        })
        .send(PluginResult::Done(PluginValue::Null));
        match rx.recv() {
            Ok(PluginResult::Done(PluginValue::Null)) => {}
            other => panic!("{other:?}"),
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn immediate_exec_runs_on_the_caller() {
        let thread = std::thread::current().id();
        let exec = ImmediateExec;
        let (tx, rx) = std::sync::mpsc::channel();
        exec.worker(
            Settle::new({
                let tx = tx.clone();
                move |result| {
                    let _ = tx.send(("worker", result, std::thread::current().id()));
                }
            }),
            Box::new(|| PluginResult::Done(PluginValue::Str("w".into()))),
        );
        exec.main_thread(
            Settle::new({
                let tx = tx.clone();
                move |result| {
                    let _ = tx.send(("main", result, std::thread::current().id()));
                }
            }),
            Box::new(|| PluginResult::Done(PluginValue::Str("m".into()))),
        );
        exec.now(
            Settle::new(move |result| {
                let _ = tx.send(("now", result, std::thread::current().id()));
            }),
            PluginResult::Done(PluginValue::Str("n".into())),
        );
        for expected in ["worker", "main", "now"] {
            match rx.recv() {
                Ok((name, PluginResult::Done(PluginValue::Str(_)), id)) => {
                    assert_eq!(name, expected);
                    assert_eq!(id, thread);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn registry_first_wins_and_call_rejects_promise() {
        let first = Module {
            name: "Clipboard",
            exports: Default::default(),
            specifier: "@impasto/clipboard",
            methods: vec![Method::sync("getString", |_| {
                Ok(PluginValue::Str("one".into()))
            })],
        };
        let second = Module {
            name: "Clipboard",
            exports: Default::default(),
            specifier: "@impasto/other",
            methods: vec![Method::sync("getString", |_| {
                Ok(PluginValue::Str("two".into()))
            })],
        };
        let maps = Module {
            name: "Maps",
            exports: Default::default(),
            specifier: "@impasto/maps",
            methods: vec![
                Method::sync("ping", |_| Ok(PluginValue::Str("pong".into()))),
                Method::promise("search", |_, settle, exec| {
                    exec.now(settle, PluginResult::Done(PluginValue::Null));
                }),
            ],
        };
        let registry = ModuleRegistry::new(vec![first, second, maps]);
        match registry.call("Clipboard", "getString", &[]) {
            Ok(PluginValue::Str(text)) => assert_eq!(text, "one"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            registry
                .by_specifier("@impasto/clipboard")
                .map(|module| module.name),
            Some("Clipboard")
        );
        match registry.call("Maps", "ping", &[]) {
            Ok(PluginValue::Str(text)) => assert_eq!(text, "pong"),
            other => panic!("{other:?}"),
        }
        match registry.call("Maps", "search", &[]) {
            Err(message) => assert!(message.contains("not sync"), "{message}"),
            other => panic!("{other:?}"),
        }
        match registry.call("Camera", "take", &[]) {
            Err(message) => assert!(message.contains("not linked"), "{message}"),
            other => panic!("{other:?}"),
        }
    }
}
