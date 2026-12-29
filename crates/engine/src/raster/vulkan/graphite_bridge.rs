//! Rust FFI wrapper for `graphite_bridge.cpp` (Skia m159.1 Graphite Vulkan
//! `BackendTextures::MakeVulkan`, `BackendTextures::GetVkImageLayout`, and
//! `InsertRecordingInfo` semaphore wiring).

use std::ffi::c_void;

use ash::vk::{self, Handle as _};
use skia_safe::Surface;
use skia_safe::gpu::{self, graphite};
use skia_safe::wrapper::{NativeTransmutableWrapper, PointerWrapper, ValueWrapper};

#[expect(
    unsafe_code,
    reason = "FFI declarations for the C++ Skia Graphite Vulkan bridge"
)]
unsafe extern "C" {
    fn impasto_graphite_vk_backend_texture_assign(
        dst: *mut c_void,
        width: i32,
        height: i32,
        format: u32,
        usage: u32,
        layout: u32,
        queue_family_index: u32,
        vk_image_raw: u64,
        alloc: *const c_void,
        ycbcr: *const c_void,
    ) -> bool;

    fn impasto_graphite_vk_backend_texture_layout(tex: *const c_void) -> u32;

    fn impasto_graphite_vk_insert_recording(
        context: *mut c_void,
        recording: *mut c_void,
        target_surface: *mut c_void,
        target_state: *const c_void,
        wait_sems: *const u64,
        wait_count: usize,
        signal_sems: *const u64,
        signal_count: usize,
    ) -> i32;
}

/// Wraps an existing Vulkan image into a Skia Graphite [`graphite::BackendTexture`].
///
/// # Safety
///
/// `image` (and any device memory referenced by `alloc`) must remain valid while
/// any Graphite surface or image derived from the returned `BackendTexture` is in use
/// on the GPU.
#[expect(
    unsafe_code,
    reason = "invoking C++ Skia Graphite BackendTextures::MakeVulkan bridge"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors Skia BackendTextures::MakeVulkan parameters explicitly"
)]
pub(super) unsafe fn make_backend_texture(
    dimensions: (i32, i32),
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    layout: vk::ImageLayout,
    queue_family_index: u32,
    image: vk::Image,
    alloc: Option<&gpu::vk::Alloc>,
    ycbcr: Option<&gpu::vk::YcbcrConversionInfo>,
) -> Option<graphite::BackendTexture> {
    let mut tex = graphite::BackendTexture::new();
    let dst_ptr = std::ptr::from_mut(ValueWrapper::inner_mut(&mut tex)).cast::<c_void>();
    let alloc_ptr = alloc.map_or(std::ptr::null(), |a| {
        std::ptr::from_ref(NativeTransmutableWrapper::inner(a)).cast::<c_void>()
    });
    let ycbcr_ptr = ycbcr.map_or(std::ptr::null(), |y| {
        std::ptr::from_ref(NativeTransmutableWrapper::inner(y)).cast::<c_void>()
    });
    #[expect(
        clippy::cast_sign_loss,
        reason = "Vulkan C enums are passed by raw bit pattern matching VkFormat/VkImageLayout"
    )]
    // SAFETY: `dst_ptr` points to a live `BackendTexture`; optional `alloc_ptr`/`ycbcr_ptr`
    // point to live stack-owned Skia structs; caller guarantees `image` is valid.
    let ok = unsafe {
        impasto_graphite_vk_backend_texture_assign(
            dst_ptr,
            dimensions.0,
            dimensions.1,
            format.as_raw() as u32,
            usage.as_raw(),
            layout.as_raw() as u32,
            queue_family_index,
            image.as_raw(),
            alloc_ptr,
            ycbcr_ptr,
        )
    };
    ok.then_some(tex)
}

/// Returns the current tracked Vulkan image layout stored inside `tex`.
pub(super) fn backend_texture_layout(tex: &graphite::BackendTexture) -> vk::ImageLayout {
    let tex_ptr = std::ptr::from_ref(ValueWrapper::inner(tex)).cast::<c_void>();
    #[expect(
        unsafe_code,
        reason = "reading tracked VkImageLayout from a live Graphite BackendTexture"
    )]
    // SAFETY: `tex_ptr` points to a live `skgpu::graphite::BackendTexture`.
    let raw = unsafe { impasto_graphite_vk_backend_texture_layout(tex_ptr) };
    #[expect(
        clippy::cast_possible_wrap,
        reason = "Vulkan VkImageLayout enum values fit cleanly in i32"
    )]
    vk::ImageLayout::from_raw(raw as i32)
}

/// Inserts a Graphite [`graphite::Recording`] with optional target surface layout
/// transition and Vulkan wait/signal semaphores.
///
/// # Safety
///
/// All wait and signal `VkSemaphore` handles must belong to `context`'s Vulkan device
/// and remain alive until GPU execution of the submitted command buffer completes.
#[expect(
    unsafe_code,
    reason = "invoking C++ Skia Graphite Context::insertRecording bridge with Vulkan semaphores"
)]
pub(super) unsafe fn insert_recording(
    context: &mut graphite::Context,
    recording: &mut graphite::Recording,
    target_surface: Option<&mut Surface>,
    target_state: Option<&gpu::MutableTextureState>,
    wait_sems: &[vk::Semaphore],
    signal_sems: &[vk::Semaphore],
) -> bool {
    let wait_raw: Vec<u64> = wait_sems.iter().map(|s| s.as_raw()).collect();
    let signal_raw: Vec<u64> = signal_sems.iter().map(|s| s.as_raw()).collect();

    let ctx_ptr = std::ptr::from_mut(PointerWrapper::inner_mut(context)).cast::<c_void>();
    let rec_ptr = std::ptr::from_mut(PointerWrapper::inner_mut(recording)).cast::<c_void>();
    let surface_ptr = target_surface.map_or(std::ptr::null_mut(), |surface| {
        std::ptr::from_mut(PointerWrapper::inner_mut(surface)).cast::<c_void>()
    });
    let state_ptr = target_state.map_or(std::ptr::null(), |state| {
        std::ptr::from_ref(PointerWrapper::inner(state)).cast::<c_void>()
    });

    // SAFETY: `ctx_ptr`, `rec_ptr`, optional `surface_ptr`/`state_ptr`, and raw semaphore slices
    // remain valid across `impasto_graphite_vk_insert_recording`.
    let status = unsafe {
        impasto_graphite_vk_insert_recording(
            ctx_ptr,
            rec_ptr,
            surface_ptr,
            state_ptr,
            wait_raw.as_ptr(),
            wait_raw.len(),
            signal_raw.as_ptr(),
            signal_raw.len(),
        )
    };
    status == graphite::InsertStatus::Success as i32
}
