use std::sync::Arc;

use engine::{
    motion::{Easing, MotionCurve},
    scene::{
        CanvasComposite, CanvasOp, CanvasTextOp, Command, CompositorProp, CompositorTrack,
        CompositorTrackId, CompositorTransform, DashPattern, LayerId, LineCap, LineJoin,
    },
};

use super::{
    assets::{map_path, vector_asset},
    scene_builder::paint,
};
use crate::ParleyShaper;

pub(in crate::tests) fn stroke(count: u16, [w, h]: [f32; 2], index: u16, dashed: bool) -> CanvasOp {
    let points = (0..=count)
        .map(|point| {
            let phase = f32::from(point) * 0.19 + f32::from(index);
            [
                f32::from(point) / f32::from(count) * w,
                (0.5 + phase.sin() * 0.42) * h,
            ]
        })
        .collect();
    CanvasOp::StrokeSegments {
        points,
        polyline: true,
        closed: false,
        width: 1.0 + f32::from(index % 4),
        cap: LineCap::Round,
        join: if index.is_multiple_of(2) {
            LineJoin::Miter
        } else {
            LineJoin::Round
        },
        miter_limit: 3.0,
        dash: dashed.then_some(DashPattern {
            on: 4.0,
            off: 4.0,
            offset: f32::from(index % 7),
        }),
        paint: paint(
            [
                224,
                119,
                75,
                if index.is_multiple_of(3) { 140 } else { 255 },
            ],
            CanvasComposite::SourceOver,
        ),
    }
}

pub(in crate::tests) fn bars(count: u16, [x, y, w, h]: [f32; 4], radius: f32) -> CanvasOp {
    CanvasOp::RectBatch {
        bounds: (0..count)
            .map(|i| {
                let level = f32::from(i % 29) / 29.0;
                let x = x + f32::from(i % 337) / 337.0 * w;
                let y = y + f32::from((i / 337) % 71) / 71.0 * h;
                [x, y, w / 338.0 * (1.0 + level), h / 72.0]
            })
            .collect(),
        radius,
        color: [55, 184, 171, 255],
        alpha: 208,
    }
}

pub(in crate::tests) fn vectors(count: u16, [w, h]: [f32; 2]) -> impl Iterator<Item = CanvasOp> {
    let assets: Vec<_> = (0..16).map(vector_asset).collect();
    (0..count).map(move |i| {
        let asset = &assets[usize::from(i % 16)];
        let (s, c) = (f32::from(i % 31) * 0.2).sin_cos();
        let scale = 0.4 + f32::from(i % 5) * 0.12;
        let transform = [
            scale * c,
            scale * s,
            -scale * s * 0.8,
            scale * c * 0.8,
            f32::from(i.wrapping_mul(371) % 997) / 997.0 * w,
            f32::from(i.wrapping_mul(719) % 983) / 983.0 * h,
        ];
        CanvasOp::Vector {
            path: map_path(asset, transform),
            asset: asset.clone(),
            transform,
            paint: paint([239, 196, 87, 230], CanvasComposite::SourceOver),
        }
    })
}

pub(in crate::tests) fn canvas_label(
    shaper: &mut ParleyShaper,
    label: Arc<str>,
    [x, y]: [f32; 2],
    rotate: f32,
) -> CanvasOp {
    let Command::Text { shaped, .. } =
        super::super::p0::bench_text(shaper, Arc::clone(&label), 9.0, 50.0, false)
    else {
        unreachable!()
    };
    let (s, c) = rotate.sin_cos();
    CanvasOp::Text(CanvasTextOp {
        x: 0.0,
        y: 0.0,
        anchor_x: 0.0,
        utf8: label,
        compress: 0.85,
        shaped,
        ctm: [c, s, -s, c, x, y],
        paint: paint([235, 240, 245, 255], CanvasComposite::SourceOver),
    })
}

pub(in crate::tests) fn track(
    id: u16,
    layer: LayerId,
    prop: CompositorProp,
    from: f32,
    to: f32,
) -> CompositorTrack {
    let transform = matches!(
        prop,
        CompositorProp::TranslateX
            | CompositorProp::TranslateY
            | CompositorProp::Rotate
            | CompositorProp::Scale
    )
    .then_some(CompositorTransform {
        translate: [0.0; 2],
        rotate_rad: 0.0,
        scale: [1.0; 2],
        pivot: None,
    });
    CompositorTrack::new(
        CompositorTrackId(u64::from(id)),
        layer,
        prop,
        0.0,
        MotionCurve::Tween {
            from,
            to,
            duration_ms: 1_500.0,
            easing: Easing::Linear,
        },
        None,
        transform,
    )
}
