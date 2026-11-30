use std::sync::Arc;

use engine::scene::{BACKDROP_TEXTURE, BlendMode, ColorSpace, ColorStop, Command, Gradient};

use super::{
    super::{
        harness::scene_builder::{
            BACKDROP_SHADER, SAMPLE_SHADER, SWAP_RED_BLUE, effect, group, material, shader,
            transform,
        },
        rect,
    },
    CORAL, GOLD, Sheet, TEAL, Tile, render_sheet,
};

#[test]
fn matrix_effects_color() {
    render_sheet(
        &Sheet {
            name: "sheet_effects_color",
            columns: 4,
            dpr: 2.0,
            tiles: &[
                "gaussian_and_compute_blur",
                "local_backdrop",
                "material",
                "tapered_material",
                "color_matrix",
                "multiply_screen",
                "opacity_before_blur",
                "expanded_blur",
                "shader_texture_uniform",
                "shader_backdrop",
                "shader_clip_ctm",
                "invalid_wgsl",
                "display_p3_stops",
                "bgra_linear_output",
                "anisotropic_blur",
                "dpr_geometry",
            ],
        },
        |index, _| tile(index),
    );
}

fn tile(index: usize) -> Tile {
    let split = || {
        vec![
            rect([5.0, 6.0, 36.0, 48.0], CORAL),
            rect([41.0, 6.0, 34.0, 48.0], [52, 103, 222, 255]),
            rect([11.0, 11.0, 59.0, 11.0], GOLD),
        ]
    };
    let blur = |x, y, w, h, sigma| Command::PushBlur { x, y, w, h, sigma };
    let opacity = |alpha| Command::PushOpacity {
        x: 18.0,
        y: 12.0,
        w: 45.0,
        h: 35.0,
        alpha,
    };
    let blend = |mode| Command::PushBlend {
        x: 12.0,
        y: 14.0,
        w: 55.0,
        h: 35.0,
        mode,
    };
    let bounds = [12.0, 12.0, 56.0, 37.0];
    let mut programs = Vec::new();
    let mut color = wgpu::SurfaceColorSpace::Srgb;
    let mut format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let commands = match index {
        0 => [0.8, 3.0, 9.0]
            .into_iter()
            .enumerate()
            .flat_map(|(i, sigma)| {
                let x = 4.0 + i as f32 * 25.0;
                group(
                    blur(x, 11.0, 23.0, 37.0, sigma),
                    [rect([x + 4.0, 15.0, 16.0, 30.0], [TEAL, GOLD, CORAL][i])],
                )
            })
            .collect(),
        1 => {
            let mut commands = split();
            commands.extend([
                Command::PushBackdropBlur {
                    x: 15.0,
                    y: 14.0,
                    w: 53.0,
                    h: 31.0,
                    sigma: 4.0,
                },
                Command::Pop,
            ]);
            commands
        }
        2 | 3 => {
            let mut commands = split();
            commands.extend([
                material(bounds, 4.0, if index == 2 { 0.0 } else { 0.7 }),
                Command::Pop,
            ]);
            commands
        }
        4 => group(
            Command::PushColorFilter {
                matrix: Arc::new(SWAP_RED_BLUE),
            },
            [
                rect([7.0, 12.0, 31.0, 36.0], CORAL),
                rect([42.0, 13.0, 28.0, 34.0], [65, 240, 195, 134]),
            ],
        ),
        5 => {
            let mut commands = split();
            commands.extend(group(
                blend(BlendMode::Multiply),
                group(
                    blend(BlendMode::Screen),
                    [
                        rect([22.0, 19.0, 45.0, 28.0], [180, 85, 233, 184]),
                        rect([10.0, 25.0, 56.0, 10.0], TEAL),
                    ],
                ),
            ));
            commands
        }
        6 => group(
            blur(12.0, 8.0, 55.0, 43.0, 2.0),
            group(
                opacity(129),
                group(
                    opacity(197),
                    [
                        rect([18.0, 12.0, 31.0, 30.0], GOLD),
                        rect([31.0, 21.0, 29.0, 25.0], CORAL),
                    ],
                ),
            ),
        ),
        7 => group(
            blur(29.0, 20.0, 22.0, 20.0, 5.0),
            [rect([29.0, 20.0, 22.0, 20.0], TEAL)],
        ),
        8 | 10 => {
            programs.push(shader(1, SAMPLE_SHADER, false));
            let fx = effect(
                1,
                bounds,
                &[0.22],
                &["wheel", "frame", "avatar-1", "avatar-9"],
            );
            if index == 8 {
                vec![fx]
            } else {
                group(
                    transform(13.0, -3.0, 0.21, 1.0, 1.0),
                    group(Command::clip(bounds, 10.0, None), [fx]),
                )
            }
        }
        9 => {
            programs.push(shader(2, BACKDROP_SHADER, false));
            let mut commands = split();
            commands.push(effect(2, bounds, &[], &[BACKDROP_TEXTURE]));
            commands
        }
        11 => {
            programs.push(shader(3, "fn effect_main( invalid wgsl", false));
            let mut commands = split();
            commands.push(effect(3, bounds, &[], &[]));
            commands
        }
        12 => {
            color = wgpu::SurfaceColorSpace::DisplayP3;
            [ColorSpace::Srgb, ColorSpace::DisplayP3]
                .into_iter()
                .enumerate()
                .map(|(i, space)| {
                    let mut command = rect([6.0 + i as f32 * 36.0, 15.0, 32.0, 29.0], TEAL);
                    if let Command::Rect { gradient, .. } = &mut command {
                        *gradient = Some(Gradient::Linear {
                            start: [0.0, 0.0],
                            end: [1.0, 1.0],
                            stops: vec![
                                ColorStop {
                                    offset: 0.0,
                                    color: [255, 0, 0, 255],
                                    space,
                                },
                                ColorStop {
                                    offset: 1.0,
                                    color: [0, 255, 0, 255],
                                    space,
                                },
                            ],
                        });
                    }
                    command
                })
                .collect()
        }
        13 => {
            format = wgpu::TextureFormat::Bgra8Unorm;
            split()
        }
        14 => group(
            transform(8.0, 28.0, 0.0, 10.0, 0.1),
            group(
                blur(1.0, 0.0, 5.0, 60.0, 1.4),
                [
                    rect([1.0, 0.0, 5.0, 60.0], CORAL),
                    rect([2.0, 3.0, 1.0, 70.0], GOLD),
                ],
            ),
        ),
        15 => vec![
            rect([9.0, 7.0, 62.0, 46.0], TEAL),
            rect([9.5, 7.5, 61.0, 45.0], [24, 34, 48, 255]),
            rect([20.25, 20.25, 39.5, 19.5], CORAL),
            rect([39.75, 9.0, 0.5, 41.0], GOLD),
        ],
        _ => unreachable!(),
    };
    Tile {
        commands,
        shaders: programs.into(),
        format,
        color,
    }
}
