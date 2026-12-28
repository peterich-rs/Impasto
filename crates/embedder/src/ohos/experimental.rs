//! Opt-in P4 experimental HarmonyOS controls (all **OFF by default** per Section 7.4):
//! - `IMPASTO_OHOS_EXPERIMENTAL_OPENGTX=1` (or Want `impastoExperimentalOpenGtx=1`): dynamically
//!   loads HMS `libopengtx.so` (`HMS_OpenGTX_*`) for A/B frame-pacing & power comparison.
//! - `IMPASTO_OHOS_EXPERIMENTAL_LITTLE_CORE_AFFINITY=1` (or Want `impastoLittleCoreAffinity=1`):
//!   pins non-UI background threads to efficiency/little CPU cores discovered from `sysfs`
//!   `cpuinfo_max_freq` instead of relying solely on `OH_QoS_SetThreadQoS`.

#[cfg(target_env = "ohos")]
use std::ffi::{CString, c_char, c_void};
#[cfg(target_env = "ohos")]
use std::sync::OnceLock;

/// Parses efficiency (non-max-frequency) core indices from `(cpu_id, max_freq_khz)` pairs.
pub fn select_little_cores(cpu_freqs: &[(usize, u64)]) -> Vec<usize> {
    if cpu_freqs.len() < 2 {
        return Vec::new();
    }
    let Some(&max_freq) = cpu_freqs.iter().map(|(_, f)| f).max() else {
        return Vec::new();
    };
    let Some(&min_freq) = cpu_freqs.iter().map(|(_, f)| f).min() else {
        return Vec::new();
    };
    if max_freq == min_freq {
        return Vec::new();
    }
    cpu_freqs
        .iter()
        .filter(|(_, f)| *f == min_freq)
        .map(|(cpu, _)| *cpu)
        .collect()
}

#[cfg(target_env = "ohos")]
mod runtime {
    use super::*;

    /// Discovers efficiency cores via `/sys/devices/system/cpu/cpu*/cpufreq/cpuinfo_max_freq`
    /// and pins the current thread via `sched_setaffinity`.
    pub(crate) fn pin_current_thread_to_little_cores() -> usize {
        let mut freqs = Vec::new();
        for cpu in 0..32usize {
            let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq");
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Ok(khz) = text.trim().parse::<u64>() {
                freqs.push((cpu, khz));
            }
        }
        let little = select_little_cores(&freqs);
        if little.is_empty() {
            return 0;
        }
        // SAFETY: zeroed `libc::cpu_set_t` populated with valid CPU indices `< CPU_SETSIZE`.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            libc::CPU_ZERO(&mut set);
            for &cpu in &little {
                if cpu < 1024 {
                    libc::CPU_SET(cpu, &mut set);
                }
            }
            let rc = libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set);
            if rc == 0 {
                tracing::info!(
                    target: "impasto::shell",
                    cores = ?little,
                    "pinned experimental worker thread to efficiency cores"
                );
                little.len()
            } else {
                0
            }
        }
    }

    // ---- HMS OpenGTX (`libopengtx.so`) ----

    #[repr(C)]
    struct OpenGtxConfigDescription {
        mode: i32,
        target_fps: i32,
        package_name: *mut c_char,
        app_version: *mut c_char,
        engine_type: i32,
        engine_version: *mut c_char,
        game_type: i32,
        picture_quality_max_level: i32,
        resolution_max_value: i32,
        game_main_thread_id: i32,
        game_render_thread_id: i32,
        game_key_thread_ids: [i32; 5],
        vulkan_support: bool,
    }

    const OPENGTX_ADAPTIVE_MODE: i32 = 0x0100;
    const OPENGTX_OTHERS_ENGINE: i32 = 100;

    struct OpenGtxApi {
        _lib: libloading::Library,
        create_context: unsafe extern "C" fn(*const c_void) -> *mut c_void,
        set_configuration:
            unsafe extern "C" fn(*mut c_void, *const OpenGtxConfigDescription) -> i32,
        activate: unsafe extern "C" fn(*mut c_void) -> i32,
        deactivate: unsafe extern "C" fn(*mut c_void) -> i32,
        destroy_context: unsafe extern "C" fn(*mut *mut c_void) -> i32,
    }

    // SAFETY: Immutable function pointers from loaded HMS `libopengtx.so`.
    unsafe impl Send for OpenGtxApi {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for OpenGtxApi {}

    fn opengtx_api() -> Option<&'static OpenGtxApi> {
        static API: OnceLock<Option<OpenGtxApi>> = OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: `libopengtx.so` is an optional HMS library loaded dynamically only when opted in.
            unsafe {
                let lib = libloading::Library::new("libopengtx.so").ok()?;
                Some(OpenGtxApi {
                    create_context: *lib
                        .get::<unsafe extern "C" fn(*const c_void) -> *mut c_void>(
                            b"HMS_OpenGTX_CreateContext\0",
                        )
                        .ok()?,
                    set_configuration:
                        *lib.get::<unsafe extern "C" fn(
                            *mut c_void,
                            *const OpenGtxConfigDescription,
                        ) -> i32>(b"HMS_OpenGTX_SetConfiguration\0")
                            .ok()?,
                    activate: *lib
                        .get::<unsafe extern "C" fn(*mut c_void) -> i32>(b"HMS_OpenGTX_Activate\0")
                        .ok()?,
                    deactivate: *lib
                        .get::<unsafe extern "C" fn(*mut c_void) -> i32>(
                            b"HMS_OpenGTX_Deactivate\0",
                        )
                        .ok()?,
                    destroy_context: *lib
                        .get::<unsafe extern "C" fn(*mut *mut c_void) -> i32>(
                            b"HMS_OpenGTX_DestroyContext\0",
                        )
                        .ok()?,
                    _lib: lib,
                })
            }
        })
        .as_ref()
    }

    /// RAII guard for an opt-in experimental HMS `OpenGTX` session.
    pub(crate) struct ExperimentalOpenGtxSession {
        ctx: *mut c_void,
    }

    // SAFETY: Owned exclusively by `OhosHost` and destroyed once on drop.
    unsafe impl Send for ExperimentalOpenGtxSession {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for ExperimentalOpenGtxSession {}

    impl ExperimentalOpenGtxSession {
        pub(crate) fn try_start(target_fps: i32, vulkan_support: bool) -> Option<Self> {
            let api = opengtx_api()?;
            // SAFETY: `CreateContext` accepts a null device info callback.
            let mut ctx = unsafe { (api.create_context)(std::ptr::null()) };
            if ctx.is_null() {
                tracing::warn!(
                    target: "impasto::shell",
                    "experimental HMS_OpenGTX_CreateContext returned null"
                );
                return None;
            }
            let pkg = CString::new("dev.impasto.app").ok()?;
            let ver = CString::new("1.0.0").ok()?;
            let eng = CString::new("impasto").ok()?;
            let tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
            let cfg = OpenGtxConfigDescription {
                mode: OPENGTX_ADAPTIVE_MODE,
                target_fps: target_fps.clamp(30, 144),
                package_name: pkg.as_ptr().cast_mut(),
                app_version: ver.as_ptr().cast_mut(),
                engine_type: OPENGTX_OTHERS_ENGINE,
                engine_version: eng.as_ptr().cast_mut(),
                game_type: 100,
                picture_quality_max_level: 1,
                resolution_max_value: 1080,
                game_main_thread_id: tid,
                game_render_thread_id: tid,
                game_key_thread_ids: [0; 5],
                vulkan_support,
            };
            let cfg_rc = unsafe { (api.set_configuration)(ctx, &cfg) };
            let act_rc = if cfg_rc == 0 {
                unsafe { (api.activate)(ctx) }
            } else {
                cfg_rc
            };
            if act_rc != 0 {
                tracing::warn!(
                    target: "impasto::shell",
                    cfg_rc,
                    act_rc,
                    "experimental OpenGTX activation failed; continuing without OpenGTX"
                );
                unsafe {
                    let _ = (api.destroy_context)(&mut ctx);
                }
                return None;
            }
            tracing::info!(
                target: "impasto::shell",
                target_fps,
                vulkan_support,
                "activated experimental HMS OpenGTX session"
            );
            Some(Self { ctx })
        }
    }

    impl Drop for ExperimentalOpenGtxSession {
        fn drop(&mut self) {
            if !self.ctx.is_null()
                && let Some(api) = opengtx_api()
            {
                // SAFETY: `self.ctx` was created by `HMS_OpenGTX_CreateContext` above.
                unsafe {
                    let _ = (api.deactivate)(self.ctx);
                    let _ = (api.destroy_context)(&mut self.ctx);
                }
            }
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use runtime::{ExperimentalOpenGtxSession, pin_current_thread_to_little_cores};

#[cfg(test)]
mod tests {
    use super::select_little_cores;

    #[test]
    fn identifies_efficiency_cores_from_heterogeneous_frequencies() {
        let big_little = [
            (0, 1_800_000),
            (1, 1_800_000),
            (2, 1_800_000),
            (3, 1_800_000),
            (4, 2_400_000),
            (5, 2_400_000),
            (6, 2_800_000),
            (7, 2_800_000),
        ];
        assert_eq!(select_little_cores(&big_little), vec![0, 1, 2, 3]);
        assert!(select_little_cores(&[(0, 2_000_000), (1, 2_000_000)]).is_empty());
        assert!(select_little_cores(&[(0, 2_000_000)]).is_empty());
    }
}
