//! Native channel transport shared by the audio and video resource handles.

use impasto::os::{NativePlugin, NativePluginError};
use impasto::{
    CancelToken, ImpastoError, ImpastoType, Lifecycle, PluginContext, PluginRegistrar,
    Subscription, TypedSink,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Serialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub enum AudioFocusPolicy {
    Exclusive,
    Mix,
    Duck,
    None,
}

#[derive(Default, Serialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct PlayerOptions {
    pub focus_policy: Option<AudioFocusPolicy>,
}

#[derive(Serialize, ImpastoType)]
pub struct MediaSource {
    pub uri: String,
}

#[derive(Clone, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    pub duration_ms: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Copy, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackState {
    Idle,
    Loading,
    Ready,
    Playing,
    Paused,
    Buffering,
    Ended,
    Error,
}

#[derive(Clone, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackEvent {
    pub state: PlaybackState,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct MediaError(pub NativePluginError);

impl From<NativePluginError> for MediaError {
    fn from(error: NativePluginError) -> Self {
        Self(error)
    }
}

impl ImpastoError for MediaError {
    fn scope(&self) -> &'static str {
        "media"
    }
    fn code(&self) -> &'static str {
        match self.0.code.as_str() {
            "cancelled" => "cancelled",
            "host-unavailable" => "host-unavailable",
            "invalid-source" => "invalid-source",
            "invalid-value" => "invalid-value",
            "closed" => "closed",
            _ => "platform",
        }
    }
    fn message(&self) -> String {
        self.0.message.clone()
    }
}

pub struct Session {
    id: u64,
    native: NativePlugin,
    _lifecycle: Subscription,
}

impl Session {
    pub async fn create(
        ctx: &PluginContext,
        name: &'static str,
        options: PlayerOptions,
        texture: Option<&str>,
    ) -> Result<Self, MediaError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| NativePluginError::platform("Player identifiers exhausted"))?;
        let native = NativePlugin::new(ctx, name);
        let lifecycle = ctx.on_lifecycle({
            let native = native.clone();
            move |state| {
                let suspended = match state {
                    Lifecycle::Resumed => false,
                    Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached => true,
                    Lifecycle::Inactive => return,
                };
                let _ = native.notify("suspend", &json!({"id": id, "value": suspended}));
            }
        });
        let session = Self {
            id,
            native,
            _lifecycle: lifecycle,
        };
        session.native.request::<()>("create", &json!({"id":id, "options":options, "texture":texture,
            "suspended":matches!(ctx.lifecycle(),Lifecycle::Hidden|Lifecycle::Paused|Lifecycle::Detached)})).await?;
        Ok(session)
    }

    pub async fn command<T: DeserializeOwned>(
        &self,
        action: &str,
        value: Value,
    ) -> Result<T, MediaError> {
        Ok(self
            .native
            .request(action, &json!({"id": self.id,"value":value}))
            .await?)
    }

    pub async fn events(
        &self,
        sink: TypedSink<PlaybackEvent>,
        cancel: CancelToken,
    ) -> Result<(), MediaError> {
        Ok(self
            .native
            .watch_changes(&format!("events-{}", self.id), sink, cancel)
            .await?)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.native.notify("close", &json!({"id": self.id}));
    }
}

pub fn register(_: &mut PluginRegistrar) {}
