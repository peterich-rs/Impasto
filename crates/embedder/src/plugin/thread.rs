//! Host CPU topology detection and cross-platform thread scheduling roles.

use std::sync::OnceLock;

/// Detected logical core counts, including performance/efficiency split when heterogeneous.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuTopology {
    /// Total logical CPUs reported by the operating system.
    pub logical_cores: usize,
    /// Performance (big/prime/P) logical cores when the host is heterogeneous.
    pub performance_cores: Option<usize>,
    /// Efficiency (little/E) logical cores when the host is heterogeneous.
    pub efficiency_cores: Option<usize>,
}

impl CpuTopology {
    /// Returns the cached CPU topology of the current host.
    pub fn current() -> Self {
        detected().summary
    }

    /// Whether the host exposes distinct performance and efficiency core clusters.
    pub const fn is_heterogeneous(self) -> bool {
        self.performance_cores.is_some() && self.efficiency_cores.is_some()
    }

    /// Number of efficiency (E) cores, if the host is heterogeneous.
    pub const fn efficiency_core_count(self) -> Option<usize> {
        self.efficiency_cores
    }

    /// Number of performance (P) cores, if the host is heterogeneous.
    pub const fn performance_core_count(self) -> Option<usize> {
        self.performance_cores
    }
}

/// Scheduling role applied once when a worker or host thread starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadRole {
    /// Frame-critical rasterization and presentation thread.
    Render,
    /// Cold-start UI bootstrap thread before platform handoff.
    UiBoot,
    /// User-visible asynchronous work (visible image decode, media frames).
    UserInitiated,
    /// General background I/O and plugin workers (shared Tokio runtime, HTTP, SQLite).
    Utility,
    /// Low-priority maintenance work (logs, cookie flush, trace export, cache cleanup).
    Background,
}

impl ThreadRole {
    /// Applies OS QoS, thread priority, I/O throttling, and (on heterogeneous Android
    /// devices for `Background`) efficiency-core affinity to the calling thread.
    pub fn apply(self) {
        apply_current_thread(self);
    }
}

/// Applies [`ThreadRole`] scheduling hints to the calling thread.
pub fn apply_thread_role(role: ThreadRole) {
    role.apply();
}

/// Returns the calling thread's Linux kernel thread ID (TID) on Android.
#[cfg(target_os = "android")]
pub fn current_tid() -> i32 {
    #[expect(unsafe_code, reason = "queries the calling thread's kernel TID")]
    unsafe extern "C" {
        fn gettid() -> i32;
    }
    #[expect(unsafe_code, reason = "queries the calling thread's kernel TID")]
    // SAFETY: `gettid` has no pointer arguments and is always safe to call.
    unsafe {
        gettid()
    }
}

/// Host callback that calls `android.os.Process.setThreadPriority(nice)` via JNI so
/// Android updates both Linux nice value and `libprocessgroup` scheduling groups.
#[cfg(target_os = "android")]
pub type AndroidPrioritySetter = fn(i32) -> bool;

#[cfg(target_os = "android")]
static ANDROID_PRIORITY_SETTER: OnceLock<AndroidPrioritySetter> = OnceLock::new();

/// Registers the Android JNI `Process.setThreadPriority` bridge once during host attach.
#[cfg(target_os = "android")]
pub fn register_android_priority_setter(setter: AndroidPrioritySetter) {
    let _ = ANDROID_PRIORITY_SETTER.set(setter);
}

#[derive(Debug)]
struct DetectedTopology {
    summary: CpuTopology,
    #[cfg(target_os = "android")]
    efficiency_cpus: Vec<usize>,
}

fn detected() -> &'static DetectedTopology {
    static TOPOLOGY: OnceLock<DetectedTopology> = OnceLock::new();
    TOPOLOGY.get_or_init(detect_topology)
}

fn available_cores() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

#[cfg(target_vendor = "apple")]
fn detect_topology() -> DetectedTopology {
    let logical = available_cores();
    let levels = sysctl_u32(c"hw.nperflevels").unwrap_or(0);
    if levels >= 2
        && let (Some(perf), Some(eff)) = (
            sysctl_u32(c"hw.perflevel0.logicalcpu").map(|v| v as usize),
            sysctl_u32(c"hw.perflevel1.logicalcpu").map(|v| v as usize),
        )
        && perf > 0
        && eff > 0
    {
        return DetectedTopology {
            summary: CpuTopology {
                logical_cores: logical.max(perf.saturating_add(eff)),
                performance_cores: Some(perf),
                efficiency_cores: Some(eff),
            },
        };
    }
    DetectedTopology {
        summary: CpuTopology {
            logical_cores: logical,
            performance_cores: None,
            efficiency_cores: None,
        },
    }
}

#[cfg(target_vendor = "apple")]
fn sysctl_u32(name: &std::ffi::CStr) -> Option<u32> {
    use std::ffi::{c_char, c_int, c_void};

    #[expect(
        unsafe_code,
        reason = "queries Apple Silicon performance level sysctls"
    )]
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> c_int;
    }

    let mut value: u32 = 0;
    let mut size = size_of::<u32>();
    #[expect(
        unsafe_code,
        reason = "queries Apple Silicon performance level sysctls"
    )]
    // SAFETY: `name` is a NUL-terminated CStr; `value` is a valid writable `u32` buffer of `size` bytes.
    let status = unsafe {
        sysctlbyname(
            name.as_ptr(),
            (&raw mut value).cast::<c_void>(),
            &raw mut size,
            std::ptr::null(),
            0,
        )
    };
    (status == 0 && size == size_of::<u32>()).then_some(value)
}

#[cfg(target_os = "android")]
fn detect_topology() -> DetectedTopology {
    let logical = available_cores();
    let cpu_ids = std::fs::read_to_string("/sys/devices/system/cpu/possible")
        .ok()
        .map(|text| parse_cpu_list(&text))
        .filter(|ids| !ids.is_empty())
        .unwrap_or_else(|| (0..logical).collect());

    let mut freqs = Vec::with_capacity(cpu_ids.len());
    for cpu in cpu_ids {
        if let Some(freq) = read_cpu_max_freq(cpu) {
            freqs.push((cpu, freq));
        }
    }

    let (summary, efficiency_cpus) = classify_cpu_frequencies(logical, &freqs);
    DetectedTopology {
        summary,
        efficiency_cpus,
    }
}

#[cfg(target_os = "android")]
fn read_cpu_max_freq(cpu: usize) -> Option<u64> {
    for leaf in ["cpuinfo_max_freq", "scaling_max_freq"] {
        let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/{leaf}");
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(freq) = text.trim().parse::<u64>()
            && freq > 0
        {
            return Some(freq);
        }
    }
    None
}

#[cfg(not(any(target_vendor = "apple", target_os = "android")))]
fn detect_topology() -> DetectedTopology {
    DetectedTopology {
        summary: CpuTopology {
            logical_cores: available_cores(),
            performance_cores: None,
            efficiency_cores: None,
        },
    }
}

/// Parses Linux sysfs CPU list syntax such as `"0-7"`, `"0-3,4-7"`, or `"0,2,4-5"`.
#[cfg_attr(
    not(any(target_os = "android", test)),
    allow(
        dead_code,
        reason = "used on Android and covered by cross-platform unit tests"
    )
)]
fn parse_cpu_list(text: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for segment in text.trim().split(',') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        if let Some((start, end)) = segment.split_once('-') {
            if let (Ok(start), Ok(end)) =
                (start.trim().parse::<usize>(), end.trim().parse::<usize>())
                && start <= end
                && end.saturating_sub(start) < 1024
            {
                cpus.extend(start..=end);
            }
        } else if let Ok(cpu) = segment.parse::<usize>() {
            cpus.push(cpu);
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    cpus
}

/// Clusters `(cpu_id, max_freq_khz)` into performance and efficiency sets.
///
/// Only reports heterogeneity when the spread between fastest and slowest core is at least 5%,
/// avoiding false splits on homogeneous or thermal-binned chips.
#[cfg_attr(
    not(any(target_os = "android", test)),
    allow(
        dead_code,
        reason = "used on Android and covered by cross-platform unit tests"
    )
)]
fn classify_cpu_frequencies(
    logical_cores: usize,
    freqs: &[(usize, u64)],
) -> (CpuTopology, Vec<usize>) {
    let logical = logical_cores.max(freqs.len()).max(1);
    let mut min_freq = u64::MAX;
    let mut max_freq = 0u64;
    for &(_, freq) in freqs {
        if freq > 0 {
            min_freq = min_freq.min(freq);
            max_freq = max_freq.max(freq);
        }
    }

    let spread_ok = max_freq > min_freq && max_freq.saturating_sub(min_freq) >= max_freq / 20;
    if !spread_ok || freqs.len() < 2 {
        return (
            CpuTopology {
                logical_cores: logical,
                performance_cores: None,
                efficiency_cores: None,
            },
            Vec::new(),
        );
    }

    let mut efficiency = Vec::new();
    let mut performance = 0usize;
    for &(cpu, freq) in freqs {
        if freq == min_freq {
            efficiency.push(cpu);
        } else if freq > min_freq {
            performance += 1;
        }
    }

    if efficiency.is_empty() || performance == 0 {
        return (
            CpuTopology {
                logical_cores: logical,
                performance_cores: None,
                efficiency_cores: None,
            },
            Vec::new(),
        );
    }

    (
        CpuTopology {
            logical_cores: logical,
            performance_cores: Some(performance),
            efficiency_cores: Some(efficiency.len()),
        },
        efficiency,
    )
}

#[cfg(target_vendor = "apple")]
fn apply_current_thread(role: ThreadRole) {
    use std::ffi::c_int;

    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    const QOS_CLASS_USER_INITIATED: u32 = 0x19;
    const QOS_CLASS_UTILITY: u32 = 0x11;
    const QOS_CLASS_BACKGROUND: u32 = 0x09;

    const IOPOL_TYPE_DISK: c_int = 0;
    const IOPOL_SCOPE_THREAD: c_int = 1;
    const IOPOL_THROTTLE: c_int = 3;

    #[expect(unsafe_code, reason = "sets QoS and disk I/O policy on Apple threads")]
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: c_int) -> c_int;
        fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
    }

    let class = match role {
        ThreadRole::Render | ThreadRole::UiBoot => QOS_CLASS_USER_INTERACTIVE,
        ThreadRole::UserInitiated => QOS_CLASS_USER_INITIATED,
        ThreadRole::Utility => QOS_CLASS_UTILITY,
        ThreadRole::Background => QOS_CLASS_BACKGROUND,
    };

    #[expect(unsafe_code, reason = "sets the QoS of the calling Apple thread")]
    // SAFETY: `class` is a documented Darwin `qos_class_t` value and relative priority `0` is valid.
    let status = unsafe { pthread_set_qos_class_self_np(class, 0) };
    if status != 0 {
        tracing::debug!(?role, status, "could not set Apple thread QoS");
    }

    if matches!(role, ThreadRole::Background) {
        #[expect(
            unsafe_code,
            reason = "throttles disk I/O for low-priority Apple background threads"
        )]
        // SAFETY: All three arguments are valid `<sys/resource.h>` constants scoping disk I/O to this thread.
        let io_status =
            unsafe { setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE) };
        if io_status != 0 {
            tracing::debug!(
                ?role,
                status = io_status,
                "could not set Apple thread I/O policy"
            );
        }
    }
}

#[cfg(target_os = "android")]
fn apply_current_thread(role: ThreadRole) {
    use std::ffi::c_int;

    const PRIO_PROCESS: c_int = 0;
    const THREAD_PRIORITY_DISPLAY: c_int = -4;
    const THREAD_PRIORITY_DEFAULT: c_int = 0;
    const THREAD_PRIORITY_UTILITY: c_int = 4;
    const THREAD_PRIORITY_BACKGROUND: c_int = 10;

    #[expect(
        unsafe_code,
        reason = "sets Linux thread priority and CPU affinity on Android"
    )]
    unsafe extern "C" {
        fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
        fn sched_setaffinity(pid: i32, cpusetsize: usize, mask: *const usize) -> c_int;
    }

    let (nice, use_process_bridge) = match role {
        ThreadRole::Render | ThreadRole::UiBoot => (THREAD_PRIORITY_DISPLAY, true),
        ThreadRole::UserInitiated => (THREAD_PRIORITY_DEFAULT, false),
        ThreadRole::Utility => (THREAD_PRIORITY_UTILITY, false),
        ThreadRole::Background => (THREAD_PRIORITY_BACKGROUND, true),
    };

    let bridged = use_process_bridge
        && ANDROID_PRIORITY_SETTER
            .get()
            .is_some_and(|setter| setter(nice));

    if !bridged {
        #[expect(
            unsafe_code,
            reason = "sets nice priority of the calling Android thread"
        )]
        // SAFETY: `PRIO_PROCESS` with `who = 0` addresses the calling Linux thread.
        let status = unsafe { setpriority(PRIO_PROCESS, 0, nice) };
        if status != 0 {
            tracing::debug!(
                ?role,
                nice,
                error = %std::io::Error::last_os_error(),
                "could not set Android thread priority"
            );
        }
    }

    if matches!(role, ThreadRole::Background) {
        let cpus = &detected().efficiency_cpus;
        if let Some(mask) = build_cpu_mask(cpus) {
            #[expect(
                unsafe_code,
                reason = "guides Android background threads onto efficiency cores"
            )]
            // SAFETY: `pid = 0` targets the calling thread; `mask` is a valid aligned bitset of `size_of_val(&mask)` bytes.
            let status = unsafe { sched_setaffinity(0, size_of_val(&mask), mask.as_ptr()) };
            if status != 0 {
                tracing::debug!(
                    ?role,
                    error = %std::io::Error::last_os_error(),
                    "could not set Android efficiency-core affinity"
                );
            }
        }
    }
}

#[cfg_attr(
    not(any(target_os = "android", test)),
    allow(
        dead_code,
        reason = "used on Android and covered by cross-platform unit tests"
    )
)]
const CPU_SET_WORDS: usize = 1024 / (usize::BITS as usize);

#[cfg_attr(
    not(any(target_os = "android", test)),
    allow(
        dead_code,
        reason = "used on Android and covered by cross-platform unit tests"
    )
)]
fn build_cpu_mask(cpus: &[usize]) -> Option<[usize; CPU_SET_WORDS]> {
    let bits_per_word = usize::BITS as usize;
    let mut mask = [0usize; CPU_SET_WORDS];
    let mut any = false;
    for &cpu in cpus {
        let word = cpu / bits_per_word;
        if let Some(slot) = mask.get_mut(word) {
            *slot |= 1usize << (cpu % bits_per_word);
            any = true;
        }
    }
    any.then_some(mask)
}

#[cfg(target_env = "ohos")]
fn apply_current_thread(role: ThreadRole) {
    // OpenHarmony NDK <qos/qos.h> QoS_Level enum values (@since 12).
    const QOS_BACKGROUND: std::ffi::c_int = 0;
    const QOS_UTILITY: std::ffi::c_int = 1;
    const QOS_USER_INITIATED: std::ffi::c_int = 3;
    const QOS_USER_INTERACTIVE: std::ffi::c_int = 5;

    type SetThreadQosFn = unsafe extern "C" fn(std::ffi::c_int) -> std::ffi::c_int;

    #[cfg(feature = "host")]
    {
        struct QosApi {
            _lib: libloading::Library,
            set_thread_qos: SetThreadQosFn,
        }
        static QOS_API: OnceLock<Option<QosApi>> = OnceLock::new();
        let api = QOS_API.get_or_init(|| {
            #[expect(unsafe_code, reason = "dynamically loads OHOS system libqos.so")]
            // SAFETY: `libqos.so` is an OpenHarmony NDK system library kept alive in `QOS_API`.
            unsafe {
                let lib = libloading::Library::new("libqos.so").ok()?;
                let set_thread_qos = *lib.get::<SetThreadQosFn>(b"OH_QoS_SetThreadQoS\0").ok()?;
                Some(QosApi {
                    _lib: lib,
                    set_thread_qos,
                })
            }
        });
        let Some(api) = api.as_ref() else {
            return;
        };
        let level = match role {
            ThreadRole::Render | ThreadRole::UiBoot => QOS_USER_INTERACTIVE,
            ThreadRole::UserInitiated => QOS_USER_INITIATED,
            ThreadRole::Utility => QOS_UTILITY,
            ThreadRole::Background => QOS_BACKGROUND,
        };
        #[expect(
            unsafe_code,
            reason = "sets OpenHarmony QoS level on the calling thread"
        )]
        // SAFETY: `level` is a valid `QoS_Level` discriminant defined by `<qos/qos.h>`.
        let status = unsafe { (api.set_thread_qos)(level) };
        if status != 0 {
            tracing::debug!(?role, status, "could not set OHOS thread QoS");
        }
    }
    #[cfg(not(feature = "host"))]
    {
        let _ = (
            role,
            QOS_BACKGROUND,
            QOS_UTILITY,
            QOS_USER_INITIATED,
            QOS_USER_INTERACTIVE,
        );
    }
}

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
fn apply_current_thread(_role: ThreadRole) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_cpu_lists() {
        assert_eq!(parse_cpu_list("0-7\n"), vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(parse_cpu_list("0-3,6-7"), vec![0, 1, 2, 3, 6, 7]);
        assert_eq!(parse_cpu_list("0,2,2,4-5"), vec![0, 2, 4, 5]);
        assert!(parse_cpu_list("").is_empty());
    }

    #[test]
    fn classifies_heterogeneous_and_homogeneous_android_socs() {
        // 1+3+4 SoC: 4 efficiency cores at 1.8GHz, 3 mid at 2.6GHz, 1 prime at 3.2GHz.
        let freqs = [
            (0, 1_800_000),
            (1, 1_800_000),
            (2, 1_800_000),
            (3, 1_800_000),
            (4, 2_600_000),
            (5, 2_600_000),
            (6, 2_600_000),
            (7, 3_200_000),
        ];
        let (topo, eff) = classify_cpu_frequencies(8, &freqs);
        assert!(topo.is_heterogeneous());
        assert_eq!(topo.logical_cores, 8);
        assert_eq!(topo.performance_cores, Some(4));
        assert_eq!(topo.efficiency_cores, Some(4));
        assert_eq!(eff, vec![0, 1, 2, 3]);

        // Homogeneous 8-core chip.
        let flat: Vec<_> = (0..8).map(|cpu| (cpu, 2_400_000)).collect();
        let (topo, eff) = classify_cpu_frequencies(8, &flat);
        assert!(!topo.is_heterogeneous());
        assert_eq!(topo.performance_cores, None);
        assert_eq!(topo.efficiency_cores, None);
        assert!(eff.is_empty());

        // Tiny frequency binning difference (<5%) is treated as homogeneous.
        let binned = [(0, 2_900_000), (1, 3_000_000)];
        let (topo, eff) = classify_cpu_frequencies(2, &binned);
        assert!(!topo.is_heterogeneous());
        assert!(eff.is_empty());
    }

    #[test]
    fn builds_cpu_affinity_mask() {
        assert!(build_cpu_mask(&[]).is_none());
        let mask = build_cpu_mask(&[0, 1, 3]).expect("non-empty mask");
        assert_eq!(mask[0], 0b1011);
    }

    #[test]
    fn current_topology_is_valid() {
        let topo = CpuTopology::current();
        assert!(topo.logical_cores >= 1);
        if let (Some(p), Some(e)) = (topo.performance_cores, topo.efficiency_cores) {
            assert!(p >= 1 && e >= 1);
            assert!(topo.logical_cores >= p + e);
        }
    }
}
