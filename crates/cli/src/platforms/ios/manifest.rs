//! Shared macOS and iOS manifest helpers re-exported from the unified Darwin backend.

pub(crate) use crate::platforms::darwin::info_plist::{
    app_plist, ios_bundle_id as bundle_id, plist_json, plist_xml, swift_sources,
    write_privacy_manifest,
};
