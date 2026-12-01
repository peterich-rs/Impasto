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

#[cfg(test)]
mod tests {
    use super::*;
    use impasto::os::NativeChannel;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::task::{Context, Poll, Waker};

    fn ready<T>(future: impl Future<Output = T>) -> T {
        let mut future = pin!(future);
        let Poll::Ready(result) = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("the in-process native reply should have completed");
        };
        result
    }

    #[test]
    fn two_player_resources_receive_ordered_lifecycle_and_independent_release() {
        let ctx = PluginContext::default();
        let channel = Arc::new(OnceLock::<NativeChannel>::new());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let endpoint = NativeChannel::new({
            let calls = Arc::clone(&calls);
            let channel = Arc::downgrade(&channel);
            move |request, operation, payload| {
                let json: Value = serde_json::from_str(payload).unwrap();
                calls.lock().unwrap().push((operation.to_owned(), json));
                channel
                    .upgrade()
                    .unwrap()
                    .get()
                    .unwrap()
                    .complete(request, Ok(None))
            }
        });
        assert!(channel.set(endpoint.clone()).is_ok());
        ctx.insert_extension(endpoint);
        let audio = ready(Session::create(
            &ctx,
            "@impasto/audio",
            PlayerOptions::default(),
            None,
        ))
        .unwrap();
        let video = ready(Session::create(
            &ctx,
            "@impasto/video",
            PlayerOptions {
                focus_policy: Some(AudioFocusPolicy::None),
            },
            Some("video"),
        ))
        .unwrap();
        assert_ne!(audio.id, video.id);
        ctx.dispatch_lifecycle(Lifecycle::Paused);
        ready(audio.command::<()>("pause", Value::Null)).unwrap();
        drop(video);
        ctx.dispatch_lifecycle(Lifecycle::Resumed);
        drop(audio);
        let calls = calls.lock().unwrap();
        assert_eq!(calls[1].1["options"]["focusPolicy"], "none");
        let audio: Vec<_> = calls
            .iter()
            .filter(|(name, _)| name.starts_with("@impasto/audio/"))
            .map(|(name, data)| (name.as_str(), data["value"].as_bool()))
            .collect();
        assert_eq!(
            audio,
            [
                ("@impasto/audio/create", None),
                ("@impasto/audio/suspend", Some(true)),
                ("@impasto/audio/pause", None),
                ("@impasto/audio/suspend", Some(false)),
                ("@impasto/audio/close", None)
            ]
        );
        let video: Vec<_> = calls
            .iter()
            .filter(|(name, _)| name.starts_with("@impasto/video/"))
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            video,
            [
                "@impasto/video/create",
                "@impasto/video/suspend",
                "@impasto/video/close"
            ]
        );
    }
}
