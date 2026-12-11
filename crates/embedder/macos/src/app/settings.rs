use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{NSApplication, NSFont, NSFontTextStyleBody, NSWorkspace};
use objc2_foundation::{NSDictionary, NSLocale};

use crate::pointer::scene_f32;

pub(super) fn current_settings() -> engine::session::PlatformSettings {
    let locale = NSLocale::currentLocale()
        .localeIdentifier()
        .to_string()
        .replace('_', "-");
    let mut text_scale = 1.0;
    let mut brightness = engine::session::Brightness::Light;
    let mut reduce_motion = false;
    let mut reduce_transparency = false;
    let mut high_contrast = false;
    let mut bold_text = false;
    if let Some(mtm) = MainThreadMarker::new() {
        let name = NSApplication::sharedApplication(mtm)
            .effectiveAppearance()
            .name()
            .to_string();
        brightness = appearance_brightness(&name);
        let workspace = NSWorkspace::sharedWorkspace();
        reduce_motion = workspace.accessibilityDisplayShouldReduceMotion();
        let reduce_transparency_selector =
            objc2::sel!(accessibilityDisplayShouldReduceTransparency);
        if workspace.respondsToSelector(reduce_transparency_selector) {
            // SAFETY: the runtime confirmed this optional selector is implemented.
            reduce_transparency =
                unsafe { msg_send![&*workspace, accessibilityDisplayShouldReduceTransparency] };
        }
        high_contrast = workspace.accessibilityDisplayShouldIncreaseContrast();
        let bold_selector = objc2::sel!(accessibilityDisplayShouldPreferBoldText);
        if workspace.respondsToSelector(bold_selector) {
            // SAFETY: the runtime confirmed this optional selector is implemented.
            bold_text = unsafe { msg_send![&*workspace, accessibilityDisplayShouldPreferBoldText] };
        }
        let options: Retained<NSDictionary<objc2_app_kit::NSFontTextStyleOptionKey, AnyObject>> =
            NSDictionary::new();
        let font = {
            // SAFETY: `options` is empty, the documented default for the body font.
            unsafe { NSFont::preferredFontForTextStyle_options(NSFontTextStyleBody, &options) }
        };
        text_scale = text_scale_from_point_size(font.pointSize());
    }
    engine::session::PlatformSettings {
        locale,
        text_scale,
        brightness,
        reduce_motion,
        reduce_transparency,
        bold_text,
        high_contrast,
    }
}

/// `Dark` when the appearance name contains `Dark`.
fn appearance_brightness(name: &str) -> engine::session::Brightness {
    if name.contains("Dark") {
        engine::session::Brightness::Dark
    } else {
        engine::session::Brightness::Light
    }
}

/// Body point size divided by 13, clamped to `[0.5, 3]`. Non-finite or non-positive sizes are 1.
fn text_scale_from_point_size(point_size: f64) -> f32 {
    if !point_size.is_finite() || point_size <= 0.0 {
        return 1.0;
    }
    let scale = scene_f32(point_size / 13.0);
    if !scale.is_finite() {
        return 1.0;
    }
    scale.clamp(0.5, 3.0)
}

#[cfg(test)]
mod settings_tests {
    use engine::session::Brightness;

    use super::{appearance_brightness, text_scale_from_point_size};

    #[test]
    fn dark_appearance_names_are_dark() {
        assert_eq!(
            appearance_brightness("NSAppearanceNameDarkAqua"),
            Brightness::Dark
        );
        assert_eq!(
            appearance_brightness("NSAppearanceNameAqua"),
            Brightness::Light
        );
        assert_eq!(
            appearance_brightness("NSAppearanceNameAccessibilityHighContrastDarkAqua"),
            Brightness::Dark
        );
    }

    #[test]
    fn text_scale_uses_body_point_size_over_thirteen() {
        assert_eq!(text_scale_from_point_size(13.0), 1.0);
        assert_eq!(text_scale_from_point_size(26.0), 2.0);
        assert_eq!(text_scale_from_point_size(0.0), 1.0);
        assert_eq!(text_scale_from_point_size(f64::NAN), 1.0);
        assert_eq!(text_scale_from_point_size(100.0), 3.0);
    }
}
