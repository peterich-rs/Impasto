//! `embedder::EngineLauncher` implementation bridging OS shells to `impasto-engine::host`.

use std::sync::Arc;

use embedder::{
    BootError, DropWait as EmbedderDropWait, EngineLauncher, HostLinkHandle, Link as EmbedderLink,
    PlatformBoot, PlatformCommand, PlatformCommandSink, Poster as EmbedderPoster, SurfaceDropWait,
    SurfaceId, WorkerPool,
};

use crate::host::{
    Boot, Command, DiagnosticsStore, DropWait, Launch, Link, Poster, start_async_with_exit,
};
use crate::session::{ProgramLoader, SessionFactory, shared};

struct PosterSink(Poster);

pub(crate) fn embedder_poster(poster: Poster) -> EmbedderPoster {
    EmbedderPoster::new(Arc::new(PosterSink(poster)))
}

impl PlatformCommandSink for PosterSink {
    fn post(&self, command: PlatformCommand) {
        self.0.post(Command::from(command));
    }

    fn post_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        self.0.post_batch(commands.map(Command::from));
    }

    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool {
        self.0.post_development(Command::from(command))
    }
}

struct DropWaitAdapter(DropWait);

impl SurfaceDropWait for DropWaitAdapter {
    fn wait(self: Box<Self>, id: SurfaceId) {
        self.0.wait(id);
    }
}

struct LinkAdapter {
    link: Link,
    poster: EmbedderPoster,
}

impl LinkAdapter {
    fn new(link: Link) -> Self {
        let poster = embedder_poster(link.poster());
        Self { link, poster }
    }
}

impl HostLinkHandle for LinkAdapter {
    fn poster(&self) -> EmbedderPoster {
        self.poster.clone()
    }

    fn post(&self, command: PlatformCommand) {
        self.link.post(Command::from(command));
    }

    fn post_batch(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        self.link.post_batch(commands.map(Command::from));
    }

    fn begin_destroy(&self, id: SurfaceId) {
        self.link.begin_destroy(id);
    }

    fn poll_dropped(&self, id: SurfaceId) -> bool {
        self.link.poll_dropped(id)
    }

    fn drop_wait(&self) -> EmbedderDropWait {
        EmbedderDropWait::new(Box::new(DropWaitAdapter(self.link.drop_wait())))
    }

    fn request_shutdown(&self) {
        self.link.request_shutdown();
    }

    fn shutdown_and_join(&self) -> Result<(), BootError> {
        self.link.shutdown_and_join()
    }
}

/// Engine host launcher parameterized by a language [`ProgramLoader`].
pub struct HostEngineLauncher {
    loader: Arc<dyn ProgramLoader>,
}

impl HostEngineLauncher {
    pub fn new(loader: Arc<dyn ProgramLoader>) -> Self {
        Self { loader }
    }

    /// Registers this launcher as the process-wide `impasto-embedder` engine launcher.
    pub fn install(loader: Arc<dyn ProgramLoader>) {
        let _ = embedder::install_engine_launcher(Arc::new(Self::new(loader)));
    }
}

impl EngineLauncher for HostEngineLauncher {
    fn default_sans_font(&self) -> &'static [u8] {
        crate::raster::DEFAULT_SANS_FONT
    }

    fn start_async_with_exit(
        &self,
        worker_pool: WorkerPool,
        prepare: Box<dyn FnOnce() -> Result<PlatformBoot, BootError> + Send>,
        on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>,
        on_exit: Box<dyn FnOnce(Result<(), BootError>) + Send>,
    ) -> Result<EmbedderLink, BootError> {
        let loader = Arc::clone(&self.loader);
        let link = start_async_with_exit(
            worker_pool,
            move || {
                let platform = prepare()?;
                Ok(into_host_boot(platform, loader))
            },
            on_ready,
            on_exit,
        )?;
        Ok(EmbedderLink::new(Box::new(LinkAdapter::new(link))))
    }
}

fn into_host_boot(platform: PlatformBoot, loader: Arc<dyn ProgramLoader>) -> Boot {
    let program = platform.program;
    let factory: SessionFactory = Box::new(move |open, config| loader.open(&program, open, config));
    let launch = if platform.dedicated_ui {
        Launch::Session(factory)
    } else {
        #[expect(
            unsafe_code,
            reason = "ProgramLoader opens a self-contained session safe to migrate to the platform queue"
        )]
        // SAFETY: ProgramLoader sessions keep all non-Send state within their ownership graph
        // and quiesce their runtime before migrating to the platform thread.
        unsafe {
            Launch::migrating(factory)
        }
    };
    let raster_options = platform.raster_options;
    let pipeline_cache_dir = platform.pipeline_cache_dir;
    let on_raster_thread_start = platform.on_raster_thread_start;
    let open_raster = Box::new(move |fonts| {
        if let Some(hook) = on_raster_thread_start {
            hook();
        }
        let mut raster = crate::raster::Rasterizer::create(raster_options, fonts)?;
        if let Some(dir) = pipeline_cache_dir {
            #[expect(
                unsafe_code,
                reason = "platform host guarantees pipeline_cache_dir is an app-private writable directory"
            )]
            // SAFETY: OS shell provides an app-private cache directory for the pipeline cache.
            unsafe {
                raster.set_pipeline_cache_directory(dir);
            }
        }
        Ok(raster)
    });
    Boot {
        font_family: platform.font_family,
        launch,
        services: platform.services,
        vsync: platform.vsync,
        decoder: platform.decoder,
        modules: Vec::new(),
        plugins: platform.plugins,
        plugin_services: platform.plugin_services,
        platform_runner: platform.platform_runner,
        launch_url: shared(platform.initial_url),
        open_raster,
        open_surface: platform.open_surface,
        dump_list: platform.dump_list,
        inspect: platform.inspect,
        devtools: platform
            .enable_devtools
            .then(|| Arc::new(DiagnosticsStore::new())),
        devtools_source_map: platform.devtools_source_map,
        inspect_dir: platform.inspect_dir,
        config: platform.config,
    }
}
