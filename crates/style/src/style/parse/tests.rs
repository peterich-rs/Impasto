use super::*;

#[test]
fn style_values_require_finite_numbers_and_integral_grid_lines() {
    for property in [
        "width",
        "opacity",
        "aspectRatio",
        "fontSize",
        "fontWeight",
        "translate",
        "animationDuration",
        "animationFrameRate",
        "gridColumnStart",
    ] {
        let key = StyleKey::parse(property).unwrap();
        for n in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                key.parse_value(StyleValue::Number(n)),
                Err(StyleError::InvalidValue),
                "{property}"
            );
            assert_eq!(
                key.number_value(n),
                Err(StyleError::InvalidValue),
                "{property}"
            );
        }
    }
    assert_eq!(
        StyleKey::Width.parse_value(StyleValue::Str("NaN%")),
        Err(StyleError::InvalidValue)
    );
    assert_eq!(
        StyleKey::FontSize.parse_value(StyleValue::Str("1e38rem")),
        Err(StyleError::InvalidValue)
    );
    assert_eq!(
        StyleKey::TransitionDuration.parse_value(StyleValue::Str("1e38s")),
        Err(StyleError::InvalidValue)
    );
    assert_eq!(
        StyleKey::GridColumnStart.number_value(1.5),
        Err(StyleError::InvalidValue)
    );
    assert!(StyleKey::GridColumnStart.number_value(-2.0).is_ok());
}

#[test]
fn cubic_bezier_rejects_junk_and_requires_unit_interval_x_coordinates() {
    for value in [
        "cubic-bezier(0,junk,0,1,1)",
        "cubic-bezier(-0.1,0,1,1)",
        "cubic-bezier(0,0,1.1,1)",
    ] {
        assert_eq!(
            timing_function(StyleValue::Str(value)),
            Err(StyleError::InvalidValue)
        );
    }
    assert_eq!(
        timing_function(StyleValue::Str("cubic-bezier(0,-1,1,2)")),
        Ok([0.0, -1.0, 1.0, 2.0])
    );
}
