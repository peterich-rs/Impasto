//! Debug-only development server and file-reload helpers for iOS.

#[cfg(debug_assertions)]
use std::path::PathBuf;
#[cfg(debug_assertions)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(debug_assertions)]
use std::sync::{Arc, Mutex};

#[cfg(debug_assertions)]
use embedder::Link;

#[cfg(debug_assertions)]
static DEVELOPMENT_WINDOW: AtomicBool = AtomicBool::new(false);

#[cfg(debug_assertions)]
struct DevelopmentWindow;

#[cfg(debug_assertions)]
impl Drop for DevelopmentWindow {
    fn drop(&mut self) {
        DEVELOPMENT_WINDOW.store(false, Ordering::Release);
    }
}

#[cfg(debug_assertions)]
pub(crate) struct DevelopmentConfig {
    state: Arc<embedder::dev_channel::Development>,
    directory: PathBuf,
    id: String,
    address: Option<std::net::SocketAddrV4>,
    port: Option<u16>,
    files: bool,
    window: DevelopmentWindow,
}

#[cfg(debug_assertions)]
pub(crate) struct IosDevelopment {
    state: Arc<embedder::dev_channel::Development>,
    directory: PathBuf,
    files: bool,
    _server: Mutex<Option<embedder::dev_channel::Server>>,
    _window: DevelopmentWindow,
}

#[cfg(debug_assertions)]
impl IosDevelopment {
    pub(crate) fn serve_file(&self, link: &Link, revision: u64) {
        if self.files {
            self.state
                .serve_file(link.poster(), self.directory.clone(), revision);
        }
    }
}

#[cfg(debug_assertions)]
impl DevelopmentConfig {
    pub(crate) fn read() -> std::io::Result<Option<Self>> {
        use objc2_foundation::NSSearchPathDirectory;
        let (Ok(token), Ok(id)) = (
            std::env::var("IMPASTO_DEV_SESSION"),
            std::env::var("IMPASTO_DEV_APP_ID"),
        ) else {
            return Ok(None);
        };
        if DEVELOPMENT_WINDOW.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        let window = DevelopmentWindow;
        let caches = PathBuf::from(
            crate::bundle::sandbox_directory(NSSearchPathDirectory::CachesDirectory)
                .map_err(|error| std::io::Error::other(error.to_string()))?,
        );
        let state = embedder::dev_channel::prepare(
            token.clone(),
            &caches,
            embedder::dev_channel::Logging {
                terminal: false,
                verbose: std::env::var("IMPASTO_DEV_VERBOSE").as_deref() == Ok("1"),
            },
        )?;
        let root = caches.join("ImpastoUpdates");
        let directory = root.join(&token);
        std::fs::create_dir_all(&directory)?;
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                if entry.path() != directory && entry.file_name().len() == 64 {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let address = std::env::var("IMPASTO_DEV_ADDR")
            .ok()
            .and_then(|value| value.parse().ok());
        let port = std::env::var("IMPASTO_DEV_PORT")
            .ok()
            .and_then(|value| value.parse().ok());
        let files = std::env::var("IMPASTO_DEV_FILES").as_deref() == Ok("1");
        Ok(Some(Self {
            state,
            directory,
            id,
            address,
            port,
            files,
            window,
        }))
    }

    pub(crate) fn start(self, link: &Link) -> std::io::Result<IosDevelopment> {
        use embedder::dev_channel::Server;

        let server = if let Some(address) = self.address {
            Some(Server::connect_tcp(
                Arc::clone(&self.state),
                link.poster(),
                self.id,
                address,
            )?)
        } else if let Some(port) = self.port {
            let listen = |port| {
                Server::listen_tcp(
                    Arc::clone(&self.state),
                    link.poster(),
                    self.id.clone(),
                    port,
                )
            };
            let (server, bound) = match listen(port) {
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => listen(0)?,
                result => result?,
            };
            std::fs::write(self.directory.join("port"), bound.to_string())?;
            Some(server)
        } else {
            None
        };
        Ok(IosDevelopment {
            state: self.state,
            directory: self.directory,
            files: self.files,
            _server: Mutex::new(server),
            _window: self.window,
        })
    }
}
