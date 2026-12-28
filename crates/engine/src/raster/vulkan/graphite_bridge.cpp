// C++ bridge exposing Skia m159.1 Graphite Vulkan `BackendTextures::MakeVulkan`,
// `BackendTextures::GetVkImageLayout`, and `BackendSemaphores::MakeVulkan` +
// `InsertRecordingInfo` semaphore wiring, which `skia-bindings 0.159.0` omits
// from its default C wrapper while linking them into `libskia.a`.

#include <cstddef>
#include <cstdint>
#include <type_traits>
#include <vector>

#include "include/core/SkSize.h"
#include "include/gpu/MutableTextureState.h"
#include "include/gpu/graphite/BackendSemaphore.h"
#include "include/gpu/graphite/BackendTexture.h"
#include "include/gpu/graphite/GraphiteTypes.h"
#include "include/gpu/graphite/TextureInfo.h"
#include "include/gpu/graphite/vk/VulkanGraphiteTypes.h"
#include "include/gpu/vk/VulkanTypes.h"

#if INTPTR_MAX == INT64_MAX
static_assert(
    sizeof(skgpu::graphite::BackendTexture) == 224,
    "skgpu::graphite::BackendTexture size must match skia-bindings 0.159.0"
);
static_assert(
    sizeof(skgpu::VulkanAlloc) == 48,
    "skgpu::VulkanAlloc size must match skia-bindings 0.159.0"
);
static_assert(
    sizeof(skgpu::VulkanYcbcrConversionInfo) == 64,
    "skgpu::VulkanYcbcrConversionInfo size must match skia-bindings 0.159.0"
);
static_assert(
    sizeof(skgpu::graphite::InsertRecordingInfo) == 152,
    "skgpu::graphite::InsertRecordingInfo size must match skia-bindings 0.159.0"
);
#endif

namespace skgpu::graphite {
class Context;
namespace BackendTextures {
VkImageLayout GetVkImageLayout(const BackendTexture& tex);
}  // namespace BackendTextures
}  // namespace skgpu::graphite

extern "C" skgpu::graphite::InsertStatus::V C_Context_insertRecording(
    skgpu::graphite::Context* self,
    const skgpu::graphite::InsertRecordingInfo* info
);

namespace {

template <typename Handle>
Handle vk_handle_from_u64(uint64_t raw) {
    if constexpr (std::is_pointer_v<Handle>) {
        return reinterpret_cast<Handle>(static_cast<uintptr_t>(raw));
    } else {
        return static_cast<Handle>(raw);
    }
}

}  // namespace

extern "C" {

bool impasto_graphite_vk_backend_texture_assign(
    skgpu::graphite::BackendTexture* dst,
    int32_t width,
    int32_t height,
    uint32_t format,
    uint32_t usage,
    uint32_t layout,
    uint32_t queue_family_index,
    uint64_t vk_image_raw,
    const skgpu::VulkanAlloc* alloc,
    const skgpu::VulkanYcbcrConversionInfo* ycbcr
) {
    if (dst == nullptr || width <= 0 || height <= 0 || vk_image_raw == 0) {
        return false;
    }
    skgpu::VulkanYcbcrConversionInfo ycbcr_info =
        ycbcr != nullptr ? *ycbcr : skgpu::VulkanYcbcrConversionInfo{};
    skgpu::graphite::VulkanTextureInfo tex_info(
        VK_SAMPLE_COUNT_1_BIT,
        skgpu::Mipmapped::kNo,
        /*flags=*/0,
        static_cast<VkFormat>(format),
        VK_IMAGE_TILING_OPTIMAL,
        static_cast<VkImageUsageFlags>(usage),
        VK_SHARING_MODE_EXCLUSIVE,
        VK_IMAGE_ASPECT_COLOR_BIT,
        ycbcr_info
    );
    skgpu::VulkanAlloc vk_alloc = alloc != nullptr ? *alloc : skgpu::VulkanAlloc{};
    *dst = skgpu::graphite::BackendTextures::MakeVulkan(
        SkISize::Make(width, height),
        tex_info,
        static_cast<VkImageLayout>(layout),
        queue_family_index,
        vk_handle_from_u64<VkImage>(vk_image_raw),
        vk_alloc
    );
    return dst->isValid();
}

uint32_t impasto_graphite_vk_backend_texture_layout(
    const skgpu::graphite::BackendTexture* tex
) {
    if (tex == nullptr || !tex->isValid()) {
        return static_cast<uint32_t>(VK_IMAGE_LAYOUT_UNDEFINED);
    }
    return static_cast<uint32_t>(skgpu::graphite::BackendTextures::GetVkImageLayout(*tex));
}

int32_t impasto_graphite_vk_insert_recording(
    skgpu::graphite::Context* context,
    skgpu::graphite::Recording* recording,
    SkSurface* target_surface,
    const skgpu::MutableTextureState* target_state,
    const uint64_t* wait_sems,
    size_t wait_count,
    const uint64_t* signal_sems,
    size_t signal_count
) {
    if (context == nullptr || recording == nullptr) {
        return static_cast<int32_t>(skgpu::graphite::InsertStatus::kInvalidRecording);
    }

    std::vector<skgpu::graphite::BackendSemaphore> wait_vec;
    wait_vec.reserve(wait_count);
    for (size_t i = 0; i < wait_count; ++i) {
        if (wait_sems != nullptr && wait_sems[i] != 0) {
            wait_vec.push_back(
                skgpu::graphite::BackendSemaphores::MakeVulkan(
                    vk_handle_from_u64<VkSemaphore>(wait_sems[i])
                )
            );
        }
    }

    std::vector<skgpu::graphite::BackendSemaphore> signal_vec;
    signal_vec.reserve(signal_count);
    for (size_t i = 0; i < signal_count; ++i) {
        if (signal_sems != nullptr && signal_sems[i] != 0) {
            signal_vec.push_back(
                skgpu::graphite::BackendSemaphores::MakeVulkan(
                    vk_handle_from_u64<VkSemaphore>(signal_sems[i])
                )
            );
        }
    }

    skgpu::graphite::InsertRecordingInfo info;
    info.fRecording = recording;
    info.fTargetSurface = target_surface;
    info.fTargetTextureState = const_cast<skgpu::MutableTextureState*>(target_state);
    info.fNumWaitSemaphores = wait_vec.size();
    info.fWaitSemaphores = wait_vec.empty() ? nullptr : wait_vec.data();
    info.fNumSignalSemaphores = signal_vec.size();
    info.fSignalSemaphores = signal_vec.empty() ? nullptr : signal_vec.data();

    return static_cast<int32_t>(C_Context_insertRecording(context, &info));
}

}  // extern "C"
