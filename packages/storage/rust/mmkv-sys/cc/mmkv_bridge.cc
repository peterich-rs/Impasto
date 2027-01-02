#include "mmkv_bridge.hpp"

#include <cerrno>
#include <cstring>
#include <mutex>
#include <stdexcept>
#include <string>
#include <unistd.h>
#include <vector>

#include "MMBuffer.h"
#include "MMKV.h"
#include "MMKV_IO.h"
#include "MemoryFile.h"
#include "impasto-mmkv-sys/src/lib.rs.h"

namespace impasto_mmkv {

namespace {

std::once_flag g_init_once;

void ensure_initialized(const std::string &root_dir) {
    std::call_once(g_init_once, [&]() {
        MMKV::initializeMMKV(root_dir, MMKVLogLevel::MMKVLogError);
    });
}

std::string to_std_string(rust::Str s) {
    return std::string(s.data(), s.size());
}

} // namespace

MmkvInstance::MmkvInstance(MMKV *mmkv) : m_mmkv(mmkv) {}

MMKV *MmkvInstance::require_open() const {
    if (m_mmkv == nullptr) {
        throw std::runtime_error("MMKV handle is closed");
    }
    return m_mmkv;
}

bool MmkvInstance::is_valid() const {
    return m_mmkv != nullptr;
}

bool MmkvInstance::set_string(rust::Str key, rust::Str value) const {
    MMKV *kv = require_open();
    return kv->set(to_std_string(value), to_std_string(key));
}

StringResult MmkvInstance::get_string(rust::Str key) const {
    MMKV *kv = require_open();
    std::string out;
    if (kv->getString(to_std_string(key), out, true)) {
        return StringResult{true, rust::String(out)};
    }
    return StringResult{false, rust::String()};
}

bool MmkvInstance::set_double(rust::Str key, double value) const {
    MMKV *kv = require_open();
    return kv->set(value, to_std_string(key));
}

DoubleResult MmkvInstance::get_double(rust::Str key) const {
    MMKV *kv = require_open();
    bool has_value = false;
    double out = kv->getDouble(to_std_string(key), 0.0, &has_value);
    return DoubleResult{has_value, has_value ? out : 0.0};
}

bool MmkvInstance::set_bool(rust::Str key, bool value) const {
    MMKV *kv = require_open();
    return kv->set(value, to_std_string(key));
}

BoolResult MmkvInstance::get_bool(rust::Str key) const {
    MMKV *kv = require_open();
    bool has_value = false;
    bool out = kv->getBool(to_std_string(key), false, &has_value);
    return BoolResult{has_value, has_value ? out : false};
}

bool MmkvInstance::set_bytes(rust::Str key, rust::Slice<const uint8_t> value) const {
    MMKV *kv = require_open();
    if (value.empty()) {
        mmkv::MMBuffer empty(0);
        return kv->set(empty, to_std_string(key));
    }
    mmkv::MMBuffer buffer(
        const_cast<uint8_t *>(value.data()),
        value.size(),
        mmkv::MMBufferNoCopy
    );
    return kv->set(buffer, to_std_string(key));
}

BytesResult MmkvInstance::get_bytes(rust::Str key) const {
    MMKV *kv = require_open();
    mmkv::MMBuffer buffer;
    if (!kv->getBytes(to_std_string(key), buffer)) {
        return BytesResult{false, rust::Vec<uint8_t>()};
    }
    rust::Vec<uint8_t> out;
    const size_t len = buffer.length();
    if (len > 0 && buffer.getPtr() != nullptr) {
        out.reserve(len);
        const auto *bytes = static_cast<const uint8_t *>(buffer.getPtr());
        for (size_t i = 0; i < len; ++i) {
            out.push_back(bytes[i]);
        }
    }
    return BytesResult{true, std::move(out)};
}

bool MmkvInstance::contains(rust::Str key) const {
    MMKV *kv = require_open();
    return kv->containsKey(to_std_string(key));
}

rust::Vec<rust::String> MmkvInstance::all_keys() const {
    MMKV *kv = require_open();
    auto keys = kv->allKeys(false);
    rust::Vec<rust::String> out;
    out.reserve(keys.size());
    for (const auto &item : keys) {
        out.push_back(rust::String(item));
    }
    return out;
}

size_t MmkvInstance::count() const {
    MMKV *kv = require_open();
    return kv->count(false);
}

size_t MmkvInstance::total_size() const {
    MMKV *kv = require_open();
    return kv->totalSize();
}

size_t MmkvInstance::actual_size() const {
    MMKV *kv = require_open();
    return kv->actualSize();
}

bool MmkvInstance::remove(rust::Str key) const {
    MMKV *kv = require_open();
    return kv->removeValueForKey(to_std_string(key));
}

bool MmkvInstance::remove_keys(rust::Slice<const rust::String> keys) const {
    MMKV *kv = require_open();
    std::vector<std::string> vec;
    vec.reserve(keys.size());
    for (const auto &item : keys) {
        vec.emplace_back(item.data(), item.size());
    }
    return kv->removeValuesForKeys(vec);
}

void MmkvInstance::clear_all() const {
    MMKV *kv = require_open();
    kv->clearAll(false);
}

void MmkvInstance::trim() const {
    MMKV *kv = require_open();
    kv->trim();
}

void MmkvInstance::sync() const {
    MMKV *kv = require_open();
    kv->sync(MMKV_SYNC);
}

bool MmkvInstance::re_key(bool has_key, rust::Slice<const uint8_t> key, bool aes256) {
    MMKV *kv = require_open();
    if (!has_key || key.empty()) {
        std::string empty_key;
        return kv->reKey(empty_key, false);
    }
    std::string raw_key(reinterpret_cast<const char *>(key.data()), key.size());
    return kv->reKey(raw_key, aes256);
}

void MmkvInstance::close_handle() {
    if (m_mmkv != nullptr) {
        MMKV *kv = m_mmkv;
        m_mmkv = nullptr;
        kv->close();
    }
}

void init_mmkv(rust::Str root_dir) {
    ensure_initialized(to_std_string(root_dir));
}

std::unique_ptr<MmkvInstance> open_handle(
    rust::Str root_dir,
    rust::Str id,
    bool has_crypt_key,
    rust::Slice<const uint8_t> crypt_key,
    bool aes256
) {
    const std::string root = to_std_string(root_dir);
    const std::string mmap_id = to_std_string(id);
    ensure_initialized(root);

    MMKVConfig config;
    config.mode = MMKV_SINGLE_PROCESS;
    config.aes256 = aes256;

    std::string key_storage;
    if (has_crypt_key && !crypt_key.empty()) {
        key_storage.assign(reinterpret_cast<const char *>(crypt_key.data()), crypt_key.size());
        config.cryptKey = &key_storage;
    }

    auto ns = MMKV::nameSpace(root);
    MMKV *kv = ns.mmkvWithID(mmap_id, config);
    if (kv == nullptr) {
        throw std::runtime_error("failed to open MMKV store");
    }
    return std::make_unique<MmkvInstance>(kv);
}

StoragePaths resolve_storage_paths(rust::Str root_dir, rust::Str id) {
    const std::string root = to_std_string(root_dir);
    const std::string mmap_id = to_std_string(id);
    if (mmap_id.empty()) {
        throw std::runtime_error("MMKV storage id cannot be empty");
    }
    std::string real_root = mmkv::absolutePath(root);
    if (real_root.ends_with(MMKV_PATH_SLASH)) {
        real_root.erase(real_root.size() - 1);
    }
    bool encoded = false;
    const std::string kv_path = mappedKVPathReadOnly(mmap_id, &real_root, true, &encoded);
    const std::string crc_path = crcPathWithPath(kv_path);
    bool case_sensitive = true;
#if defined(_PC_CASE_SENSITIVE)
    const long cs = ::pathconf(real_root.c_str(), _PC_CASE_SENSITIVE);
    if (cs == 0) {
        case_sensitive = false;
    }
#endif
    return StoragePaths{
        rust::String(real_root),
        rust::String(kv_path),
        rust::String(crc_path),
        encoded,
        case_sensitive,
    };
}

bool remove_storage(rust::Str root_dir, rust::Str id) {
    const std::string root = to_std_string(root_dir);
    const std::string mmap_id = to_std_string(id);
    ensure_initialized(root);
    auto ns = MMKV::nameSpace(root);
    errno = 0;
    const bool removed = ns.removeStorage(mmap_id);
    if (!removed && errno != 0) {
        const int err = errno;
        throw std::runtime_error(
            std::string("failed to remove MMKV storage: ") + std::strerror(err)
        );
    }
    return removed;
}

} // namespace impasto_mmkv
