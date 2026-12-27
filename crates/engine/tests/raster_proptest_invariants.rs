//! Deterministic seeded property tests verifying push/pop scope parity across
//! `Command::classify_scope`, `Picture::new` (`compute_picture_meta`), full Skia
//! playback (including skipped-scope `skip_command`), and partial-damage rendering.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "property test harness"
)]

use std::sync::Arc;

use impasto_engine::raster::{FontLibrary, PixelSize, RasterOptions, Rasterizer};
use impasto_engine::scene::{
    BlendMode, Command, CommandAction, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId,
    RectPaint,
};

struct SeededRng(u64);

impl SeededRng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_usize(&mut self, upper: usize) -> usize {
        usize::try_from(self.next_u64() % u64::try_from(upper).unwrap_or(1)).unwrap_or(0)
    }

    fn next_f32(&mut self, min: f32, max: f32) -> f32 {
        let unit = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        min + (max - min) * unit
    }
}

fn generate_command_stream(rng: &mut SeededRng, ops: usize) -> (Vec<Command>, usize) {
    let mut commands = Vec::with_capacity(ops * 2);
    let mut depth = 0usize;
    let mut active_pushes = 0usize;

    for _ in 0..ops {
        let action = rng.next_usize(14);
        match action {
            // Visible clip
            0 if depth < 6 => {
                commands.push(Command::PushClip {
                    x: rng.next_f32(0.0, 24.0),
                    y: rng.next_f32(0.0, 24.0),
                    w: rng.next_f32(16.0, 64.0),
                    h: rng.next_f32(16.0, 64.0),
                    corner_radius: rng.next_f32(0.0, 6.0),
                });
                depth += 1;
                active_pushes += 1;
            }
            // Offscreen/zero-area clip or opacity=0 that enters Playback::skip_command
            1 if depth < 6 => {
                let alpha = if rng.next_usize(2) == 0 { 0 } else { 180 };
                let x = if rng.next_usize(2) == 0 { 400.0 } else { 4.0 };
                commands.push(Command::PushOpacity {
                    x,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    alpha,
                });
                depth += 1;
                active_pushes += 1;
            }
            // Transform
            2 if depth < 6 => {
                commands.push(Command::PushTransform {
                    translate_x: rng.next_f32(-8.0, 8.0),
                    translate_y: rng.next_f32(-8.0, 8.0),
                    rotate_rad: rng.next_f32(-0.3, 0.3),
                    scale_x: rng.next_f32(0.5, 1.5),
                    scale_y: rng.next_f32(0.5, 1.5),
                });
                depth += 1;
                active_pushes += 1;
            }
            // Valid blur (pushes and requires matching Pop)
            3 if depth < 6 => {
                commands.push(Command::PushBlur {
                    x: 4.0,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    sigma: rng.next_f32(0.5, 4.0),
                });
                depth += 1;
                active_pushes += 1;
            }
            // Invalid blur (0, negative, NaN, inf) -> NoopPush (MUST NOT push or require Pop)
            4 => {
                let sigma = match rng.next_usize(4) {
                    0 => 0.0,
                    1 => -1.5,
                    2 => f32::NAN,
                    _ => f32::INFINITY,
                };
                commands.push(Command::PushBlur {
                    x: 4.0,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    sigma,
                });
            }
            // BlendMode::SrcOver -> NoopPush (MUST NOT push or require Pop)
            5 => {
                commands.push(Command::PushBlend {
                    x: 4.0,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    mode: BlendMode::SrcOver,
                });
            }
            // Non-SrcOver Blend -> real Push
            6 if depth < 6 => {
                let mode = if rng.next_usize(2) == 0 {
                    BlendMode::Multiply
                } else {
                    BlendMode::Screen
                };
                commands.push(Command::PushBlend {
                    x: 4.0,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    mode,
                });
                depth += 1;
                active_pushes += 1;
            }
            // ColorFilter -> real Push
            7 if depth < 6 => {
                commands.push(Command::PushColorFilter {
                    bounds: Some([4.0, 4.0, 48.0, 48.0]),
                    matrix: Arc::new([
                        [1.0, 0.0, 0.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 0.0, 1.0, 0.0],
                    ]),
                });
                depth += 1;
                active_pushes += 1;
            }
            // BackdropBlur -> real Push
            8 if depth < 6 => {
                commands.push(Command::PushBackdropBlur {
                    x: 4.0,
                    y: 4.0,
                    w: 48.0,
                    h: 48.0,
                    sigma: 2.0,
                });
                depth += 1;
                active_pushes += 1;
            }
            // Pop if currently nested
            9 | 10 if depth > 0 => {
                commands.push(Command::Pop);
                depth -= 1;
            }
            // Draw rect
            _ => {
                let r = (rng.next_u64() & 0xff) as u8;
                let g = ((rng.next_u64() >> 8) & 0xff) as u8;
                let b = ((rng.next_u64() >> 16) & 0xff) as u8;
                commands.push(
                    RectPaint {
                        color: [r, g, b, 220],
                        ..Default::default()
                    }
                    .command(
                        [
                            rng.next_f32(2.0, 32.0),
                            rng.next_f32(2.0, 32.0),
                            rng.next_f32(6.0, 28.0),
                            rng.next_f32(6.0, 28.0),
                        ],
                        rng.next_f32(0.0, 4.0),
                        None,
                    ),
                );
            }
        }
    }

    while depth > 0 {
        commands.push(Command::Pop);
        depth -= 1;
    }

    (commands, active_pushes)
}

fn build_tree(epoch: u64, picture: Arc<Picture>, badge_color: [f32; 4]) -> LayerTree {
    let mut tree = LayerTree::empty();
    tree.epoch = epoch;
    tree.layers = vec![
        Layer {
            kind: LayerKind::Offset { x: 0.0, y: 0.0 },
            parent: None,
            first_child: Some(LayerId(1)),
            next: None,
        },
        Layer {
            kind: LayerKind::Picture {
                picture: PictureId(1),
            },
            parent: Some(LayerId(0)),
            first_child: None,
            next: Some(LayerId(2)),
        },
        Layer {
            kind: LayerKind::Fill {
                bounds: [68.0, 8.0, 20.0, 20.0],
                radius: 2.0,
                corners: None,
                color: badge_color,
            },
            parent: Some(LayerId(0)),
            first_child: None,
            next: None,
        },
    ];
    tree.pictures = vec![picture];
    tree
}

#[test]
fn prop_push_pop_four_consumers_agree() {
    let mut rng = SeededRng::new(0x5EED_CAFE_1234_5678);
    let size = PixelSize::new(96, 96);

    let mut incremental =
        Rasterizer::headless(RasterOptions::default(), FontLibrary::new()).expect("incremental");

    for case in 0..320usize {
        let op_count = 6 + rng.next_usize(24);
        let (commands, expected_pushes) = generate_command_stream(&mut rng, op_count);

        // Consumer 1: Command::classify_scope stack balance agreement.
        let mut classified_depth = 0isize;
        let mut classified_pushes = 0usize;
        let mut classified_pops = 0usize;
        for cmd in &commands {
            match cmd.classify_scope() {
                CommandAction::Push(_) => {
                    classified_depth += 1;
                    classified_pushes += 1;
                }
                CommandAction::NoopPush => {}
                CommandAction::Pop => {
                    classified_depth -= 1;
                    classified_pops += 1;
                    assert!(
                        classified_depth >= 0,
                        "case {case}: classify_scope stack underflow"
                    );
                }
                CommandAction::Draw(_) => {}
            }
        }
        assert_eq!(classified_depth, 0, "case {case}: unbalanced final depth");
        assert_eq!(classified_pushes, expected_pushes);
        assert_eq!(classified_pops, expected_pushes);

        // Consumer 2: Picture::new (`compute_picture_meta`) produces valid finite metadata.
        let picture = Arc::new(Picture::new(
            PictureId(1),
            (case as u64) + 1,
            (0.0, 0.0),
            commands.into(),
        ));
        if let impasto_engine::scene::PaintBounds::Finite(bounds) = picture.bounds() {
            assert!(
                bounds.iter().all(|v| v.is_finite()),
                "case {case}: non-finite picture bounds {bounds:?}"
            );
        }

        // Consumer 3 & 4: Full Skia playback + incremental damage path agree pixel-for-pixel.
        let epoch_a = (case as u64) * 2 + 1;
        let epoch_b = epoch_a + 1;
        let tree_a = build_tree(epoch_a, Arc::clone(&picture), [0.2, 0.6, 0.9, 1.0]);
        let tree_b = build_tree(epoch_b, Arc::clone(&picture), [0.9, 0.3, 0.2, 1.0]);

        incremental
            .submit_shared_layers(Arc::new(tree_a), 1.0, |_| None)
            .expect("submit frame A");
        let _ = incremental.render_rgba(size).expect("render frame A");

        incremental
            .submit_shared_layers(Arc::new(tree_b.clone()), 1.0, |_| None)
            .expect("submit frame B");
        let incremental_pixels = incremental.render_rgba(size).expect("render frame B");

        // Compare against a fresh full-frame render on every 8th case (40 full pixel comparisons).
        if case % 8 == 0 {
            let mut fresh =
                Rasterizer::headless(RasterOptions::default(), FontLibrary::new()).expect("fresh");
            fresh
                .submit_shared_layers(Arc::new(tree_b), 1.0, |_| None)
                .expect("fresh submit");
            let fresh_pixels = fresh.render_rgba(size).expect("fresh render");
            assert_eq!(
                incremental_pixels, fresh_pixels,
                "case {case}: incremental damage render diverged from full render"
            );
        }
    }
}
