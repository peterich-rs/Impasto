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
const DEFAULT_ICON_PATH: &str = "assets/logo.png";
const DEFAULT_ICON_BACKGROUND: &str = "#ffffff";
const DEFAULT_LAUNCH_BACKGROUND: &str = "#ffffff";
const DEFAULT_LAUNCH_BACKGROUND_DARK: &str = "#121212";

/// Options for syncing native launcher icons and launch assets into platform projects.
#[derive(Debug, Default)]
pub(crate) struct SyncNativeOptions {
    pub(crate) icon: Option<PathBuf>,
    pub(crate) icon_background: Option<String>,
    pub(crate) launch_background: Option<String>,
    pub(crate) launch_background_dark: Option<String>,
    pub(crate) platform: Option<String>,
}

/// Decoded source image and colors used to populate native platform resources.
pub(crate) struct NativeAssetsSpec {
    pub(crate) icon: RgbaImage,
    pub(crate) icon_background: Rgba<u8>,
    pub(crate) launch_background: Rgba<u8>,
    pub(crate) launch_background_dark: Rgba<u8>,
}

impl NativeAssetsSpec {
    pub(crate) fn from_png_bytes(bytes: &[u8]) -> Result<Self> {
        let icon = decode_icon_bytes(bytes)?;
        Ok(Self {
            icon,
            icon_background: parse_color(DEFAULT_ICON_BACKGROUND)?,
            launch_background: parse_color(DEFAULT_LAUNCH_BACKGROUND)?,
            launch_background_dark: parse_color(DEFAULT_LAUNCH_BACKGROUND_DARK)?,
        })
    }

    pub(crate) fn from_path(
        root: &Path,
        icon: &Path,
        icon_background: &str,
        launch_background: &str,
        launch_background_dark: &str,
    ) -> Result<Self> {
        let icon = load_icon_from_path(root, icon)?;
        Ok(Self {
            icon,
            icon_background: parse_color(icon_background)?,
            launch_background: parse_color(launch_background)?,
            launch_background_dark: parse_color(launch_background_dark)?,
        })
    }
}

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

    pub(crate) fn has_launch_color(&self) -> bool {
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
        load_icon_from_path(root, relative).map(Some)
    }

    fn icon_color(&self) -> Result<Rgba<u8>> {
        parse_color(
            self.icon_background
                .as_deref()
                .unwrap_or(DEFAULT_ICON_BACKGROUND),
        )
    }
}

fn validate_icon_image(icon: image::DynamicImage) -> Result<RgbaImage> {
    ensure!(
        icon.width() == icon.height() && (1024..=4096).contains(&icon.width()),
        "branding.icon must be a square PNG from 1024 to 4096 pixels wide"
    );
    Ok(icon.into_rgba8())
}

fn decode_icon_bytes(bytes: &[u8]) -> Result<RgbaImage> {
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let icon = reader.decode().context("Decode starter icon PNG")?;
    validate_icon_image(icon)
}

fn load_icon_from_path(root: &Path, relative: &Path) -> Result<RgbaImage> {
    ensure!(
        relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            && relative
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "branding.icon must be a relative path to a PNG inside the application directory"
    );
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
    validate_icon_image(icon)
}

fn format_hex_color(color: Rgba<u8>) -> String {
    let [r, g, b, _] = color.0;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn catalog_color_rgba(color: Rgba<u8>) -> serde_json::Value {
    let [r, g, b, _] = color.0;
    json!({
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
    })
}

fn opaque_png(path: &Path, icon: &RgbaImage, size: u32, background: Rgba<u8>) -> Result<()> {
    fs::create_dir_all(path.parent().context("Missing icon output directory")?)?;
    let mut canvas = RgbaImage::from_pixel(size, size, background);
    imageops::overlay(&mut canvas, &scaled(icon, size), 0, 0);
    let rgb = image::DynamicImage::ImageRgba8(canvas).into_rgb8();
    rgb.save_with_format(path, ImageFormat::Png)?;
    Ok(())
}

/// Synchronizes launcher icons and launch colors directly into editable native platform projects.
pub(crate) fn sync_native(root: &Path, options: SyncNativeOptions) -> Result<()> {
    let app = App::in_dir(root)?;
    let icon_path = options
        .icon
        .or_else(|| app.branding.source().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_ICON_PATH));
    let icon_bg = options
        .icon_background
        .or_else(|| app.branding.icon_background.clone())
        .unwrap_or_else(|| DEFAULT_ICON_BACKGROUND.to_owned());
    let launch_bg = options
        .launch_background
        .or_else(|| app.branding.launch_background.clone())
        .unwrap_or_else(|| DEFAULT_LAUNCH_BACKGROUND.to_owned());
    let launch_bg_dark = options
        .launch_background_dark
        .or_else(|| app.branding.launch_background_dark.clone())
        .unwrap_or_else(|| DEFAULT_LAUNCH_BACKGROUND_DARK.to_owned());

    let spec =
        NativeAssetsSpec::from_path(&app.root, &icon_path, &icon_bg, &launch_bg, &launch_bg_dark)?;

    let targets: Vec<String> = if let Some(platform) = options.platform {
        app.require(&platform)?;
        vec![platform]
    } else {
        app.targets.clone()
    };

    let mut updated = Vec::new();
    for target in &targets {
        match target.as_str() {
            "android" => {
                let res_dir = app.root.join("android/app/src/main/res");
                ensure!(
                    app.root.join("android").is_dir(),
                    "Missing android/ project directory; run `impasto sync --platform android` first"
                );
                write_android_native_assets(&res_dir, &spec)?;
                updated.push(res_dir);
            }
            "ios" => {
                let xcassets = app.root.join("ios/Runner/Assets.xcassets");
                ensure!(
                    app.root.join("ios/Runner").is_dir(),
                    "Missing ios/Runner directory; run `impasto sync --platform ios` first"
                );
                write_ios_native_assets(&xcassets, &spec)?;
                updated.push(xcassets);
            }
            "macos" => {
                let xcassets = app.root.join("macos/Runner/Assets.xcassets");
                ensure!(
                    app.root.join("macos/Runner").is_dir(),
                    "Missing macos/Runner directory; run `impasto sync --platform macos` first"
                );
                write_macos_native_assets(&xcassets, &spec)?;
                updated.push(xcassets);
            }
            "ohos" => {
                let ohos_dir = app.root.join("ohos");
                ensure!(
                    ohos_dir.is_dir(),
                    "Missing ohos/ project directory; run `impasto sync --platform ohos` first"
                );
                write_ohos_native_assets(&ohos_dir, &spec)?;
                updated.push(ohos_dir);
            }
            other => bail!("Unsupported platform {other:?}"),
        }
    }
    for path in updated {
        let display = path.strip_prefix(&app.root).unwrap_or(&path);
        println!("Updated {}", display.display());
    }
    Ok(())
}

/// Writes standard multi-density Android launcher icons, adaptive icons, and launch colors
/// directly into an editable `android/app/src/main/res` directory.
pub(crate) fn write_android_native_assets(res_dir: &Path, spec: &NativeAssetsSpec) -> Result<()> {
    for (density, size) in [
        ("mdpi", 48),
        ("hdpi", 72),
        ("xhdpi", 96),
        ("xxhdpi", 144),
        ("xxxhdpi", 192),
    ] {
        png(
            &res_dir.join(format!("mipmap-{density}/ic_launcher.png")),
            &scaled(&spec.icon, size),
        )?;
        let canvas_size = size * 9 / 4;
        let picture = scaled(&spec.icon, canvas_size * 2 / 3);
        let offset = i64::from((canvas_size - picture.width()) / 2);
        let mut foreground = RgbaImage::new(canvas_size, canvas_size);
        imageops::overlay(&mut foreground, &picture, offset, offset);
        png(
            &res_dir.join(format!("drawable-{density}/ic_launcher_foreground.png")),
            &foreground,
        )?;
    }

    let adaptive = res_dir.join("mipmap-anydpi-v26");
    fs::create_dir_all(&adaptive)?;
    plugins::write(
        &adaptive.join("ic_launcher.xml"),
        r#"<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground android:drawable="@drawable/ic_launcher_foreground" />
</adaptive-icon>
"#,
    )?;

    let values = res_dir.join("values");
    fs::create_dir_all(&values)?;
    plugins::write(
        &values.join("ic_launcher_background.xml"),
        &format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"ic_launcher_background\">{}</color>\n</resources>\n",
            format_hex_color(spec.icon_background)
        ),
    )?;
    plugins::write(
        &values.join("colors.xml"),
        &format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"launch_background\">{}</color>\n</resources>\n",
            format_hex_color(spec.launch_background)
        ),
    )?;

    let values_night = res_dir.join("values-night");
    fs::create_dir_all(&values_night)?;
    plugins::write(
        &values_night.join("colors.xml"),
        &format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <color name=\"launch_background\">{}</color>\n</resources>\n",
            format_hex_color(spec.launch_background_dark)
        ),
    )?;
    Ok(())
}

/// Writes app icons and start-window background color into an editable `ohos/` project directory.
pub(crate) fn write_ohos_native_assets(ohos_dir: &Path, spec: &NativeAssetsSpec) -> Result<()> {
    let icon = scaled(&spec.icon, 192);
    png(
        &ohos_dir.join("AppScope/resources/base/media/app_icon.png"),
        &icon,
    )?;
    png(
        &ohos_dir.join("entry/src/main/resources/base/media/icon.png"),
        &icon,
    )?;
    plugins::write(
        &ohos_dir.join("entry/src/main/resources/base/element/color.json"),
        &serde_json::to_string_pretty(&json!({
            "color": [
                {
                    "name": "start_window_background",
                    "value": format_hex_color(spec.launch_background),
                }
            ]
        }))?,
    )?;
    Ok(())
}

/// Writes a standard Xcode `Assets.xcassets` catalog (full AppIcon matrix, LaunchImage,
/// and light/dark LaunchBackground color set) for iOS.
pub(crate) fn write_ios_native_assets(xcassets_dir: &Path, spec: &NativeAssetsSpec) -> Result<()> {
    let info = json!({"author": "xcode", "version": 1});
    catalog_entry(xcassets_dir, "", json!({"info": info}))?;

    let appicon_entries = [
        ("20x20", "iphone", "2x", "Icon-App-20x20@2x.png", 40),
        ("20x20", "iphone", "3x", "Icon-App-20x20@3x.png", 60),
        ("29x29", "iphone", "1x", "Icon-App-29x29@1x.png", 29),
        ("29x29", "iphone", "2x", "Icon-App-29x29@2x.png", 58),
        ("29x29", "iphone", "3x", "Icon-App-29x29@3x.png", 87),
        ("40x40", "iphone", "2x", "Icon-App-40x40@2x.png", 80),
        ("40x40", "iphone", "3x", "Icon-App-40x40@3x.png", 120),
        ("60x60", "iphone", "2x", "Icon-App-60x60@2x.png", 120),
        ("60x60", "iphone", "3x", "Icon-App-60x60@3x.png", 180),
        ("20x20", "ipad", "1x", "Icon-App-20x20@1x.png", 20),
        ("20x20", "ipad", "2x", "Icon-App-20x20@2x.png", 40),
        ("29x29", "ipad", "1x", "Icon-App-29x29@1x.png", 29),
        ("29x29", "ipad", "2x", "Icon-App-29x29@2x.png", 58),
        ("40x40", "ipad", "1x", "Icon-App-40x40@1x.png", 40),
        ("40x40", "ipad", "2x", "Icon-App-40x40@2x.png", 80),
        ("76x76", "ipad", "1x", "Icon-App-76x76@1x.png", 76),
        ("76x76", "ipad", "2x", "Icon-App-76x76@2x.png", 152),
        ("83.5x83.5", "ipad", "2x", "Icon-App-83.5x83.5@2x.png", 167),
        (
            "1024x1024",
            "ios-marketing",
            "1x",
            "Icon-App-1024x1024@1x.png",
            1024,
        ),
    ];

    let images: Vec<serde_json::Value> = appicon_entries
        .iter()
        .map(|(size, idiom, scale, filename, _)| {
            json!({
                "size": size,
                "idiom": idiom,
                "filename": filename,
                "scale": scale,
            })
        })
        .collect();
    let appicon_dir = catalog_entry(
        xcassets_dir,
        "AppIcon.appiconset",
        json!({"images": images, "info": info}),
    )?;

    let mut written = std::collections::BTreeSet::new();
    for (_, _, _, filename, pixels) in appicon_entries {
        if written.insert(filename) {
            opaque_png(
                &appicon_dir.join(filename),
                &spec.icon,
                pixels,
                spec.icon_background,
            )?;
        }
    }

    let launch_dir = catalog_entry(
        xcassets_dir,
        "LaunchImage.imageset",
        json!({
            "images": [
                {"idiom": "universal", "filename": "LaunchImage.png", "scale": "1x"},
                {"idiom": "universal", "filename": "LaunchImage@2x.png", "scale": "2x"},
                {"idiom": "universal", "filename": "LaunchImage@3x.png", "scale": "3x"},
            ],
            "info": info,
        }),
    )?;
    for (filename, pixels) in [
        ("LaunchImage.png", 120),
        ("LaunchImage@2x.png", 240),
        ("LaunchImage@3x.png", 360),
    ] {
        png(&launch_dir.join(filename), &scaled(&spec.icon, pixels))?;
    }

    let mut dark = catalog_color_rgba(spec.launch_background_dark);
    dark["appearances"] = json!([{"appearance": "luminosity", "value": "dark"}]);
    catalog_entry(
        xcassets_dir,
        "LaunchBackground.colorset",
        json!({
            "colors": [catalog_color_rgba(spec.launch_background), dark],
            "info": info,
        }),
    )?;
    Ok(())
}

/// Writes a standard Xcode `Assets.xcassets` catalog (full macOS AppIcon matrix) for macOS.
pub(crate) fn write_macos_native_assets(
    xcassets_dir: &Path,
    spec: &NativeAssetsSpec,
) -> Result<()> {
    let info = json!({"author": "xcode", "version": 1});
    catalog_entry(xcassets_dir, "", json!({"info": info}))?;

    let appicon_entries = [
        ("16x16", "1x", "app_icon_16.png", 16),
        ("16x16", "2x", "app_icon_32.png", 32),
        ("32x32", "1x", "app_icon_32.png", 32),
        ("32x32", "2x", "app_icon_64.png", 64),
        ("128x128", "1x", "app_icon_128.png", 128),
        ("128x128", "2x", "app_icon_256.png", 256),
        ("256x256", "1x", "app_icon_256.png", 256),
        ("256x256", "2x", "app_icon_512.png", 512),
        ("512x512", "1x", "app_icon_512.png", 512),
        ("512x512", "2x", "app_icon_1024.png", 1024),
    ];

    let images: Vec<serde_json::Value> = appicon_entries
        .iter()
        .map(|(size, scale, filename, _)| {
            json!({
                "size": size,
                "idiom": "mac",
                "filename": filename,
                "scale": scale,
            })
        })
        .collect();
    let appicon_dir = catalog_entry(
        xcassets_dir,
        "AppIcon.appiconset",
        json!({"images": images, "info": info}),
    )?;

    let mut written = std::collections::BTreeSet::new();
    for (_, _, filename, pixels) in appicon_entries {
        if written.insert(filename) {
            png(&appicon_dir.join(filename), &scaled(&spec.icon, pixels))?;
        }
    }
    Ok(())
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
    app.branding.icon.as_ref()?;
    let manifest = app.root.join("android/app/src/main/AndroidManifest.xml");
    if let Ok(xml) = fs::read_to_string(manifest)
        && xml.contains("android:icon=")
    {
        return None;
    }
    Some("@mipmap/impasto_brand_icon")
}

pub(crate) fn android_theme(app: &App) -> &'static str {
    if app.branding.has_launch_color() {
        "@style/ImpastoBrandLaunch"
    } else if app
        .root
        .join("android/app/src/main/res/values/styles.xml")
        .is_file()
    {
        "@style/LaunchTheme"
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
    if project.contains(".xcassets") {
        if !app.branding.has_launch_color()
            && app
                .root
                .join("ios/Runner/Assets.xcassets/AppIcon.appiconset")
                .is_dir()
        {
            return Ok(plist);
        }
        bail!(
            "The iOS Runner and generated branding share Assets.car. Configure the branding in the Runner asset catalog"
        );
    }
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
        let project = fs::read_to_string(app.root.join("macos/Runner.xcodeproj/project.pbxproj"))
            .unwrap_or_default();
        if project.contains(".xcassets")
            && app
                .root
                .join("macos/Runner/Assets.xcassets/AppIcon.appiconset")
                .is_dir()
        {
            return Ok(plist);
        }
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
    fn native_asset_generators_emit_full_platform_icon_matrices() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let spec = NativeAssetsSpec {
            icon: RgbaImage::from_pixel(1024, 1024, Rgba([40, 120, 210, 200])),
            icon_background: parse_color("#112233")?,
            launch_background: parse_color("#ffffff")?,
            launch_background_dark: parse_color("#121212")?,
        };

        let android_res = root.join("android_res");
        write_android_native_assets(&android_res, &spec)?;
        for (density, size) in [
            ("mdpi", 48),
            ("hdpi", 72),
            ("xhdpi", 96),
            ("xxhdpi", 144),
            ("xxxhdpi", 192),
        ] {
            assert_eq!(
                image::image_dimensions(
                    android_res.join(format!("mipmap-{density}/ic_launcher.png"))
                )?,
                (size, size)
            );
            let fg_size = size * 9 / 4;
            assert_eq!(
                image::image_dimensions(
                    android_res.join(format!("drawable-{density}/ic_launcher_foreground.png"))
                )?,
                (fg_size, fg_size)
            );
        }
        assert!(
            android_res
                .join("mipmap-anydpi-v26/ic_launcher.xml")
                .is_file()
        );
        assert!(
            fs::read_to_string(android_res.join("values/ic_launcher_background.xml"))?
                .contains("#112233")
        );

        let ios_assets = root.join("ios.xcassets");
        write_ios_native_assets(&ios_assets, &spec)?;
        for (file, size) in [
            ("Icon-App-20x20@1x.png", 20),
            ("Icon-App-60x60@3x.png", 180),
            ("Icon-App-83.5x83.5@2x.png", 167),
            ("Icon-App-1024x1024@1x.png", 1024),
        ] {
            assert_eq!(
                image::image_dimensions(ios_assets.join("AppIcon.appiconset").join(file))?,
                (size, size)
            );
        }
        assert_eq!(
            image::image_dimensions(ios_assets.join("LaunchImage.imageset/LaunchImage@3x.png"))?,
            (360, 360)
        );
        assert!(
            ios_assets
                .join("LaunchBackground.colorset/Contents.json")
                .is_file()
        );

        let mac_assets = root.join("macos.xcassets");
        write_macos_native_assets(&mac_assets, &spec)?;
        for (file, size) in [
            ("app_icon_16.png", 16),
            ("app_icon_32.png", 32),
            ("app_icon_64.png", 64),
            ("app_icon_128.png", 128),
            ("app_icon_256.png", 256),
            ("app_icon_512.png", 512),
            ("app_icon_1024.png", 1024),
        ] {
            assert_eq!(
                image::image_dimensions(mac_assets.join("AppIcon.appiconset").join(file))?,
                (size, size)
            );
        }
        Ok(())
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

    #[test]
    fn ios_and_macos_yield_icon_to_native_runner_asset_catalog() -> Result<()> {
        let fixture = fixture()?;
        let root = fixture.path();
        let mut manifest = fs::read_to_string(root.join("app.toml"))?;
        manifest.push_str("\n[branding]\nicon = 'icon.png'\n");
        fs::write(root.join("app.toml"), manifest)?;
        let pixels = RgbaImage::from_pixel(1024, 1024, Rgba([96, 140, 190, 255]));
        png(&root.join("icon.png"), &pixels)?;

        for platform in ["ios", "macos"] {
            fs::create_dir_all(root.join(format!("{platform}/Runner.xcodeproj")))?;
            fs::write(
                root.join(format!("{platform}/Runner.xcodeproj/project.pbxproj")),
                "path = Assets.xcassets;",
            )?;
            fs::create_dir_all(root.join(format!(
                "{platform}/Runner/Assets.xcassets/AppIcon.appiconset"
            )))?;
        }

        let app = App::load(root)?;
        let ios_out = root.join("ios-resources");
        assert!(ios(&app, "iphonesimulator", &ios_out)?.is_empty());
        assert!(!ios_out.exists());

        let mac_out = root.join("mac-resources");
        assert!(macos(&app, &mac_out)?.is_empty());
        assert!(!mac_out.exists());

        // Custom .xcassets without launch-color support in Runner still rejects launch_background.
        let mut with_launch = fs::read_to_string(root.join("app.toml"))?;
        with_launch.push_str("launch_background = '#f3f1ec'\n");
        fs::write(root.join("app.toml"), with_launch)?;
        let Err(error) = ios(&App::load(root)?, "iphonesimulator", &ios_out) else {
            bail!("expected launch_background + .xcassets to fail");
        };
        assert!(error.to_string().contains("share Assets.car"), "{error}");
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
