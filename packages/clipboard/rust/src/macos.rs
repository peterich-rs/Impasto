use objc2::rc::autoreleasepool;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::NSString;

use super::ClipboardError;

const TEXT_UTI: &str = "public.utf8-plain-text";

pub(super) fn get() -> String {
    autoreleasepool(|_| {
        NSPasteboard::generalPasteboard()
            .stringForType(&NSString::from_str(TEXT_UTI))
            .map_or_else(String::new, |text| text.to_string())
    })
}

pub(super) fn set(text: &str) -> Result<(), ClipboardError> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        if pasteboard.setString_forType(&NSString::from_str(text), &NSString::from_str(TEXT_UTI)) {
            Ok(())
        } else {
            Err(ClipboardError {
                code: "platform",
                message: "Could not write text to the macOS pasteboard".into(),
            })
        }
    })
}
