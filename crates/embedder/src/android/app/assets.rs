//! Android AssetManager reading, script lookup, and image decoding.

use std::ffi::{CStr, CString};
use std::ops::Deref;
use std::sync::Arc;

use crate::SessionError;
use jni::objects::{Global, JObject};
use ndk::asset::AssetManager;

use crate::android::decode;
use crate::android::motion;

pub(super) struct AndroidAssets {
    pub(super) manager: AssetManager,
    pub(super) _java: Global<JObject<'static>>,
}

impl Deref for AndroidAssets {
    type Target = AssetManager;

    fn deref(&self) -> &AssetManager {
        &self.manager
    }
}

pub(super) fn load_script(
    assets: &AssetManager,
    requested: Option<&str>,
) -> Result<(String, Vec<u8>), SessionError> {
    let mut names = Vec::new();
    if let Some(path) = requested.and_then(motion::script_asset_path) {
        names.push(path);
    }
    names.push("app.bin".to_string());
    names.push("app.js".to_string());
    for name in names {
        let Ok(path) = CString::new(name.clone()) else {
            continue;
        };
        let Some(bytes) = decode::read_bytes(assets, &path) else {
            continue;
        };
        return Ok((name, bytes));
    }
    Err(SessionError::Runtime)
}

fn load_asset(assets: &AssetManager, path: &CStr) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut asset = assets.open(path).ok_or_else(|| "open failed".to_string())?;
    match asset.buffer() {
        Ok(bytes) if !bytes.is_empty() => Ok(bytes.to_vec()),
        other => {
            let why = match other {
                Ok(_) => "empty buffer".to_string(),
                Err(error) => error.to_string(),
            };
            let mut bytes = Vec::new();
            asset
                .read_to_end(&mut bytes)
                .map_err(|error| format!("{why}; read {error}"))?;
            if bytes.is_empty() {
                Err(format!("{why}; read empty"))
            } else {
                Ok(bytes)
            }
        }
    }
}

pub(super) struct AssetDecoder {
    pub(super) assets: Arc<AndroidAssets>,
}

impl crate::ImageDecoder for AssetDecoder {
    fn read_packaged_asset(&self, relative: &str, limit: usize) -> Result<Arc<[u8]>, String> {
        #[cfg(debug_assertions)]
        match crate::dev_channel::asset_override(relative) {
            crate::dev_channel::AssetOverride::File(path) => {
                let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
                let len =
                    usize::try_from(file.metadata().map_err(|error| error.to_string())?.len())
                        .map_err(|error| error.to_string())?;
                return crate::types::read_asset_bytes(file, len, limit);
            }
            crate::dev_channel::AssetOverride::Removed => {
                return Err("asset was removed during development".to_owned());
            }
            crate::dev_channel::AssetOverride::Packaged => {}
        }
        let path = CString::new(format!("images/{relative}")).map_err(|error| error.to_string())?;
        let asset = self
            .assets
            .open(&path)
            .ok_or_else(|| "missing packaged asset".to_owned())?;
        let length = asset.length();
        crate::types::read_asset_bytes(asset, length, limit)
    }

    fn decode(&self, source: &str) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_at(source, 1)
    }

    fn decode_at(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_sized(source, scale_bucket, None)
    }

    fn decode_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        target: Option<crate::DecodeTarget>,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        match self.load_asset_bytes(source, scale_bucket) {
            Some(Ok(bytes)) => self.decode_bytes_sized(source, &bytes, target),
            Some(Err(err)) => Err(err),
            None => Err(crate::ImageError::Missing),
        }
    }

    fn load_asset_bytes(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Option<Result<Arc<[u8]>, crate::ImageError>> {
        for relative in crate::asset_image_candidates(source, scale_bucket) {
            #[cfg(debug_assertions)]
            match crate::dev_channel::asset_override(&relative) {
                crate::dev_channel::AssetOverride::File(path) => {
                    return Some(
                        std::fs::read(path)
                            .map(Arc::from)
                            .map_err(|error| crate::ImageError::Failed(error.to_string())),
                    );
                }
                crate::dev_channel::AssetOverride::Removed => continue,
                crate::dev_channel::AssetOverride::Packaged => {}
            }
            let Ok(path) = CString::new(format!("images/{relative}")) else {
                continue;
            };
            if let Ok(bytes) = load_asset(&self.assets, &path) {
                return Some(Ok(Arc::from(bytes)));
            }
        }
        None
    }

    fn decode_bytes(
        &self,
        source: &str,
        bytes: &[u8],
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        self.decode_bytes_sized(source, bytes, None)
    }

    fn decode_bytes_sized(
        &self,
        source: &str,
        bytes: &[u8],
        target: Option<crate::DecodeTarget>,
    ) -> Result<crate::ImageHandle, crate::ImageError> {
        let rgba = decode::decode_rgba(bytes, target)?;
        Ok(image_handle(source, rgba))
    }
}

fn image_handle(source: &str, rgba: decode::Rgba) -> crate::ImageHandle {
    crate::ImageHandle {
        geometry: Default::default(),
        source: Arc::from(source),
        generation: 0,
        size: [rgba.width, rgba.height],
        original_size: rgba.original_size,
        animated: false,
        pixels: Arc::from(rgba.pixels),
        gpu: None,
        hardware: None,
    }
}
