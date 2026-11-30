use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
pub(super) struct Snapshot {
    pub thread_allocs: u64,
    pub thread_reallocs: u64,
    pub thread_bytes: u64,
    pub wgpu_thread_allocs: u64,
    pub wgpu_thread_reallocs: u64,
    pub wgpu_thread_bytes: u64,
    pub process_allocs: u64,
    pub process_bytes: u64,
}

impl Snapshot {
    pub fn add(self, other: Self) -> Self {
        Self {
            thread_allocs: self.thread_allocs + other.thread_allocs,
            thread_reallocs: self.thread_reallocs + other.thread_reallocs,
            thread_bytes: self.thread_bytes + other.thread_bytes,
            wgpu_thread_allocs: self.wgpu_thread_allocs + other.wgpu_thread_allocs,
            wgpu_thread_reallocs: self.wgpu_thread_reallocs + other.wgpu_thread_reallocs,
            wgpu_thread_bytes: self.wgpu_thread_bytes + other.wgpu_thread_bytes,
            process_allocs: self.process_allocs + other.process_allocs,
            process_bytes: self.process_bytes + other.process_bytes,
        }
    }

    pub fn json(self) -> Value {
        json!({
            "thread_allocs": self.thread_allocs, "thread_reallocs": self.thread_reallocs,
            "thread_bytes": self.thread_bytes, "process_allocs": self.process_allocs,
            "wgpu_thread_allocs": self.wgpu_thread_allocs,
            "wgpu_thread_reallocs": self.wgpu_thread_reallocs,
            "wgpu_thread_bytes": self.wgpu_thread_bytes,
            "outside_wgpu_thread_allocs": self.thread_allocs - self.wgpu_thread_allocs,
            "process_bytes": self.process_bytes,
        })
    }
}

#[cfg(feature = "bench-alloc")]
mod counting {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        sync::atomic::{AtomicU64, Ordering::Relaxed},
    };

    use super::Snapshot;

    static ALLOCS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    thread_local! {
        static LOCAL: Cell<Option<Snapshot>> = const { Cell::new(None) };
        static IN_WGPU: Cell<bool> = const { Cell::new(false) };
    }

    struct CountingAllocator;

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    fn record(pointer: *mut u8, bytes: usize, realloc: bool) {
        if pointer.is_null() {
            return;
        }
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(bytes as u64, Relaxed);
        let _ = LOCAL.try_with(|local| {
            let Some(mut value) = local.get() else { return };
            value.thread_allocs += u64::from(!realloc);
            value.thread_reallocs += u64::from(realloc);
            value.thread_bytes += bytes as u64;
            if IN_WGPU.try_with(Cell::get).unwrap_or(false) {
                value.wgpu_thread_allocs += u64::from(!realloc);
                value.wgpu_thread_reallocs += u64::from(realloc);
                value.wgpu_thread_bytes += bytes as u64;
            }
            local.set(Some(value));
        });
    }

    #[expect(
        unsafe_code,
        reason = "test-only probe forwards the GlobalAlloc contract to System"
    )]
    // SAFETY: All allocation operations use System and preserve its layout and pointer contract.
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: The caller supplies a valid nonzero layout.
            let pointer = unsafe { System.alloc(layout) };
            record(pointer, layout.size(), false);
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // SAFETY: The caller supplies a valid nonzero layout.
            let pointer = unsafe { System.alloc_zeroed(layout) };
            record(pointer, layout.size(), false);
            pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            // SAFETY: The caller supplies the original allocation and its layout.
            unsafe { System.dealloc(pointer, layout) };
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            // SAFETY: The caller supplies the original allocation and a valid new size.
            let pointer = unsafe { System.realloc(pointer, layout, size) };
            record(pointer, size, true);
            pointer
        }
    }

    pub(crate) fn gpu_allocations<T>(operation: impl FnOnce() -> T) -> T {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                IN_WGPU.with(|active| active.set(self.0));
            }
        }
        let _restore = Restore(IN_WGPU.with(|active| active.replace(true)));
        operation()
    }

    struct AllocScope;

    impl Drop for AllocScope {
        fn drop(&mut self) {
            LOCAL.with(|local| local.set(None));
        }
    }

    pub(in crate::tests) fn measure<T>(operation: impl FnOnce() -> T) -> (T, Option<Snapshot>) {
        LOCAL.with(|local| assert!(local.replace(Some(Snapshot::default())).is_none()));
        let scope = AllocScope;
        let before_allocs = ALLOCS.load(Relaxed);
        let before_bytes = BYTES.load(Relaxed);
        let result = operation();
        let mut value = LOCAL.with(Cell::get).unwrap();
        value.process_allocs = ALLOCS.load(Relaxed) - before_allocs;
        value.process_bytes = BYTES.load(Relaxed) - before_bytes;
        drop(scope);
        (result, Some(value))
    }
}

#[cfg(feature = "bench-alloc")]
pub(crate) use counting::gpu_allocations;
#[cfg(feature = "bench-alloc")]
pub(super) use counting::measure;

#[cfg(not(feature = "bench-alloc"))]
pub(super) fn measure<T>(operation: impl FnOnce() -> T) -> (T, Option<Snapshot>) {
    (operation(), None)
}

pub(super) fn sum(left: Option<Snapshot>, right: Option<Snapshot>) -> Option<Snapshot> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.add(right)),
        (left, right) => left.or(right),
    }
}
