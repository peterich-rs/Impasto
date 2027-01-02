//! App-confined loading and native ES module registration.

use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use super::*;
use crate::runtime::kernel::{LoadedModule, NativeExports, SafeLoader, SafeResolver};

pub(crate) fn compile_declarations() -> [(&'static str, &'static [&'static str]); 5] {
    crate::api::MODULES
}

#[cfg(test)]
pub(crate) fn declared_prop_and_gesture_names() -> (&'static [&'static str], Vec<&'static str>) {
    (
        protocol::PropId::ALL_NAMES,
        bindings::GESTURES.iter().map(|&(name, _)| name).collect(),
    )
}

fn evaluate_exports<'js>(
    module: &[&str],
    ctx: &Ctx<'js>,
    exports: &NativeExports<'_, 'js>,
    api: Object<'js>,
) -> js::Result<()> {
    for &name in module {
        let value = api.get::<_, Value>(name)?;
        if value.is_undefined() {
            return Err(type_error(ctx, &format!("missing native export: {name}")));
        }
        exports.export(name, value)?;
    }
    Ok(())
}

fn is_host(name: &str) -> bool {
    name.strip_prefix("@impasto/")
        .is_some_and(|s| !s.is_empty() && !s.contains(['/', '\\']))
}

fn rejected(ctx: &Ctx<'_>) -> js::Error {
    Exception::throw_reference(ctx, "module path is outside the app directory")
}

pub(super) struct AppResolver {
    directory: Option<PathBuf>,
    registry: Arc<impasto::session::ModuleRegistry>,
}

impl AppResolver {
    pub(super) fn new(dir: Option<&str>, registry: Arc<impasto::session::ModuleRegistry>) -> Self {
        Self {
            directory: dir.map(PathBuf::from),
            registry,
        }
    }
}

impl SafeResolver for AppResolver {
    fn resolve<'js>(&mut self, ctx: &Ctx<'js>, base: &str, name: &str) -> js::Result<String> {
        if crate::api::exports(name).is_some()
            || self.registry.by_specifier(name).is_some()
            || is_host(name)
        {
            return Ok(name.to_owned());
        }
        if name.starts_with("@impasto/") {
            return Err(Exception::throw_reference(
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
    registry: Arc<impasto::session::ModuleRegistry>,
}

impl AppLoader {
    pub(super) fn new(dir: Option<&str>, registry: Arc<impasto::session::ModuleRegistry>) -> Self {
        Self {
            directory: dir.map(PathBuf::from),
            canonical_directory: None,
            registry,
        }
    }
}

impl SafeLoader for AppLoader {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str) -> js::Result<LoadedModule> {
        if let Some(module_exports) = crate::api::exports(name) {
            return match name {
                "impasto" => Ok(LoadedModule::Native {
                    exports: module_exports,
                    evaluate: Rc::new(move |ctx, exports| {
                        let api = reactive::install(ctx)?;
                        dom::populate_public(ctx, &api)?;
                        evaluate_exports(module_exports, ctx, exports, api)
                    }),
                }),
                "impasto/motion" => Ok(LoadedModule::Native {
                    exports: module_exports,
                    evaluate: Rc::new(move |ctx, exports| {
                        let api = Object::new(ctx.clone())?;
                        dom::populate_motion(ctx, &api)?;
                        evaluate_exports(module_exports, ctx, exports, api)
                    }),
                }),
                "impasto/canvas" => Ok(LoadedModule::Native {
                    exports: module_exports,
                    evaluate: Rc::new(move |ctx, exports| {
                        let api = Object::new(ctx.clone())?;
                        dom::populate_canvas(ctx, &api)?;
                        evaluate_exports(module_exports, ctx, exports, api)
                    }),
                }),
                "impasto/debug" => Ok(LoadedModule::Native {
                    exports: module_exports,
                    evaluate: Rc::new(move |ctx, exports| {
                        let api = Object::new(ctx.clone())?;
                        dom::populate_debug(ctx, &api)?;
                        evaluate_exports(module_exports, ctx, exports, api)
                    }),
                }),
                "impasto:rt" => Ok(LoadedModule::Native {
                    exports: module_exports,
                    evaluate: Rc::new(move |ctx, exports| {
                        let api = Object::new(ctx.clone())?;
                        dom::populate_runtime(ctx, &api)?;
                        evaluate_exports(module_exports, ctx, exports, api)
                    }),
                }),
                _ => unreachable!("unhandled native module in api::MODULES: {name}"),
            };
        }
        if self.registry.by_specifier(name).is_some() || is_host(name) {
            return Ok(LoadedModule::Host);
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
        Ok(LoadedModule::Source(source))
    }
}

fn physical_path(ctx: &Ctx<'_>, root: &Path, logical: &Path) -> js::Result<PathBuf> {
    let mut path = root.to_owned();
    for component in logical.components() {
        let Component::Normal(segment) = component else {
            return Err(rejected(ctx));
        };
        let mut entries = std::fs::read_dir(&path).map_err(|_| rejected(ctx))?;
        if !entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() == segment)) {
            return Err(Exception::throw_reference(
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
