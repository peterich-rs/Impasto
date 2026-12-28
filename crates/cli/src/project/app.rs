use crate::project::ios_config::IosConfig;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    version: String,
    targets: Vec<String>,
    assets: Option<PathBuf>,
    #[serde(default)]
    defines: BTreeMap<String, String>,
    #[serde(default)]
    branding: crate::project::branding::Branding,
    #[serde(default)]
    flavors: BTreeMap<String, Flavor>,
    #[serde(default)]
    android: AndroidConfig,
    #[serde(default)]
    ios: IosConfig,
    #[serde(default)]
    macos: MacConfig,
    #[serde(default)]
    ohos: OhosConfig,
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Value>,
    #[serde(default)]
    plugins: BTreeMap<String, PluginOptions>,
    theme: Option<toml::Value>,
    i18n: Option<toml::Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Flavor {
    application_id: Option<String>,
    bundle_id: Option<String>,
    display_name: Option<String>,
    defines: BTreeMap<String, String>,
    branding: crate::project::branding::Branding,
}

impl Flavor {
    fn validate(&self) -> Result<()> {
        AndroidConfig::validate_id(self.application_id.as_deref())?;
        crate::project::ios_config::validate_bundle_id(self.bundle_id.as_deref())?;
        if self.display_name.as_ref().is_some_and(|name| {
            name.trim() != name || name.is_empty() || name.chars().any(char::is_control)
        }) {
            bail!(
                "display_name must be nonempty and cannot contain control characters or leading or trailing whitespace"
            );
        }
        validate_defines(&self.defines)?;
        self.branding.validate()
    }
}

fn validate_defines(defines: &BTreeMap<String, String>) -> Result<()> {
    for (key, expression) in defines {
        validate_define(key, expression)?;
    }
    Ok(())
}

pub(crate) fn validate_define(key: &str, expression: &str) -> Result<()> {
    if !key.split('.').all(|segment| {
        let mut chars = segment.bytes();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'$' | b'_'))
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'$' | b'_'))
    }) || expression.trim().is_empty()
    {
        bail!("Invalid build constant {key:?}. Use KEY=JS_EXPR");
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PluginOptions {
    pub enabled: Option<BTreeSet<String>>,
    pub android_bluetooth_never_for_location: bool,
    pub locales: Option<BTreeSet<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MacConfig {
    pub bundle_id: Option<String>,
    pub window: Option<MacWindowConfig>,
    pub usage_descriptions: BTreeMap<String, String>,
    pub entitlements: BTreeMap<String, bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MacWindowConfig {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub min_width: Option<f64>,
    pub min_height: Option<f64>,
    pub title: Option<String>,
    pub autosave_name: Option<String>,
}

impl MacWindowConfig {
    fn validate(&self) -> Result<()> {
        for (key, size) in [
            ("width", self.width),
            ("height", self.height),
            ("min_width", self.min_width),
            ("min_height", self.min_height),
        ] {
            if size.is_some_and(|size| !(200.0..=8192.0).contains(&size)) {
                bail!("macos.window.{key} must be between 200 and 8192 points");
            }
        }
        if self
            .min_width
            .is_some_and(|size| size > self.width.unwrap_or(360.0))
            || self
                .min_height
                .is_some_and(|size| size > self.height.unwrap_or(640.0))
        {
            bail!("The minimum macos.window dimensions cannot exceed the initial dimensions");
        }
        if self.autosave_name.as_ref().is_some_and(|name| {
            name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        }) {
            bail!(
                "macos.window.autosave_name accepts only letters, digits, periods, underscores, and hyphens"
            );
        }
        if self
            .title
            .as_ref()
            .is_some_and(|title| title.contains('\0'))
        {
            bail!("macos.window.title cannot contain NUL");
        }
        Ok(())
    }
}

impl MacConfig {
    fn validate(&self) -> Result<()> {
        crate::project::ios_config::validate_bundle_id(self.bundle_id.as_deref())
            .context("Validate macos.bundle_id")?;
        if let Some(window) = &self.window {
            window.validate()?;
        }
        for (name, value) in &self.usage_descriptions {
            if !name.starts_with("NS")
                || !name.ends_with("UsageDescription")
                || !name.bytes().all(|byte| byte.is_ascii_alphanumeric())
                || value.trim().is_empty()
            {
                bail!(
                    "macos.usage_descriptions entry {name} requires a valid UsageDescription key and a nonempty description"
                );
            }
        }
        validate_entitlements("macos", &self.entitlements)
    }
}

pub(crate) fn validate_entitlements(
    target: &str,
    entitlements: &BTreeMap<String, bool>,
) -> Result<()> {
    for name in entitlements.keys() {
        if !name.starts_with("com.apple.")
            || name.split('.').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            bail!("Invalid {target} entitlement {name}");
        }
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AndroidConfig {
    pub application_id: Option<String>,
    pub version_code: Option<u32>,
    #[serde(default)]
    pub abis: Vec<String>,
    #[serde(default)]
    pub deep_links: Vec<AndroidLink>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AndroidLink {
    pub scheme: String,
    pub host: String,
    pub path_prefix: Option<String>,
}

impl AndroidConfig {
    fn validate_id(id: Option<&str>) -> Result<()> {
        if let Some(id) = id
            && (!id.contains('.')
                || !id.split('.').all(|part| {
                    part.starts_with(|c: char| c.is_ascii_alphabetic())
                        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                }))
        {
            bail!("android.application_id must be a dot-separated Android package name");
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        Self::validate_id(self.application_id.as_deref())?;
        if self
            .version_code
            .is_some_and(|code| !(1..=2_100_000_000).contains(&code))
        {
            bail!("android.version_code must be between 1 and 2100000000");
        }
        if self
            .abis
            .iter()
            .any(|abi| !matches!(abi.as_str(), "arm64-v8a" | "x86_64"))
        {
            bail!("android.abis accepts only arm64-v8a and x86_64");
        }
        for link in &self.deep_links {
            if !link.scheme.starts_with(|c: char| c.is_ascii_lowercase())
                || !link.scheme.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.')
                })
                || link.host.is_empty()
                || !link
                    .host
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-'))
                || link.path_prefix.as_ref().is_some_and(|path| {
                    !path.starts_with('/') || path.chars().any(char::is_control)
                })
            {
                bail!(
                    "android.deep_links requires a lowercase scheme, a host, and an optional path_prefix that starts with /"
                );
            }
        }
        for permission in &self.permissions {
            if !permission.contains('.')
                || !permission.split('.').all(|part| {
                    part.starts_with(|c: char| c.is_ascii_alphabetic())
                        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
            {
                bail!("android.permissions requires fully qualified Android permission names");
            }
        }
        Ok(())
    }
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OhosConfig {
    pub bundle_name: Option<String>,
    pub version_code: Option<u32>,
    pub min_api_version: Option<u32>,
    #[serde(default)]
    pub abis: Vec<String>,
    #[serde(default)]
    pub deep_links: Vec<AndroidLink>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

impl OhosConfig {
    fn validate_bundle_name(name: Option<&str>) -> Result<()> {
        if let Some(name) = name
            && (!name.contains('.')
                || !name.split('.').all(|part| {
                    part.starts_with(|c: char| c.is_ascii_alphabetic())
                        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                }))
        {
            bail!("ohos.bundle_name must be a dot-separated HarmonyOS bundle name");
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        Self::validate_bundle_name(self.bundle_name.as_deref())?;
        if self
            .version_code
            .is_some_and(|code| !(1..=2_100_000_000).contains(&code))
        {
            bail!("ohos.version_code must be between 1 and 2100000000");
        }
        if self.min_api_version.is_some_and(|api| api < 12) {
            bail!("ohos.min_api_version must be 12 or higher");
        }
        if self
            .abis
            .iter()
            .any(|abi| !matches!(abi.as_str(), "arm64-v8a" | "x86_64"))
        {
            bail!("ohos.abis accepts only arm64-v8a and x86_64");
        }
        for link in &self.deep_links {
            if !link.scheme.starts_with(|c: char| c.is_ascii_lowercase())
                || !link.scheme.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.')
                })
                || link.host.is_empty()
                || !link
                    .host
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-'))
                || link.path_prefix.as_ref().is_some_and(|path| {
                    !path.starts_with('/') || path.chars().any(char::is_control)
                })
            {
                bail!(
                    "ohos.deep_links requires a lowercase scheme, a host, and an optional path_prefix that starts with /"
                );
            }
        }
        for permission in &self.permissions {
            if !permission.contains('.')
                || !permission.split('.').all(|part| {
                    part.starts_with(|c: char| c.is_ascii_alphabetic())
                        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
            {
                bail!("ohos.permissions requires fully qualified HarmonyOS permission names");
            }
        }
        Ok(())
    }
}

pub struct App {
    pub root: PathBuf,
    pub name: String,
    pub version: String,
    pub targets: Vec<String>,
    pub entry: PathBuf,
    assets: PathBuf,
    pub(crate) explicit_assets: bool,
    pub(crate) flavor: Option<String>,
    pub(crate) display_name: Option<String>,
    pub(crate) branding: crate::project::branding::Branding,
    defines: BTreeMap<String, String>,
    pub(crate) enforce_dependencies: bool,
    pub(crate) dependencies: BTreeSet<String>,
    pub android: AndroidConfig,
    pub ios: IosConfig,
    pub macos: MacConfig,
    pub ohos: OhosConfig,
    pub native: Option<crate::plugins::Local>,
    pub plugins: BTreeMap<String, crate::plugins::Dependency>,
    pub(crate) plugin_options: BTreeMap<String, PluginOptions>,
    pub sources: BTreeMap<String, PathBuf>,
}
impl App {
    pub(crate) fn entry_for(&self, target: Option<&str>) -> PathBuf {
        target
            .map(|target| self.root.join(format!("src/main.{target}.tsx")))
            .filter(|entry| entry.is_file())
            .unwrap_or_else(|| self.entry.clone())
    }

    pub(crate) fn in_dir(root: &Path) -> Result<Self> {
        Self::in_dir_flavor(root, None)
    }

    pub(crate) fn in_dir_flavor(root: &Path, flavor: Option<&str>) -> Result<Self> {
        Self::in_dir_flavor_with_policy(
            root,
            flavor,
            crate::workflow::request::ResolutionPolicy {
                lockfile: crate::workflow::request::LockfilePolicy::Update,
                network: crate::workflow::request::NetworkPolicy::Online,
            },
        )
    }

    pub(crate) fn in_dir_flavor_with_policy(
        root: &Path,
        flavor: Option<&str>,
        policy: crate::workflow::request::ResolutionPolicy,
    ) -> Result<Self> {
        if root.join("app.toml").is_file() {
            return Self::load_flavor_with_policy(root, flavor, policy);
        }
        bail!("No app.toml found. Run from an application directory or pass --project <directory>");
    }

    pub(crate) fn for_plugin(root: PathBuf) -> Result<Self> {
        Self::for_plugin_with_policy(
            root,
            crate::workflow::request::ResolutionPolicy {
                lockfile: crate::workflow::request::LockfilePolicy::Update,
                network: crate::workflow::request::NetworkPolicy::Online,
            },
        )
    }

    pub(crate) fn for_plugin_with_policy(
        root: PathBuf,
        policy: crate::workflow::request::ResolutionPolicy,
    ) -> Result<Self> {
        let root = root.canonicalize()?;
        let (native, targets) = crate::plugins::plugin_crate(&root)?;
        let discovered = crate::plugins::discover_with_policy(&root, None, policy)?;
        let package: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("package.json"))?)?;
        let entry = root.join(
            package["exports"]["."]
                .as_str()
                .context("Plugin has no main export")?,
        );
        Ok(Self {
            assets: root.join("assets"),
            explicit_assets: false,
            root,
            name: String::new(),
            flavor: None,
            display_name: None,
            branding: Default::default(),
            defines: BTreeMap::new(),
            enforce_dependencies: false,
            dependencies: BTreeSet::new(),
            version: impasto::VERSION.to_owned(),
            targets,
            entry,
            android: AndroidConfig::default(),
            ios: IosConfig::default(),
            macos: MacConfig::default(),
            ohos: OhosConfig::default(),
            native: Some(native),
            plugins: discovered.plugins,
            plugin_options: BTreeMap::new(),
            sources: discovered.sources,
        })
    }

    pub fn load(root: &Path) -> Result<Self> {
        Self::load_flavor(root, None)
    }

    pub(crate) fn load_flavor(root: &Path, flavor: Option<&str>) -> Result<Self> {
        Self::load_flavor_with_policy(
            root,
            flavor,
            crate::workflow::request::ResolutionPolicy {
                lockfile: crate::workflow::request::LockfilePolicy::Update,
                network: crate::workflow::request::NetworkPolicy::Online,
            },
        )
    }

    pub(crate) fn load_flavor_with_policy(
        root: &Path,
        flavor: Option<&str>,
        policy: crate::workflow::request::ResolutionPolicy,
    ) -> Result<Self> {
        let root = root.canonicalize()?;
        let path = root.join("app.toml");
        let mut manifest: Manifest = toml::from_str(
            &std::fs::read_to_string(&path).with_context(|| format!("Read {}", path.display()))?,
        )
        .context("Parse app.toml")?;
        if manifest.theme.is_some() {
            bail!(
                "[theme] was removed from app.toml. Define theme tokens with setTheme in your application code."
            );
        }
        if manifest.i18n.is_some() {
            bail!("[i18n] was removed from app.toml. Load translations in your application code.");
        }
        validate_name(&manifest.name)?;
        manifest.android.validate()?;
        manifest.ios.validate()?;
        manifest.macos.validate()?;
        manifest.ohos.validate()?;
        validate_defines(&manifest.defines)?;
        manifest.branding.validate()?;
        for (name, config) in &manifest.flavors {
            if name == "default" {
                bail!("flavors.default is reserved for the base configuration");
            }
            validate_name(name).with_context(|| format!("Invalid flavor name {name:?}"))?;
            config
                .validate()
                .with_context(|| format!("Validate flavors.{name}"))?;
        }
        let mut display_name = None;
        if let Some(name) = flavor {
            let selected = manifest
                .flavors
                .remove(name)
                .with_context(|| format!("app.toml does not define flavor {name:?}"))?;
            if let Some(id) = selected.application_id {
                manifest.android.application_id = Some(id);
            }
            if let Some(id) = selected.bundle_id {
                manifest.ios.bundle_id = Some(id);
                manifest.macos.bundle_id = manifest.ios.bundle_id.clone();
            }
            display_name = selected.display_name;
            manifest.defines.extend(selected.defines);
            manifest.branding.overlay(selected.branding);
        }
        if manifest.version.split('.').count() != 3
            || !manifest
                .version
                .split('.')
                .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        {
            bail!("version must use major.minor.patch format");
        }
        if manifest.targets.is_empty()
            || manifest
                .targets
                .iter()
                .any(|t| !["macos", "android", "ios", "ohos"].contains(&t.as_str()))
        {
            bail!("targets must contain one or more of macos, android, ios, and ohos");
        }
        let entry = root.join("src/main.tsx");
        if !entry.is_file() {
            bail!("Missing {}", entry.display());
        }
        let discovered = crate::plugins::discover_with_policy(&root, None, policy)?;
        for name in manifest.plugins.keys() {
            if !manifest.dependencies.contains_key(name) || !discovered.plugins.contains_key(name) {
                bail!(
                    "[plugins.{name:?}] requires the corresponding native plugin in [dependencies]"
                );
            }
        }
        let native = root
            .join("rust/Cargo.toml")
            .is_file()
            .then(|| crate::plugins::Local::new("rust".into()));
        Ok(Self {
            assets: validate_relative_dir(
                &root,
                manifest.assets.as_deref().unwrap_or(Path::new("assets")),
                "assets",
            )?,
            explicit_assets: manifest.assets.is_some(),
            root,
            name: manifest.name,
            flavor: flavor.map(str::to_owned),
            display_name,
            branding: manifest.branding,
            defines: manifest.defines,
            enforce_dependencies: true,
            dependencies: manifest.dependencies.into_keys().collect(),
            version: manifest.version,
            targets: manifest.targets,
            entry,
            android: manifest.android,
            ios: manifest.ios,
            macos: manifest.macos,
            ohos: manifest.ohos,
            native,
            plugins: discovered.plugins,
            plugin_options: manifest.plugins,
            sources: discovered.sources,
        })
    }
    pub fn require(&self, target: &str) -> Result<()> {
        if !self.targets.iter().any(|t| t == target) {
            bail!("app.toml does not enable target {target}");
        }
        Ok(())
    }

    pub fn android_id(&self) -> String {
        self.android
            .application_id
            .clone()
            .unwrap_or_else(|| format!("dev.impasto.{}", self.name.replace('-', "_")))
    }
    pub(crate) fn macos_id(&self) -> String {
        self.macos
            .bundle_id
            .clone()
            .unwrap_or_else(|| format!("dev.impasto.{}", self.name.replace('_', "-")))
    }

    pub fn ohos_bundle_name(&self) -> String {
        self.ohos
            .bundle_name
            .clone()
            .unwrap_or_else(|| format!("dev.impasto.{}", self.name.replace('-', "_")))
    }
    pub fn modules(&self, target: &str) -> Result<String> {
        let mut modules = Vec::new();
        for (name, dependency) in &self.plugins {
            let Some(name) = name.strip_prefix("@impasto/") else {
                continue;
            };
            let (_, platforms) = crate::plugins::plugin_crate(&dependency.path)?;
            if platforms.iter().any(|platform| platform == target) {
                modules.push(name);
            }
        }
        Ok(modules.join(","))
    }

    pub fn assets(&self) -> &Path {
        &self.assets
    }

    /// Generated inputs for one configuration.
    pub(crate) fn generated_dir(&self) -> PathBuf {
        let root = self.shared_generated_dir();
        self.flavor
            .as_ref()
            .map_or_else(|| root.clone(), |name| root.join("flavors").join(name))
    }

    /// The default flavor and shared IDE entry points.
    pub(crate) fn shared_generated_dir(&self) -> PathBuf {
        self.root.join(".impasto")
    }

    pub(crate) fn build_dir(&self) -> PathBuf {
        let build = self.root.join("build");
        self.flavor
            .as_ref()
            .map_or_else(|| build.clone(), |name| build.join("flavors").join(name))
    }

    pub(crate) fn defines(&self, overrides: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut defines = self.defines.clone();
        defines.extend(
            overrides
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        defines
    }
}
fn validate_relative_dir(root: &Path, path: &Path, field: &str) -> Result<PathBuf> {
    use std::path::Component;
    if path.as_os_str().is_empty()
        || path.components().any(|part| {
            matches!(
                part,
                Component::RootDir | Component::Prefix(_) | Component::ParentDir
            )
        })
    {
        bail!(
            "{field} must be a relative directory within the application: {}",
            path.display()
        );
    }
    let joined = root.join(path);
    if let Some(ancestor) = joined.ancestors().find_map(|part| part.canonicalize().ok())
        && !ancestor.starts_with(root)
    {
        bail!(
            "{field} must resolve within the application directory: {}",
            path.display()
        );
    }
    Ok(joined)
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name.as_bytes()[0].is_ascii_lowercase()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        bail!(
            "The app name must start with a lowercase letter and contain only lowercase letters, digits, hyphens, and underscores"
        );
    }
    Ok(())
}

#[cfg(test)]
mod mac_window_tests {
    use super::*;

    #[test]
    fn validates_autosaved_content_size() -> Result<()> {
        let config: MacConfig = toml::from_str(
            r#"
            [window]
            width = 1360
            height = 860.0
            min_width = 840
            autosave_name = "impasto.devtools.main"
        "#,
        )?;
        config.validate()?;

        let invalid: MacConfig = toml::from_str("[window]\nwidth = 600\nmin_width = 720")?;
        assert!(invalid.validate().is_err());
        let invalid: MacConfig = toml::from_str("[window]\nautosave_name = 'a/b'")?;
        assert!(invalid.validate().is_err());
        Ok(())
    }
}
