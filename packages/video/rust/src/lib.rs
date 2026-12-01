//! Video playback backed by the native window's media service.

use impasto::{CancelToken, PluginContext, PluginInitError, PluginRegistrar, TypedSink};
use impasto_media_session::{
    MediaError, MediaMetadata, MediaSource, PlaybackEvent, PlayerOptions, Session,
};
use serde_json::json;

use impasto::{ExternalTexture, os::NativePluginError};

#[impasto::module(name="Video", specifier="@impasto/video/native", init=from_context)]
pub struct VideoModule {
    context: PluginContext,
}

impl VideoModule {
    fn from_context(context: &PluginContext) -> Result<Self, PluginInitError> {
        Ok(Self {
            context: context.clone(),
        })
    }
}

#[impasto::export]
impl VideoModule {
    #[impasto::method(resource)]
    pub async fn create_player(
        &self,
        options: Option<PlayerOptions>,
    ) -> Result<VideoPlayer, MediaError> {
        let texture = self
            .context
            .external_textures()
            .allocate()
            .map_err(NativePluginError::platform)?;
        let session = Session::create(
            &self.context,
            "@impasto/video",
            options.unwrap_or_default(),
            Some(texture.name()),
        )
        .await?;
        Ok(VideoPlayer { session, texture })
    }
}

#[impasto::object]
pub struct VideoPlayer {
    session: Session,
    texture: ExternalTexture,
}

#[impasto::export]
impl VideoPlayer {
    pub fn texture_key(&self) -> String {
        self.texture.name().to_owned()
    }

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
    registrar.add(VideoModule::plugin());
}
