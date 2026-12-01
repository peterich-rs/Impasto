//! Audio playback backed by the native window's media service.

use impasto::{CancelToken, PluginContext, PluginInitError, PluginRegistrar, TypedSink};
use impasto_media_session::{
    MediaError, MediaMetadata, MediaSource, PlaybackEvent, PlayerOptions, Session,
};
use serde_json::json;

use impasto::{ImpastoType, os::NativePlugin};
use serde::Serialize;

#[derive(ImpastoType, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSessionConfig {
    pub category: String,
    pub mix_with_others: Option<bool>,
    pub duck_others: Option<bool>,
}

#[impasto::module(name="Audio", specifier="@impasto/audio/native", init=from_context)]
pub struct AudioModule {
    context: PluginContext,
}

impl AudioModule {
    fn from_context(context: &PluginContext) -> Result<Self, PluginInitError> {
        Ok(Self {
            context: context.clone(),
        })
    }
}

#[impasto::export]
impl AudioModule {
    #[impasto::method(resource)]
    pub async fn create_player(
        &self,
        options: Option<PlayerOptions>,
    ) -> Result<AudioPlayer, MediaError> {
        let session = Session::create(
            &self.context,
            "@impasto/audio",
            options.unwrap_or_default(),
            None,
        )
        .await?;
        Ok(AudioPlayer { session })
    }

    pub async fn configure_session(&self, config: AudioSessionConfig) -> Result<(), MediaError> {
        Ok(NativePlugin::new(&self.context, "@impasto/audio")
            .request("configure", &config)
            .await?)
    }
}

#[impasto::object]
pub struct AudioPlayer {
    session: Session,
}

#[impasto::export]
impl AudioPlayer {
    pub async fn set_source(&self, source: MediaSource) -> Result<MediaMetadata, MediaError> {
        self.session.command("source", json!(source)).await
    }

    pub async fn play(&self) -> Result<(), MediaError> {
        self.session.command("play", json!(null)).await
    }

    pub async fn pause(&self) -> Result<(), MediaError> {
        self.session.command("pause", json!(null)).await
    }

    pub async fn seek(&self, position_ms: u64) -> Result<(), MediaError> {
        self.session.command("seek", json!(position_ms)).await
    }

    pub async fn set_volume(&self, volume: f32) -> Result<(), MediaError> {
        self.session.command("volume", json!(volume)).await
    }

    pub async fn set_rate(&self, rate: f32) -> Result<(), MediaError> {
        self.session.command("rate", json!(rate)).await
    }

    pub async fn set_looping(&self, looping: bool) -> Result<(), MediaError> {
        self.session.command("loop", json!(looping)).await
    }

    pub async fn watch_events(
        &self,
        sink: TypedSink<PlaybackEvent>,
        cancel: CancelToken,
    ) -> Result<(), MediaError> {
        self.session.events(sink, cancel).await
    }
}

pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(AudioModule::plugin());
}
