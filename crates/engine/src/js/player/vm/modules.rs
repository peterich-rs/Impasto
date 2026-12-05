//! App-confined loading and native ES module registration.

use super::*;
use impasto_api::{IMPASTO_EXPORTS, IMPASTO_RT_EXPORTS};
use rquickjs::{
    Module, Runtime,
    loader::{ImportAttributes, Loader, Resolver},
    module::{Declarations, Exports, ModuleDef},
};
use std::path::{Component, Path, PathBuf};

pub(crate) fn compile_declarations() -> [(&'static str, &'static [&'static str]); 2] {
    impasto_api::MODULES
}

fn declare(module: &[&str], declarations: &Declarations<'_>) -> rquickjs::Result<()> {
    for &name in module {
        declarations.declare(name)?;
    }
    Ok(())
}

fn evaluate<'js>(
    module: &[&str],
    ctx: &Ctx<'js>,
    exports: &Exports<'js>,
    api: Object<'js>,
) -> rquickjs::Result<()> {
    for &name in module {
        let value = api.get::<_, Value>(name)?;
        if value.is_undefined() {
            return Err(type_error(ctx, &format!("missing native export: {name}")));
        }
        exports.export(name, value)?;
    }
    Ok(())
}

struct Impasto;
impl ModuleDef for Impasto {
    fn declare(declarations: &Declarations<'_>) -> rquickjs::Result<()> {
        declare(IMPASTO_EXPORTS, declarations)
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> rquickjs::Result<()> {
        let api = reactive::install(ctx)?;
        dom::populate_public(ctx, &api)?;
        evaluate(IMPASTO_EXPORTS, ctx, exports, api)
    }
}

struct ImpastoRt;
impl ModuleDef for ImpastoRt {
    fn declare(declarations: &Declarations<'_>) -> rquickjs::Result<()> {
        declare(IMPASTO_RT_EXPORTS, declarations)
    }

    fn evaluate<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> rquickjs::Result<()> {
        let api = Object::new(ctx.clone())?;
        dom::populate_runtime(ctx, &api)?;
        evaluate(IMPASTO_RT_EXPORTS, ctx, exports, api)
    }
}

fn is_host(name: &str) -> bool {
    name.strip_prefix("@impasto/")
        .is_some_and(|s| !s.is_empty() && !s.contains(['/', '\\']))
}
fn rejected(ctx: &Ctx<'_>) -> rquickjs::Error {
    rquickjs::Exception::throw_reference(ctx, "module path is outside the app directory")
}
pub(super) struct AppResolver {
    directory: Option<PathBuf>,
    registry: Arc<crate::session::ModuleRegistry>,
}
impl AppResolver {
    pub(super) fn new(dir: Option<&str>, registry: Arc<crate::session::ModuleRegistry>) -> Self {
        Self {
            directory: dir.map(PathBuf::from),
            registry,
        }
    }
}
impl Resolver for AppResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if impasto_api::exports(name).is_some()
            || self.registry.by_specifier(name).is_some()
            || is_host(name)
        {
            return Ok(name.to_owned());
        }
        if name.starts_with("@impasto/") {
            return Err(rquickjs::Exception::throw_reference(
                ctx,
                "bare @impasto/* must be bundled; runtime only loads @impasto/<pkg>",
            ));
        }
        let app = self.directory.as_ref().ok_or_else(|| rejected(ctx))?;
        if name.is_empty() || name.contains(['\\', '\0']) || name.contains("//") {
            return Err(rejected(ctx));
        }
        let raw = if name.starts_with('/') {
            PathBuf::from(name)
        } else {
            Path::new(base)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(app)
                .join(name)
        };
        if raw.as_os_str().len() >= 4096 {
            return Err(rejected(ctx));
        }
        let relative = raw.strip_prefix(app).map_err(|_| rejected(ctx))?;
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if parts.pop().is_none() {
                        return Err(rejected(ctx));
                    }
                }
                Component::Normal(segment) => {
                    let segment = segment.to_str().ok_or_else(|| rejected(ctx))?;
                    if !segment
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    {
                        return Err(rejected(ctx));
                    }
                    parts.push(segment);
                }
                _ => return Err(rejected(ctx)),
            }
        }
        let mut result = app.clone();
        for segment in parts {
            result.push(segment);
        }
        if result.as_os_str().len() >= 4096 {
            return Err(rejected(ctx));
        }
        if result.extension().is_none_or(|e| e != "js") {
            return Err(rejected(ctx));
        }
        result
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| rejected(ctx))
    }
}
pub(super) struct AppLoader {
    directory: Option<PathBuf>,
    canonical_directory: Option<PathBuf>,
    registry: Arc<crate::session::ModuleRegistry>,
}
impl AppLoader {
    pub(super) fn new(dir: Option<&str>, registry: Arc<crate::session::ModuleRegistry>) -> Self {
        Self {
            directory: dir.map(PathBuf::from),
            canonical_directory: None,
            registry,
        }
    }
}
impl Loader for AppLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        match name {
            "impasto" => return Module::declare_def::<Impasto, _>(ctx.clone(), name),
            "impasto:rt" => return Module::declare_def::<ImpastoRt, _>(ctx.clone(), name),
            _ => {}
        }
        if self.registry.by_specifier(name).is_some() || is_host(name) {
            return javascript::runtime::extension::declare_host_module(ctx, name);
        }
        let app = self.directory.as_ref().ok_or_else(|| rejected(ctx))?;
        let logical = Path::new(name)
            .strip_prefix(app)
            .map_err(|_| rejected(ctx))?;
        let canonical_app = match self.canonical_directory.as_ref() {
            Some(path) => path,
            None => self
                .canonical_directory
                .insert(std::fs::canonicalize(app).map_err(|_| rejected(ctx))?),
        };
        let canonical = physical_path(ctx, canonical_app, logical)?;
        use std::io::Read;
        let file = std::fs::File::open(&canonical).map_err(|_| rejected(ctx))?;
        let metadata = file.metadata().map_err(|_| rejected(ctx))?;
        if !metadata.is_file() || metadata.len() > 16 << 20 {
            return Err(rejected(ctx));
        }
        let mut source = Vec::new();
        file.take((16 << 20) + 1)
            .read_to_end(&mut source)
            .map_err(|_| rejected(ctx))?;
        if source.len() > 16 << 20 {
            return Err(rejected(ctx));
        }
        Module::declare(ctx.clone(), name, source)
    }
}

fn physical_path(ctx: &Ctx<'_>, root: &Path, logical: &Path) -> rquickjs::Result<PathBuf> {
    let mut path = root.to_owned();
    for component in logical.components() {
        let Component::Normal(segment) = component else {
            return Err(rejected(ctx));
        };
        // Read the directory entry to check case on case-insensitive volumes.
        // Canonicalize each hop before walking into a symlinked directory.
        let mut entries = std::fs::read_dir(&path).map_err(|_| rejected(ctx))?;
        if !entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() == segment)) {
            return Err(rquickjs::Exception::throw_reference(
                ctx,
                &format!("could not load module '{}'", logical.display()),
            ));
        }
        path = std::fs::canonicalize(path.join(segment)).map_err(|_| rejected(ctx))?;
        if !path.starts_with(root) {
            return Err(rejected(ctx));
        }
    }
    if path.is_file() {
        Ok(path)
    } else {
        Err(rejected(ctx))
    }
}

struct CompileResolver;
impl Resolver for CompileResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        _base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        Ok(name.to_owned())
    }
}
struct CompileLoader;
struct EmptyModule;
impl ModuleDef for EmptyModule {}
impl Loader for CompileLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        match name {
            "impasto" => Module::declare_def::<Impasto, _>(ctx.clone(), name),
            "impasto:rt" => Module::declare_def::<ImpastoRt, _>(ctx.clone(), name),
            _ if is_host(name) => Module::declare_def::<EmptyModule, _>(ctx.clone(), name),
            _ => Err(rquickjs::Exception::throw_reference(
                ctx,
                &format!("bundle has an unresolved module: {name}"),
            )),
        }
    }
}
pub(crate) fn prepare_compile(runtime: &Runtime) {
    runtime.set_loader(CompileResolver, CompileLoader);
}
