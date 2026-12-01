//! Native camera sessions, luma-only barcode analysis, and still-photo delivery.

use impasto::os::{NativePlugin, NativePluginError};
use impasto::{
    Bytes, CancelToken, ExternalTexture, ImpastoError, ImpastoType, Lifecycle, PluginContext,
    PluginInitError, PluginRegistrar, Subscription, TypedSink,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[cfg(target_os = "android")]
#[path = "platform/android.rs"]
#[expect(
    unsafe_code,
    reason = "the Android host registers two camera callbacks on the app class loader"
)]
mod android;
#[cfg(target_vendor = "apple")]
#[path = "platform/apple.rs"]
#[expect(
    unsafe_code,
    reason = "the AVFoundation capture delegate supplies borrowed buffers to Rust"
)]
mod apple;

#[derive(ImpastoType, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Facing {
    Front,
    Back,
}
#[derive(ImpastoType, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ResolutionPreset {
    Low,
    Medium,
    High,
    Max,
}
#[derive(ImpastoType, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FlashMode {
    Off,
    Auto,
    On,
    Torch,
}
#[derive(ImpastoType, Serialize)]
pub struct Options {
    pub facing: Facing,
    pub resolution: Option<ResolutionPreset>,
}
#[derive(ImpastoType, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameMetrics {
    pub display_width: u32,
    pub display_height: u32,
    pub pixel_aspect_ratio: f32,
    pub zoom_min: f32,
    pub zoom_max: f32,
    pub zoom_current: f32,
}
#[derive(ImpastoType, Clone, Copy, Default)]
pub enum PhotoOutput {
    #[default]
    File,
    Bytes,
}
#[derive(ImpastoType, Default)]
pub struct PhotoOptions {
    pub flash: Option<FlashMode>,
    pub output: Option<PhotoOutput>,
    pub target_path: Option<String>,
}
#[derive(ImpastoType)]
pub struct CapturedPhoto {
    pub file_path: Option<String>,
    pub bytes: Option<Bytes>,
    pub width: u32,
    pub height: u32,
    pub byte_size: u64,
    pub mime_type: String,
}
#[derive(ImpastoType, Clone, Deserialize)]
pub struct QrCode {
    pub text: String,
}
#[derive(Debug)]
pub struct CameraError {
    code: &'static str,
    message: String,
}
impl CameraError {
    fn new(code: &'static str, error: impl fmt::Display) -> Self {
        Self {
            code,
            message: error.to_string(),
        }
    }
}
impl From<std::io::Error> for CameraError {
    fn from(error: std::io::Error) -> Self {
        Self::new("io", error)
    }
}
impl From<NativePluginError> for CameraError {
    fn from(e: NativePluginError) -> Self {
        Self::new(
            match e.code.as_str() {
                "host-unavailable" => "host-unavailable",
                "permission-denied" => "permission-denied",
                "closed" => "closed",
                "unsupported" => "unsupported",
                "cancelled" => "cancelled",
                _ => "platform",
            },
            e.message,
        )
    }
}
impl ImpastoError for CameraError {
    fn scope(&self) -> &'static str {
        "camera"
    }
    fn code(&self) -> &'static str {
        self.code
    }
    fn message(&self) -> String {
        self.message.clone()
    }
}

static SESSIONS: LazyLock<Mutex<HashMap<u64, Weak<Mutex<FrameMetrics>>>>> =
    LazyLock::new(Mutex::default);
#[cfg(any(target_vendor = "apple", target_os = "android"))]
fn metrics(id: u64, w: u32, h: u32, min: f32, max: f32, zoom: f32) {
    let entry = SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(Weak::upgrade);
    if let Some(entry) = entry {
        *entry.lock().unwrap_or_else(|e| e.into_inner()) = FrameMetrics {
            display_width: w,
            display_height: h,
            pixel_aspect_ratio: 1.,
            zoom_min: min,
            zoom_max: max,
            zoom_current: zoom,
        };
    }
}
#[cfg(any(target_vendor = "apple", target_os = "android"))]
fn scan(w: usize, h: usize, plane: &[u8]) -> Option<String> {
    if w.checked_mul(h) != Some(plane.len()) || plane.is_empty() {
        return None;
    }
    quircs::Quirc::default()
        .identify(w, h, plane)
        .flatten()
        .filter_map(|code| code.decode().ok())
        .find_map(|code| String::from_utf8(code.payload).ok())
}

#[impasto::object]
pub struct CameraSession {
    id: u64,
    texture: ExternalTexture,
    metrics: Arc<Mutex<FrameMetrics>>,
    native: NativePlugin,
    context: PluginContext,
    _lifecycle: Subscription,
}
impl Drop for CameraSession {
    fn drop(&mut self) {
        SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        let _ = self.native.notify("close", &json!({"id": self.id}));
    }
}

#[derive(Deserialize)]
struct PhotoSize {
    width: u32,
    height: u32,
}
const PHOTO_MEMORY_LIMIT: u64 = 4 * 1024 * 1024;

fn photo_directory(cache: &Path) -> Result<PathBuf, CameraError> {
    let root = cache.canonicalize()?;
    let dir = root.join("camera");
    std::fs::create_dir_all(&dir)?;
    if dir.canonicalize()?.parent() != Some(&root) {
        return Err(CameraError::new("io", "Invalid camera cache directory"));
    }
    Ok(dir)
}
fn clean_cache(dir: &Path) -> std::io::Result<()> {
    for entry in dir.read_dir()?.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("capture-") && name.ends_with(".jpg"))
            && entry.file_type()?.is_file()
            && entry
                .metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age > Duration::from_secs(86400))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}
fn finish_photo(
    file: tempfile::NamedTempFile,
    output: PhotoOutput,
    target: Option<String>,
    size: PhotoSize,
) -> Result<CapturedPhoto, CameraError> {
    let length = file.as_file().metadata()?.len();
    if length == 0 {
        return Err(CameraError::new(
            "capture",
            "Camera returned an empty photograph",
        ));
    }
    let (file_path, bytes) = match output {
        PhotoOutput::Bytes => {
            if length > PHOTO_MEMORY_LIMIT {
                return Err(CameraError::new(
                    "photo-too-large",
                    "Photo exceeds 4 MiB in-memory limit",
                ));
            }
            (None, Some(Bytes(std::fs::read(file.path())?)))
        }
        PhotoOutput::File => {
            let name = if let Some(name) = target {
                if Path::new(&name).file_name().and_then(|v| v.to_str()) != Some(&name) {
                    return Err(CameraError::new(
                        "invalid-path",
                        "Expected a file name inside the camera cache",
                    ));
                }
                let destination = file.path().with_file_name(&name);
                file.persist_noclobber(destination)
                    .map_err(|e| CameraError::from(e.error))?;
                name
            } else {
                let (_, path) = file.keep().map_err(|e| CameraError::from(e.error))?;
                path.file_name()
                    .and_then(|x| x.to_str())
                    .ok_or_else(|| CameraError::new("io", "Invalid cache name"))?
                    .to_owned()
            };
            (Some(format!("camera/{name}")), None)
        }
    };
    Ok(CapturedPhoto {
        file_path,
        bytes,
        width: size.width,
        height: size.height,
        byte_size: length,
        mime_type: "image/jpeg".into(),
    })
}
#[impasto::export]
impl CameraSession {
    pub fn texture_key(&self) -> String {
        self.texture.name().to_owned()
    }
    pub fn frame_metrics(&self) -> FrameMetrics {
        *self.metrics.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub async fn set_facing(&self, facing: Facing) -> Result<(), CameraError> {
        Ok(self
            .native
            .request("facing", &json!({"id":self.id,"value":facing}))
            .await?)
    }
    pub async fn set_zoom(&self, factor: f32) -> Result<f32, CameraError> {
        if !factor.is_finite() || factor <= 0. {
            return Err(CameraError::new("invalid-value", "Zoom must be positive"));
        }
        Ok(self
            .native
            .request("zoom", &json!({"id":self.id,"value":factor}))
            .await?)
    }
    pub async fn set_flash(&self, mode: FlashMode) -> Result<(), CameraError> {
        Ok(self
            .native
            .request("flash", &json!({"id":self.id,"value":mode}))
            .await?)
    }
    pub async fn focus_at_frame_uv(&self, u: f32, v: f32) -> Result<(), CameraError> {
        if !(0.0..=1.).contains(&u) || !(0.0..=1.).contains(&v) {
            return Err(CameraError::new(
                "invalid-value",
                "Focus point outside frame",
            ));
        }
        Ok(self
            .native
            .request("focus", &json!({"id":self.id,"u":u,"v":v}))
            .await?)
    }
    pub async fn capture_photo(
        &self,
        options: Option<PhotoOptions>,
    ) -> Result<CapturedPhoto, CameraError> {
        let options = options.unwrap_or_default();
        let cache = self
            .context
            .paths()
            .cache_dir()
            .map_err(|e| CameraError::new("io", e))?
            .to_owned();
        let file = self
            .context
            .runtime()
            .spawn_blocking(move || -> Result<_, CameraError> {
                let dir = photo_directory(&cache)?;
                Ok(tempfile::Builder::new()
                    .prefix("capture-")
                    .suffix(".jpg")
                    .tempfile_in(dir)?)
            })
            .await
            .map_err(|e| CameraError::new("io", e))??;
        let size = self
            .native
            .request(
                "photo",
                &json!({"id":self.id,"path":file.path(),"flash":options.flash}),
            )
            .await?;
        self.context
            .runtime()
            .spawn_blocking(move || {
                finish_photo(
                    file,
                    options.output.unwrap_or_default(),
                    options.target_path,
                    size,
                )
            })
            .await
            .map_err(|e| CameraError::new("io", e))?
    }
    pub async fn watch_qr_codes(
        &self,
        sink: TypedSink<QrCode>,
        cancel: CancelToken,
    ) -> Result<(), CameraError> {
        Ok(self
            .native
            .watch_changes(&format!("qr-{}", self.id), sink, cancel)
            .await?)
    }
}

#[impasto::module(specifier="@impasto/camera/native",init=from_context)]
pub struct CameraModule {
    context: PluginContext,
}
impl CameraModule {
    fn from_context(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        if let Ok(cache) = ctx.paths().cache_dir() {
            let cache = cache.to_owned();
            drop(ctx.runtime().spawn_blocking(move || {
                if let Ok(dir) = photo_directory(&cache) {
                    let _ = clean_cache(&dir);
                }
            }));
        }
        Ok(Self {
            context: ctx.clone(),
        })
    }
}
#[impasto::export]
impl CameraModule {
    #[impasto::method(resource)]
    pub async fn open_camera(&self, options: Options) -> Result<CameraSession, CameraError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| CameraError::new("open", "Session identifiers exhausted"))?;
        #[cfg(target_os = "android")]
        android::bind(&self.context).await?;
        let texture = self
            .context
            .external_textures()
            .allocate()
            .map_err(|e| CameraError::new("host-unavailable", e))?;
        let native = NativePlugin::new(&self.context, "@impasto/camera");
        let metrics = Arc::new(Mutex::new(FrameMetrics {
            display_width: 0,
            display_height: 0,
            pixel_aspect_ratio: 1.,
            zoom_min: 1.,
            zoom_max: 1.,
            zoom_current: 1.,
        }));
        SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::downgrade(&metrics));
        let lifecycle = self.context.on_lifecycle({
            let native = native.clone();
            move |event| {
                let suspend = match event {
                    Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached => true,
                    Lifecycle::Resumed => false,
                    Lifecycle::Inactive => return,
                };
                let _ = native.notify("suspend", &json!({"id": id, "value": suspend}));
            }
        });
        let session = CameraSession {
            id,
            texture,
            native,
            metrics,
            context: self.context.clone(),
            _lifecycle: lifecycle,
        };
        session
            .native
            .request::<()>(
                "open",
                &json!({"id":id,"options":options,"texture":session.texture.name()}),
            )
            .await?;
        Ok(session)
    }
}
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(CameraModule::plugin());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_resolution_photo_can_be_delivered_as_file() {
        let root = tempfile::tempdir().unwrap();
        let file = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        file.as_file().set_len(9 * 1024 * 1024).unwrap();
        let photo = finish_photo(
            file,
            PhotoOutput::File,
            Some("image.jpg".into()),
            PhotoSize {
                width: 4000,
                height: 3000,
            },
        )
        .unwrap();
        assert_eq!(photo.file_path.as_deref(), Some("camera/image.jpg"));
        assert!(photo.bytes.is_none());
        assert_eq!(
            root.path().join("image.jpg").metadata().unwrap().len(),
            photo.byte_size
        );
    }
}
