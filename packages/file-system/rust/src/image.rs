//! Image providers read through the same application directories as file-system.

use std::{
    fs::File,
    future::Future,
    io::{self, Read as _},
    path::Path,
    pin::Pin,
    sync::Arc,
};

use impasto::{
    AppPaths, PluginContext, Runtime, Subscription,
    image::{ImageOutput, ImageProvider, ImageRequest, MAX_ENCODED_IMAGE_BYTES},
};

use crate::{FileError, Scope, files, root};

pub(super) fn register(ctx: &PluginContext) -> [Subscription; 2] {
    let provider: Arc<dyn ImageProvider> = Arc::new(ScopedImages {
        paths: ctx.paths().clone(),
        runtime: ctx.runtime().clone(),
    });
    [
        ctx.images()
            .register_scheme("sandbox", Arc::clone(&provider)),
        ctx.images().register_scheme("file", provider),
    ]
}

struct ScopedImages {
    paths: AppPaths,
    runtime: Runtime,
}

impl ImageProvider for ScopedImages {
    fn load(
        &self,
        request: ImageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>> {
        let paths = self.paths.clone();
        let read = self.runtime.spawn_blocking(move || {
            if request.cancel.is_cancelled() {
                return Err("image load cancelled".to_owned());
            }
            let file = open_uri(&paths, &request.uri).map_err(|error| error.to_string())?;
            let mut bytes = Vec::new();
            file.take(MAX_ENCODED_IMAGE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
                return Err("image body exceeds limit".to_owned());
            }
            Ok(ImageOutput::Encoded {
                bytes: bytes.into(),
                geometry: Default::default(),
            })
        });
        Box::pin(async move { read.await.map_err(|error| error.to_string())? })
    }
}

fn open_uri(paths: &AppPaths, uri: &str) -> Result<File, FileError> {
    let (scheme, rest) = uri
        .split_once("://")
        .ok_or_else(|| FileError::outside("image URI"))?;
    let scope_path = match (scheme.to_ascii_lowercase().as_str(), rest.split_once('/')) {
        ("sandbox", Some(("documents", relative))) => Some((Scope::Documents, relative)),
        ("sandbox", Some(("cache", relative))) => Some((Scope::Cache, relative)),
        ("sandbox", Some(("temp", relative))) => Some((Scope::Temp, relative)),
        ("file", Some(("", _))) => None,
        _ => return Err(FileError::outside("image URI")),
    };
    if let Some((scope, relative)) = scope_path {
        return open_below(root(paths, scope)?, &decode_path(relative)?);
    }
    let absolute = decode_path(rest)?;
    let absolute = Path::new(&absolute);
    for scope in [Scope::Cache, Scope::Temp, Scope::Documents] {
        if let Ok(base) = root(paths, scope)
            && let Ok(relative) = absolute.strip_prefix(base)
            && let Some(relative) = relative.to_str()
        {
            return open_below(base, relative);
        }
    }
    Err(FileError::outside("image URI"))
}

fn decode_path(encoded: &str) -> Result<String, FileError> {
    if encoded.contains(['?', '#']) {
        return Err(FileError::outside("image URI"));
    }
    let failure = || FileError::outside("image URI");
    let mut raw = encoded.bytes();
    let mut decoded = Vec::with_capacity(encoded.len());
    while let Some(byte) = raw.next() {
        if byte == b'%' {
            let hi = raw.next().and_then(|digit| char::from(digit).to_digit(16));
            let lo = raw.next().and_then(|digit| char::from(digit).to_digit(16));
            let value = hi
                .zip(lo)
                .and_then(|(hi, lo)| u8::try_from(hi * 16 + lo).ok());
            let value = value.filter(|byte| *byte != b'/').ok_or_else(failure)?;
            decoded.push(value);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).map_err(|_| failure())
}

#[cfg(any(target_vendor = "apple", target_os = "android", target_os = "linux"))]
fn open_below(base: &Path, relative: &str) -> Result<File, FileError> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let mut segments = files::relative_path(relative)?.split('/').peekable();
    let mode = Mode::empty();
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory =
        openat(CWD, base, flags | OFlags::DIRECTORY, mode).map_err(io::Error::from)?;
    while let Some(segment) = segments.next() {
        if segments.peek().is_none() {
            let fd = openat(&directory, segment, flags | OFlags::NONBLOCK, mode)
                .map_err(io::Error::from)?;
            let file = File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(FileError::new("not-a-file", "expected a regular file"));
            }
            return Ok(file);
        }
        directory = openat(&directory, segment, flags | OFlags::DIRECTORY, mode)
            .map_err(io::Error::from)?;
    }
    Err(FileError::outside("image URI"))
}

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_os = "linux")))]
fn open_below(_: &Path, _: &str) -> Result<File, FileError> {
    Err(FileError::new(
        "host-unavailable",
        "scoped image files are unavailable on this host",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_scoped_images_and_refuses_symlinks() -> Result<(), Box<dyn std::error::Error>> {
        let temporary = tempfile::tempdir()?;
        let paths = AppPaths::isolated(temporary.path())?;
        let file = paths.cache_dir()?.join("photo #.jpg");
        std::fs::write(&file, b"image")?;
        let mut bytes = Vec::new();
        open_uri(&paths, "sandbox://cache/photo%20%23.jpg")?.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"image");
        let real = paths.document_dir()?.join("outside.jpg");
        std::fs::write(&real, b"outside")?;
        std::os::unix::fs::symlink(real, paths.cache_dir()?.join("link.jpg"))?;
        for uri in [
            "sandbox://cache/link.jpg",
            "sandbox://cache/%2e%2e/documents/outside.jpg",
            "sandbox://cache/a%2fb.jpg",
            "file://foreign/private/photo.jpg",
        ] {
            assert!(open_uri(&paths, uri).is_err(), "{uri}");
        }
        Ok(())
    }
}
