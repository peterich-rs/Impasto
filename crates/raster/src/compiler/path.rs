//! Triangulates Canvas fill geometry during picture compilation.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use engine::scene::{CanvasPath, FillRule, PathVerb};

use super::{Affine, Tessellation};
use crate::batch::{MeshFringe, lyon_fill_rule, tessellation_path};
use crate::cache::BudgetCache;
use crate::status::Status;

pub(super) struct PreparedPath {
    pub(super) buffers: Tessellation,
    pub(super) fringe: Option<(Tessellation, [f32; 4])>,
}

pub(super) fn prepare_path(
    path: &CanvasPath,
    tolerance: f32,
    direct: Option<(Affine, f32)>,
) -> Result<PreparedPath, Status> {
    Ok(PreparedPath {
        buffers: tessellate(path, tolerance)?,
        fringe: direct.and_then(|(transform, scale)| {
            let contour = crate::fringe::convex(path, tolerance)?;
            let fringe = crate::fringe::mesh(&contour, transform, scale)?;
            Some((fringe, MeshFringe::axes(transform, scale)))
        }),
    })
}

#[derive(PartialEq, Eq, Hash)]
struct AssetKey {
    hash: u64,
    fill: FillRule,
    tolerance: u32,
}

/// Keep a clip's mask reusable when only unrelated picture geometry changed.
#[derive(Clone, Debug)]
pub(crate) struct ClipPathKey {
    path: CanvasPath,
    tolerance: u32,
    hash: u64,
}

impl ClipPathKey {
    pub(super) fn new(path: &CanvasPath, tolerance: f32) -> Self {
        Self {
            path: path.clone(),
            tolerance: tolerance.to_bits(),
            hash: asset_hash(path),
        }
    }
}

impl PartialEq for ClipPathKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.tolerance == other.tolerance
            && self.path.fill == other.path.fill
            && (Arc::ptr_eq(&self.path.verbs, &other.path.verbs) || self.path == other.path)
    }
}

impl Eq for ClipPathKey {}

impl Hash for ClipPathKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
        self.tolerance.hash(state);
    }
}

fn asset_hash(path: &CanvasPath) -> u64 {
    let mut hash = rustc_hash::FxHasher::default();
    for verb in path.verbs.iter() {
        std::mem::discriminant(verb).hash(&mut hash);
        match *verb {
            PathVerb::Move(x, y) | PathVerb::Line(x, y) => [x, y].map(f32::to_bits).hash(&mut hash),
            PathVerb::Quad(x, y, x1, y1) => [x, y, x1, y1].map(f32::to_bits).hash(&mut hash),
            PathVerb::Cubic(x, y, x1, y1, x2, y2) => {
                [x, y, x1, y1, x2, y2].map(f32::to_bits).hash(&mut hash);
            }
            PathVerb::Close => {}
        }
    }
    hash.finish()
}

type AssetCache = BudgetCache<AssetKey, (CanvasPath, Arc<Tessellation>)>;

pub(super) fn prepare_asset(
    path: &CanvasPath,
    transform: Affine,
    scale: f32,
) -> Result<Arc<Tessellation>, Status> {
    static CACHE: OnceLock<Mutex<AssetCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BudgetCache::new(1024, 16 * 1024 * 1024)));
    let axes = MeshFringe::axes(transform, scale);
    let physical_scale = axes[0]
        .hypot(axes[1])
        .max(axes[2].hypot(axes[3]))
        .clamp(0.25, 128.0);
    let tolerance = 0.2 / physical_scale.log2().ceil().exp2();
    let key = AssetKey {
        hash: asset_hash(path),
        fill: path.fill,
        tolerance: tolerance.to_bits(),
    };
    if let Some((source, mesh)) = cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        && source == path
    {
        return Ok(Arc::clone(mesh));
    }
    let mesh = Arc::new(tessellate(path, tolerance)?);
    let bytes = size_of_val(path.verbs.as_ref())
        + size_of_val(mesh.vertices.as_slice())
        + size_of_val(mesh.indices.as_slice());
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((source, existing)) = cache.get(&key)
        && source == path
    {
        return Ok(Arc::clone(existing));
    }
    cache.insert(key, (path.clone(), Arc::clone(&mesh)), bytes);
    Ok(mesh)
}

/// Tessellates a path in canvas points into position+coverage vertices.
pub fn tessellate(
    canvas_path: &CanvasPath,
    tolerance: f32,
) -> Result<lyon_tessellation::VertexBuffers<[f32; 3], u32>, Status> {
    thread_local! {
        static TESSELLATOR: RefCell<lyon_tessellation::FillTessellator> =
            RefCell::new(lyon_tessellation::FillTessellator::new());
    }
    let mut buffers: lyon_tessellation::VertexBuffers<[f32; 3], u32> =
        lyon_tessellation::VertexBuffers::new();
    let path = tessellation_path(&canvas_path.verbs);
    let result = TESSELLATOR.with_borrow_mut(|tessellator| {
        tessellator.tessellate_path(
            &path,
            &lyon_tessellation::FillOptions::tolerance(tolerance)
                .with_fill_rule(lyon_fill_rule(canvas_path.fill)),
            &mut lyon_tessellation::BuffersBuilder::new(
                &mut buffers,
                |vertex: lyon_tessellation::FillVertex| {
                    let position = vertex.position();
                    [position.x, position.y, 1.0]
                },
            ),
        )
    });
    result.map_err(|error| {
        tracing::warn!(target: "impasto::canvas", %error, "path tessellation failed");
        Status::BadScene
    })?;
    Ok(buffers)
}

pub fn mesh_bounds(vertices: &[[f32; 3]]) -> [f32; 4] {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for vertex in vertices {
        min[0] = min[0].min(vertex[0]);
        min[1] = min[1].min(vertex[1]);
        max[0] = max[0].max(vertex[0]);
        max[1] = max[1].max(vertex[1]);
    }
    if min[0].is_infinite() {
        return [0.0; 4];
    }
    [min[0], min[1], max[0] - min[0], max[1] - min[1]]
}
