//! JNI callback bridge from Rust engine threads to `ImpastoView`.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::types::PathVerb;
use crate::{BootError, FrameRateHint, SurfaceId};
use jni::Env;
use jni::objects::{Global, JObject, JString};
use jni::sys::jlong;

use super::{AndroidAssets, FONT_PATH, ImeCall, jni as app_jni};
use crate::android::adpf::AdpfHint;
use crate::android::decode;

pub(super) struct Bridge {
    pub(super) vm: jni::JavaVM,
    pub(super) view: Mutex<Option<Arc<Global<JObject<'static>>>>>,
    pub(super) assets: Arc<AndroidAssets>,
    pub(super) document_dir: Option<String>,
    pub(super) downloads_dir: Option<std::path::PathBuf>,
    pub(super) font: OnceLock<Arc<[u8]>>,
    pub(super) semantics: Mutex<Vec<crate::ProjectedNode>>,
    pub(super) semantics_revision: AtomicI64,
    pub(super) native_channel: crate::plugin::os::NativeChannel,
    pub(super) native_events: crate::plugin::os::NativeEventChannel,
    pub(super) restoration: crate::Restoration,
    pub(super) window_session: crate::WindowSession,
    pub(super) back_enabled: AtomicBool,
    pub(super) hardware_buffers: Arc<AtomicBool>,
    pub(super) adpf: Arc<AdpfHint>,
}

impl Bridge {
    pub(super) fn font_shared(&self) -> Option<Arc<[u8]>> {
        let bytes = self.font.get_or_init(|| {
            Arc::from(decode::read_bytes(&self.assets, FONT_PATH).unwrap_or_default())
        });
        if bytes.is_empty() {
            None
        } else {
            Some(Arc::clone(bytes))
        }
    }

    pub(super) fn font_bytes(&self) -> Option<&[u8]> {
        let bytes = self.font.get_or_init(|| {
            Arc::from(decode::read_bytes(&self.assets, FONT_PATH).unwrap_or_default())
        });
        if bytes.is_empty() {
            None
        } else {
            Some(bytes.as_ref())
        }
    }

    pub(super) fn current_view(&self) -> Option<Arc<Global<JObject<'static>>>> {
        self.view
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(super) fn call(
        &self,
        body: impl FnOnce(&mut Env, &JObject<'static>) -> jni::errors::Result<()>,
    ) {
        let Some(view) = self.current_view() else {
            return;
        };
        let result = self
            .vm
            .attach_current_thread(|env| body(env, view.as_obj()));
        if let Err(error) = result {
            tracing::error!(target: "impasto::shell", %error, "Android JNI callback failed");
        }
    }

    pub(super) fn schedule_frame(
        &self,
        order: u64,
        request: Option<(crate::FrameToken, FrameRateHint)>,
    ) {
        let (token, hint) = request.unwrap_or((crate::FrameToken(0), FrameRateHint::Display));
        let preferred_rate = match hint {
            FrameRateHint::Interactive | FrameRateHint::Display => 0,
            FrameRateHint::Hz60 => 60,
            FrameRateHint::Hz30 => 30,
            FrameRateHint::Low => 24,
        };
        self.call(|env, view| {
            env.call_method(
                view,
                jni::jni_str!("scheduleFrame"),
                jni::jni_sig!("(JJI)V"),
                &[
                    jni::objects::JValue::Long(order as jlong),
                    jni::objects::JValue::Long(token.0 as jlong),
                    jni::objects::JValue::Int(preferred_rate),
                ],
            )?;
            Ok(())
        });
    }

    pub(super) fn session_started(&self, result: Result<(), BootError>) {
        if let Err(BootError::Cancelled) = result {
            return;
        }
        let status = match result {
            Ok(()) => 0,
            Err(error) => {
                app_jni::early_log(&error.to_string());
                i32::from(error.code())
            }
        };
        self.call(|env, view| {
            env.call_method(
                view,
                jni::jni_str!("onSessionStarted"),
                jni::jni_sig!("(I)V"),
                &[jni::objects::JValue::Int(status)],
            )?;
            Ok(())
        });
    }

    pub(super) fn first_frame(&self, id: SurfaceId) {
        self.call(|env, view| {
            env.call_method(
                view,
                jni::jni_str!("onFirstFrameSubmitted"),
                jni::jni_sig!("(J)V"),
                &[jni::objects::JValue::Long(id.0 as jlong)],
            )?;
            Ok(())
        });
    }

    pub(super) fn finish(&self) {
        self.call(|env, view| {
            env.call_method(view, jni::jni_str!("finishHost"), jni::jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub(super) fn clipboard_text(&self) -> String {
        let mut copied = String::new();
        self.call(|env, view| {
            let value = env
                .call_method(
                    view,
                    jni::jni_str!("readClipboard"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if !value.is_null() {
                let string = env.cast_local::<JString>(value)?;
                copied = string.try_to_string(env)?;
            }
            Ok(())
        });
        copied
    }

    pub(super) fn place_platform_views(
        &self,
        surface: SurfaceId,
        placements: &[crate::types::PlatformViewPlacement],
    ) {
        self.call(|env, view| {
            use jni::objects::{JFloatArray, JIntArray, JLongArray, JObjectArray, JValue};
            let count = placements.len();
            let ids = JLongArray::new(env, count)?;
            let id_values: Vec<jlong> = placements
                .iter()
                .map(|slot| slot.node.to_raw() as jlong)
                .collect();
            ids.set_region(env, 0, &id_values)?;
            let empty = env.new_string("")?;
            let kinds = JObjectArray::<JString>::new(env, count, &empty)?;
            let geometry = JFloatArray::new(env, count * 18)?;
            let mut rects = Vec::with_capacity(count * 18);
            let mut occ_rects = Vec::new();
            let mut occ_counts = Vec::with_capacity(count);
            let mut clip_data = Vec::new();
            let mut clip_counts = Vec::with_capacity(count);
            for (index, slot) in placements.iter().enumerate() {
                env.with_local_frame(8, |env| {
                    let kind = env.new_string(slot.kind.as_ref())?;
                    kinds.set_element(env, index, &kind)
                })?;
                for rect in [slot.rect, slot.clip] {
                    rects.extend([rect.x, rect.y, rect.w, rect.h]);
                }
                rects.extend([slot.geometry.width, slot.geometry.height]);
                rects.extend(slot.geometry.transform);
                rects.push(if slot.supports_rounded_overlay() {
                    1.0
                } else {
                    0.0
                });
                rects.push(if slot.interactive { 1.0 } else { 0.0 });
                clip_counts.push(i32::try_from(slot.geometry.clips.len()).unwrap_or(i32::MAX));
                for clip in &slot.geometry.clips {
                    clip_data.extend([clip.width, clip.height, clip.radius]);
                    clip_data.extend(clip.transform);
                    let path = clip.path.as_deref().unwrap_or_default();
                    clip_data.push(path.len() as f32);
                    for verb in path {
                        clip_data.extend(match *verb {
                            PathVerb::Move(x, y) => [0.0, x, y, 0.0, 0.0, 0.0, 0.0],
                            PathVerb::Line(x, y) => [1.0, x, y, 0.0, 0.0, 0.0, 0.0],
                            PathVerb::Quad(ax, ay, bx, by) => [2.0, ax, ay, bx, by, 0.0, 0.0],
                            PathVerb::Cubic(ax, ay, bx, by, cx, cy) => {
                                [3.0, ax, ay, bx, by, cx, cy]
                            }
                            PathVerb::Close => [4.0; 7],
                        });
                    }
                }
                let occ_len = i32::try_from(slot.input_occluders.len()).unwrap_or(i32::MAX);
                occ_counts.push(occ_len);
                for rect in &slot.input_occluders {
                    occ_rects.extend([rect.x, rect.y, rect.w, rect.h]);
                }
            }
            geometry.set_region(env, 0, &rects)?;
            let occluders = JFloatArray::new(env, occ_rects.len())?;
            if !occ_rects.is_empty() {
                occluders.set_region(env, 0, &occ_rects)?;
            }
            let occluder_counts = JIntArray::new(env, occ_counts.len())?;
            if !occ_counts.is_empty() {
                occluder_counts.set_region(env, 0, &occ_counts)?;
            }
            let clips = JFloatArray::new(env, clip_data.len())?;
            if !clip_data.is_empty() {
                clips.set_region(env, 0, &clip_data)?;
            }
            let clip_counts_array = JIntArray::new(env, clip_counts.len())?;
            if !clip_counts.is_empty() {
                clip_counts_array.set_region(env, 0, &clip_counts)?;
            }
            env.call_method(
                view,
                jni::jni_str!("placePlatformViews"),
                jni::jni_sig!("(J[J[Ljava/lang/String;[F[F[I[F[I)V"),
                &[
                    JValue::Long(surface.0 as jlong),
                    JValue::Object(ids.as_ref()),
                    JValue::Object(kinds.as_ref()),
                    JValue::Object(geometry.as_ref()),
                    JValue::Object(occluders.as_ref()),
                    JValue::Object(occluder_counts.as_ref()),
                    JValue::Object(clips.as_ref()),
                    JValue::Object(clip_counts_array.as_ref()),
                ],
            )?;
            Ok(())
        });
    }

    pub(super) fn publish_semantics(&self, nodes: &[crate::ProjectedNode], reset: bool) {
        let revision = self.semantics_revision.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::trace!(target: "impasto::semantics", nodes = nodes.len(), revision, reset,
            strings = nodes.len() * 3 + nodes.iter().filter(|node| node.autofill.is_some()).count() * 2,
            "publishing Android semantics");
        let projected = nodes;
        let nodes = crate::android::a11y::bridge_nodes(projected);
        self.call(|env, view| {
            let n = nodes.len();
            let ids = jni::objects::JLongArray::new(env, n)?;
            let roles = jni::objects::JIntArray::new(env, n)?;
            let flags = jni::objects::JIntArray::new(env, n)?;
            let actions = jni::objects::JIntArray::new(env, n)?;
            let selection = jni::objects::JIntArray::new(env, n.saturating_mul(2))?;
            let parents = jni::objects::JLongArray::new(env, n)?;
            let scroll = jni::objects::JFloatArray::new(env, n.saturating_mul(4))?;
            let bounds = jni::objects::JFloatArray::new(env, n.saturating_mul(4))?;
            let mut id_buf = vec![0i64; n];
            let mut role_buf = vec![0i32; n];
            let mut flag_buf = vec![0i32; n];
            let mut action_buf = vec![0i32; n];
            let mut selection_buf = vec![-1i32; n.saturating_mul(2)];
            let mut parent_buf = vec![0i64; n];
            let mut scroll_buf = vec![0.0f32; n.saturating_mul(4)];
            let mut bounds_buf = vec![0.0f32; n.saturating_mul(4)];
            for (index, node) in nodes.iter().enumerate() {
                id_buf[index] = node.id as i64;
                role_buf[index] = node.role;
                flag_buf[index] = node.flags as i32;
                action_buf[index] = node.actions as i32;
                if let Some((start, end)) = node.selection {
                    selection_buf[index * 2] = i32::try_from(start).unwrap_or(-1);
                    selection_buf[index * 2 + 1] = i32::try_from(end).unwrap_or(-1);
                }
                parent_buf[index] = node.parent.unwrap_or(0) as i64;
                let base = index.saturating_mul(4);
                scroll_buf[base] = node.offset_x;
                scroll_buf[base + 1] = node.offset_y;
                scroll_buf[base + 2] = node.content_w;
                scroll_buf[base + 3] = node.content_h;
                bounds_buf[base] = node.x;
                bounds_buf[base + 1] = node.y;
                bounds_buf[base + 2] = node.w;
                bounds_buf[base + 3] = node.h;
            }
            ids.set_region(env, 0, &id_buf)?;
            roles.set_region(env, 0, &role_buf)?;
            flags.set_region(env, 0, &flag_buf)?;
            actions.set_region(env, 0, &action_buf)?;
            selection.set_region(env, 0, &selection_buf)?;
            parents.set_region(env, 0, &parent_buf)?;
            scroll.set_region(env, 0, &scroll_buf)?;
            bounds.set_region(env, 0, &bounds_buf)?;
            let empty = env.new_string("")?;
            let labels = jni::objects::JObjectArray::<JString>::new(env, n, &empty)?;
            let values = jni::objects::JObjectArray::<JString>::new(env, n, &empty)?;
            let descriptions = jni::objects::JObjectArray::<JString>::new(env, n, &empty)?;
            let autofill_hints = jni::objects::JObjectArray::<JString>::new(env, n, &empty)?;
            let autofill_values = jni::objects::JObjectArray::<JString>::new(env, n, &empty)?;
            for (index, node) in nodes.iter().enumerate() {
                env.with_local_frame(8, |env| -> jni::errors::Result<()> {
                    if let Some(field) = &projected[index].autofill {
                        let hint = env.new_string(field.hint)?;
                        autofill_hints.set_element(env, index, &hint)?;
                        let value = env.new_string(&field.value)?;
                        autofill_values.set_element(env, index, &value)?;
                    }
                    let label = env.new_string(&node.label)?;
                    labels.set_element(env, index, &label)?;
                    let value = env.new_string(&node.value)?;
                    values.set_element(env, index, &value)?;
                    let description = env.new_string(&node.description)?;
                    descriptions.set_element(env, index, &description)?;
                    Ok(())
                })?;
            }
            env.call_method(
                view,
                jni::jni_str!("publishSemantics"),
                jni::jni_sig!(
                    "(JZ[J[I[Ljava/lang/String;[Ljava/lang/String;[I[I[I[F[Ljava/lang/String;[J[F[Ljava/lang/String;[Ljava/lang/String;)V"
                ),
                &[
                    jni::objects::JValue::Long(revision),
                    jni::objects::JValue::Bool(reset),
                    jni::objects::JValue::Object(ids.as_ref()),
                    jni::objects::JValue::Object(roles.as_ref()),
                    jni::objects::JValue::Object(labels.as_ref()),
                    jni::objects::JValue::Object(values.as_ref()),
                    jni::objects::JValue::Object(flags.as_ref()),
                    jni::objects::JValue::Object(actions.as_ref()),
                    jni::objects::JValue::Object(selection.as_ref()),
                    jni::objects::JValue::Object(scroll.as_ref()),
                    jni::objects::JValue::Object(descriptions.as_ref()),
                    jni::objects::JValue::Object(parents.as_ref()),
                    jni::objects::JValue::Object(bounds.as_ref()),
                    jni::objects::JValue::Object(autofill_hints.as_ref()),
                    jni::objects::JValue::Object(autofill_values.as_ref()),
                ],
            )?;
            Ok(())
        });
    }

    pub(super) fn apply_ime(&self, call: ImeCall) {
        self.call(|env, view| {
            let text = env.new_string(&call.text)?;
            env.call_method(
                view,
                jni::jni_str!("applyIme"),
                jni::jni_sig!("(IJLjava/lang/String;IIIIFFFFII)V"),
                &[
                    jni::objects::JValue::Int(call.op),
                    jni::objects::JValue::Long(jlong::from_ne_bytes(call.client.to_ne_bytes())),
                    jni::objects::JValue::Object(&text),
                    jni::objects::JValue::Int(call.sel_start),
                    jni::objects::JValue::Int(call.sel_end),
                    jni::objects::JValue::Int(call.comp_start),
                    jni::objects::JValue::Int(call.comp_end),
                    jni::objects::JValue::Float(call.caret_x),
                    jni::objects::JValue::Float(call.caret_y),
                    jni::objects::JValue::Float(call.caret_w),
                    jni::objects::JValue::Float(call.caret_h),
                    jni::objects::JValue::Int(call.input_type),
                    jni::objects::JValue::Int(call.ime_action),
                ],
            )?;
            Ok(())
        });
    }
}
