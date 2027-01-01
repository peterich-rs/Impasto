#pragma once

#include <cstddef>
#include <cstdint>
#include <memory>

#include "rust/cxx.h"

class MMKV;

namespace impasto_mmkv {

struct StringResult;
struct DoubleResult;
struct BoolResult;
struct BytesResult;
struct StoragePaths;

class MmkvInstance final {
public:
    explicit MmkvInstance(MMKV *mmkv);
    ~MmkvInstance() = default;

    MmkvInstance(const MmkvInstance &) = delete;
    MmkvInstance &operator=(const MmkvInstance &) = delete;

    bool is_valid() const;
    bool set_string(rust::Str key, rust::Str value) const;
    StringResult get_string(rust::Str key) const;
    bool set_double(rust::Str key, double value) const;
    DoubleResult get_double(rust::Str key) const;
    bool set_bool(rust::Str key, bool value) const;
    BoolResult get_bool(rust::Str key) const;
    bool set_bytes(rust::Str key, rust::Slice<const uint8_t> value) const;
    BytesResult get_bytes(rust::Str key) const;

    bool contains(rust::Str key) const;
    rust::Vec<rust::String> all_keys() const;
    size_t count() const;
    size_t total_size() const;
    size_t actual_size() const;

    bool remove(rust::Str key) const;
    bool remove_keys(rust::Slice<const rust::String> keys) const;
    void clear_all() const;
    void trim() const;
    void sync() const;

    bool re_key(bool has_key, rust::Slice<const uint8_t> key, bool aes256);
    void close_handle();

private:
    MMKV *require_open() const;
    MMKV *m_mmkv;
};

void init_mmkv(rust::Str root_dir);

std::unique_ptr<MmkvInstance> open_handle(
    rust::Str root_dir,
    rust::Str id,
    bool has_crypt_key,
    rust::Slice<const uint8_t> crypt_key,
    bool aes256
);

StoragePaths resolve_storage_paths(rust::Str root_dir, rust::Str id);

bool remove_storage(rust::Str root_dir, rust::Str id);

} // namespace impasto_mmkv
