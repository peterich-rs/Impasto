// C++ bridge implementing Skia m158.4 `GrContextOptions::PersistentCache`
// compiled against vendored Skia m158.4 public headers and linked against
// `skia-bindings 0.158.0`'s prebuilt `libskia.a`.

#include <cstddef>
#include <cstdint>

#include "include/core/SkData.h"
#include "include/core/SkString.h"
#include "include/gpu/ganesh/GrContextOptions.h"

static_assert(
    sizeof(GrContextOptions) == 144,
    "GrContextOptions size must match skia-bindings 0.158.0"
);
static_assert(
    offsetof(GrContextOptions, fPersistentCache) == 24,
    "GrContextOptions::fPersistentCache offset must match skia-bindings 0.158.0"
);

extern "C" {
typedef SkData* (*ImpastoCacheLoadFn)(void* ctx, const uint8_t* key, size_t key_len);
typedef void (*ImpastoCacheStoreFn)(
    void* ctx,
    const uint8_t* key,
    size_t key_len,
    const uint8_t* data,
    size_t data_len
);
typedef void (*ImpastoCacheDropFn)(void* ctx);
}

namespace {

class ImpastoPersistentCache final : public GrContextOptions::PersistentCache {
public:
    ImpastoPersistentCache(
        void* ctx,
        ImpastoCacheLoadFn load_fn,
        ImpastoCacheStoreFn store_fn,
        ImpastoCacheDropFn drop_fn
    )
        : ctx_(ctx), load_fn_(load_fn), store_fn_(store_fn), drop_fn_(drop_fn) {}

    ~ImpastoPersistentCache() override {
        if (drop_fn_ != nullptr) {
            drop_fn_(ctx_);
        }
    }

    sk_sp<SkData> load(const SkData& key) override {
        if (load_fn_ == nullptr) {
            return nullptr;
        }
        SkData* owned = load_fn_(ctx_, key.bytes(), key.size());
        return sk_sp<SkData>(owned);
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
    ImpastoCacheStoreFn store_fn_;
    ImpastoCacheDropFn drop_fn_;
};

} // namespace

extern "C" {

GrContextOptions::PersistentCache* impasto_persistent_cache_new(
    void* ctx,
    ImpastoCacheLoadFn load_fn,
    ImpastoCacheStoreFn store_fn,
    ImpastoCacheDropFn drop_fn
) {
    return new ImpastoPersistentCache(ctx, load_fn, store_fn, drop_fn);
}

void impasto_persistent_cache_delete(GrContextOptions::PersistentCache* cache) {
    delete cache;
}

} // extern "C"
