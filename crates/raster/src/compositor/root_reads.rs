//! Plan root texture reads in painter order. Unknown bounds end a sharing run.
use super::{
    Image, Scene, clip::scissor, effects::blur_plan, expand_aligned, passes::union_pixels,
    translation,
};
use crate::compiler::{self, Affine, Effect, IDENTITY, PictureBounds};
use engine::scene::{BlendMode, LayerId, LayerKind};
use rustc_hash::FxHashMap;

pub(super) type Reader = (LayerId, Option<usize>);
type Rect = [u32; 4];

#[derive(Default)]
pub(super) struct RootReads {
    pub has_tail: bool,
    pub last: Option<Reader>,
    pub members: FxHashMap<Reader, usize>,
    pub groups: Vec<Shared>,
}

pub(super) struct Shared {
    pub area: Rect,
    pub remaining: usize,
    pub images: Option<(Image, Image)>,
}

#[derive(Default)]
struct Run {
    readers: smallvec::SmallVec<[Reader; 4]>,
    writes: super::passes::DirtyAreas,
    union: Rect,
    sum: u64,
    radius: f32,
}

struct Planner<'a> {
    scene: &'a Scene<'a>,
    size: [u32; 2],
    plan: RootReads,
    run: Run,
}

impl RootReads {
    pub fn analyze(scene: &Scene<'_>, root: LayerId, size: [u32; 2]) -> Self {
        let mut planner = Planner {
            scene,
            size,
            plan: Self::default(),
            run: Run::default(),
        };
        planner.layers(Some(root), IDENTITY);
        planner.end_run();
        planner.plan
    }
}

impl Planner<'_> {
    fn end_run(&mut self) {
        let run = std::mem::take(&mut self.run);
        if run.readers.len() >= 2 {
            let index = self.plan.groups.len();
            self.plan.groups.push(Shared {
                area: run.union,
                remaining: run.readers.len(),
                images: None,
            });
            self.plan
                .members
                .extend(run.readers.into_iter().map(|key| (key, index)));
        }
    }

    fn write(&mut self, bounds: PictureBounds) {
        self.plan.has_tail |= self.plan.last.is_some() && bounds != PictureBounds::Empty;
        if self.run.readers.is_empty() {
            return;
        }
        match bounds {
            PictureBounds::Empty => {}
            PictureBounds::Unbounded => self.end_run(),
            PictureBounds::Rect(rect) => {
                if let Some(area) = scissor(rect, self.scene.scale, self.size) {
                    self.run.writes.insert(area);
                }
            }
        }
    }

    fn backdrop(&mut self, key: Reader, bounds: PictureBounds, radius: f32, material: bool) {
        if !material && (!radius.is_finite() || radius <= 0.0) {
            return;
        }
        self.plan.last = Some(key);
        self.plan.has_tail = false;
        let PictureBounds::Rect(rect) = bounds else {
            self.end_run();
            return;
        };
        let Some(dst) = scissor(rect, self.scene.scale, self.size) else {
            self.end_run();
            return;
        };
        if !radius.is_finite() || radius <= 0.0 {
            self.end_run();
            return;
        }
        let [w, h] = self.size;
        let src = expand_aligned(
            dst,
            radius,
            1 << blur_plan(radius, self.size).0,
            [0, 0, w, h],
        );
        let pixels = |rect: Rect| u64::from(rect[2]) * u64::from(rect[3]);
        let union = union_pixels(self.run.union, src);
        // Compare exact radii. Rounding could merge visibly different kernels.
        if self.run.radius.to_bits() != radius.to_bits()
            || self.run.writes.intersects(src)
            || pixels(union) * 5 > (self.run.sum + pixels(src)) * 7
        {
            self.end_run();
        }
        self.run.union = if self.run.readers.is_empty() {
            src
        } else {
            union
        };
        self.run.sum += pixels(src);
        self.run.radius = radius;
        self.run.readers.push(key);
        self.run.writes.insert(dst);
    }

    fn layers(&mut self, mut current: Option<LayerId>, transform: Affine) {
        while let Some(id) = current {
            let Some(layer) = self.scene.layer(id) else {
                return;
            };
            current = layer.next;
            if self.scene.slice.is_some_and(|slice| !slice.contains(&id)) {
                continue;
            }
            let key = (id, None);
            let radius = |sigma| sigma * self.scene.scale * compiler::effect_scale(transform);
            match layer.kind {
                LayerKind::BackdropBlur { x, y, w, h, sigma } => {
                    self.backdrop(
                        key,
                        PictureBounds::rect([x, y, w, h]).transform(transform),
                        radius(sigma),
                        false,
                    );
                    self.layers(layer.first_child, transform);
                }
                LayerKind::BackdropMaterial {
                    bounds,
                    ref material,
                    ..
                } => {
                    if material.is_valid() {
                        self.backdrop(
                            key,
                            PictureBounds::rect(bounds).transform(transform),
                            radius(material.sigma),
                            true,
                        );
                    }
                    self.layers(layer.first_child, transform);
                }
                LayerKind::Offset { .. } | LayerKind::Transform { .. } => self.layers(
                    layer.first_child,
                    compiler::compose(transform, compiler::layer_transform(&layer.kind)),
                ),
                LayerKind::Clip { .. } | LayerKind::CornerClip { .. } => {
                    self.layers(layer.first_child, transform)
                }
                LayerKind::Picture { picture } => {
                    let Some(pic) = self.scene.pictures.get(&picture) else {
                        self.end_run();
                        continue;
                    };
                    let origin =
                        compiler::compose(transform, translation(pic.origin.0, pic.origin.1));
                    if !pic.reads_root {
                        if self.plan.last.is_some() {
                            self.write(
                                pic.bounds_in(origin, self.scene.scale)
                                    .0
                                    .expand(self.scene.scale.recip()),
                            );
                        }
                        continue;
                    }
                    // Nested effects and custom shaders can contain several reads.
                    // Keep the whole picture on its working target through replay.
                    if pic.has_shader_effect
                        || !pic.scope_blocks.is_empty()
                        || pic.scopes.iter().any(|s| s.state.groups.len() > 1)
                    {
                        self.end_run();
                        self.plan.last = Some(key);
                        self.plan.has_tail = false;
                        continue;
                    }
                    let mut previous = None;
                    for scope in &pic.scopes {
                        let group = scope.state.groups.first().copied();
                        if let Some(index) = group.filter(|_| group != previous) {
                            let g = pic.groups[index];
                            let placed = compiler::compose(origin, g.transform);
                            match g.effect {
                                Effect::BackdropBlur => self.backdrop(
                                    (id, group),
                                    g.bounds.map_or(PictureBounds::Unbounded, |rect| {
                                        PictureBounds::rect(rect).transform(placed)
                                    }),
                                    g.sigma * self.scene.scale * compiler::effect_scale(placed),
                                    false,
                                ),
                                Effect::BackdropMaterial(material, _) => {
                                    if material.is_valid() {
                                        self.backdrop(
                                            (id, group),
                                            g.bounds.map_or(PictureBounds::Unbounded, |rect| {
                                                PictureBounds::rect(rect).transform(placed)
                                            }),
                                            g.sigma
                                                * self.scene.scale
                                                * compiler::effect_scale(placed),
                                            true,
                                        );
                                    }
                                }
                                _ => {
                                    self.end_run();
                                    self.plan.last = Some(key);
                                    self.plan.has_tail = false;
                                }
                            }
                        }
                        previous = group;
                        if !scope.draws.is_empty() {
                            self.write(
                                scope
                                    .bounds_in(origin, self.scene.scale)
                                    .expand(self.scene.scale.recip()),
                            );
                        }
                    }
                }
                LayerKind::Fill { bounds, .. } => self.write(
                    PictureBounds::rect(bounds)
                        .transform(transform)
                        .expand(self.scene.scale.recip()),
                ),
                LayerKind::Paint(slot) => self.write(
                    PictureBounds::rect(slot.bounds)
                        .expand(slot.stroke_width * 0.5 + self.scene.scale.recip())
                        .transform(transform),
                ),
                LayerKind::PlatformView { .. } => {}
                LayerKind::Blend {
                    mode: BlendMode::Multiply,
                    ..
                } => {
                    self.end_run();
                    self.plan.last = Some(key);
                    self.plan.has_tail = false;
                }
                _ => {
                    self.plan.has_tail |= self.plan.last.is_some();
                    self.end_run();
                }
            }
        }
    }
}
