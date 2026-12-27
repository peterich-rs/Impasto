// C++ bridge implementing Skia m158.4 `GrContextOptions::PersistentCache`
// compiled against vendored Skia m158.4 public headers and linked against
// `skia-bindings 0.158.0`'s prebuilt `libskia.a`.

#include <cstddef>
#include <cstdint>
#include <new>

#include "include/core/SkData.h"
#include "include/core/SkString.h"
#include "include/gpu/ganesh/GrContextOptions.h"

#if INTPTR_MAX == INT64_MAX
static_assert(
    sizeof(GrContextOptions) == 144,
    "GrContextOptions size must match skia-bindings 0.158.0"
);
static_assert(
    offsetof(GrContextOptions, fPersistentCache) == 24,
    "GrContextOptions::fPersistentCache offset must match skia-bindings 0.158.0"
);
#endif

extern "C" {
typedef bool (*ImpastoCacheLoadFn)(
    void* ctx,
    const uint8_t* key_ptr,
    size_t key_len,
    const uint8_t** out_bytes_ptr,
    size_t* out_bytes_len,
    void** out_owner
);
typedef void (*ImpastoCacheReleaseFn)(void* owner);
typedef void (*ImpastoCacheStoreFn)(
    void* ctx,
    const uint8_t* key_ptr,
    size_t key_len,
    const uint8_t* data_ptr,
    size_t data_len
);
typedef void (*ImpastoCacheDropFn)(void* ctx);
}

namespace {

struct ReleaseContext {
    ImpastoCacheReleaseFn release_fn;
    void* owner;
};

void release_owner_proc(const void* /*ptr*/, void* context) {
    auto* rc = static_cast<ReleaseContext*>(context);
    if (rc != nullptr) {
        if (rc->release_fn != nullptr && rc->owner != nullptr) {
            rc->release_fn(rc->owner);
        }
        delete rc;
    }
}

class ImpastoPersistentCache final : public GrContextOptions::PersistentCache {
public:
    ImpastoPersistentCache(
        void* ctx,
        ImpastoCacheLoadFn load_fn,
        ImpastoCacheReleaseFn release_fn,
        ImpastoCacheStoreFn store_fn,
        ImpastoCacheDropFn drop_fn
    )
        : ctx_(ctx),
          load_fn_(load_fn),
          release_fn_(release_fn),
          store_fn_(store_fn),
          drop_fn_(drop_fn) {}

    ~ImpastoPersistentCache() override {
        if (drop_fn_ != nullptr) {
            drop_fn_(ctx_);
        }
    }

    sk_sp<SkData> load(const SkData& key) override {
        if (load_fn_ == nullptr || release_fn_ == nullptr) {
            return nullptr;
        }
        const uint8_t* bytes_ptr = nullptr;
        size_t bytes_len = 0;
        void* owner = nullptr;
        if (!load_fn_(ctx_, key.bytes(), key.size(), &bytes_ptr, &bytes_len, &owner)) {
            return nullptr;
        }
        if (bytes_ptr == nullptr || bytes_len == 0) {
            if (owner != nullptr) {
                release_fn_(owner);
            }
            return nullptr;
        }
        auto* release_ctx = new (std::nothrow) ReleaseContext{release_fn_, owner};
        if (release_ctx == nullptr) {
            if (owner != nullptr) {
                release_fn_(owner);
            }
            return nullptr;
        }
        sk_sp<SkData> data =
            SkData::MakeWithProc(bytes_ptr, bytes_len, release_owner_proc, release_ctx);
        if (!data) {
            if (owner != nullptr) {
                release_fn_(owner);
            }
            delete release_ctx;
        }
        return data;
    }

    void store(const SkData& key, const SkData& data) override {
        if (store_fn_ != nullptr) {
            store_fn_(ctx_, key.bytes(), key.size(), data.bytes(), data.size());
        }
    }

    void store(const SkData& key, const SkData& data, const SkString& /*description*/) override {
        this->store(key, data);
    }

private:
    void* ctx_;
    ImpastoCacheLoadFn load_fn_;
    ImpastoCacheReleaseFn release_fn_;
    ImpastoCacheStoreFn store_fn_;
    ImpastoCacheDropFn drop_fn_;
};

} // namespace

extern "C" {

GrContextOptions::PersistentCache* impasto_persistent_cache_new(
    void* ctx,
    ImpastoCacheLoadFn load_fn,
    ImpastoCacheReleaseFn release_fn,
    ImpastoCacheStoreFn store_fn,
    ImpastoCacheDropFn drop_fn
) {
    return new (std::nothrow) ImpastoPersistentCache(ctx, load_fn, release_fn, store_fn, drop_fn);
}

void impasto_persistent_cache_delete(GrContextOptions::PersistentCache* cache) {
    delete cache;
}

} // extern "C"
