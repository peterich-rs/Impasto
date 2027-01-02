//! Scoped access to QuickJS for trusted native extensions.

use rquickjs::loader::{Loader, Resolver};
use rquickjs::{Coerced, Ctx, FromJs, Value};
use std::rc::Rc;

use crate::runtime::modules::{ArchiveLoader, ArchiveResolver, ModuleTable};

use super::vm::{Budget, JsDiagnostic, Saved, Vm};

/// Borrowed access to the backend of a live Runtime. The owner installs
/// native modules before entering the application and releases its roots
/// before the Runtime closes.
#[derive(Clone, Copy)]
pub struct ExtensionContext<'a> {
    vm: &'a Vm,
    modules: &'a Rc<ModuleTable>,
}

impl<'a> ExtensionContext<'a> {
    pub(crate) fn new(vm: &'a Vm, modules: &'a Rc<ModuleTable>) -> Self {
        Self { vm, modules }
    }

    pub fn is_open(self) -> bool {
        self.vm.is_open()
    }

    pub fn with<R>(self, body: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
        self.vm.with(body)
    }

    /// Use the context already on the native callback stack for nested entry.
    pub fn with_current<R>(self, ctx: &Ctx<'_>, body: impl FnOnce() -> R) -> rquickjs::Result<R> {
        if !self.vm.owns(ctx) {
            return Err(rquickjs::Exception::throw_type(
                ctx,
                "extension context belongs to another runtime",
            ));
        }
        if self.vm.is_active() {
            return Ok(body());
        }
        let _active = self.vm.enter(ctx);
        Ok(body())
    }

    pub fn budget(self, phase: &'static str, id: u64) -> Budget<'a> {
        let budget = self.vm.budget(phase);
        self.retarget(phase, id);
        budget
    }

    /// Update the diagnostic label without extending the deadline.
    pub fn retarget(self, phase: &'static str, id: u64) {
        self.vm.entry.set((phase, id));
    }

    /// Whether the VM allocator has refused an allocation.
    pub fn exhausted(self) -> bool {
        self.vm.exhausted()
    }

    pub fn past_deadline(self) -> bool {
        self.vm.past_deadline()
    }

    /// Polls execution in a native loop, sampling the CPU clock every 128 calls.
    pub fn should_abort(self) -> bool {
        self.vm.should_abort()
    }

    pub fn was_interrupted(self) -> bool {
        self.vm.was_interrupted()
    }

    #[expect(
        unsafe_code,
        reason = "ctx and value belong to this thread's live QuickJS context, and"
    )]
    pub fn throw_interrupted(self, ctx: &Ctx<'_>) -> rquickjs::Error {
        self.vm.mark_interrupted();
        let _ = rquickjs::Exception::throw_internal(ctx, "interrupted");
        let value = ctx.catch();
        // SAFETY: `ctx` and `value` belong to this thread's live QuickJS context, and
        // setting the uncatchable bit prevents JS try/catch from swallowing budget interrupts.
        unsafe {
            rquickjs::qjs::JS_SetUncatchableError(ctx.as_raw().as_ptr(), value.as_raw());
        }
        ctx.throw(value)
    }

    pub fn install_loader(
        self,
        resolver: impl Resolver + 'static,
        loader: impl Loader + 'static,
    ) -> rquickjs::Result<()> {
        if self.vm.is_active() {
            return Err(rquickjs::Error::new_loading_message(
                "extension loader",
                "VM is executing",
            ));
        }
        let runtime = self.vm.runtime().ok_or_else(|| {
            rquickjs::Error::new_loading_message("extension loader", "runtime is closed")
        })?;
        runtime.set_loader(
            ArchiveResolver(Rc::clone(self.modules), resolver),
            ArchiveLoader(Rc::clone(self.modules), loader),
        );
        Ok(())
    }

    pub fn diagnostic(self) -> JsDiagnostic {
        self.vm.diagnostic()
    }

    pub fn record_error(self, message: String, stack: String) {
        *self.vm.error.borrow_mut() = (self.vm.annotate(message), stack);
    }

    pub fn stash(self, ctx: &Ctx<'_>, error: rquickjs::Error) {
        if error.is_exception() {
            self.stash_value(ctx, ctx.catch());
        } else {
            self.record_error(error.to_string(), String::new());
        }
    }

    pub fn stash_value<'js>(self, ctx: &Ctx<'js>, value: Value<'js>) {
        let (message, stack) = exception_text(ctx, value);
        self.record_error(message, stack);
    }

    pub fn take_rejections(self) -> Vec<Saved> {
        std::mem::take(&mut *self.vm.rejections.borrow_mut())
            .into_iter()
            .map(|(_, reason)| reason)
            .collect()
    }

    /// Restores and clears pending unhandled rejection reasons onto `ctx`.
    pub fn take_rejection_values<'js>(self, ctx: &Ctx<'js>) -> Vec<Value<'js>> {
        if !self.vm.owns(ctx) {
            return Vec::new();
        }
        std::mem::take(&mut *self.vm.rejections.borrow_mut())
            .into_iter()
            .filter_map(|(_, reason)| reason.restore(ctx).ok())
            .collect()
    }

    /// Computes live QuickJS memory statistics on `ctx`, even inside an active callback.
    pub fn memory_detail(self, ctx: &Ctx<'_>) -> Option<crate::runtime::JsMemoryDetail> {
        if !self.vm.owns(ctx) {
            return None;
        }
        super::kernel::memory_detail(ctx, self.vm.memory_limit())
    }
}

/// Reports whether a caught QuickJS exception is uncatchable (interrupt or out-of-memory).
#[expect(
    unsafe_code,
    reason = "value is a live JSValue on the current thread; the C call inspects its tag and flags"
)]
pub fn is_uncatchable_error(value: &Value<'_>) -> bool {
    // SAFETY: `value` is a live JSValue on the current thread; the C call inspects its tag and flags.
    unsafe { rquickjs::qjs::JS_IsUncatchableError(value.as_raw()) }
}

/// Diagnostics may read throwing getters or call a custom toString. Keep the
/// original value and consume secondary exceptions within the current budget.
pub fn exception_text<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> (String, String) {
    let stack = value
        .as_object()
        .and_then(|object| object.get::<_, Option<Coerced<String>>>("stack").ok())
        .flatten()
        .map(|s| s.0)
        .unwrap_or_default();
    if ctx.has_exception() {
        drop(ctx.catch());
    }
    let message = Coerced::<String>::from_js(ctx, value)
        .map(|s| s.0)
        .unwrap_or_else(|_| "quickjs error".to_owned());
    if ctx.has_exception() {
        drop(ctx.catch());
    }
    (message, stack)
}

#[cfg(test)]
mod tests {
    use crate::runtime::Runtime;

    #[test]
    fn with_current_rejects_foreign_context_without_panicking() {
        let rt1 = Runtime::builder().build().expect("rt1");
        let rt2 = Runtime::builder().build().expect("rt2");
        let ext1 = rt1.extension();
        rt2.extension().with(|foreign_ctx| {
            let err = ext1
                .with_current(&foreign_ctx, || 1usize)
                .expect_err("foreign context must return TypeError");
            assert!(err.is_exception(), "unexpected error: {err:?}");
            let msg = super::exception_text(&foreign_ctx, foreign_ctx.catch()).0;
            assert!(
                msg.contains("another runtime"),
                "unexpected error message: {msg}"
            );
        });
    }
}
