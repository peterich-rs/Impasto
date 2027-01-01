//! Secure credential storage backed by Apple Keychain and Android Keystore,
//! plus hardware-protected master keys for AES-256 encrypted MMKV instances.

use impasto::ImpastoType;
use impasto::os::NativePlugin;
use serde::Serialize;

use crate::kv::StorageError;

pub const DEFAULT_SECURE_STORE_ID: &str = "mmkv.secure.default";
pub(crate) const SCOPE_METADATA_DIR: &str = ".impasto-keyscopes";
pub(crate) const SPECIAL_CHARACTER_DIR: &str = "specialCharacter";
pub(crate) const RESERVED_MASTER_KEY_SERVICE_SUFFIX: &str = ".mmkv-keys";
pub(crate) const RESERVED_MASTER_KEY_SERVICE_PREFIX: &str = "impasto.mmkv-keys.";
const MASTER_KEY_BYTES: usize = 32;

/// Accessibility policy for items stored in [`crate::StoragePlugin`]'s secure store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, ImpastoType)]
#[serde(rename_all = "kebab-case")]
#[impasto(rename_all = "kebab-case")]
pub enum SecureAccessible {
    #[default]
    AfterFirstUnlock,
    WhenUnlocked,
    WhenUnlockedThisDeviceOnly,
    AfterFirstUnlockThisDeviceOnly,
    WhenPasscodeSetThisDeviceOnly,
}

/// Scoping options for reading, checking, removing, or clearing secure items.
#[derive(Clone, Debug, Default, Serialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct SecureOptions {
    pub service: Option<String>,
    pub access_group: Option<String>,
}

/// Options for writing a secure storage entry.
#[derive(Clone, Debug, Default, Serialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct SecureWriteOptions {
    pub service: Option<String>,
    pub access_group: Option<String>,
    pub accessible: Option<SecureAccessible>,
}

/// Options for opening a hardware-master-key encrypted MMKV storage instance.
#[derive(Clone, Debug, Default, Serialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
pub struct OpenSecureStorageOptions {
    pub id: Option<String>,
    pub service: Option<String>,
    pub access_group: Option<String>,
    pub accessible: Option<SecureAccessible>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyRequest<'a> {
    key: &'a str,
    service: Option<&'a str>,
    access_group: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetRequest<'a> {
    key: &'a str,
    value: &'a str,
    service: Option<&'a str>,
    access_group: Option<&'a str>,
    accessible: SecureAccessible,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopeRequest<'a> {
    service: Option<&'a str>,
    access_group: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MasterKeyRequest<'a> {
    id: &'a str,
    service: Option<&'a str>,
    access_group: Option<&'a str>,
    accessible: SecureAccessible,
    byte_length: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteMasterKeyRequest<'a> {
    id: &'a str,
    service: Option<&'a str>,
    access_group: Option<&'a str>,
}

pub(crate) fn has_reserved_crc_suffix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".crc")
}

pub(crate) fn normalize_store_id(id: Option<&str>) -> Result<String, StorageError> {
    let raw = id.unwrap_or(DEFAULT_SECURE_STORE_ID);
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains(['/', '\\', '\0'])
        || raw.contains("..")
        || raw.eq_ignore_ascii_case(SCOPE_METADATA_DIR)
        || raw.eq_ignore_ascii_case(SPECIAL_CHARACTER_DIR)
        || has_reserved_crc_suffix(raw)
    {
        return Err(StorageError::invalid(format!(
            "invalid secure storage id {raw:?}"
        )));
    }
    Ok(raw.to_owned())
}

pub(crate) fn decode_hex_key(
    hex: &str,
    expected_bytes: usize,
) -> Result<zeroize::Zeroizing<Vec<u8>>, StorageError> {
    let expected_len = expected_bytes
        .checked_mul(2)
        .ok_or_else(|| StorageError::new("crypt", "requested key length overflows"))?;
    let bytes = hex.as_bytes();
    if bytes.len() != expected_len {
        return Err(StorageError::new(
            "crypt",
            format!(
                "invalid master key length: expected {expected_len} hex characters, got {}",
                bytes.len()
            ),
        ));
    }
    let mut out = zeroize::Zeroizing::new(Vec::with_capacity(expected_bytes));
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Result<u8, StorageError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(StorageError::new(
            "crypt",
            "master key contains non-hexadecimal character",
        )),
    }
}

/// Canonicalized platform Keychain / Keystore scoping tuple for a managed store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyScope {
    pub(crate) service: Option<String>,
    pub(crate) access_group: Option<String>,
}

impl KeyScope {
    pub(crate) fn from_options(
        service: Option<&str>,
        access_group: Option<&str>,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            service: normalize_optional(service, "service")?.map(str::to_owned),
            access_group: normalize_optional(access_group, "accessGroup")?.map(str::to_owned),
        })
    }
}

fn validate_key(key: &str) -> Result<(), StorageError> {
    if key.is_empty() {
        return Err(StorageError::invalid("secure storage key cannot be empty"));
    }
    Ok(())
}

fn normalize_optional<'a>(
    value: Option<&'a str>,
    field: &str,
) -> Result<Option<&'a str>, StorageError> {
    match value {
        Some(raw) if raw.trim().is_empty() => Err(StorageError::invalid(format!(
            "secure storage {field} cannot be empty"
        ))),
        other => Ok(other),
    }
}

pub(crate) fn is_reserved_master_key_service(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    let lower = raw.to_ascii_lowercase();
    [trimmed.as_str(), lower.as_str()].into_iter().any(|s| {
        s.ends_with(RESERVED_MASTER_KEY_SERVICE_SUFFIX)
            || s.starts_with(RESERVED_MASTER_KEY_SERVICE_PREFIX)
    })
}

fn validate_direct_service(service: Option<&str>) -> Result<Option<&str>, StorageError> {
    let normalized = normalize_optional(service, "service")?;
    if let Some(raw) = normalized
        && is_reserved_master_key_service(raw)
    {
        return Err(StorageError::invalid(
            "secure storage service cannot use reserved master-key namespace (.mmkv-keys or impasto.mmkv-keys.*)",
        ));
    }
    Ok(normalized)
}

pub(crate) async fn get_or_create_master_key(
    platform: &NativePlugin,
    id: &str,
    options: &OpenSecureStorageOptions,
) -> Result<zeroize::Zeroizing<Vec<u8>>, StorageError> {
    let service = normalize_optional(options.service.as_deref(), "service")?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    let byte_length = u32::try_from(MASTER_KEY_BYTES)
        .map_err(|_| StorageError::new("crypt", "master key byte length overflow"))?;
    let hex: String = platform
        .request(
            "getOrCreateMasterKey",
            &MasterKeyRequest {
                id,
                service,
                access_group,
                accessible: options
                    .accessible
                    .unwrap_or(SecureAccessible::AfterFirstUnlockThisDeviceOnly),
                byte_length,
            },
        )
        .await?;
    let hex = zeroize::Zeroizing::new(hex);
    decode_hex_key(hex.as_str(), MASTER_KEY_BYTES)
}

pub(crate) async fn delete_master_key(
    platform: &NativePlugin,
    id: &str,
    options: Option<SecureOptions>,
) -> Result<(), StorageError> {
    let options = options.unwrap_or_default();
    let service = normalize_optional(options.service.as_deref(), "service")?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    let _: () = platform
        .request(
            "deleteMasterKey",
            &DeleteMasterKeyRequest {
                id,
                service,
                access_group,
            },
        )
        .await?;
    Ok(())
}

pub(crate) async fn get(
    platform: &NativePlugin,
    key: String,
    options: Option<SecureOptions>,
) -> Result<Option<String>, StorageError> {
    validate_key(&key)?;
    let options = options.unwrap_or_default();
    let service = validate_direct_service(options.service.as_deref())?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    Ok(platform
        .request(
            "get",
            &KeyRequest {
                key: &key,
                service,
                access_group,
            },
        )
        .await?)
}

pub(crate) async fn set(
    platform: &NativePlugin,
    key: String,
    value: String,
    options: Option<SecureWriteOptions>,
) -> Result<(), StorageError> {
    validate_key(&key)?;
    let options = options.unwrap_or_default();
    let service = validate_direct_service(options.service.as_deref())?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    let _: () = platform
        .request(
            "set",
            &SetRequest {
                key: &key,
                value: &value,
                service,
                access_group,
                accessible: options.accessible.unwrap_or_default(),
            },
        )
        .await?;
    Ok(())
}

pub(crate) async fn remove(
    platform: &NativePlugin,
    key: String,
    options: Option<SecureOptions>,
) -> Result<(), StorageError> {
    validate_key(&key)?;
    let options = options.unwrap_or_default();
    let service = validate_direct_service(options.service.as_deref())?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    let _: () = platform
        .request(
            "remove",
            &KeyRequest {
                key: &key,
                service,
                access_group,
            },
        )
        .await?;
    Ok(())
}

pub(crate) async fn contains(
    platform: &NativePlugin,
    key: String,
    options: Option<SecureOptions>,
) -> Result<bool, StorageError> {
    validate_key(&key)?;
    let options = options.unwrap_or_default();
    let service = validate_direct_service(options.service.as_deref())?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    Ok(platform
        .request(
            "contains",
            &KeyRequest {
                key: &key,
                service,
                access_group,
            },
        )
        .await?)
}

pub(crate) async fn clear(
    platform: &NativePlugin,
    options: Option<SecureOptions>,
) -> Result<(), StorageError> {
    let options = options.unwrap_or_default();
    let service = validate_direct_service(options.service.as_deref())?;
    let access_group = normalize_optional(options.access_group.as_deref(), "accessGroup")?;
    let _: () = platform
        .request(
            "clear",
            &ScopeRequest {
                service,
                access_group,
            },
        )
        .await?;
    Ok(())
}
