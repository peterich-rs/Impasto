//! Safe ES module resolver, loader, and native module registration over QuickJS.

use std::rc::Rc;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::{Declarations, Exports, ModuleDef};
use rquickjs::{Ctx, Exception, Module, Result, Value};

use crate::runtime::ExtensionContext;
use crate::runtime::quickjs::opaque;

/// Safe handle for declaring and setting exports of a native ES module.
pub struct NativeExports<'a, 'js> {
    exports: &'a Exports<'js>,
}

impl<'a, 'js> NativeExports<'a, 'js> {
    /// Exports `value` under `name` on the module namespace.
    pub fn export(&self, name: &str, value: Value<'js>) -> Result<()> {
        self.exports.export(name, value)?;
        Ok(())
    }
}

pub(crate) type NativeEvaluateFn =
    Rc<dyn for<'js, 'a> Fn(&Ctx<'js>, &NativeExports<'a, 'js>) -> Result<()>>;

#[derive(Clone)]
pub(crate) struct NativeModuleEntry {
    pub(crate) exports: &'static [&'static str],
    pub(crate) evaluate: NativeEvaluateFn,
}

/// Safe descriptor returned by [`SafeLoader::load`].
pub enum LoadedModule {
    /// JavaScript module source bytes.
    Source(Vec<u8>),
    /// Native Rust-backed ES module with static export names and safe evaluator.
    Native {
        exports: &'static [&'static str],
        evaluate: NativeEvaluateFn,
    },
    /// Host plugin module managed by [`crate::runtime::ModuleCatalog`].
    Host,
    /// Empty placeholder module (`export {};`) for compile-time resolution.
    Empty,
}

/// Safe counterpart to `rquickjs::loader::Resolver` exposing no raw QuickJS or `ModuleDef` types.
pub trait SafeResolver {
    fn resolve<'js>(&mut self, ctx: &Ctx<'js>, base: &str, name: &str) -> Result<String>;
}

/// Safe counterpart to `rquickjs::loader::Loader` returning [`LoadedModule`].
pub trait SafeLoader {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str) -> Result<LoadedModule>;
}

struct SafeResolverAdapter<R>(R);

impl<R: SafeResolver> Resolver for SafeResolverAdapter<R> {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        self.0.resolve(ctx, base, name)
    }
}

struct SafeLoaderAdapter<L>(L);

impl<L: SafeLoader> Loader for SafeLoaderAdapter<L> {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js>> {
        match self.0.load(ctx, name)? {
            LoadedModule::Source(bytes) => Module::declare(ctx.clone(), name, bytes),
            LoadedModule::Host => crate::runtime::extension::declare_host_module(ctx, name),
            LoadedModule::Empty => Module::declare_def::<EmptyNativeModule, _>(ctx.clone(), name),
            LoadedModule::Native { exports, evaluate } => {
                register_native_module(ctx, name, NativeModuleEntry { exports, evaluate })?;
                Module::declare_def::<DynamicNativeModule, _>(ctx.clone(), name)
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "`owned_context` validates the primary context via RUNTIME_STATES"
)]
fn register_native_module(ctx: &Ctx<'_>, name: &str, entry: NativeModuleEntry) -> Result<()> {
    let vm = opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_type(ctx, "runtime state is unavailable"))?;
    // SAFETY: `vm` is the live `VmOpaque` on the owning thread; borrow is short.
    unsafe {
        (*vm)
            .native_modules
            .borrow_mut()
            .insert(name.to_owned(), entry)
    };
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "`owned_context` validates the primary context via RUNTIME_STATES"
)]
fn get_native_module(ctx: &Ctx<'_>, name: &str) -> Result<NativeModuleEntry> {
    let vm = opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_type(ctx, "runtime state is unavailable"))?;
    // SAFETY: `vm` is the live `VmOpaque` on the owning thread; clone of Rc drops borrow cleanly.
    unsafe { (*vm).native_modules.borrow().get(name).cloned() }
        .ok_or_else(|| Exception::throw_reference(ctx, &format!("missing native module '{name}'")))
}

struct DynamicNativeModule;

impl ModuleDef for DynamicNativeModule {
    fn declare(declarations: &Declarations<'_>) -> Result<()> {
        let name: String = declarations.module().name()?;
        let ctx = declarations.module().ctx();
        let entry = get_native_module(ctx, &name)?;
        for &export in entry.exports {
            declarations.declare(export)?;
        }
        Ok(())
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> Result<()> {
        let name: String = exports.module().name()?;
        let entry = get_native_module(ctx, &name)?;
        let safe_exports = NativeExports { exports };
        (entry.evaluate)(ctx, &safe_exports)
    }
}

struct EmptyNativeModule;

impl ModuleDef for EmptyNativeModule {}

/// Installs a safe module resolver and loader on `extension`.
pub fn install_loader(
    extension: ExtensionContext<'_>,
    resolver: impl SafeResolver + 'static,
    loader: impl SafeLoader + 'static,
) -> Result<()> {
    extension.install_loader(SafeResolverAdapter(resolver), SafeLoaderAdapter(loader))
}
