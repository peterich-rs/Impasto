//! Compiles IQJS bytecode against explicit module declarations.
//!
//! Static imports are linked against the same catalog the runtime can use.
//! No source module body or native method runs during compilation.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Ctx, Module, Runtime};

use crate::runtime::ModuleCatalog;
use crate::runtime::modules::{normalize, unresolved};

pub mod bytecode;
mod link;

pub use bytecode::{BytecodeError, CompiledBytecode};

/// QuickJS loader installation for legacy hosts and trusted extensions.
pub trait CompileEnvironment {
    fn prepare(&self, runtime: &Runtime);

    #[doc(hidden)]
    fn validate_module(
        &self,
        _ctx: &Ctx<'_>,
        _name: &str,
        _payload: &[u8],
    ) -> Result<(), BytecodeError> {
        Ok(())
    }
}

/// A compile environment with no host or framework modules.
pub struct EmptyCompile;

impl CompileEnvironment for EmptyCompile {
    fn prepare(&self, _runtime: &Runtime) {}
}

/// Compiles a program with the catalog's source and host declarations.
/// Dynamic specifiers are resolved by the runtime when the import executes.
pub fn compile(
    source: &str,
    name: &str,
    module: bool,
    catalog: &ModuleCatalog,
) -> Result<CompiledBytecode, BytecodeError> {
    compile_with_extensions(source, name, module, catalog, &[])
}

/// Adds the declarations of host-specific native extensions. The supplied
/// descriptions contain names only, so compiling cannot invoke the extension.
pub fn compile_with_extensions(
    source: &str,
    name: &str,
    module: bool,
    catalog: &ModuleCatalog,
    extensions: &[(&str, &[&str])],
) -> Result<CompiledBytecode, BytecodeError> {
    let mut links = link::Modules::default();
    for native in catalog.registry().iter() {
        links.insert(
            native.specifier.to_owned(),
            link::ModuleLinks::native(native.export_names()),
        );
    }
    for (specifier, exports) in extensions {
        catalog
            .check_available(specifier)
            .map_err(|error| BytecodeError::Script(error.to_string()))?;
        let specifier = (*specifier).to_owned();
        let described = link::ModuleLinks::native(exports.iter().copied());
        if described.export_count() != exports.len() {
            return Err(BytecodeError::Script(format!(
                "module {specifier:?} has duplicate exports"
            )));
        }
        if links.insert(specifier.clone(), described).is_some() {
            return Err(BytecodeError::Script(format!(
                "module {specifier:?} is already registered"
            )));
        }
    }
    if module {
        if !impasto::abi::valid_specifier(name) {
            return Err(BytecodeError::Script(format!(
                "invalid module specifier {name:?}"
            )));
        }
        if links.contains_key(name)
            || catalog
                .sources
                .get(name)
                .is_some_and(|registered| registered != source)
        {
            return Err(BytecodeError::Script(format!(
                "module {name:?} is already registered"
            )));
        }
    }
    let state = Rc::new(CompileState {
        root: module.then(|| name.to_owned()),
        sources: Arc::clone(&catalog.sources),
        links: RefCell::new(links),
    });
    bytecode::compile(source, name, module, &CatalogEnvironment(state))
}

/// Compile each bundled module and place their bytecode in one indexed archive.
pub fn compile_archive(
    entry: &str,
    sources: BTreeMap<String, String>,
    mut catalog: ModuleCatalog,
    extensions: &[(&str, &[&str])],
) -> Result<CompiledBytecode, BytecodeError> {
    for (name, source) in sources {
        catalog
            .add_source(name, source)
            .map_err(|error| BytecodeError::Script(error.to_string()))?;
    }
    let modules = catalog
        .sources
        .iter()
        .map(|(name, source)| {
            compile_with_extensions(source, name, true, &catalog, extensions)
                .map(|compiled| (name.clone(), compiled))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    bytecode::archive(entry, &modules)
}

struct CompileState {
    root: Option<String>,
    sources: Arc<BTreeMap<String, String>>,
    links: RefCell<link::Modules>,
}

struct CatalogEnvironment(Rc<CompileState>);

impl CompileEnvironment for CatalogEnvironment {
    fn prepare(&self, runtime: &Runtime) {
        runtime.set_loader(
            CatalogResolver(Rc::clone(&self.0)),
            CatalogLoader(Rc::clone(&self.0)),
        );
    }

    fn validate_module(
        &self,
        ctx: &Ctx<'_>,
        name: &str,
        payload: &[u8],
    ) -> Result<(), BytecodeError> {
        let root = link::read(ctx, payload)?;
        let mut links = self.0.links.borrow_mut();
        links.insert(name.to_owned(), root);
        link::validate(name, &links)
    }
}

struct CatalogResolver(Rc<CompileState>);

impl Resolver for CatalogResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let resolved = normalize(base, name).ok_or_else(|| unresolved(ctx, name))?;
        if self.0.root.as_deref() == Some(&resolved)
            || self.0.sources.contains_key(&resolved)
            || self.0.links.borrow().contains_key(&resolved)
        {
            Ok(resolved)
        } else {
            Err(unresolved(ctx, &resolved))
        }
    }
}

struct CatalogLoader(Rc<CompileState>);

impl Loader for CatalogLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        if let Some(source) = self.0.sources.get(name) {
            let module = Module::declare(ctx.clone(), name, source.as_str())?;
            let payload = bytecode::write_module(&module)?;
            let links = link::read(ctx, &payload)
                .map_err(|error| rquickjs::Exception::throw_syntax(ctx, &error.to_string()))?;
            self.0.links.borrow_mut().insert(name.to_owned(), links);
            return Ok(module);
        }

        if self.0.links.borrow().contains_key(name) {
            // Static linkage uses the description below. Nothing in the
            // dummy module body can perform a host operation.
            return Module::declare(ctx.clone(), name, "export {};");
        }
        Err(unresolved(ctx, name))
    }
}

/// Compiles `source` against static native module export lists and an optional
/// bare-host prefix (e.g., `"@impasto/"`) without exposing QuickJS `Runtime`.
pub fn compile_with_declarations(
    source: &str,
    name: &str,
    module: bool,
    modules: &[(&str, &[&str])],
    host_prefix: Option<&str>,
) -> Result<CompiledBytecode, BytecodeError> {
    let modules: Vec<(String, Vec<String>)> = modules
        .iter()
        .map(|&(spec, exports)| {
            (
                spec.to_owned(),
                exports.iter().map(|&name| name.to_owned()).collect(),
            )
        })
        .collect();
    let host_prefix = host_prefix.map(str::to_owned);
    struct DeclEnv {
        modules: Vec<(String, Vec<String>)>,
        host_prefix: Option<String>,
    }
    struct DeclResolver;
    impl Resolver for DeclResolver {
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
    struct DeclLoader {
        modules: Vec<(String, Vec<String>)>,
        host_prefix: Option<String>,
    }
    impl Loader for DeclLoader {
        fn load<'js>(
            &mut self,
            ctx: &Ctx<'js>,
            name: &str,
            _attributes: Option<ImportAttributes<'js>>,
        ) -> rquickjs::Result<Module<'js>> {
            if let Some((_, exports)) = self.modules.iter().find(|(spec, _)| spec == name) {
                let mut src = String::new();
                for export in exports {
                    src.push_str("export let ");
                    src.push_str(export);
                    src.push_str(";\n");
                }
                return Module::declare(ctx.clone(), name, src);
            }
            if let Some(prefix) = &self.host_prefix
                && let Some(rest) = name.strip_prefix(prefix.as_str())
                && !rest.is_empty()
                && !rest.contains(['/', '\\'])
            {
                return Module::declare(ctx.clone(), name, "export {};");
            }
            Err(rquickjs::Exception::throw_reference(
                ctx,
                &format!("bundle has an unresolved module: {name}"),
            ))
        }
    }
    impl CompileEnvironment for DeclEnv {
        fn prepare(&self, runtime: &Runtime) {
            runtime.set_loader(
                DeclResolver,
                DeclLoader {
                    modules: self.modules.clone(),
                    host_prefix: self.host_prefix.clone(),
                },
            );
        }
    }
    bytecode::compile(
        source,
        name,
        module,
        &DeclEnv {
            modules,
            host_prefix,
        },
    )
}
