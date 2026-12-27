pub use embedder::types::images::{asset_image_candidates, decode_data_image, read_packaged_file};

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
