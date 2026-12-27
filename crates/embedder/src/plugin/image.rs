//! Window-scoped image resolution for plugins and application-managed textures.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::plugin::{CancelToken, ExternalTexture, FrameGeometry, Subscription};

/// Maximum compressed size of a plugin-provided image.
pub const MAX_ENCODED_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct ImageRequest {
    pub uri: Arc<str>,
    pub target_pixels: Option<[u32; 2]>,
    pub dpr: f32,
    pub cancel: CancelToken,
}

#[derive(Clone, Debug)]
pub struct SharedExternalTexture(Arc<ExternalTexture>);

impl From<ExternalTexture> for SharedExternalTexture {
    fn from(texture: ExternalTexture) -> Self {
        Self(Arc::new(texture))
    }
}

impl std::ops::Deref for SharedExternalTexture {
    type Target = ExternalTexture;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Debug)]
pub enum ImageOutput {
    Encoded {
        bytes: Arc<[u8]>,
        geometry: FrameGeometry,
    },
    Rgba {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        geometry: FrameGeometry,
    },
    External {
        key: Arc<str>,
        keep_alive: Option<Arc<dyn Any + Send + Sync>>,
    },
}

pub trait ImageProvider: Send + Sync + 'static {
    fn load(
        &self,
        request: ImageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>>;
}

type Provider = Arc<dyn ImageProvider>;
type Changed = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct Providers {
    by_scheme: HashMap<String, (u64, Provider)>,
    next: u64,
    closed: bool,
}

#[derive(Clone, Default)]
pub struct ImageRegistry {
    state: Arc<Mutex<Providers>>,
    changed: Option<Changed>,
}

impl fmt::Debug for ImageRegistry {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("ImageRegistry")
            .field("has_change_listener", &self.changed.is_some())
            .finish_non_exhaustive()
    }
}

impl ImageRegistry {
    #[doc(hidden)]
    pub fn new(changed: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            changed: Some(Arc::new(changed)),
            ..Self::default()
        }
    }

    /// Replaces the provider for a scheme. An older subscription can only
    /// unregister its own registration, even if both share the same provider.
    pub fn register_scheme(&self, scheme: &str, provider: Provider) -> Subscription {
        let scheme = scheme.to_ascii_lowercase();
        let (id, old) = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            let Some(id) = state.next.checked_add(1).filter(|_| !state.closed) else {
                return Subscription(None);
            };
            state.next = id;
            (id, state.by_scheme.insert(scheme.clone(), (id, provider)))
        };
        drop(old);
        if let Some(changed) = &self.changed {
            changed(&scheme);
        }
        let state = Arc::downgrade(&self.state);
        let changed = self.changed.clone();
        Subscription(Some(Box::new(move || {
            let Some(state) = state.upgrade() else {
                return;
            };
            let removed = {
                let mut state = state.lock().unwrap_or_else(|err| err.into_inner());
                if state
                    .by_scheme
                    .get(&scheme)
                    .is_none_or(|(current, _)| *current != id)
                {
                    return;
                }
                state.by_scheme.remove(&scheme)
            };
            drop(removed);
            if let Some(changed) = changed {
                changed(&scheme);
            }
        })))
    }

    #[doc(hidden)]
    pub fn provider(&self, uri: &str) -> Option<Provider> {
        let scheme = uri.split_once(':')?.0.to_ascii_lowercase();
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .by_scheme
            .get(&scheme)
            .map(|(_, p)| Arc::clone(p))
    }

    pub(crate) fn close(&self) {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.closed = true;
            std::mem::take(&mut state.by_scheme)
        };
        drop(removed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct External;
    impl ImageProvider for External {
        fn load(
            &self,
            _: ImageRequest,
        ) -> Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>> {
            Box::pin(async {
                Ok(ImageOutput::External {
                    key: Arc::from("external:business"),
                    keep_alive: None,
                })
            })
        }
    }

    #[test]
    fn replacing_a_provider_keeps_the_new_registration_alive() {
        let registry = ImageRegistry::default();
        let provider: Provider = Arc::new(External);
        let first = registry.register_scheme("HTTPS", Arc::clone(&provider));
        let second = registry.register_scheme("https", provider);
        drop(first);
        assert!(registry.provider("https://example.org/photo").is_some());
        drop(second);
        assert!(registry.provider("https://example.org/photo").is_none());
        registry.close();
        let _late = registry.register_scheme("cache", Arc::new(External));
        assert!(registry.provider("cache:item").is_none());
    }
}
