use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use anyhow::{Context, Result, bail};
use oxc::{
    allocator::Allocator,
    ast::{
        AstKind,
        ast::{Expression, ImportDeclarationSpecifier, Statement, UnaryOperator},
    },
    ast_visit::{Visit, walk},
    parser::Parser,
    semantic::SemanticBuilder,
    span::{GetSpan, SourceType, Span},
};
use rolldown::{
    Bundler, BundlerOptions, ExperimentalOptions, InputItem, ModuleType, OutputFormat, Platform,
    RawMinifyOptions, SourceMapType,
    plugin::{
        HookLoadArgs, HookLoadOutput, HookLoadReturn, HookResolveIdArgs, HookResolveIdOutput,
        HookResolveIdReturn, HookTransformArgs, HookTransformOutput, HookTransformReturn,
        HookUsage, Plugin, PluginContext, Pluginable, SharedLoadPluginContext,
        SharedTransformPluginContext,
    },
};
use rolldown_common::{CodeSplittingMode, Output, ScanMode, TsConfig};
use serde::Deserialize;
use tokio::runtime::{Builder, Runtime};

/// Linker input for an application and the native modules supplied by its host.
#[derive(Debug, Default)]
pub struct BundleOptions {
    /// Application directory used for import resolution and map paths.
    pub root: PathBuf,
    /// Asset directory, absolute or relative to the application root.
    pub assets_dir: Option<PathBuf>,
    /// Entry module to load.
    pub entry: PathBuf,
    /// Framework directory containing the source packages.
    pub framework: PathBuf,
    /// Enable release definitions and minification.
    pub release: bool,
    /// Split dynamic imports into loadable ES modules.
    pub split: bool,
    /// Emit reloadable module factories for a debug watch session.
    pub hot: bool,
    /// Installed or prepared plugin contract. Omit for framework fixtures.
    pub plugins: Option<PluginManifest>,
    /// Extra host modules explicitly supplied by the caller.
    pub externals: BTreeSet<String>,
    /// Virtual modules compiled as JavaScript provided by the build caller.
    pub virtual_modules: BTreeMap<String, String>,
    /// Additional compile-time JavaScript expressions by identifier.
    pub defines: BTreeMap<String, String>,
    /// Framework and plugin packages application sources may import directly.
    pub declared_packages: Option<BTreeSet<String>>,
    /// Optional Tailwind theme used for build-time class validation.
    pub tailwind_theme: Option<Arc<impasto::style::tailwind::Theme>>,
}

impl PartialEq for BundleOptions {
    fn eq(&self, other: &Self) -> bool {
        let same_theme = match (&self.tailwind_theme, &other.tailwind_theme) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.fingerprint() == b.fingerprint(),
            _ => false,
        };
        same_theme
            && self.root == other.root
            && self.assets_dir == other.assets_dir
            && self.entry == other.entry
            && self.framework == other.framework
            && self.release == other.release
            && self.split == other.split
            && self.hot == other.hot
            && self.plugins == other.plugins
            && self.externals == other.externals
            && self.virtual_modules == other.virtual_modules
            && self.defines == other.defines
            && self.declared_packages == other.declared_packages
    }
}

impl Eq for BundleOptions {}

/// The JavaScript-facing portion of a platform's native plugin manifest.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    schema_version: u32,
    platform: String,
    entries: BTreeMap<String, PathBuf>,
    disabled_entries: BTreeSet<String>,
    modules: Vec<NativeModule>,
}

impl PluginManifest {
    /// Construct the linker contract from a platform's resolved plugin metadata.
    pub fn new(
        platform: String,
        entries: BTreeMap<String, PathBuf>,
        disabled_entries: BTreeSet<String>,
        modules: impl IntoIterator<Item = (String, Vec<String>)>,
    ) -> Self {
        Self {
            schema_version: 1,
            platform,
            entries,
            disabled_entries,
            modules: modules
                .into_iter()
                .map(|(specifier, exports)| NativeModule { specifier, exports })
                .collect(),
        }
    }

    /// Exports the bytecode compiler must provide to QuickJS when linking native modules.
    pub fn exports(&self) -> impl Iterator<Item = (&str, Vec<&str>)> {
        self.modules.iter().map(|module| {
            (
                module.specifier.as_str(),
                module.exports.iter().map(String::as_str).collect(),
            )
        })
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
struct NativeModule {
    specifier: String,
    exports: Vec<String>,
}

/// Linked ES module, its source map, and its dependencies on the native host.
#[derive(Debug)]
pub struct Bundle {
    /// JavaScript ready for QuickJS compilation.
    pub code: String,
    /// Framework warnings collected across all linked modules.
    pub warnings: Vec<String>,
    /// Source map with no trailing comment in the bundle.
    pub source_map: Option<String>,
    /// Surviving plugin imports. An omitted symbol set denotes namespace use.
    pub native_use: BTreeMap<String, Option<BTreeSet<String>>>,
    /// Files in the linked module graph.
    pub inputs: BTreeSet<PathBuf>,
    /// Extra modules referenced by the entry or another chunk.
    pub chunks: BTreeMap<String, ChunkOutput>,
    /// Native uses originating in the entry chunk.
    pub entry_native_use: NativeUse,
    /// Static dependencies loaded with the entry.
    pub entry_imports: Vec<String>,
    /// Rendered source bytes by input module in the entry.
    pub rendered_modules: BTreeMap<String, usize>,
}

/// One secondary output of a split build.
#[derive(Debug)]
pub struct ChunkOutput {
    pub code: String,
    pub source_map: Option<String>,
    pub native_use: NativeUse,
    pub rendered_modules: BTreeMap<String, usize>,
    pub imports: Vec<String>,
}

/// Build a single ES module entirely in memory.
///
/// # Errors
///
/// Reports resolution failures, compiler diagnostics, or incompatible native imports.
pub fn bundle(options: BundleOptions) -> Result<Bundle> {
    bundle_with_cache(options, None)
}

/// Compile multiple entries with a shared cache of framework source transforms.
///
/// # Errors
/// Reports the same resolution and compilation errors as [bundle].
pub fn bundle_with_cache(options: BundleOptions, cache: Option<&ModuleCache>) -> Result<Bundle> {
    Builder::new_current_thread().build()?.block_on(async {
        Linker::new(&options, false, cache.cloned())?
            .link(None)
            .await
    })
}

/// Checks direct package imports in a source file, including type-only imports.
///
/// # Errors
///
/// Reports unreadable files and imports absent from the application manifest.
pub fn validate_package_imports(path: &Path, declared: &BTreeSet<String>) -> Result<()> {
    let Ok(source_type) = SourceType::from_path(path) else {
        return Ok(());
    };
    let source = fs::read_to_string(path)?;
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source, source_type).parse();
    let mut missing = parsed
        .module_record
        .requested_modules
        .keys()
        .map(|specifier| specifier.as_str())
        .filter(|specifier| undeclared_package(specifier, declared))
        .collect::<Vec<_>>();
    missing.sort_unstable();
    if !missing.is_empty() {
        bail!(
            "{}: Declare {} in [dependencies] in app.toml",
            path.display(),
            missing.join(", ")
        );
    }
    Ok(())
}

fn undeclared_package(specifier: &str, declared: &BTreeSet<String>) -> bool {
    (specifier.starts_with("@impasto/") || specifier.starts_with("@plugins/"))
        && !declared
            .iter()
            .any(|package| package_match(specifier, package))
}

/// Incremental graph for a single debug watch session.
#[derive(Default)]
pub struct WatchLinker {
    current: Option<(BundleOptions, Linker)>,
    dirty_changes: BTreeSet<PathBuf>,
    runtime: Option<Runtime>,
    changes: Option<Vec<PathBuf>>,
    rebuilds: usize,
}

impl WatchLinker {
    /// Set the edited paths for the next link. Pass no paths to rebuild the graph.
    pub fn set_changes(&mut self, changes: Option<Vec<PathBuf>>) {
        self.changes = changes;
    }

    /// Number of full linker graph constructions performed by this session.
    pub fn rebuild_count(&self) -> usize {
        self.rebuilds
    }

    /// Link the current sources, reusing the graph for edits to existing modules.
    /// # Errors
    /// Reports the same input and compilation errors as [bundle].
    pub fn bundle(&mut self, options: BundleOptions) -> Result<Bundle> {
        self.bundle_with_cache(options, None)
    }

    /// Reuse the link graph and share framework transforms across entry points.
    /// # Errors
    /// Reports the same input and compilation errors as [bundle].
    pub fn bundle_with_cache(
        &mut self,
        options: BundleOptions,
        cache: Option<&ModuleCache>,
    ) -> Result<Bundle> {
        let changed = self.changes.take();
        let runtime = match self.runtime {
            Some(ref mut runtime) => runtime,
            None => self.runtime.insert(Builder::new_current_thread().build()?),
        };
        if let Some((previous, mut linker)) = self.current.take()
            && previous == options
            && let Some(changed) = changed
        {
            self.dirty_changes.extend(changed);
            let pending: Vec<PathBuf> = self.dirty_changes.iter().cloned().collect();
            if !pending.is_empty()
                && let Ok(pending) = linker.changed_modules(pending)
            {
                let result = runtime.block_on(linker.link(Some(pending)));
                match result {
                    Ok(bundle) => {
                        self.dirty_changes.clear();
                        self.current = Some((options, linker));
                        return Ok(bundle);
                    }
                    Err(error) => {
                        // Keep the incremental linker graph alive across recoverable source,
                        // syntax, transform, and diagnostic errors; drop it only if the
                        // underlying linker state itself appears poisoned.
                        if !is_graph_poisoning_error(&error) {
                            self.current = Some((options, linker));
                        } else {
                            self.dirty_changes.clear();
                        }
                        return Err(error);
                    }
                }
            }
        }
        self.dirty_changes.clear();
        self.rebuilds += 1;
        let mut linker = runtime.block_on(async { Linker::new(&options, true, cache.cloned()) })?;
        let bundle = runtime.block_on(linker.link(None))?;
        self.current = Some((options, linker));
        Ok(bundle)
    }
}

fn is_graph_poisoning_error(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    message.contains("panicked")
        || message.contains("unavailable")
        || message.contains("application did not produce an entry module")
}

fn discover_app_theme(
    root: &Path,
    explicit: Option<&Arc<impasto::style::tailwind::Theme>>,
) -> (
    Option<Arc<impasto::style::tailwind::Theme>>,
    Option<PathBuf>,
) {
    if let Some(theme) = explicit {
        return (Some(Arc::clone(theme)), None);
    }
    for rel in ["theme.css", "src/theme.css"] {
        let candidate = root.join(rel);
        if candidate.is_file()
            && let Ok(css) = fs::read_to_string(&candidate)
            && let Ok(theme) = impasto::style::tailwind::Theme::from_css(&css)
        {
            let mut tw = impasto::style::tailwind::Tailwind::with_default_tokens();
            tw.set_theme(theme);
            return (Some(Arc::new(tw.theme().clone())), Some(candidate));
        }
    }
    for rel in ["theme.json", "src/theme.json"] {
        let candidate = root.join(rel);
        if candidate.is_file()
            && let Ok(json) = fs::read_to_string(&candidate)
            && let Ok(tokens) = impasto::style::theme_vars::tokens_of(Some(&json))
        {
            let mut tw = impasto::style::tailwind::Tailwind::new();
            tw.set_tokens(&tokens);
            return (Some(Arc::new(tw.theme().clone())), Some(candidate));
        }
    }
    (None, None)
}

type NativeExports = BTreeMap<String, BTreeSet<String>>;
type HotMetadata = BTreeMap<String, crate::bundler::hot::ComponentModule>;

struct Linker {
    graph: Bundler,
    hot: bool,
    incremental: bool,
    native_exports: NativeExports,
    warnings: Arc<Mutex<BTreeMap<String, Vec<String>>>>,
    hot_metadata: Arc<Mutex<HotMetadata>>,
    hot_externals: Arc<Mutex<BTreeSet<String>>>,
    modules: BTreeSet<PathBuf>,
    scanned: Arc<Mutex<BTreeSet<PathBuf>>>,
    theme_file: Option<PathBuf>,
    root: PathBuf,
}

fn resolve_tsconfig(root: &Path) -> TsConfig {
    let tsconfig = root.join("tsconfig.json");
    if !tsconfig.is_file() {
        return TsConfig::Auto(false);
    }
    if let Ok(text) = fs::read_to_string(&tsconfig)
        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(extends) = parsed.get("extends").and_then(serde_json::Value::as_str)
        && matches!(
            extends,
            "./.impasto/tsconfig.generated.json"
                | ".impasto/tsconfig.generated.json"
                | "./.impasto/tsconfig.plugin.json"
                | ".impasto/tsconfig.plugin.json"
        )
        && !root.join(extends).is_file()
    {
        return TsConfig::Auto(false);
    }
    TsConfig::Manual(tsconfig)
}

impl Linker {
    fn new(options: &BundleOptions, incremental: bool, cache: Option<ModuleCache>) -> Result<Self> {
        let entry = options
            .entry
            .canonicalize()
            .with_context(|| format!("entry: {}", options.entry.display()))?;
        let root = options.root.canonicalize()?;
        let packages = options.framework.join("packages").canonicalize()?;
        if let Some(manifest) = &options.plugins
            && manifest.schema_version != 1
        {
            bail!(
                "Unsupported plugins manifest schema {}",
                manifest.schema_version
            );
        }
        let tsconfig = resolve_tsconfig(&root);
        let scanned = Arc::new(Mutex::new(BTreeSet::new()));
        let assets = root.join(
            options
                .assets_dir
                .as_deref()
                .unwrap_or_else(|| Path::new("assets")),
        );
        let mut config = BundlerOptions {
            input: Some(vec![InputItem {
                import: entry.to_string_lossy().into_owned(),
                ..Default::default()
            }]),
            tsconfig: Some(tsconfig),
            cwd: Some(root.clone()),
            platform: Some(Platform::Browser),
            format: Some(if options.hot {
                OutputFormat::Cjs
            } else {
                OutputFormat::Esm
            }),
            minify: Some(RawMinifyOptions::Bool(options.release)),
            sourcemap: Some(SourceMapType::Hidden),
            code_splitting: (!options.hot).then_some(CodeSplittingMode::Bool(options.split)),
            entry_filenames: (!options.hot && options.split).then(|| "app.js".to_owned().into()),
            chunk_filenames: (!options.hot && options.split)
                .then(|| "chunks/[name]-[hash].js".to_owned().into()),
            preserve_modules: options.hot.then_some(true),
            experimental: incremental.then_some(ExperimentalOptions {
                incremental_build: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let defines = config.define.get_or_insert_with(Default::default);
        defines.extend(options.defines.clone());
        defines
            .entry("process.env.NODE_ENV".to_owned())
            .or_insert_with(|| {
                if options.release {
                    "\"production\""
                } else {
                    "\"development\""
                }
                .to_owned()
            });
        let native_exports: BTreeMap<_, _> = options
            .plugins
            .iter()
            .flat_map(|manifest| &manifest.modules)
            .map(|module| {
                (
                    module.specifier.clone(),
                    module.exports.iter().cloned().collect::<BTreeSet<_>>(),
                )
            })
            .collect();
        let (tailwind_theme, theme_file) =
            discover_app_theme(&root, options.tailwind_theme.as_ref());
        let theme_fingerprint = tailwind_theme
            .as_deref()
            .map_or(0, impasto::style::tailwind::Theme::fingerprint);
        let warnings = Arc::new(Mutex::new(BTreeMap::new()));
        let hot_metadata = Arc::new(Mutex::new(BTreeMap::new()));
        let hot_externals = Arc::new(Mutex::new(BTreeSet::new()));
        let graph = Bundler::with_plugins(
            config,
            vec![Pluginable::new_shared(ImpastoPlugin {
                packages,
                assets,
                root: root.clone(),
                manifest: options.plugins.clone(),
                declared_packages: options.declared_packages.clone(),
                externals: options.externals.clone(),
                virtual_modules: options.virtual_modules.clone(),
                scanned: Arc::clone(&scanned),
                cache,
                warnings: Arc::clone(&warnings),
                hot: options.hot,
                hot_metadata: Arc::clone(&hot_metadata),
                hot_externals: Arc::clone(&hot_externals),
                tailwind_theme,
                theme_fingerprint,
            })],
        )
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        Ok(Self {
            graph,
            hot: options.hot,
            incremental,
            native_exports,
            warnings,
            hot_metadata,
            hot_externals,
            modules: BTreeSet::new(),
            scanned,
            theme_file,
            root,
        })
    }

    fn changed_modules(&self, changed: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
        let mut normalized = Vec::with_capacity(changed.len());
        for path in changed {
            let canonical = path.canonicalize().unwrap_or(path);
            if !canonical.is_file() || !self.modules.contains(&canonical) {
                bail!("the set of source modules changed");
            }
            normalized.push(canonical);
        }
        Ok(normalized)
    }

    async fn link(&mut self, changed: Option<Vec<PathBuf>>) -> Result<Bundle> {
        let output = if self.incremental {
            let mode = changed.map_or(ScanMode::Full, |paths| {
                ScanMode::Partial(
                    paths
                        .iter()
                        .map(|path| path.to_string_lossy().as_ref().into())
                        .collect(),
                )
            });
            self.graph.incremental_generate(mode).await
        } else {
            self.graph.generate().await
        }
        .map_err(|errors| {
            let formatted = errors
                .into_vec()
                .into_iter()
                .map(|error| error.to_diagnostic().convert_to_string(false))
                .collect::<Vec<_>>()
                .join("\n");
            anyhow::anyhow!("{formatted}")
        })?;
        self.modules = output
            .assets
            .iter()
            .filter_map(|asset| match asset {
                Output::Chunk(chunk) => Some(&chunk.module_ids),
                Output::Asset(_) => None,
            })
            .flatten()
            .map(|id| PathBuf::from(id.as_str()))
            .collect();
        self.modules.extend(
            self.scanned
                .lock()
                .map_err(|_| anyhow::anyhow!("scanned inputs unavailable"))?
                .iter()
                .cloned(),
        );
        let mut inputs = self.modules.clone();
        inputs.extend(
            [Some(self.root.join("app.toml")), self.theme_file.clone()]
                .into_iter()
                .flatten()
                .filter(|path| path.is_file()),
        );
        let warnings = self
            .warnings
            .lock()
            .map_err(|_| anyhow::anyhow!("compiler diagnostics unavailable"))?
            .values()
            .flatten()
            .cloned()
            .chain(
                output
                    .warnings
                    .iter()
                    .map(|warning| warning.to_diagnostic().convert_to_string(false)),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if self.hot {
            for asset in &output.assets {
                if let Output::Chunk(chunk) = asset {
                    inspect_linked_chunk(&chunk.code, &chunk.filename, chunk.map.as_ref(), None)?;
                }
            }
            let metadata = self
                .hot_metadata
                .lock()
                .map_err(|_| anyhow::anyhow!("component metadata unavailable"))?;
            let externals = self
                .hot_externals
                .lock()
                .map_err(|_| anyhow::anyhow!("external modules unavailable"))?;
            let externals = output
                .assets
                .iter()
                .filter_map(|asset| match asset {
                    Output::Chunk(chunk) => {
                        Some(chunk.imports.iter().chain(&chunk.dynamic_imports))
                    }
                    Output::Asset(_) => None,
                })
                .flatten()
                .filter(|name| externals.contains(name.as_str()))
                .map(ToString::to_string)
                .collect::<BTreeSet<_>>();
            return Ok(Bundle {
                code: crate::bundler::hot::script(&output.assets, &metadata, &externals)?,
                warnings,
                source_map: None,
                inputs,
                chunks: BTreeMap::new(),
                entry_native_use: BTreeMap::new(),
                entry_imports: Vec::new(),
                rendered_modules: BTreeMap::new(),
                native_use: externals
                    .iter()
                    .filter(|name| self.native_exports.contains_key(*name))
                    .map(|name| (name.clone(), None))
                    .collect(),
            });
        }
        let mut entry = None;
        let mut native_use = NativeUse::new();
        let mut chunks = BTreeMap::new();
        for asset in output.assets {
            let Output::Chunk(chunk) = asset else {
                continue;
            };
            let chunk = Arc::unwrap_or_clone(chunk);
            let uses = inspect_linked_chunk(
                &chunk.code,
                &chunk.filename,
                chunk.map.as_ref(),
                Some(&self.native_exports),
            )?;
            for (name, names) in &uses {
                let aggregate = native_use
                    .entry(name.clone())
                    .or_insert_with(|| Some(BTreeSet::new()));
                match (aggregate.as_mut(), names) {
                    (Some(all), Some(names)) => all.extend(names.iter().cloned()),
                    (_, None) => *aggregate = None,
                    (None, Some(_)) => {}
                }
            }
            let rendered_modules = chunk
                .modules
                .keys
                .iter()
                .zip(&chunk.modules.values)
                .map(|(id, module)| {
                    (
                        id.as_str().trim_start_matches('\0').to_owned(),
                        module.rendered_length(),
                    )
                })
                .collect();
            let item = ChunkOutput {
                code: chunk.code,
                source_map: chunk.map.map(|map| map.to_json_string()),
                native_use: uses,
                rendered_modules,
                imports: chunk.imports.iter().map(ToString::to_string).collect(),
            };
            if chunk.is_entry {
                entry = Some(item);
            } else {
                chunks.insert(chunk.filename.to_string(), item);
            }
        }
        let entry = entry.context("application did not produce an entry module")?;
        Ok(Bundle {
            code: entry.code,
            warnings,
            source_map: entry.source_map,
            native_use,
            inputs,
            chunks,
            entry_native_use: entry.native_use,
            entry_imports: entry.imports,
            rendered_modules: entry.rendered_modules,
        })
    }
}

type CachedEntry = Arc<(
    crate::bundler::CompiledModule,
    crate::bundler::hot::ComponentModule,
)>;
type CachedTransform = Arc<OnceLock<Result<CachedEntry, String>>>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TransformKey {
    id: String,
    source_type: SourceType,
    hot: bool,
    meta_path: Option<String>,
    theme_fingerprint: u64,
    source: String,
}

/// Framework and hot transforms shared across builds and entries.
#[derive(Clone, Debug, Default)]
pub struct ModuleCache {
    entries: Arc<Mutex<HashMap<TransformKey, CachedTransform>>>,
    hits: Arc<std::sync::atomic::AtomicUsize>,
}

impl ModuleCache {
    /// Number of cache hits observed by this cache.
    pub fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn transform(
        &self,
        key: TransformKey,
        theme: Option<&impasto::style::tailwind::Theme>,
    ) -> Result<CachedEntry> {
        const MAX_ENTRIES: usize = 512;
        let (slot, hit) = {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| anyhow::anyhow!("transform cache unavailable"))?;
            if let Some(slot) = entries.get(&key) {
                (Some(Arc::clone(slot)), true)
            } else if entries.len() < MAX_ENTRIES {
                (
                    Some(Arc::clone(entries.entry(key.clone()).or_default())),
                    false,
                )
            } else {
                (None, false)
            }
        };
        if hit {
            self.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(slot) = slot {
            return slot
                .get_or_init(|| {
                    crate::bundler::compile_inner(
                        Path::new(&key.id),
                        &key.source,
                        key.source_type,
                        key.hot,
                        key.meta_path.as_deref(),
                        theme,
                    )
                    .map(Arc::new)
                })
                .clone()
                .map_err(anyhow::Error::msg);
        }
        crate::bundler::compile_inner(
            Path::new(&key.id),
            &key.source,
            key.source_type,
            key.hot,
            key.meta_path.as_deref(),
            theme,
        )
        .map(Arc::new)
        .map_err(anyhow::Error::msg)
    }
}

#[derive(Debug)]
struct ImpastoPlugin {
    packages: PathBuf,
    assets: PathBuf,
    root: PathBuf,
    manifest: Option<PluginManifest>,
    declared_packages: Option<BTreeSet<String>>,
    externals: BTreeSet<String>,
    virtual_modules: BTreeMap<String, String>,
    scanned: Arc<Mutex<BTreeSet<PathBuf>>>,
    cache: Option<ModuleCache>,
    warnings: Arc<Mutex<BTreeMap<String, Vec<String>>>>,
    hot: bool,
    hot_metadata: Arc<Mutex<HotMetadata>>,
    hot_externals: Arc<Mutex<BTreeSet<String>>>,
    tailwind_theme: Option<Arc<impasto::style::tailwind::Theme>>,
    theme_fingerprint: u64,
}

impl ImpastoPlugin {
    fn external(&self, specifier: &str) -> HookResolveIdReturn {
        if self.hot {
            self.hot_externals
                .lock()
                .map_err(|_| anyhow::anyhow!("external modules unavailable"))?
                .insert(specifier.to_owned());
        }
        Ok(Some(external(specifier)))
    }
}

impl Plugin for ImpastoPlugin {
    fn name(&self) -> std::borrow::Cow<'static, str> {
        "impasto".into()
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ResolveId | HookUsage::Transform | HookUsage::Load
    }

    async fn resolve_id(
        &self,
        _: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let specifier = args.specifier;
        if crate::bundler::imports::removed_package(specifier) {
            bail!(
                "{}{}",
                location(args),
                crate::bundler::imports::removed_message(specifier)
            );
        }
        if self.virtual_modules.contains_key(specifier) {
            return Ok(Some(HookResolveIdOutput::from_id(format!("\0{specifier}"))));
        }
        if crate::api::exports(specifier).is_some() || self.externals.contains(specifier) {
            return self.external(specifier);
        }
        if let Some(declared) = &self.declared_packages
            && args.importer.is_some_and(|importer| {
                let source = Path::new(importer);
                source.starts_with(self.root.join("src"))
                    || source.starts_with(self.root.join("tests"))
            })
            && undeclared_package(specifier, declared)
        {
            bail!(
                "{}Declare {specifier:?} in [dependencies] in app.toml",
                location(args)
            );
        }
        if let Some(manifest) = &self.manifest {
            if let Some(entry) = manifest.entries.get(specifier) {
                return Ok(Some(HookResolveIdOutput::from_id(
                    entry.to_string_lossy().into_owned(),
                )));
            }
            if manifest
                .modules
                .iter()
                .any(|module| module.specifier == specifier)
            {
                return self.external(specifier);
            }
            if manifest
                .disabled_entries
                .iter()
                .any(|name| package_match(specifier, name))
            {
                bail!(
                    "{}Plugin \"{specifier}\" is unavailable on {}",
                    location(args),
                    manifest.platform
                );
            }
        }
        if is_node_builtin(specifier) {
            bail!(
                "{}Module \"{specifier}\" is unavailable in Impasto's QuickJS runtime",
                location(args)
            );
        }
        if let Some(path) = specifier.strip_prefix("@app/") {
            let relative = Path::new(path);
            if path.is_empty()
                || relative
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                bail!("{}Invalid application import {specifier:?}", location(args));
            }
            let base = self.root.join("src").join(relative);
            let candidate = [
                base.clone(),
                base.with_extension("tsx"),
                base.with_extension("ts"),
                base.with_extension("js"),
                base.join("index.tsx"),
                base.join("index.ts"),
                base.join("index.js"),
            ]
            .into_iter()
            .find(|path| path.is_file());
            return Ok(candidate
                .map(|path| HookResolveIdOutput::from_id(path.to_string_lossy().into_owned())));
        }
        let Some(path) = specifier.strip_prefix("@impasto/") else {
            return Ok(None);
        };
        let (name, subpath) = path.split_once('/').unwrap_or((path, ""));
        if name.is_empty() || name.starts_with('.') || name.contains('\\') {
            return Ok(None);
        }
        let package = self.packages.join(name);
        let package_json = package.join("package.json");
        if !package_json.is_file() {
            return Ok(None);
        }
        if package.join("plugin.toml").is_file() {
            if let Some(manifest) = &self.manifest {
                bail!(
                    "{}Plugin \"@impasto/{name}\" is not enabled for {}",
                    location(args),
                    manifest.platform
                );
            }
            if subpath == "native" {
                return self.external(specifier);
            }
        }
        let exports: serde_json::Value = serde_json::from_slice(&fs::read(&package_json)?)?;
        let key = if subpath.is_empty() {
            ".".to_owned()
        } else {
            format!("./{subpath}")
        };
        let entry = exports["exports"][key]
            .as_str()
            .with_context(|| format!("{}Unknown package export \"{specifier}\"", location(args)))?;
        Ok(Some(HookResolveIdOutput::from_id(
            package.join(entry).to_string_lossy().into_owned(),
        )))
    }

    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        let path = Path::new(args.id);
        if path.is_absolute() && path.is_file() {
            self.scanned
                .lock()
                .map_err(|_| anyhow::anyhow!("scanned inputs unavailable"))?
                .insert(path.to_owned());
        }
        if let Some(code) = crate::bundler::assets::module(&self.assets, Path::new(args.id))? {
            return Ok(Some(HookLoadOutput {
                code: code.into(),
                module_type: Some(ModuleType::Js),
                ..Default::default()
            }));
        }
        #[cfg(any(feature = "bundler", feature = "bundler-wasm"))]
        if Path::new(args.id)
            .extension()
            .is_some_and(|extension| extension == "sksl")
        {
            let source = fs::read_to_string(args.id)?;
            return Ok(Some(HookLoadOutput {
                code: crate::bundler::sksl::module(&source)
                    .with_context(|| args.id.to_owned())?
                    .into(),
                module_type: Some(ModuleType::Js),
                ..Default::default()
            }));
        }
        Ok(args
            .id
            .strip_prefix('\0')
            .and_then(|id| self.virtual_modules.get(id))
            .map(|source| HookLoadOutput {
                code: source.clone().into(),
                module_type: Some(ModuleType::Js),
                ..Default::default()
            }))
    }

    async fn transform(
        &self,
        _: SharedTransformPluginContext,
        args: &HookTransformArgs<'_>,
    ) -> HookTransformReturn {
        let meta_path = Path::new(args.id)
            .strip_prefix(&self.root)
            .ok()
            .and_then(Path::to_str);
        let source_type = match args.module_type {
            ModuleType::Tsx => SourceType::tsx(),
            ModuleType::Jsx => SourceType::jsx(),
            ModuleType::Ts => SourceType::ts(),
            ModuleType::Js
                if args.code.contains("impasto")
                    || args.code.contains("solid-js")
                    || args.code.contains("@solidjs/")
                    || (self.hot && meta_path.is_some() && args.code.contains("import.meta")) =>
            {
                SourceType::mjs()
            }
            _ => return Ok(None),
        };
        let theme = self.tailwind_theme.as_deref();
        let entry = if let Some(cache) = &self.cache {
            cache.transform(
                TransformKey {
                    id: args.id.to_owned(),
                    source_type,
                    hot: self.hot,
                    meta_path: meta_path.map(str::to_owned),
                    theme_fingerprint: self.theme_fingerprint,
                    source: args.code.as_str().to_owned(),
                },
                theme,
            )?
        } else {
            Arc::new(
                crate::bundler::compile_inner(
                    Path::new(args.id),
                    args.code,
                    source_type,
                    self.hot,
                    meta_path,
                    theme,
                )
                .map_err(anyhow::Error::msg)?,
            )
        };
        if self.hot {
            self.hot_metadata
                .lock()
                .map_err(|_| anyhow::anyhow!("component metadata unavailable"))?
                .insert(args.id.to_owned(), entry.1.clone());
        }
        let (code, warnings, map) = (
            entry.0.code.clone(),
            entry.0.warnings.clone(),
            entry.0.map.clone().into(),
        );
        self.warnings
            .lock()
            .map_err(|_| anyhow::anyhow!("compiler diagnostics unavailable"))?
            .insert(args.id.to_owned(), warnings);
        Ok(Some(HookTransformOutput {
            code: Some(code),
            map,
            module_type: Some(ModuleType::Js),
            ..Default::default()
        }))
    }
}

fn package_match(specifier: &str, package: &str) -> bool {
    specifier == package
        || specifier
            .strip_prefix(package)
            .is_some_and(|tail| tail.starts_with('/'))
}

fn external(specifier: &str) -> HookResolveIdOutput {
    HookResolveIdOutput {
        external: Some(true.into()),
        ..HookResolveIdOutput::from_id(specifier)
    }
}

fn location(args: &HookResolveIdArgs<'_>) -> String {
    let Some(importer) = args.importer else {
        return String::new();
    };
    let Some(source) = fs::read_to_string(importer).ok() else {
        return format!("{importer}: ");
    };
    for (index, line) in source.lines().enumerate() {
        if let Some(column) = line
            .find(&format!("\"{}\"", args.specifier))
            .or_else(|| line.find(&format!("'{}'", args.specifier)))
        {
            return format!(
                "{importer}:{}:{}: ",
                index + 1,
                line[..column].chars().count() + 1
            );
        }
    }
    format!("{importer}: ")
}

fn is_node_builtin(specifier: &str) -> bool {
    specifier.starts_with("node:")
        || matches!(
            specifier.split('/').next().unwrap_or_default(),
            "assert"
                | "async_hooks"
                | "buffer"
                | "child_process"
                | "cluster"
                | "console"
                | "constants"
                | "crypto"
                | "dgram"
                | "diagnostics_channel"
                | "dns"
                | "domain"
                | "events"
                | "fs"
                | "http"
                | "http2"
                | "https"
                | "module"
                | "net"
                | "os"
                | "path"
                | "perf_hooks"
                | "process"
                | "punycode"
                | "querystring"
                | "readline"
                | "repl"
                | "sqlite"
                | "stream"
                | "string_decoder"
                | "sys"
                | "test"
                | "timers"
                | "tls"
                | "trace_events"
                | "tty"
                | "url"
                | "util"
                | "v8"
                | "vm"
                | "wasi"
                | "worker_threads"
                | "zlib"
        )
}

pub type NativeUse = BTreeMap<String, Option<BTreeSet<String>>>;

const UNAVAILABLE_BROWSER_GLOBALS: &[&str] = &[
    "document",
    "window",
    "XMLHttpRequest",
    "localStorage",
    "sessionStorage",
    "navigator",
];

/// Parses `code` at most once to verify forbidden browser globals and extract surviving
/// native module exports.
fn inspect_linked_chunk(
    code: &str,
    filename: &str,
    map: Option<&oxc_sourcemap::SourceMap<'_>>,
    available: Option<&BTreeMap<String, BTreeSet<String>>>,
) -> Result<NativeUse> {
    let check_globals = UNAVAILABLE_BROWSER_GLOBALS
        .iter()
        .any(|name| code.contains(name));
    let available = available.filter(|map| !map.is_empty());
    if !check_globals && available.is_none() {
        return Ok(BTreeMap::new());
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, code, SourceType::mjs()).parse();
    if let Some(error) = parsed.diagnostics.into_iter().next() {
        bail!("invalid linked module: {error}");
    }
    if check_globals {
        check_browser_globals_program(&parsed.program, code, filename, map)?;
    }
    match available {
        Some(available) => collect_native_uses(&parsed.program, available),
        None => Ok(BTreeMap::new()),
    }
}

fn check_browser_globals_program(
    program: &oxc::ast::ast::Program<'_>,
    code: &str,
    filename: &str,
    map: Option<&oxc_sourcemap::SourceMap<'_>>,
) -> Result<()> {
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(program)
        .semantic;
    let scoping = semantic.scoping();
    let nodes = semantic.nodes();
    let mut unsupported = Vec::new();
    for (name, references) in scoping.root_unresolved_references() {
        if name.as_str() != "globalThis" && !UNAVAILABLE_BROWSER_GLOBALS.contains(&name.as_str()) {
            continue;
        }
        for reference in references {
            let mut node = nodes.get_node(scoping.get_reference(*reference).node_id());
            let mut name = name.as_str();
            if name == "globalThis" {
                node = nodes.parent_node(node.id());
                let property = match node.kind() {
                    AstKind::StaticMemberExpression(member) => member.property.name.as_str(),
                    AstKind::ComputedMemberExpression(member) => {
                        let Expression::StringLiteral(property) =
                            member.expression.get_inner_expression()
                        else {
                            continue;
                        };
                        property.value.as_str()
                    }
                    _ => continue,
                };
                if !UNAVAILABLE_BROWSER_GLOBALS.contains(&property) {
                    continue;
                }
                name = property;
            }
            if matches!(nodes.parent_kind(node.id()), AstKind::UnaryExpression(unary)
                if unary.operator == UnaryOperator::Typeof)
            {
                continue;
            }
            unsupported.push((node.span(), name));
        }
    }
    if let Some((span, name)) = unsupported.into_iter().min_by_key(|(span, _)| span.start) {
        let location = linked_location(code, span, filename, map);
        bail!("{location}: browser global \"{name}\" is unavailable in Impasto's QuickJS runtime");
    }
    Ok(())
}

fn linked_location(
    code: &str,
    span: Span,
    filename: &str,
    map: Option<&oxc_sourcemap::SourceMap<'_>>,
) -> String {
    let preceding = &code[..span.start as usize];
    let line =
        u32::try_from(preceding.bytes().filter(|&byte| byte == b'\n').count()).unwrap_or(u32::MAX);
    let column = preceding.rsplit('\n').next().map_or(0, |line| {
        u32::try_from(line.encode_utf16().count()).unwrap_or(u32::MAX)
    });
    if let Some(map) = map
        && let Some(token) =
            map.lookup_source_view_token(&map.generate_lookup_table(), line, column)
        && let Some(source) = token.get_source()
    {
        return format!(
            "{source}:{}:{}",
            token.get_src_line() + 1,
            token.get_src_col() + 1
        );
    }
    format!("{filename}:{}:{}", line + 1, column + 1)
}

fn collect_native_uses(
    program: &oxc::ast::ast::Program<'_>,
    available: &BTreeMap<String, BTreeSet<String>>,
) -> Result<NativeUse> {
    let mut found = BTreeMap::new();
    for statement in &program.body {
        let (module, specifiers) = match statement {
            Statement::ImportDeclaration(import) => (
                import.source.value.as_str(),
                import
                    .specifiers
                    .iter()
                    .flatten()
                    .map(|specifier| match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(import) => {
                            Some(import.imported.name())
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(_) => {
                            Some("default".into())
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => None,
                    })
                    .collect::<Vec<_>>(),
            ),
            Statement::ExportFromDeclaration(export) => (
                export.source.value.as_str(),
                export
                    .specifiers
                    .iter()
                    .map(|specifier| Some(specifier.local.name()))
                    .collect(),
            ),
            Statement::ExportAllDeclaration(export) => (export.source.value.as_str(), vec![None]),
            _ => continue,
        };
        let Some(exports) = available.get(module) else {
            continue;
        };
        let used = found
            .entry(module.to_owned())
            .or_insert_with(|| Some(BTreeSet::new()));
        for imported in specifiers {
            let Some(imported) = imported else {
                *used = None;
                continue;
            };
            if !exports.contains(imported.as_str()) {
                bail!(r#"Native module "{module}" does not export "{imported}""#);
            }
            if let Some(names) = used {
                names.insert(imported.to_string());
            }
        }
    }
    struct DynamicImports<'a> {
        uses: &'a mut NativeUse,
        available: &'a BTreeMap<String, BTreeSet<String>>,
    }
    impl<'a> Visit<'a> for DynamicImports<'_> {
        fn visit_import_expression(&mut self, import: &oxc::ast::ast::ImportExpression<'a>) {
            match import.source.without_parentheses() {
                Expression::StringLiteral(source) => {
                    if self.available.contains_key(source.value.as_str()) {
                        self.uses.insert(source.value.to_string(), None);
                    }
                }
                _ => self
                    .uses
                    .extend(self.available.keys().cloned().map(|name| (name, None))),
            }
            walk::walk_import_expression(self, import);
        }
    }
    DynamicImports {
        uses: &mut found,
        available,
    }
    .visit_program(program);
    Ok(found)
}
