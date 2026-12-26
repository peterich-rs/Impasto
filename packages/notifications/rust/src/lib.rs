//! Local notification authorization, attachment validation, and native dispatch.

use std::collections::BTreeMap;

use impasto::os::{NativePlugin, NativePluginError};
use impasto::{
    CancelToken, ImpastoError, ImpastoType, PluginContext, PluginInitError, PluginRegistrar,
    TypedSink,
};
use impasto_file_system::{Scope, resolve_path};
use impasto_permissions::{Permission, PermissionStatus};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, ImpastoError)]
#[impasto(
    scope = "notifications",
    codes(
        "permission-denied",
        "exact-alarm-denied",
        "invalid-argument",
        "outside-scope",
        "file-not-found",
        "host-unavailable",
    ),
    fallback = "platform"
)]
enum NotificationError {
    #[impasto(transparent)]
    Native(NativePluginError),
    Custom(&'static str, String),
}

impl NotificationError {
    fn new(code: &'static str, message: &str) -> Self {
        Self::Custom(code, message.to_owned())
    }
    fn invalid() -> Self {
        Self::new("invalid-argument", "Invalid notification options")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub enum NotificationImportance {
    Min,
    Low,
    Default,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub enum InterruptionLevel {
    Passive,
    Active,
    TimeSensitive,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationAttachment {
    pub path: String,
    #[serde(skip_serializing)]
    pub scope: Option<Scope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRequest {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<NotificationAttachment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interruption_level: Option<InterruptionLevel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ImpastoType)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[impasto(tag = "kind")]
pub enum NotificationTrigger {
    #[serde(rename_all = "camelCase")]
    Date {
        at_ms: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        exact: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Interval {
        every_seconds: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        repeats: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Calendar {
        #[serde(skip_serializing_if = "Option::is_none")]
        year: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        month: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        day: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        weekday: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hour: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        minute: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        second: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        repeats: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationChannel {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub importance: NotificationImportance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vibration: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lights: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_badge: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationTextInput {
    pub button_title: String,
    pub placeholder: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationAction {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication_required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_input: Option<NotificationTextInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationCategory {
    pub id: String,
    pub actions: Vec<NotificationAction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct PendingNotification {
    pub id: String,
    pub title: String,
    pub body: String,
    pub trigger: NotificationTrigger,
    #[serde(default)]
    pub data: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct NotificationResponse {
    pub notification_id: String,
    pub action_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_text: Option<String>,
    #[serde(default)]
    pub data: BTreeMap<String, String>,
    pub received_at_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct ForegroundPresentationOptions {
    pub alert: bool,
    pub sound: bool,
    pub badge: bool,
}

#[derive(Clone, Copy, Debug, Default, ImpastoType)]
pub struct NotificationPermissionRequest {
    pub alert: Option<bool>,
    pub badge: Option<bool>,
    pub sound: Option<bool>,
    pub provisional: Option<bool>,
    pub critical_alert: Option<bool>,
}

fn validate_identifier(text: &str) -> Result<(), NotificationError> {
    if !text.trim().is_empty() && text.len() <= 256 && !text.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(NotificationError::invalid())
    }
}

fn validate_trigger(trigger: &NotificationTrigger) -> Result<(), NotificationError> {
    let valid = match trigger {
        NotificationTrigger::Date { at_ms, .. } => (1..=8_640_000_000_000_000).contains(at_ms),
        NotificationTrigger::Interval {
            every_seconds,
            repeats,
        } => {
            let min = if repeats.unwrap_or(false) { 60.0 } else { 1.0 };
            (min..=31_536_000.0).contains(every_seconds)
        }
        NotificationTrigger::Calendar {
            year,
            month,
            day,
            weekday,
            hour,
            minute,
            second,
            ..
        } => {
            let fields = [
                (*year, 1, 9999),
                (*month, 1, 12),
                (*day, 1, 31),
                (*weekday, 1, 7),
                (*hour, 0, 23),
                (*minute, 0, 59),
                (*second, 0, 59),
            ];
            fields.iter().any(|(value, _, _)| value.is_some())
                && fields
                    .iter()
                    .all(|(value, low, high)| value.is_none_or(|v| (*low..=*high).contains(&v)))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(NotificationError::invalid())
    }
}

fn resolve_attachments(
    ctx: &PluginContext,
    mut request: NotificationRequest,
) -> Result<NotificationRequest, NotificationError> {
    validate_identifier(&request.id)?;
    if let Some(files) = request.attachments.take() {
        if files.len() > 16 {
            return Err(NotificationError::invalid());
        }
        let resolved = files
            .into_iter()
            .map(|item| {
                let path = resolve_path(ctx, item.scope.unwrap_or_default(), &item.path).map_err(
                    |_| {
                        NotificationError::new(
                            "outside-scope",
                            "Notification attachment is outside its scope",
                        )
                    },
                )?;
                if !path.is_file() {
                    return Err(NotificationError::new(
                        "file-not-found",
                        "Notification attachment is unavailable",
                    ));
                }
                Ok(NotificationAttachment {
                    path: path.to_string_lossy().into_owned(),
                    scope: None,
                    id: item.id,
                })
            })
            .collect::<Result<Vec<_>, NotificationError>>()?;
        request.attachments = Some(resolved);
    }
    Ok(request)
}

async fn permission(
    ctx: &PluginContext,
    capability: Permission,
    ask: bool,
) -> Result<PermissionStatus, NotificationError> {
    let result = if ask {
        impasto_permissions::ensure(ctx, capability).await
    } else {
        impasto_permissions::check(ctx, capability).await
    };
    result.map_err(|error| NotificationError::Custom("platform", error.to_string()))
}

#[impasto::module(name = "Notifications", specifier = "@impasto/notifications/native", init = init)]
struct Notifications {
    ctx: PluginContext,
    native: NativePlugin,
}

impl Notifications {
    fn init(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        Ok(Self {
            ctx: ctx.clone(),
            native: NativePlugin::new(ctx, "@impasto/notifications"),
        })
    }

    async fn submit(
        &self,
        request: NotificationRequest,
        trigger: Option<NotificationTrigger>,
    ) -> Result<(), NotificationError> {
        if !self.native.has_channel() {
            return Err(NotificationError::new(
                "host-unavailable",
                "Notifications require the native host",
            ));
        }
        if let Some(trigger) = trigger.as_ref() {
            validate_trigger(trigger)?;
        }
        validate_identifier(&request.id)?;
        let status = permission(&self.ctx, Permission::Notification, true).await?;
        if !matches!(
            status,
            PermissionStatus::Granted | PermissionStatus::Limited | PermissionStatus::Provisional
        ) {
            return Err(NotificationError::new(
                "permission-denied",
                "Notification authorization is required",
            ));
        }
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        if request.interruption_level == Some(InterruptionLevel::Critical)
            && permission(&self.ctx, Permission::CriticalAlerts, false).await?
                != PermissionStatus::Granted
        {
            return Err(NotificationError::new(
                "permission-denied",
                "Critical alert authorization is required",
            ));
        }
        #[cfg(target_os = "android")]
        if matches!(
            trigger,
            Some(NotificationTrigger::Date {
                exact: Some(true),
                ..
            })
        ) {
            let status = permission(&self.ctx, Permission::ScheduleExactAlarm, false).await?;
            if !matches!(status, PermissionStatus::Granted) {
                return Err(NotificationError::new(
                    "exact-alarm-denied",
                    "Exact alarm authorization is required",
                ));
            }
        }
        let ctx = self.ctx.clone();
        let request = self
            .ctx
            .runtime()
            .spawn_blocking(move || resolve_attachments(&ctx, request))
            .await
            .map_err(|_| {
                NotificationError::new("host-unavailable", "Attachment validation is unavailable")
            })??;
        Ok(self
            .native
            .request("submit", &json!({"request": request, "trigger": trigger}))
            .await?)
    }
}

#[impasto::export]
impl Notifications {
    pub fn is_notifications_host_available(&self) -> bool {
        self.native.is_hosted()
    }
    #[impasto::method(awaits_user)]
    pub async fn show(&self, request: NotificationRequest) -> Result<(), NotificationError> {
        self.submit(request, None).await
    }
    #[impasto::method(awaits_user)]
    pub async fn schedule(
        &self,
        request: NotificationRequest,
        trigger: NotificationTrigger,
    ) -> Result<(), NotificationError> {
        self.submit(request, Some(trigger)).await
    }
    pub async fn cancel(&self, id: String) -> Result<(), NotificationError> {
        validate_identifier(&id)?;
        Ok(self.native.request("cancel", &id).await?)
    }
    pub async fn cancel_all(&self) -> Result<(), NotificationError> {
        Ok(self.native.request("cancelAll", &()).await?)
    }
    pub async fn get_pending(&self) -> Result<Vec<PendingNotification>, NotificationError> {
        Ok(self.native.request("getPending", &()).await?)
    }
    pub async fn dismiss_delivered(&self, id: Option<String>) -> Result<(), NotificationError> {
        if let Some(id) = id.as_deref() {
            validate_identifier(id)?;
        }
        Ok(self.native.request("dismissDelivered", &id).await?)
    }
    pub async fn create_channel(
        &self,
        channel: NotificationChannel,
    ) -> Result<(), NotificationError> {
        validate_identifier(&channel.id)?;
        Ok(self.native.request("createChannel", &channel).await?)
    }
    pub async fn delete_channel(&self, id: String) -> Result<(), NotificationError> {
        validate_identifier(&id)?;
        Ok(self.native.request("deleteChannel", &id).await?)
    }
    pub async fn list_channels(&self) -> Result<Vec<NotificationChannel>, NotificationError> {
        Ok(self.native.request("listChannels", &()).await?)
    }
    pub async fn register_categories(
        &self,
        categories: Vec<NotificationCategory>,
    ) -> Result<(), NotificationError> {
        Ok(self
            .native
            .request("registerCategories", &categories)
            .await?)
    }
    pub async fn set_badge_count(&self, count: u32) -> Result<(), NotificationError> {
        Ok(self.native.request("setBadgeCount", &count).await?)
    }
    pub async fn get_badge_count(&self) -> Result<u32, NotificationError> {
        Ok(self.native.request("getBadgeCount", &()).await?)
    }
    pub async fn set_foreground_presentation(
        &self,
        options: ForegroundPresentationOptions,
    ) -> Result<(), NotificationError> {
        Ok(self
            .native
            .request("setForegroundPresentation", &options)
            .await?)
    }
    pub async fn get_initial_response(
        &self,
    ) -> Result<Option<NotificationResponse>, NotificationError> {
        Ok(self.native.request("getInitialResponse", &()).await?)
    }
    pub async fn check_permission(&self) -> Result<PermissionStatus, NotificationError> {
        permission(&self.ctx, Permission::Notification, false).await
    }
    #[impasto::method(awaits_user)]
    pub async fn request_permission(
        &self,
        options: Option<NotificationPermissionRequest>,
    ) -> Result<PermissionStatus, NotificationError> {
        let options = options.unwrap_or_default();
        let options = impasto_permissions::NotificationPermissionOptions {
            alert: options.alert,
            badge: options.badge,
            sound: options.sound,
            provisional: options.provisional,
            critical_alert: options.critical_alert,
        };
        impasto_permissions::request_notification(&self.ctx, options)
            .await
            .map_err(|error| NotificationError::Custom("platform", error.to_string()))
    }
    pub async fn watch_responses(
        &self,
        sink: TypedSink<NotificationResponse>,
        cancel: CancelToken,
    ) -> Result<(), NotificationError> {
        Ok(self.native.watch_changes("response", sink, cancel).await?)
    }
    pub async fn watch_foreground(
        &self,
        sink: TypedSink<NotificationRequest>,
        cancel: CancelToken,
    ) -> Result<(), NotificationError> {
        Ok(self
            .native
            .watch_changes("foreground", sink, cancel)
            .await?)
    }
}

/// Registers notification policies and local presentation bindings.
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(Notifications::plugin());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_repeating_intervals_and_calendar_ranges() {
        assert!(
            validate_trigger(&NotificationTrigger::Interval {
                every_seconds: 59.0,
                repeats: Some(true),
            })
            .is_err()
        );
        assert!(
            validate_trigger(&NotificationTrigger::Interval {
                every_seconds: 60.0,
                repeats: Some(true),
            })
            .is_ok()
        );
        assert!(
            validate_trigger(&NotificationTrigger::Calendar {
                year: None,
                month: Some(13),
                day: None,
                weekday: None,
                hour: None,
                minute: None,
                second: None,
                repeats: None,
                time_zone: None,
            })
            .is_err()
        );
    }
}
