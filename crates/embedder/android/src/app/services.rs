//! `embedder::Services` implementation backed by Android's `Bridge`.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use embedder::{FramePerformanceHint, Services, SurfaceId};

use super::{Bridge, FONT_FAMILY, IME_SHOW, IME_UPDATE, ImeCall};

pub(super) struct Shared(pub(super) Arc<Bridge>);

impl Services for Shared {
    fn window_session(&self) -> embedder::WindowSession {
        self.0.window_session.clone()
    }

    fn restoration(&self) -> Option<embedder::Restoration> {
        Some(self.0.restoration.clone())
    }

    fn back_enabled(&self, enabled: bool) {
        let bridge = &self.0;
        bridge.back_enabled.store(enabled, Ordering::Release);
        bridge.call(|env, view| {
            env.call_method(
                view,
                jni::jni_str!("setBackEnabled"),
                jni::jni_sig!("(Z)V"),
                &[jni::objects::JValue::Bool(enabled)],
            )?;
            Ok(())
        });
    }

    fn unhandled_back(&self) {
        self.0.call(|env, view| {
            env.call_method(
                view,
                jni::jni_str!("dispatchBackFallback"),
                jni::jni_sig!("()V"),
                &[],
            )?;
            Ok(())
        });
    }

    fn font(&self, family: &str) -> Option<&[u8]> {
        if family != FONT_FAMILY {
            return None;
        }
        self.0.font_bytes()
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        if family != FONT_FAMILY {
            return None;
        }
        self.0.font_shared()
    }

    fn semantics(&self, update: &[embedder::ProjectedNode]) {
        let (reset, changed) = {
            let mut previous = self
                .0
                .semantics
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if previous.as_slice() == update {
                return;
            }
            let reset = previous.len() != update.len()
                || previous
                    .iter()
                    .zip(update)
                    .any(|(old, node)| old.id != node.id || old.parent != node.parent);
            let changed = if reset {
                update.to_vec()
            } else {
                previous
                    .iter()
                    .zip(update)
                    .filter(|(old, node)| old != node)
                    .map(|(_, node)| node.clone())
                    .collect()
            };
            update.clone_into(&mut previous);
            (reset, changed)
        };
        self.0.publish_semantics(&changed, reset);
    }

    fn surface_attached(&self, _id: SurfaceId) {
        let nodes = self
            .0
            .semantics
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        self.0.publish_semantics(&nodes, true);
    }

    fn platform_views(
        &self,
        surface: SurfaceId,
        placements: &[engine::scene::PlatformViewPlacement],
    ) {
        self.0.place_platform_views(surface, placements);
    }

    fn platform_view_capabilities_fn(&self) -> Option<engine::session::PlatformViewCapabilitiesFn> {
        let bridge = Arc::downgrade(&self.0);
        Some(Arc::new(move |kind| {
            let mut composited = false;
            if let Some(bridge) = bridge.upgrade() {
                bridge.call(|env, view| {
                    let kind = env.new_string(kind)?;
                    composited = env
                        .call_method(
                            view,
                            jni::jni_str!("canSceneComposite"),
                            jni::jni_sig!("(Ljava/lang/String;)Z"),
                            &[jni::objects::JValue::Object(kind.as_ref())],
                        )?
                        .z()?;
                    Ok(())
                });
            }
            engine::session::PlatformViewCapabilities {
                rect_overlay: true,
                scene_composited: composited,
                accessible: true,
                interactive: true,
            }
        }))
    }

    fn request_exit(&self) {
        self.0.finish();
    }

    fn system_font_aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("Monospace", &["monospace"])]
    }

    fn apply_ime(&self, update: &engine::session::ImeUpdate) {
        let call = match update {
            engine::session::ImeUpdate::Show(state) => ImeCall::from_state(IME_SHOW, state),
            engine::session::ImeUpdate::Update(state) => ImeCall::from_state(IME_UPDATE, state),
            engine::session::ImeUpdate::Hide => ImeCall::hide(),
        };
        self.0.apply_ime(call);
    }

    fn performance_hint(&self) -> Option<Arc<dyn FramePerformanceHint>> {
        Some(Arc::clone(&self.0.adpf) as Arc<dyn FramePerformanceHint>)
    }
}
