use objc2_app_kit::NSPasteboard;
use objc2_foundation::NSString;

pub(super) fn read_pasteboard_html() -> Option<String> {
    let text = pasteboard_string("public.html");
    if text.is_empty() { None } else { Some(text) }
}

pub(super) fn read_pasteboard() -> String {
    pasteboard_string("public.utf8-plain-text")
}

fn pasteboard_string(kind: &str) -> String {
    NSPasteboard::generalPasteboard()
        .stringForType(&NSString::from_str(kind))
        .map_or_else(String::new, |value| value.to_string())
}

pub(super) fn write_pasteboard(text: &str) -> bool {
    objc2::rc::autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        pasteboard.setString_forType(
            &NSString::from_str(text),
            &NSString::from_str("public.utf8-plain-text"),
        )
    })
}
