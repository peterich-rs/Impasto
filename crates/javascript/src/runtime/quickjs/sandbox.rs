//! QuickJS heap allocation and exhaustion tracking.

use std::ptr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicPtr, Ordering},
};

use rquickjs::{allocator::Allocator, qjs};

pub(super) fn gc_threshold_ceiling(limit: usize) -> usize {
    if limit == 0 {
        usize::MAX
    } else {
        limit - limit.div_ceil(8)
    }
}

pub(super) fn initial_gc_threshold(limit: usize) -> usize {
    (limit / 8)
        .clamp(256 << 10, 4 << 20)
        .min(gc_threshold_ceiling(limit))
}

pub(super) fn clamped_threshold_for_auto(
    current: usize,
    limit: usize,
    last_clamped: usize,
) -> Option<usize> {
    if limit == 0 {
        return None;
    }
    let ceiling = gc_threshold_ceiling(limit);
    if current <= ceiling || current == last_clamped {
        return None;
    }
    // QuickJS sets auto-GC threshold to 1.5x live malloc_size.
    let estimated_live = (current / 3).saturating_mul(2);
    let target = if estimated_live < ceiling {
        ceiling
    } else {
        let headroom = limit.saturating_sub(estimated_live);
        estimated_live
            .saturating_add((headroom / 2).max(1))
            .min(limit.saturating_sub(1))
    };
    (target < current).then_some(target)
}

/// The VM's allocator: enforces the heap limit itself and records a refused
/// allocation. QuickJS reports running out in several ways (an
/// `InternalError`, a `null` exception when even that cannot be allocated,
/// or an exception the app catches), so the record, not the error, tells
/// that the heap is full.
///
/// It allocates as QuickJS does without one (the system's `malloc`, sizes
/// from the allocator): no header per allocation, many of which are a few
/// dozen bytes. WebAssembly has no such `malloc`; it uses Rust's.
pub(crate) struct HeapAllocator {
    /// Bytes allocated, as `usable_size` counts them.
    used: usize,
    /// Most bytes allocated at once (0: no limit).
    limit: usize,
    /// Allocation byte threshold above which automatic GC clamping re-checks.
    next_clamp_bytes: usize,
    /// True after deallocation frees blocks (such as during an in-turn `JS_RunGC`).
    check_gc_threshold: bool,
    last_clamped: usize,
    exhausted: Arc<AtomicBool>,
    suppress_exhausted: Arc<AtomicBool>,
    rt: Arc<AtomicPtr<qjs::JSRuntime>>,
    #[cfg(target_arch = "wasm32")]
    inner: rquickjs::allocator::RustAllocator,
}

impl HeapAllocator {
    /// An allocator of at most `limit` bytes (0: no limit), its exhaustion flags, and runtime slot.
    pub(crate) fn new(
        limit: usize,
    ) -> (
        Self,
        Arc<AtomicBool>,
        Arc<AtomicBool>,
        Arc<AtomicPtr<qjs::JSRuntime>>,
    ) {
        let exhausted = Arc::new(AtomicBool::new(false));
        let suppress_exhausted = Arc::new(AtomicBool::new(false));
        let rt = Arc::new(AtomicPtr::new(ptr::null_mut()));
        let allocator = Self {
            used: 0,
            limit,
            next_clamp_bytes: gc_threshold_ceiling(limit),
            check_gc_threshold: false,
            last_clamped: initial_gc_threshold(limit),
            exhausted: Arc::clone(&exhausted),
            suppress_exhausted: Arc::clone(&suppress_exhausted),
            rt: Arc::clone(&rt),
            #[cfg(target_arch = "wasm32")]
            inner: rquickjs::allocator::RustAllocator,
        };
        (allocator, exhausted, suppress_exhausted, rt)
    }

    fn record_exhausted(&self) {
        if !self.suppress_exhausted.load(Ordering::Relaxed) {
            self.exhausted.store(true, Ordering::Relaxed);
        }
    }

    #[expect(
        unsafe_code,
        reason = "Vm::close clears rt before teardown; allocator calls run on the owning thread"
    )]
    fn clamp_rt(&mut self) {
        let rt = self.rt.load(Ordering::Relaxed);
        if rt.is_null() {
            return;
        }
        // SAFETY: `Vm::close` clears `rt` before teardown; allocator calls run on the owning thread.
        let current = usize::try_from(unsafe { qjs::JS_GetGCThreshold(rt) }).unwrap_or(usize::MAX);
        if let Some(target) = clamped_threshold_for_auto(current, self.limit, self.last_clamped)
            && let Ok(raw_target) = qjs::size_t::try_from(target)
        {
            self.last_clamped = target;
            // SAFETY: `rt` is live on its owning thread and `raw_target` bounds automatic GC triggering.
            unsafe { qjs::JS_SetGCThreshold(rt, raw_target) };
        }
        let ceiling = gc_threshold_ceiling(self.limit);
        self.next_clamp_bytes = if self.used >= ceiling {
            self.used.saturating_add(64 << 10)
        } else {
            ceiling
        };
    }

    /// Whether `size` more bytes fit; records a refusal.
    fn fits(&self, size: usize) -> bool {
        let fits = size == 0 || self.limit == 0 || self.used.saturating_add(size) <= self.limit;
        if !fits {
            self.record_exhausted();
        }
        fits
    }

    /// Counts an allocation just made (null: none).
    #[expect(unsafe_code, reason = "an allocation of this allocator")]
    fn counted(&mut self, ptr: *mut u8, size: usize) -> *mut u8 {
        if ptr.is_null() {
            if size > 0 {
                self.record_exhausted();
            }
        } else {
            // SAFETY: an allocation of this allocator.
            self.used += unsafe { <Self as Allocator>::usable_size(ptr) };
            if self.limit > 0 && (self.check_gc_threshold || self.used >= self.next_clamp_bytes) {
                self.check_gc_threshold = false;
                self.clamp_rt();
            }
        }
        ptr
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod system {
    use std::ffi::c_void;

    pub(super) use libc::{calloc, free, malloc, realloc};

    /// The usable size of a live `malloc` allocation.
    ///
    /// # Safety
    ///
    /// `ptr` must point to a live allocation from the system allocator.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    pub(super) unsafe fn usable_size(ptr: *mut c_void) -> usize {
        // SAFETY: guaranteed by the caller.
        unsafe {
            #[cfg(target_vendor = "apple")]
            return libc::malloc_size(ptr);
            #[cfg(windows)]
            return _msize(ptr);
            #[cfg(not(any(target_vendor = "apple", windows)))]
            return libc::malloc_usable_size(ptr);
        }
    }

    #[cfg(windows)]
    #[expect(
        unsafe_code,
        reason = "Windows provides the usable size of a native allocation"
    )]
    unsafe extern "C" {
        fn _msize(ptr: *mut c_void) -> usize;
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS allocations preserve the backing allocator contract"
)]
// SAFETY: allocations come from the system's `malloc` (aligned for any
// type, `usable_size` from it) or from `RustAllocator`, which meets the
// trait's requirements; this only refuses some (returning null, as
// allowed) and counts what it hands out.
unsafe impl Allocator for HeapAllocator {
    #[cfg_attr(
        not(target_arch = "wasm32"),
        expect(unsafe_code, reason = "a plain allocation")
    )]
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.fits(size) {
            return ptr::null_mut();
        }
        #[cfg(not(target_arch = "wasm32"))]
        // SAFETY: a plain allocation.
        let ptr = unsafe { system::malloc(size) }.cast();
        #[cfg(target_arch = "wasm32")]
        let ptr = self.inner.alloc(size);
        self.counted(ptr, size)
    }

    #[cfg_attr(
        not(target_arch = "wasm32"),
        expect(unsafe_code, reason = "a plain allocation")
    )]
    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        let Some(total) = count.checked_mul(size) else {
            self.record_exhausted();
            return ptr::null_mut();
        };
        if !self.fits(total) {
            return ptr::null_mut();
        }
        #[cfg(not(target_arch = "wasm32"))]
        // SAFETY: a plain allocation.
        let ptr = unsafe { system::calloc(count, size) }.cast();
        #[cfg(target_arch = "wasm32")]
        let ptr = self.inner.calloc(count, size);
        self.counted(ptr, total)
    }

    /// # Safety
    ///
    /// A non-null `ptr` must be a live allocation from this allocator.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: the caller hands back an allocation of this allocator.
        unsafe {
            self.used = self.used.saturating_sub(Self::usable_size(ptr));
            #[cfg(not(target_arch = "wasm32"))]
            system::free(ptr.cast());
            #[cfg(target_arch = "wasm32")]
            self.inner.dealloc(ptr);
        }
        if self.limit > 0 {
            self.check_gc_threshold = true;
            self.next_clamp_bytes = self.next_clamp_bytes.min(gc_threshold_ceiling(self.limit));
        }
    }

    /// # Safety
    ///
    /// A non-null `ptr` must be a live allocation from this allocator.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        if new_size == 0 {
            // SAFETY: the caller supplied null or a live allocation from this allocator.
            unsafe { self.dealloc(ptr) };
            return ptr::null_mut();
        }
        if ptr.is_null() {
            return self.alloc(new_size);
        }
        // SAFETY: the caller hands over an allocation of this allocator.
        let old = unsafe { Self::usable_size(ptr) };
        if new_size > old && !self.fits(new_size - old) {
            return ptr::null_mut();
        }
        // SAFETY: as above; on failure the old allocation stays.
        #[cfg(not(target_arch = "wasm32"))]
        let new: *mut u8 = unsafe { system::realloc(ptr.cast(), new_size) }.cast();
        // SAFETY: as above.
        #[cfg(target_arch = "wasm32")]
        let new = unsafe { self.inner.realloc(ptr, new_size) };
        if !new.is_null() {
            self.used = self.used.saturating_sub(old);
        }
        self.counted(new, new_size)
    }

    /// # Safety
    ///
    /// `ptr` must point to a live allocation from the backing allocator.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    unsafe fn usable_size(ptr: *mut u8) -> usize {
        // SAFETY: the caller hands over an allocation of this allocator.
        unsafe {
            #[cfg(not(target_arch = "wasm32"))]
            return system::usable_size(ptr.cast());
            #[cfg(target_arch = "wasm32")]
            return rquickjs::allocator::RustAllocator::usable_size(ptr);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_allocations_and_suppressed_samples_do_not_mark_heap_exhausted() {
        let (mut allocator, exhausted, suppress, _) = HeapAllocator::new(1024);
        assert!(allocator.counted(ptr::null_mut(), 0).is_null());
        assert!(!exhausted.load(Ordering::Relaxed));
        suppress.store(true, Ordering::Relaxed);
        assert!(allocator.counted(ptr::null_mut(), 2048).is_null());
        assert!(!exhausted.load(Ordering::Relaxed));
        suppress.store(false, Ordering::Relaxed);
        assert!(allocator.counted(ptr::null_mut(), 1).is_null());
        assert!(exhausted.load(Ordering::Relaxed));
    }
}
