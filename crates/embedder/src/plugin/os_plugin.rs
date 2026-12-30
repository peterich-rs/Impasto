//! JSON messages shared by Swift and Kotlin capability plugins.

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;

use futures_core::Stream;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::plugin::os::{ChannelError, NativeChannel, NativeEventChannel, NativeEventStream};
use crate::plugin::{
    CancelToken, IntoPluginValue, Lifecycle, PluginContext, Subscription, TypedSink,
};

/// The request and event channels of one capability in a window session.
#[derive(Clone, Debug)]
pub struct NativePlugin {
    namespace: &'static str,
    requests: Option<Arc<NativeChannel>>,
    events: Option<Arc<NativeEventChannel>>,
    hosted: bool,
}

/// A failed platform operation and its wire error code.
#[derive(Clone, Debug, Deserialize)]
pub struct NativePluginError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for NativePluginError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for NativePluginError {}

impl NativePluginError {
    pub fn platform(error: impl std::fmt::Display) -> Self {
        Self {
            code: "platform".into(),
            message: error.to_string(),
        }
    }

    /// Maps the native wire error code against a package's allowlist, returning
    /// `fallback` for codes outside the package's public error contract.
    pub fn map_code(&self, allowed: &[&'static str], fallback: &'static str) -> &'static str {
        allowed
            .iter()
            .copied()
            .find(|&code| code == self.code)
            .unwrap_or(fallback)
    }

    fn host_unavailable(message: &str) -> Self {
        Self {
            code: "host-unavailable".into(),
            message: message.into(),
        }
    }

    pub fn from_channel(error: ChannelError) -> Self {
        match error {
            ChannelError::SessionClosed | ChannelError::WindowDetached => Self {
                code: "cancelled".into(),
                message: error.to_string(),
            },
            ChannelError::HostDetached => Self {
                code: "host-detached".into(),
                message: error.to_string(),
            },
            ChannelError::WindowUnavailable => Self::host_unavailable(&error.to_string()),
            ChannelError::Exhausted => Self::platform(error),
            ChannelError::Platform(message) => {
                if message.eq_ignore_ascii_case("platform window is detached") {
                    Self {
                        code: "cancelled".into(),
                        message,
                    }
                } else {
                    serde_json::from_str(&message).unwrap_or_else(|_| Self::platform(message))
                }
            }
        }
    }
}

impl NativePlugin {
    /// Binds a plugin namespace to the channels available in this context.
    pub fn new(ctx: &PluginContext, namespace: &'static str) -> Self {
        Self {
            namespace,
            requests: ctx.extension(),
            events: ctx.extension(),
            hosted: ctx.is_hosted(),
        }
    }

    /// Reports whether mocks must be rejected for this context.
    pub fn is_hosted(&self) -> bool {
        self.hosted
    }

    /// Reports whether the platform provides a native request channel.
    pub fn has_channel(&self) -> bool {
        self.requests.is_some()
    }

    /// Exchanges a JSON value with a platform plugin. A nullable C result decodes as JSON null.
    pub async fn request<T: DeserializeOwned>(
        &self,
        action: &str,
        payload: &impl Serialize,
    ) -> Result<T, NativePluginError> {
        let channel = self.requests.as_ref().ok_or_else(|| {
            NativePluginError::host_unavailable(
                "the platform plugin requires a native application host",
            )
        })?;
        let operation = format!("{}/{action}", self.namespace);
        let payload = serde_json::to_string(payload).map_err(NativePluginError::platform)?;
        let reply = channel
            .request(&operation, &payload)
            .await
            .map_err(NativePluginError::from_channel)?;
        serde_json::from_str(reply.as_deref().unwrap_or("null"))
            .map_err(NativePluginError::platform)
    }

    /// Returns whether the window lifecycle is currently suspended (`Hidden`, `Paused`, or `Detached`).
    pub fn is_suspended(ctx: &PluginContext) -> bool {
        matches!(
            ctx.lifecycle(),
            Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached
        )
    }

    /// Bridges window lifecycle changes onto `"suspend"` notifications carrying
    /// `{"id": id, "value": bool}`, ignoring transient `Inactive` transitions.
    pub fn on_suspend(&self, ctx: &PluginContext, id: u64) -> Subscription {
        let native = self.clone();
        ctx.on_lifecycle(move |state| {
            let suspended = match state {
                Lifecycle::Resumed => false,
                Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached => true,
                Lifecycle::Inactive => return,
            };
            let _ = native.notify(
                "suspend",
                &serde_json::json!({ "id": id, "value": suspended }),
            );
        })
    }

    /// Enqueues a lifecycle or release notification before returning to the caller.
    /// Native handlers reply normally; the notifier only observes dispatch errors.
    pub fn notify(&self, action: &str, payload: &impl Serialize) -> Result<(), NativePluginError> {
        let channel = self.requests.as_ref().ok_or_else(|| {
            NativePluginError::host_unavailable(
                "the platform plugin requires a native application host",
            )
        })?;
        let operation = format!("{}/{action}", self.namespace);
        let payload = serde_json::to_string(payload).map_err(NativePluginError::platform)?;
        channel
            .notify(&operation, &payload, Box::new(|_| {}))
            .map_err(NativePluginError::from_channel)
    }

    /// Subscribes to a bounded topic that carries the latest available state.
    pub async fn subscribe_latest(
        &self,
        event: &str,
    ) -> Result<NativeEventStream, NativePluginError> {
        self.subscribe_latest_with_params(event, "", 4).await
    }

    /// Subscribes to a bounded topic carrying the latest available state with custom parameters.
    pub async fn subscribe_latest_with_params(
        &self,
        event: &str,
        params: &str,
        capacity: usize,
    ) -> Result<NativeEventStream, NativePluginError> {
        self.event_channel()?
            .subscribe_latest(format!("{}/{event}", self.namespace), params, capacity)
            .await
            .map_err(NativePluginError::from_channel)
    }

    fn event_channel(&self) -> Result<&NativeEventChannel, NativePluginError> {
        self.events.as_deref().ok_or_else(|| {
            NativePluginError::host_unavailable(
                "the platform plugin requires a native event channel",
            )
        })
    }

    /// Forwards native snapshots to a JS stream, stopping promptly when the reader cancels.
    pub async fn watch<T: DeserializeOwned + IntoPluginValue + PartialEq + Clone>(
        &self,
        event: &str,
        sink: TypedSink<T>,
        cancel: CancelToken,
    ) -> Result<(), NativePluginError> {
        let mut last = None;
        Self::forward(self.subscribe_latest(event), sink, cancel, move |value| {
            if last.as_ref() == Some(value) {
                return false;
            }
            last = Some(value.clone());
            true
        })
        .await
    }

    /// Forwards every native notification, including equal consecutive payloads.
    pub async fn watch_changes<T: DeserializeOwned + IntoPluginValue>(
        &self,
        event: &str,
        sink: TypedSink<T>,
        cancel: CancelToken,
    ) -> Result<(), NativePluginError> {
        let subscription = async {
            self.event_channel()?
                .subscribe(format!("{}/{event}", self.namespace), "", 16)
                .await
                .map_err(NativePluginError::from_channel)
        };
        Self::forward(subscription, sink, cancel, |_| true).await
    }

    async fn forward<T: DeserializeOwned + IntoPluginValue>(
        subscription: impl Future<Output = Result<NativeEventStream, NativePluginError>>,
        mut sink: TypedSink<T>,
        cancel: CancelToken,
        mut should_send: impl FnMut(&T) -> bool,
    ) -> Result<(), NativePluginError> {
        let forwarding = async {
            let mut stream = pin!(subscription.await?);
            while let Some(payload) = poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                let value: T =
                    serde_json::from_str(&payload).map_err(NativePluginError::platform)?;
                if should_send(&value) && sink.send(value).await.is_err() {
                    break;
                }
            }
            Ok(())
        };
        crate::plugin::runtime::until_cancelled(forwarding, cancel)
            .await
            .unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_platform_errors_preserve_the_message_and_cancel() {
        for (channel_error, expected_message) in [
            (ChannelError::WindowDetached, "the platform window detached"),
            (
                ChannelError::SessionClosed,
                "the platform session is closed",
            ),
            (
                ChannelError::Platform("Platform window is detached".into()),
                "Platform window is detached",
            ),
            (
                ChannelError::Platform("platform window is detached".into()),
                "platform window is detached",
            ),
        ] {
            let error = NativePluginError::from_channel(channel_error);
            assert_eq!(error.code, "cancelled");
            assert_eq!(error.message, expected_message);
        }
        let unavailable = NativePluginError::from_channel(ChannelError::WindowUnavailable);
        assert_eq!(unavailable.code, "host-unavailable");
        let error = NativePluginError::from_channel(ChannelError::Platform(
            r#"{"code":"denied","message":"permission denied"}"#.into(),
        ));
        assert_eq!(error.code, "denied");
    }
}
