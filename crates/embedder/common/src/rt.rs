//! Process-wide tokio runtime. HTTP and module workers share it.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct RuntimeLimits {
    pub async_workers: usize,
    pub max_blocking_threads: usize,
    pub cpu_decode_permits: usize,
}

impl RuntimeLimits {
    pub fn for_host() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let mobile = cfg!(any(target_os = "ios", target_os = "android"));
        Self {
            async_workers: if mobile {
                (cores / 2).clamp(2, 4)
            } else {
                (cores / 2).clamp(4, 6)
            },
            max_blocking_threads: cores.saturating_mul(4).clamp(16, 64),
            cpu_decode_permits: cores.saturating_sub(2).clamp(2, 4),
        }
    }
}

pub struct Rt {
    pub(crate) decode_slots: std::sync::Arc<tokio::sync::Semaphore>,
    runtime: tokio::runtime::Runtime,
}

impl Rt {
    fn create() -> Result<Self, String> {
        let limits = RuntimeLimits::for_host();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(limits.async_workers)
            .max_blocking_threads(limits.max_blocking_threads)
            .thread_keep_alive(std::time::Duration::from_secs(15))
            .enable_all()
            .thread_name("rt")
            .on_thread_start(|| crate::task_runner::ThreadRole::Background.apply())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            runtime,
            decode_slots: std::sync::Arc::new(tokio::sync::Semaphore::new(
                limits.cpu_decode_permits,
            )),
        })
    }

    pub fn handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }
}

pub fn rt() -> Result<&'static Rt, String> {
    static RT: OnceLock<Result<Rt, String>> = OnceLock::new();
    match RT.get_or_init(Rt::create) {
        Ok(rt) => Ok(rt),
        Err(message) => Err(message.clone()),
    }
}

pub fn handle() -> Result<tokio::runtime::Handle, String> {
    Ok(rt()?.handle())
}
