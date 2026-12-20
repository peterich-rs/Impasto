//! External Metal texture ownership guards and source naming.

use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

use embedder::ImportExternalFrame;

use crate::events::ReleaseFn;

pub(crate) struct TextureOwner {
    value: usize,
    release: Option<ReleaseFn>,
}

impl TextureOwner {
    pub(crate) fn new(context: *mut c_void, release: Option<ReleaseFn>) -> Self {
        Self {
            value: context.expose_provenance(),
            release,
        }
    }
}

impl Drop for TextureOwner {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release(ptr::with_exposed_provenance_mut(self.value));
        }
    }
}

pub(crate) fn external_source(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("external:{name}"))
}

pub(crate) fn metal_texture_import(
    texture: usize,
    width: u32,
    height: u32,
    owner: Arc<TextureOwner>,
) -> ImportExternalFrame {
    Box::new(move |engine| {
        let owner = Arc::clone(&owner);
        // SAFETY: the retained owner keeps the ready producer texture alive.
        unsafe {
            engine.import_metal_texture(
                ptr::with_exposed_provenance(texture),
                [width, height],
                move || drop(owner),
            )
        }
    })
}
