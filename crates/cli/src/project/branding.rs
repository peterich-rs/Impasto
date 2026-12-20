//! Native launch assets generated from one application PNG.

use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use image::{ImageFormat, ImageReader, Rgba, RgbaImage, imageops};
use plist::{Dictionary, Value};
use serde::Deserialize;
use serde_json::json;

use crate::{plugins, project::app::App, project::toolchain};

const APP_ICON: &str = "ImpastoBrandIcon";
const LAUNCH_COLOR: &str = "ImpastoBrandLaunchColor";
const MAC_ICON: &str = "ImpastoBrand.icns";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Branding {
    icon: Option<PathBuf>,
    icon_background: Option<String>,
    launch_background: Option<String>,
    launch_background_dark: Option<String>,
}

impl Branding {
    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(icon) = &self.icon {
            ensure!(
                icon.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                    && icon
                        .components()
                        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
                "branding.icon must be a relative path to a PNG inside the application directory"
            );
        }
        for color in [
            &self.icon_background,
            &self.launch_background,
            &self.launch_background_dark,
        ]
        .into_iter()
        .flatten()
        {
            parse_color(color)?;
        }
        Ok(())
    }

    pub(crate) fn overlay(&mut self, other: Self) {
        self.icon = other.icon.or(self.icon.take());
        self.icon_background = other.icon_background.or(self.icon_background.take());
        self.launch_background = other.launch_background.or(self.launch_background.take());
        self.launch_background_dark = other
            .launch_background_dark
            .or(self.launch_background_dark.take());
    }

    pub(crate) fn source(&self) -> Option<&Path> {
        self.icon.as_deref()
    }

    fn has_launch_color(&self) -> bool {
        self.launch_background.is_some() || self.launch_background_dark.is_some()
    }

    fn launch_colors(&self) -> (&str, Option<&str>) {
        (
            self.launch_background.as_deref().unwrap_or("#ffffff"),
            self.launch_background_dark.as_deref(),
        )
    }

    fn load_icon(&self, root: &Path) -> Result<Option<RgbaImage>> {
        let Some(relative) = &self.icon else {
            return Ok(None);
        };
        let path = root.join(relative);
        let source = path
            .canonicalize()
            .with_context(|| format!("Read icon {}", path.display()))?;
        ensure!(
            source.starts_with(root),
            "branding.icon must resolve within the application directory"
        );
        let mut reader = ImageReader::with_format(
            std::io::BufReader::new(fs::File::open(&source)?),
            ImageFormat::Png,
        );
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        reader.limits(limits);
        let icon = reader
            .decode()
            .with_context(|| format!("Decode icon {}", path.display()))?;
        ensure!(
            icon.width() == icon.height() && icon.width() >= 1024,
            "branding.icon must be a square PNG from 1024 to 4096 pixels wide"
        );
        Ok(Some(icon.into_rgba8()))
    }

    fn icon_color(&self) -> Result<Rgba<u8>> {
        parse_color(self.icon_background.as_deref().unwrap_or("#ffffff"))
    }
}

fn parse_color(color: &str) -> Result<Rgba<u8>> {
    let digits = color
        .strip_prefix('#')
        .filter(|hex| hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let rgb = digits
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .with_context(|| format!("Brand color {color:?} must use #RRGGBB format"))?;
    let [_, red, green, blue] = rgb.to_be_bytes();
    Ok(Rgba([red, green, blue, 255]))
}

fn png(path: &Path, image: &RgbaImage) -> Result<()> {
    fs::create_dir_all(path.parent().context("Missing icon output directory")?)?;
    image.save_with_format(path, ImageFormat::Png)?;
    Ok(())
}

fn scaled(icon: &RgbaImage, size: u32) -> RgbaImage {
    imageops::resize(icon, size, size, imageops::FilterType::Lanczos3)
}

/// Writes an app-owned Android source set. The caller installs it under generated glue.
pub(crate) fn android(app: &App, directory: &Path) -> Result<()> {
    let icon = app.branding.load_icon(&app.root)?;
    let active = icon.is_some() || app.branding.has_launch_color();
    let output = directory.join("branding");
    if !active {
        if output.is_dir() {
            fs::remove_dir_all(output)?;
        }
        return Ok(());
    }
    fs::create_dir_all(directory)?;
    let stage = tempfile::tempdir_in(directory)?;
    let resources = stage.path().join("res");
    let base = resources.join("values");
    fs::create_dir_all(&base)?;
    let icon_background = app.branding.icon_color()?;
    if let Some(icon) = icon {
        for (density, size) in [
            ("mdpi", 48),
            ("hdpi", 72),
            ("xhdpi", 96),
            ("xxhdpi", 144),
            ("xxxhdpi", 192),
        ] {
            png(
                &resources.join(format!("mipmap-{density}/impasto_brand_icon.png")),
                &scaled(&icon, size),
            )?;
            let canvas_size = size * 9 / 4;
            let picture = scaled(&icon, canvas_size * 2 / 3);
            let offset = i64::from((canvas_size - picture.width()) / 2);
            let mut foreground = RgbaImage::new(canvas_size, canvas_size);
            imageops::overlay(&mut foreground, &picture, offset, offset);
            png(
                &resources.join(format!("drawable-{density}/impasto_brand_foreground.png")),
                &foreground,
            )?;
        }
        let adaptive = resources.join("mipmap-anydpi-v26");
        fs::create_dir_all(&adaptive)?;
        plugins::write(
            &adaptive.join("impasto_brand_icon.xml"),
            r#"<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/impasto_brand_icon_background"/>
    <foreground android:drawable="@drawable/impasto_brand_foreground"/>
</adaptive-icon>
"#,
        )?;
        let [r, g, b, _] = icon_background.0;
        plugins::write(
            &base.join("impasto_brand_icon.xml"),
            &format!(
                "<resources><color name=\"impasto_brand_icon_background\">#{r:02x}{g:02x}{b:02x}</color></resources>\n"
            ),
        )?;
    }

    if app.branding.has_launch_color() {
        let (light, dark) = app.branding.launch_colors();
        for (qualifier, color) in [("values", Some(light)), ("values-night", dark)] {
            if let Some(color) = color {
                let [r, g, b, _] = parse_color(color)?.0;
                let color = format!("#{r:02x}{g:02x}{b:02x}");
                let values = resources.join(qualifier);
                fs::create_dir_all(&values)?;
                plugins::write(
                    &values.join("impasto_brand_launch_color.xml"),
                    &format!(
                        "<resources><color name=\"impasto_brand_launch_background\">{color}</color></resources>\n"
                    ),
                )?;
            }
        }
        write_android_theme(&base, "")?;
        let api31 = resources.join("values-v31");
        fs::create_dir_all(&api31)?;
        let mut attributes = String::from(
            "<item name=\"android:windowSplashScreenBackground\">@color/impasto_brand_launch_background</item>\n",
        );
        if app.branding.icon.is_some() {
            attributes.push_str("<item name=\"android:windowSplashScreenAnimatedIcon\">@drawable/impasto_brand_foreground</item>\n");
        }
        write_android_theme(&api31, &attributes)?;
    }
    // Swap the whole generated source set so removed density and night variants disappear.
    let previous = stage.path().join("previous");
    if output.is_dir() {
        fs::rename(&output, &previous)?;
    }
    if let Err(error) = fs::rename(resources, &output) {
        if previous.exists() {
            fs::rename(previous, &output).context("Restore previous Android branding assets")?;
        }
        return Err(error.into());
    }
    Ok(())
}

fn write_android_theme(directory: &Path, attributes: &str) -> Result<()> {
    plugins::write(
        &directory.join("impasto_brand_launch.xml"),
        &format!(
            "<resources><style name=\"ImpastoBrandLaunch\" parent=\"android:style/Theme.DeviceDefault.NoActionBar\">\n<item name=\"android:windowBackground\">@color/impasto_brand_launch_background</item>\n{attributes}</style></resources>\n"
        ),
    )
}

pub(crate) fn android_icon(app: &App) -> Option<&'static str> {
    app.branding
        .icon
        .as_ref()
        .map(|_| "@mipmap/impasto_brand_icon")
}

pub(crate) fn android_theme(app: &App) -> &'static str {
    if app.branding.has_launch_color() {
        "@style/ImpastoBrandLaunch"
    } else {
        "@android:style/Theme.DeviceDefault.NoActionBar"
    }
}

fn catalog_entry(root: &Path, name: &str, json: serde_json::Value) -> Result<PathBuf> {
    let folder = root.join(name);
    fs::create_dir_all(&folder)?;
    plugins::write(
        &folder.join("Contents.json"),
        &serde_json::to_string_pretty(&json)?,
    )?;
    Ok(folder)
}

fn catalog_color(color: &str) -> Result<serde_json::Value> {
    let [r, g, b, _] = parse_color(color)?.0;
    Ok(json!({
        "idiom": "universal",
        "color": {
            "color-space": "srgb",
            "components": {
                "red": format!("{:.6}", f32::from(r) / 255.0),
                "green": format!("{:.6}", f32::from(g) / 255.0),
                "blue": format!("{:.6}", f32::from(b) / 255.0),
                "alpha": "1.000"
            }
        }
    }))
}

pub(crate) fn ios(app: &App, sdk: &str, resources: &Path) -> Result<Dictionary> {
    let mut plist = Dictionary::new();
    let icon = app.branding.load_icon(&app.root)?;
    if icon.is_none() && !app.branding.has_launch_color() {
        return Ok(plist);
    }
    let project = fs::read_to_string(app.root.join("ios/Runner.xcodeproj/project.pbxproj"))?;
    ensure!(
        !project.contains(".xcassets"),
        "The iOS Runner and generated branding share Assets.car. Configure the branding in the Runner asset catalog"
    );
    ensure!(
        !app.branding.has_launch_color() || app.ios.launch_storyboard.is_none(),
        "branding.launch_background conflicts with ios.launch_storyboard"
    );
    fs::create_dir_all(resources)?;
    let temp = tempfile::tempdir_in(
        resources
            .parent()
            .context("Missing iOS resources directory")?,
    )?;
    let catalog = temp.path().join("ImpastoBrand.xcassets");
    let info = json!({"author": "impasto", "version": 1});
    catalog_entry(&catalog, "", json!({"info": info}))?;
    let mut actool = Command::new("xcrun");
    actool
        .args(["--sdk", sdk, "actool", "--compile"])
        .arg(resources)
        .args(["--platform", sdk, "--minimum-deployment-target", "15.0"]);
    for device in app.ios.device_families() {
        actool.args(["--target-device", device]);
    }
    if let Some(icon) = icon {
        let icons = catalog_entry(
            &catalog,
            &format!("{APP_ICON}.appiconset"),
            json!({
                "info": info,
                "images": [{"platform": "ios", "idiom": "universal", "size": "1024x1024", "filename": "app-icon.png"}],
            }),
        )?;
        let mut opaque = RgbaImage::from_pixel(1024, 1024, app.branding.icon_color()?);
        imageops::overlay(&mut opaque, &scaled(&icon, 1024), 0, 0);
        let opaque = image::DynamicImage::ImageRgba8(opaque).into_rgb8();
        opaque.save_with_format(icons.join("app-icon.png"), ImageFormat::Png)?;
        actool.args(["--app-icon", APP_ICON]);
    }
    if app.branding.has_launch_color() {
        let (light, dark) = app.branding.launch_colors();
        let mut colors = vec![catalog_color(light)?];
        if let Some(dark) = dark {
            let mut color = catalog_color(dark)?;
            color["appearances"] = json!([{"appearance": "luminosity", "value": "dark"}]);
            colors.push(color);
        }
        catalog_entry(
            &catalog,
            &format!("{LAUNCH_COLOR}.colorset"),
            json!({"info": info, "colors": colors}),
        )?;
        plist.insert(
            "UILaunchScreen".into(),
            Value::Dictionary(
                [("UIColorName".to_owned(), Value::String(LAUNCH_COLOR.into()))]
                    .into_iter()
                    .collect(),
            ),
        );
    }
    let partial = temp.path().join("AssetInfo.plist");
    actool
        .arg("--output-partial-info-plist")
        .arg(&partial)
        .arg(&catalog);
    toolchain::run(actool, "Compile iOS branding assets")?;
    if partial.is_file() {
        let assets: Dictionary = plist::from_file(&partial)?;
        plist.extend(assets);
    }
    Ok(plist)
}

pub(crate) fn macos(app: &App, resources: &Path) -> Result<Dictionary> {
    let mut plist = Dictionary::new();
    if let Some(icon) = app.branding.load_icon(&app.root)? {
        fs::create_dir_all(resources)?;
        let temp = tempfile::tempdir_in(
            resources
                .parent()
                .context("Missing macOS resources directory")?,
        )?;
        let iconset = temp.path().join("ImpastoBrand.iconset");
        for size in [16, 32, 128, 256, 512] {
            for scale in [1, 2] {
                let suffix = if scale == 2 { "@2x" } else { "" };
                png(
                    &iconset.join(format!("icon_{size}x{size}{suffix}.png")),
                    &scaled(&icon, size * scale),
                )?;
            }
        }
        let mut iconutil = Command::new("iconutil");
        iconutil
            .args(["-c", "icns", "-o"])
            .arg(resources.join(MAC_ICON))
            .arg(iconset);
        toolchain::run(iconutil, "Compile macOS app icons")?;
        plist.insert("CFBundleIconFile".into(), Value::String(MAC_ICON.into()));
    }
    Ok(plist)
}

/// Updates a staged copy of Info.plist with names and generated native assets.
pub(crate) fn write_info(
    source: &Path,
    output: &Path,
    app: &App,
    mut branding: Dictionary,
    updates: impl IntoIterator<Item = (String, Value)>,
) -> Result<Option<PathBuf>> {
    let display_name = app.display_name.as_deref();
    if let Some(name) = display_name {
        branding.insert("CFBundleDisplayName".into(), Value::String(name.into()));
    }
    branding.extend(updates);
    if branding.is_empty() {
        return Ok(None);
    }
    let mut info: Dictionary =
        plist::from_file(source).with_context(|| format!("Read {}", source.display()))?;
    if branding.contains_key("UILaunchScreen") {
        ensure!(
            !info.contains_key("UILaunchScreens"),
            "branding.launch_background conflicts with UILaunchScreens"
        );
        if let Some(storyboard) = info.remove("UILaunchStoryboardName")
            && storyboard.as_string() != Some("LaunchScreen")
        {
            bail!("branding.launch_background conflicts with UILaunchStoryboardName");
        }
    }
    for (key, value) in branding {
        if !matches!(
            key.as_str(),
            "CFBundleDisplayName" | "CFBundleURLTypes" | "UIBackgroundModes"
        ) && !key.starts_with("ImpastoWindow")
            && info.get(&key).is_some_and(|current| current != &value)
        {
            bail!("Native Info.plist conflicts with generated key {key}");
        }
        info.insert(key, value);
    }
    let parent = output
        .parent()
        .context("Missing Info.plist output directory")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    plist::to_writer_xml(temp.as_file(), &info)?;
    temp.persist(output)?;
    Ok(Some(output.to_path_buf()))
}

/// Removes assets copied by the preceding build before Xcode copies the new staging directory.
pub(crate) fn clean_product(resources: &Path) -> Result<()> {
    let marker = resources.join(".impasto-brand-files");
    if !marker.is_file() {
        return Ok(());
    }
    for name in fs::read_to_string(&marker)?.lines() {
        if name == "Assets.car"
            || name == MAC_ICON
            || (name.starts_with(APP_ICON) && name.ends_with(".png"))
        {
            match fs::remove_file(resources.join(name)) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

pub(crate) fn record_product_files(resources: &Path) -> Result<()> {
    use std::fmt::Write as _;
    if !resources.is_dir() {
        return Ok(());
    }
    let mut owned = String::new();
    for entry in fs::read_dir(resources)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == "Assets.car"
            || name == MAC_ICON
            || (name.starts_with(APP_ICON) && name.ends_with(".png"))
        {
            writeln!(owned, "{name}")?;
        }
    }
    if !owned.is_empty() {
        plugins::write(&resources.join(".impasto-brand-files"), &owned)?;
    }
    Ok(())
}

pub(crate) fn verify_bundle_id(app: &App, source: &Path, expected: &str) -> Result<()> {
    if app.flavor.is_some() {
        let info: Dictionary = plist::from_file(source)?;
        let actual = info.get("CFBundleIdentifier").and_then(Value::as_string);
        ensure!(
            actual == Some(expected),
            "Native CFBundleIdentifier {actual:?} conflicts with flavor bundle ID {expected:?}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<tempfile::TempDir> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("src/main.tsx"), "")?;
        fs::write(
            root.join("app.toml"),
            "name = 'brand-fixture'\nversion = '1.0.0'\ntargets = ['android', 'ios', 'macos']\n",
        )?;
        Ok(directory)
    }

    fn set_branding(directory: &Path) -> Result<()> {
        let mut manifest = fs::read_to_string(directory.join("app.toml"))?;
        manifest.push_str(
            "\n[branding]\nicon = 'icon.png'\nlaunch_background = '#f3f1ec'\nlaunch_background_dark = '#171a20'\n",
        );
        fs::write(directory.join("app.toml"), manifest)?;
        let pixels = RgbaImage::from_pixel(1024, 1024, Rgba([96, 140, 190, 128]));
        png(&directory.join("icon.png"), &pixels)
    }

    #[test]
    fn android_branding_has_legacy_adaptive_and_dark_resources() -> Result<()> {
        let fixture = fixture()?;
        let root = fixture.path();
        let base = fs::read_to_string(root.join("app.toml"))?;
        set_branding(root)?;
        let output = root.join("generated");
        fs::create_dir(&output)?;
        android(&App::load(root)?, &output)?;
        let generated = output.join("branding");
        assert!(
            generated
                .join("mipmap-anydpi-v26/impasto_brand_icon.xml")
                .is_file()
        );
        assert_eq!(
            image::image_dimensions(generated.join("mipmap-xxxhdpi/impasto_brand_icon.png"))?,
            (192, 192),
        );
        assert!(
            fs::read_to_string(generated.join("values-night/impasto_brand_launch_color.xml"))?
                .contains("#171a20")
        );
        fs::write(root.join("app.toml"), base)?;
        android(&App::load(root)?, &output)?;
        assert!(!generated.exists());
        Ok(())
    }

    #[test]
    fn write_info_creates_missing_parent_directory() -> Result<()> {
        let fixture = fixture()?;
        let root = fixture.path();
        let source = root.join("Runner/Info.plist");
        fs::create_dir_all(source.parent().context("missing parent")?)?;
        fs::write(
            &source,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleName</key><string>Test</string></dict></plist>
"#,
        )?;
        let out = root.join("build/darwin/macos/default/Release-macosx/Info.plist");
        let mut updates = Dictionary::new();
        updates.insert("CFBundleIconFile".into(), Value::String(MAC_ICON.into()));
        let written = write_info(&source, &out, &App::load(root)?, Dictionary::new(), updates)?;
        assert_eq!(written.as_deref(), Some(out.as_path()));
        let parsed: Dictionary = plist::from_file(&out)?;
        assert_eq!(
            parsed.get("CFBundleIconFile").and_then(Value::as_string),
            Some(MAC_ICON)
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Xcode iPhoneSimulator asset compiler"]
    fn ios_compiles_renderable_icon_and_launch_color_assets() -> Result<()> {
        let fixture = fixture()?;
        let root = fixture.path();
        set_branding(root)?;
        fs::create_dir_all(root.join("ios/Runner.xcodeproj"))?;
        fs::write(root.join("ios/Runner.xcodeproj/project.pbxproj"), "")?;
        let resources = root.join("resources");
        fs::create_dir(&resources)?;
        let plist = ios(&App::load(root)?, "iphonesimulator", &resources)?;
        assert!(resources.join("Assets.car").is_file());
        assert!(plist.contains_key("CFBundleIcons"));
        assert!(plist.contains_key("UILaunchScreen"));
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn brand_color_requires_six_hex_digits() {
    for color in ["#+12345", "#12345g", "#fff"] {
        assert!(parse_color(color).is_err(), "{color}");
    }
}
