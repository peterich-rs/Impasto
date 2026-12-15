use base64::Engine as _;
use std::sync::Arc;

use super::{IMAGE_BODY_LIMIT, ImageError};

/// Candidate paths for a packaged image, in order of the requested pixel density.
pub fn asset_image_candidates(source: &str, scale_bucket: u8) -> Vec<String> {
    const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
    let Some(name) = source.strip_prefix("asset:") else {
        return Vec::new();
    };
    let Ok(name) = engine::session::document_relative(name) else {
        return Vec::new();
    };
    let explicit;
    let (stem, extensions) = match name.rsplit_once('.') {
        Some((stem, ext)) if EXTENSIONS.contains(&ext) => {
            explicit = [ext];
            (stem, explicit.as_slice())
        }
        _ => (name.as_str(), EXTENSIONS),
    };
    if stem.ends_with("@2x") || stem.ends_with("@3x") {
        return extensions
            .iter()
            .map(|ext| format!("{stem}.{ext}"))
            .collect();
    }
    let densities = match scale_bucket {
        3 => ["@3x", "@2x", ""],
        2 => ["@2x", "@3x", ""],
        _ => ["", "@2x", "@3x"],
    };
    densities
        .into_iter()
        .flat_map(|density| {
            extensions
                .iter()
                .map(move |ext| format!("{stem}{density}.{ext}"))
        })
        .collect()
}

/// Read a bounded resource from a directory-backed application bundle.
pub fn read_packaged_file(
    root: &std::path::Path,
    relative: &str,
    limit: usize,
) -> Result<Arc<[u8]>, String> {
    use std::fs::File;

    #[cfg(debug_assertions)]
    {
        use crate::dev_channel::AssetOverride;
        match crate::dev_channel::asset_override(relative) {
            AssetOverride::File(path) => {
                let file = File::open(path).map_err(|error| error.to_string())?;
                let len =
                    usize::try_from(file.metadata().map_err(|error| error.to_string())?.len())
                        .map_err(|error| error.to_string())?;
                return engine::session::read_asset_bytes(file, len, limit);
            }
            AssetOverride::Removed => return Err("asset was removed during development".to_owned()),
            AssetOverride::Packaged => {}
        }
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("asset is outside the package".to_owned());
    }
    let file = File::open(path).map_err(|error| error.to_string())?;
    let length = file.metadata().map_err(|error| error.to_string())?.len();
    let length = usize::try_from(length).map_err(|error| error.to_string())?;
    engine::session::read_asset_bytes(file, length, limit)
}

pub(crate) fn decode_data_image(source: &str) -> Result<Arc<[u8]>, ImageError> {
    let invalid = || {
        ImageError::coded(
            engine::session::ImageErrorCode::Decode,
            "invalid data image",
        )
    };
    let unsupported = || {
        ImageError::coded(
            engine::session::ImageErrorCode::Unsupported,
            "invalid data image",
        )
    };
    let over_limit = || {
        ImageError::coded(
            engine::session::ImageErrorCode::TooLarge,
            "image body exceeds limit",
        )
    };
    let (media, data) = source.split_once(',').ok_or_else(invalid)?;
    if data.len() > IMAGE_BODY_LIMIT.div_ceil(3) * 4 {
        return Err(over_limit());
    }
    let valid_signature: fn(&[u8]) -> bool = match media {
        "data:image/png;base64" => |bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "data:image/jpeg;base64" => |bytes| bytes.starts_with(b"\xff\xd8\xff"),
        "data:image/webp;base64" => {
            |bytes| bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
        }
        "data:image/gif;base64" => {
            |bytes| bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
        }
        _ => return Err(unsupported()),
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| invalid())?;
    if bytes.len() > IMAGE_BODY_LIMIT {
        return Err(over_limit());
    }
    if !valid_signature(&bytes) {
        return Err(invalid());
    }
    Ok(bytes.into())
}

#[cfg(test)]
mod development_asset_tests {
    use super::asset_image_candidates;

    #[test]
    fn imported_images_keep_their_format_and_select_the_matching_scale() {
        assert_eq!(
            asset_image_candidates("asset:photos/card.webp", 2),
            [
                "photos/card@2x.webp",
                "photos/card@3x.webp",
                "photos/card.webp"
            ]
        );
        assert_eq!(
            asset_image_candidates("asset:card@2x.png", 3),
            ["card@2x.png"]
        );
        assert_eq!(asset_image_candidates("asset:card", 1)[0], "card.png");
        assert!(asset_image_candidates("asset:../card", 1).is_empty());
    }
}
