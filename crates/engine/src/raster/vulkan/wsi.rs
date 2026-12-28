//! Cross-platform Vulkan Window System Integration (WSI) over [`RawSurfaceHandle`].
//!
//! Isolates platform-specific `VkSurfaceKHR` creation (Android `VK_KHR_android_surface`,
//! OpenHarmony `VK_OHOS_surface`, and future Windows/Linux desktop WSI extensions) so the
//! shared `VulkanContext`, swapchain, and presentation pipeline stay OS-independent.

use std::ffi::CStr;

use ash::khr::surface as khr_surface;
use ash::vk;

use crate::raster::{RasterBackend, RawSurfaceHandle, Status};

/// Loads the platform Vulkan ICD loader (`libvulkan.so` on Android/OHOS, `libvulkan.so.1` on Linux).
#[expect(
    unsafe_code,
    reason = "dynamically loads the platform Vulkan loader library"
)]
pub(super) fn load_entry() -> Result<ash::Entry, Status> {
    #[cfg(target_env = "ohos")]
    let loaded = {
        // SAFETY: loads the standard OpenHarmony NDK `libvulkan.so` loader.
        unsafe { ash::Entry::load_from("libvulkan.so") }
    };
    #[cfg(not(target_env = "ohos"))]
    let loaded = {
        // SAFETY: loads the platform default Vulkan loader (`libvulkan.so` / `libvulkan.so.1` / `vulkan-1.dll`).
        unsafe { ash::Entry::load() }
    };
    loaded.map_err(|_| Status::NoDevice(RasterBackend::Vulkan))
}

#[cfg(target_os = "android")]
mod platform {
    use std::ffi::CStr;

    use ash::khr::{android_surface, surface as khr_surface};
    use ash::vk;

    use crate::raster::{RawSurfaceHandle, Status};

    pub(super) const INSTANCE_EXTS: &[&CStr] = &[khr_surface::NAME, android_surface::NAME];
    pub(super) const INSTANCE_EXT_STRS: &[&str] = &["VK_KHR_surface", "VK_KHR_android_surface"];

    pub(super) struct Loader {
        android_surface: android_surface::Instance,
    }

    impl Loader {
        pub(super) fn new(entry: &ash::Entry, instance: &ash::Instance) -> Result<Self, Status> {
            Ok(Self {
                android_surface: android_surface::Instance::new(entry, instance),
            })
        }

        #[expect(
            unsafe_code,
            reason = "creates VkSurfaceKHR from a retained Android ANativeWindow"
        )]
        pub(super) unsafe fn create_surface(
            &self,
            _instance: &ash::Instance,
            handle: RawSurfaceHandle,
        ) -> Result<vk::SurfaceKHR, Status> {
            let RawSurfaceHandle::Window {
                window: raw_window_handle::RawWindowHandle::AndroidNdk(ndk),
                ..
            } = handle
            else {
                return Err(Status::SurfaceLost);
            };
            let surface_ci =
                vk::AndroidSurfaceCreateInfoKHR::default().window(ndk.a_native_window.as_ptr());
            // SAFETY: caller guarantees `a_native_window` stays live through surface destruction.
            unsafe {
                self.android_surface
                    .create_android_surface(&surface_ci, None)
            }
            .map_err(|_| Status::SurfaceLost)
        }
    }
}

#[cfg(target_env = "ohos")]
mod platform {
    use std::ffi::{CStr, c_void};
    use std::ptr::null;

    use ash::khr::surface as khr_surface;
    use ash::vk;

    use crate::raster::{RasterBackend, RawSurfaceHandle, Status};

    const VK_OHOS_SURFACE_NAME: &CStr = c"VK_OHOS_surface";
    /// `VK_STRUCTURE_TYPE_SURFACE_CREATE_INFO_OHOS` from OpenHarmony NDK `<vulkan/vulkan_core.h>`.
    const VK_STRUCTURE_TYPE_SURFACE_CREATE_INFO_OHOS: vk::StructureType =
        vk::StructureType::from_raw(1_000_685_000);

    pub(super) const INSTANCE_EXTS: &[&CStr] = &[khr_surface::NAME, VK_OHOS_SURFACE_NAME];
    pub(super) const INSTANCE_EXT_STRS: &[&str] = &["VK_KHR_surface", "VK_OHOS_surface"];

    #[repr(C)]
    struct VkSurfaceCreateInfoOhos {
        s_type: vk::StructureType,
        p_next: *const c_void,
        flags: vk::Flags,
        window: *mut c_void,
    }

    type PfnVkCreateSurfaceOhos = unsafe extern "system" fn(
        vk::Instance,
        *const VkSurfaceCreateInfoOhos,
        *const vk::AllocationCallbacks<'_>,
        *mut vk::SurfaceKHR,
    ) -> vk::Result;

    pub(super) struct Loader {
        create_surface_ohos: PfnVkCreateSurfaceOhos,
    }

    impl Loader {
        #[expect(
            unsafe_code,
            reason = "resolves VK_OHOS_surface vkCreateSurfaceOHOS from the Vulkan instance"
        )]
        pub(super) fn new(entry: &ash::Entry, instance: &ash::Instance) -> Result<Self, Status> {
            // SAFETY: `instance` was created with `VK_OHOS_surface` enabled.
            let raw = unsafe {
                entry.get_instance_proc_addr(instance.handle(), c"vkCreateSurfaceOHOS".as_ptr())
            }
            .ok_or(Status::NoDevice(RasterBackend::Vulkan))?;
            // SAFETY: `vkCreateSurfaceOHOS` matches `PFN_vkCreateSurfaceOHOS` in `<vulkan/vulkan_ohos.h>`.
            let create_surface_ohos: PfnVkCreateSurfaceOhos = unsafe { std::mem::transmute(raw) };
            Ok(Self {
                create_surface_ohos,
            })
        }

        #[expect(
            unsafe_code,
            reason = "creates VkSurfaceKHR from a retained OpenHarmony OHNativeWindow"
        )]
        pub(super) unsafe fn create_surface(
            &self,
            instance: &ash::Instance,
            handle: RawSurfaceHandle,
        ) -> Result<vk::SurfaceKHR, Status> {
            let RawSurfaceHandle::Window {
                window: raw_window_handle::RawWindowHandle::OhosNdk(ohos),
                ..
            } = handle
            else {
                return Err(Status::SurfaceLost);
            };
            let ci = VkSurfaceCreateInfoOhos {
                s_type: VK_STRUCTURE_TYPE_SURFACE_CREATE_INFO_OHOS,
                p_next: null(),
                flags: 0,
                window: ohos.native_window.as_ptr(),
            };
            let mut surface = vk::SurfaceKHR::null();
            // SAFETY: caller guarantees `native_window` stays live through surface destruction.
            let res =
                unsafe { (self.create_surface_ohos)(instance.handle(), &ci, null(), &mut surface) };
            if res == vk::Result::SUCCESS && surface != vk::SurfaceKHR::null() {
                Ok(surface)
            } else {
                Err(Status::SurfaceLost)
            }
        }
    }
}

pub(super) const REQUIRED_INSTANCE_EXTS: &[&CStr] = platform::INSTANCE_EXTS;
pub(super) const REQUIRED_INSTANCE_EXT_STRS: &[&str] = platform::INSTANCE_EXT_STRS;

pub(super) struct WsiSurfaceLoader {
    surface: khr_surface::Instance,
    platform: platform::Loader,
}

impl WsiSurfaceLoader {
    pub(super) fn new(entry: &ash::Entry, instance: &ash::Instance) -> Result<Self, Status> {
        let surface = khr_surface::Instance::new(entry, instance);
        let platform = platform::Loader::new(entry, instance)?;
        Ok(Self { surface, platform })
    }

    pub(super) fn khr(&self) -> &khr_surface::Instance {
        &self.surface
    }

    /// Creates a `VkSurfaceKHR` from a retained platform [`RawSurfaceHandle`].
    ///
    /// # Safety
    /// The native window inside `handle` must remain valid until the returned
    /// `VkSurfaceKHR` is destroyed.
    #[expect(
        unsafe_code,
        reason = "forwards native window handle to platform WSI surface creation"
    )]
    pub(super) unsafe fn create_surface(
        &self,
        instance: &ash::Instance,
        handle: RawSurfaceHandle,
    ) -> Result<vk::SurfaceKHR, Status> {
        // SAFETY: caller upholds the window lifetime contract.
        unsafe { self.platform.create_surface(instance, handle) }
    }
}
