use super::*;
use engine::scene::{
    BoxShadow, Command, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId, StrokeLineStyle,
};

fn push_layer(
    tree: &mut LayerTree,
    tails: &mut Vec<Option<LayerId>>,
    parent: Option<LayerId>,
    kind: LayerKind,
) -> LayerId {
    let id = LayerId(u32::try_from(tree.layers.len()).unwrap());
    if let Some(parent) = parent {
        let index = parent.0 as usize;
        if let Some(tail) = tails[index].replace(id) {
            tree.layers[tail.0 as usize].next = Some(id);
        } else {
            tree.layers[index].first_child = Some(id);
        }
    }
    tails.push(None);
    tree.layers.push(Layer {
        kind,
        parent,
        first_child: None,
        next: None,
    });
    id
}

#[test]
fn compute_platform_view_slices_splits_around_nested_views() {
    let fill = |x: f32| LayerKind::Fill {
        bounds: [x, 0.0, 10.0, 10.0],
        radius: 0.0,
        corners: None,
        color: [1.0, 1.0, 1.0, 1.0],
    };

    // No platform views -> empty slice list.
    let mut tree = LayerTree::empty();
    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
    assert!(compute_platform_view_slices(&tree).is_empty());

    // Two platform views nested under a container yield 3 slices, with ancestors in every used slice.
    let mut tree = LayerTree::empty();
    let mut tails = Vec::new();
    let root = push_layer(
        &mut tree,
        &mut tails,
        None,
        LayerKind::Offset { x: 0.0, y: 0.0 },
    );
    let back = push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
    let group = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::Opacity {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            alpha: 200,
        },
    );
    let view1_mid = push_layer(&mut tree, &mut tails, Some(group), fill(10.0));
    let _view1 = push_layer(
        &mut tree,
        &mut tails,
        Some(group),
        LayerKind::PlatformView {
            node: 101,
            bounds: [0.0, 0.0, 100.0, 100.0],
        },
    );
    let between = push_layer(&mut tree, &mut tails, Some(group), fill(20.0));
    let _view2 = push_layer(
        &mut tree,
        &mut tails,
        Some(root),
        LayerKind::PlatformView {
            node: 102,
            bounds: [0.0, 0.0, 50.0, 50.0],
        },
    );
    let front = push_layer(&mut tree, &mut tails, Some(root), fill(30.0));

    let slices = compute_platform_view_slices(&tree);
    assert_eq!(slices.len(), 3);
    assert!(slices[0].contains(&root));
    assert!(slices[0].contains(&back));
    assert!(slices[0].contains(&group));
    assert!(slices[0].contains(&view1_mid));
    assert!(!slices[0].contains(&between));
    assert!(!slices[0].contains(&front));

    assert!(slices[1].contains(&root));
    assert!(slices[1].contains(&group));
    assert!(slices[1].contains(&between));
    assert!(!slices[1].contains(&back));
    assert!(!slices[1].contains(&front));

    assert!(slices[2].contains(&root));
    assert!(slices[2].contains(&front));
    assert!(!slices[2].contains(&group));
}

#[test]
fn gaussian_shadow_cache_reuses_blurred_image_and_tracks_passes() {
    let Some(mut surface) = skia_safe::surfaces::raster_n32_premul((128, 128)) else {
        panic!("failed to create raster test surface");
    };
    let fonts = FontLibrary::default();
    let textures = FxHashMap::default();
    let mut effects = RuntimeEffectCache::default();
    let mut path_cache = crate::canvas2d::SkPathCache::default();
    let mut text_cache = super::TextPlaybackCache::default();
    let mut shadows = ShadowCache::default();
    let overrides = HashMap::new();
    let uniforms = HashMap::new();

    let make_tree = |x: f32, y: f32| {
        let mut tree = LayerTree::empty();
        let picture_id = PictureId(1);
        tree.pictures.push(Arc::new(Picture::new(
            picture_id,
            1,
            (0.0, 0.0),
            Arc::from([Command::Rect {
                x,
                y,
                w: 40.0,
                h: 24.0,
                corner_radius: 6.0,
                color: [255, 255, 255, 255],
                stroke_width: 0.0,
                stroke_color: [0, 0, 0, 0],
                stroke_style: StrokeLineStyle::Solid,
                gradient: None,
                shadow: None,
                box_shadows: Arc::from([BoxShadow {
                    offset: [0.0, 2.0],
                    blur_sigma: 2.0,
                    spread: 0.0,
                    color: [0, 0, 0, 80],
                    inset: false,
                }]),
            }]),
        )));
        tree.layers.push(Layer {
            kind: LayerKind::Picture {
                picture: picture_id,
            },
            parent: None,
            first_child: None,
            next: None,
        });
        tree
    };

    let first = render_tree(
        surface.canvas(),
        &make_tree(16.0, 16.0),
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(128, 128),
        0.0,
    );
    assert_eq!(first.stats.offscreen_passes, 1);
    assert_eq!(first.stats.passes, 2);

    // Second render at a different (x, y) position with identical shape/sigma/color hits cache.
    let second = render_tree(
        surface.canvas(),
        &make_tree(40.0, 48.0),
        None,
        &fonts,
        &textures,
        &mut effects,
        &mut path_cache,
        &mut text_cache,
        &mut shadows,
        None,
        &overrides,
        &uniforms,
        None,
        None,
        1.0,
        PixelSize::new(128, 128),
        0.0,
    );
    assert_eq!(second.stats.offscreen_passes, 0);
    assert_eq!(second.stats.passes, 1);
}
