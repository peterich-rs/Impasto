//! Frame uploads shared by every command buffer in a presentation.
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{
    Status,
    batch::{GpuMeshBuffer, MeshBuffer, PAINT_EXTRA_BYTES, PaintExtra},
    gpu::Gpu,
    pipelines::{EFFECT_VALUE_BYTES, EXTRA_BYTES, Layouts, ParamsUniform, ViewUniform},
};

const MAX_SLAB: usize = 16 * 1024 * 1024;
const MAX_GLOBAL_GROUPS: usize = 1024;
const VIEW_CACHE_SLOTS: usize = 256;
type ViewEntry = ([u32; size_of::<ViewUniform>() / 4], Address);

const STOPS_BYTES: usize = crate::pipelines::MAX_STOPS * 32;

struct Slab {
    buffer: wgpu::Buffer,
    data: Vec<u8>,
    capacity: usize,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Address {
    slab: usize,
    offset: u32,
}

impl Address {
    pub fn same_slab(self, other: Self) -> bool {
        self.slab == other.slab
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VertexSlice {
    buffer: wgpu::Buffer,
    start: u64,
    end: u64,
}

impl VertexSlice {
    pub fn whole(buffer: wgpu::Buffer) -> Self {
        let end = buffer.size();
        Self {
            buffer,
            start: 0,
            end,
        }
    }

    pub fn size(&self) -> u64 {
        self.end - self.start
    }

    pub fn append(&mut self, next: &Self) -> bool {
        if self.buffer != next.buffer || self.end != next.start {
            return false;
        }
        self.end = next.end;
        true
    }

    pub fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer.slice(self.start..self.end)
    }
}

struct Pool {
    slabs: Vec<Slab>,
    active: usize,
    block: usize,
    initial: usize,
    peak: usize,
    usage: wgpu::BufferUsages,
    max_slab: usize,
}

impl Pool {
    fn new(block: usize, usage: wgpu::BufferUsages) -> Self {
        Self {
            slabs: Vec::new(),
            active: 0,
            block,
            initial: block,
            peak: 0,
            usage,
            max_slab: MAX_SLAB,
        }
    }

    fn reset(&mut self) -> bool {
        let consolidate =
            self.block < self.max_slab && self.peak > self.block && self.slabs.len() > 1;
        if consolidate {
            self.block = self.peak.next_multiple_of(self.block).min(self.max_slab);
            self.slabs.clear();
        }
        self.peak = 0;
        self.active = 0;
        for slab in &mut self.slabs {
            slab.data.clear();
        }
        consolidate
    }

    fn push(
        &mut self,
        gpu: &Gpu,
        data: &[u8],
        alignment: usize,
    ) -> Result<(Address, bool), Status> {
        let length = data.len();
        let limit = Self::limit(gpu).min(self.max_slab);
        if length > limit {
            return Err(Status::OutOfMemory);
        }
        let mut created = false;
        loop {
            if self.active == self.slabs.len() {
                let capacity = self.block.max(length).next_multiple_of(4).min(limit);
                let mut staging = Vec::new();
                staging
                    .try_reserve_exact(capacity)
                    .map_err(|_| Status::OutOfMemory)?;
                self.slabs.push(Slab {
                    buffer: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("impasto frame slab"),
                        size: capacity as u64,
                        usage: self.usage | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    data: staging,
                    capacity,
                });
                created = true;
            }
            let slab = &mut self.slabs[self.active];
            let offset = slab.data.len().next_multiple_of(alignment);
            if offset <= slab.capacity && length <= slab.capacity - offset {
                let consumed = offset + length - slab.data.len();
                slab.data.resize(offset, 0);
                slab.data.extend_from_slice(data);
                self.peak = self.peak.saturating_add(consumed).min(self.max_slab);
                return Ok((
                    Address {
                        slab: self.active,
                        offset: u32::try_from(offset).map_err(|_| Status::OutOfMemory)?,
                    },
                    created,
                ));
            }
            self.active += 1;
        }
    }

    fn limit(gpu: &Gpu) -> usize {
        usize::try_from(gpu.caps.max_buffer_size)
            .unwrap_or(MAX_SLAB)
            .min(MAX_SLAB)
            / 4
            * 4
    }
}

pub struct BufferUpload<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub offset: u64,
    pub data: &'a [u8],
}

pub fn upload_encoder<'a>(
    gpu: &Gpu,
    prelude: &'a mut Option<wgpu::CommandEncoder>,
) -> &'a mut wgpu::CommandEncoder {
    prelude.get_or_insert_with(|| {
        gpu.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("impasto frame uploads"),
            })
    })
}

struct UploadSlot {
    belt: wgpu::util::StagingBelt,
    busy: Arc<AtomicBool>,
}

struct FrameRing {
    slots: [UploadSlot; 3],
    next: usize,
    submitted: Option<usize>,
}

impl FrameRing {
    fn new(gpu: &Gpu) -> Self {
        Self {
            slots: std::array::from_fn(|_| UploadSlot {
                belt: wgpu::util::StagingBelt::new(gpu.device.clone(), 256 * 1024),
                busy: Arc::default(),
            }),
            next: 0,
            submitted: None,
        }
    }

    fn encode<'a>(
        &mut self,
        gpu: &Gpu,
        prelude: &mut Option<wgpu::CommandEncoder>,
        uploads: impl Iterator<Item = BufferUpload<'a>>,
    ) -> Result<(), Status> {
        let slots = self.slots.len();
        let ready = (0..slots)
            .map(|offset| (self.next + offset) % slots)
            .find(|&index| !self.slots[index].busy.load(Ordering::Acquire));
        if let Some(index) = ready {
            let slot = &mut self.slots[index];
            let mut any = false;
            for upload in uploads {
                if let Some(size) = wgpu::BufferSize::new(upload.data.len() as u64) {
                    let slice = slot.belt.allocate(size, wgpu::BufferSize::MIN);
                    let mapped = slice.get_mapped_range_mut();
                    if let Ok(mut mapped) = mapped {
                        mapped.copy_from_slice(upload.data);
                        drop(mapped);
                        upload_encoder(gpu, prelude).copy_buffer_to_buffer(
                            slice.buffer(),
                            slice.offset(),
                            upload.buffer,
                            upload.offset,
                            size.get(),
                        );
                        any = true;
                    } else {
                        slot.belt = wgpu::util::StagingBelt::new(gpu.device.clone(), 256 * 1024);
                        return Err(Status::PresentFailed);
                    }
                }
            }
            if any {
                slot.belt
                    .finish_and_recall_on_submit(upload_encoder(gpu, prelude));
                self.submitted = Some(index);
                self.next = (index + 1) % slots;
            }
        } else {
            // A saturated queue can still present without waiting for a slot.
            for upload in uploads.filter(|upload| !upload.data.is_empty()) {
                gpu.queue
                    .write_buffer(upload.buffer, upload.offset, upload.data);
            }
        }
        Ok(())
    }

    fn submitted(&mut self, queue: &wgpu::Queue) {
        if let Some(index) = self.submitted.take() {
            let busy = Arc::clone(&self.slots[index].busy);
            busy.store(true, Ordering::Release);
            queue.on_submitted_work_done(move || busy.store(false, Ordering::Release));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Globals {
    View,
    Paint { stops: usize, extra: usize },
    Params(usize),
    RuntimeEffect(usize),
}

#[derive(Clone, Copy)]
pub enum Extra {
    None,
    Paint(PaintPage),
    Params(Address),
    RuntimeEffect(Address),
}

/// Both pages are part of a paint batch's binding key.
#[derive(Clone, Copy)]
pub struct PaintPage {
    pub stops: Address,
    pub extra: Address,
}

impl PaintPage {
    pub fn same_bindings(self, other: Self) -> bool {
        self.stops.slab == other.stops.slab && self.extra.slab == other.extra.slab
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DynamicGroup {
    pub group: wgpu::BindGroup,
    pub offsets: [u32; 2],
    pub count: usize,
}

impl DynamicGroup {
    pub fn offsets(&self) -> &[u32] {
        &self.offsets[..self.count]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ResidentVertexKey {
    Rect(u64),
    Glyph(u64, usize),
}

struct ResidentVertices {
    slice: VertexSlice,
    verified: Option<Box<[u8]>>,
}

struct ResidentVertexBlock {
    buffer: wgpu::Buffer,
    used: u64,
    ids: Vec<ResidentVertexKey>,
}

#[derive(Default)]
struct ResidentVertexPool {
    blocks: VecDeque<ResidentVertexBlock>,
    entries: FxHashMap<ResidentVertexKey, ResidentVertices>,
    bytes: u64,
}

impl ResidentVertexPool {
    const BLOCK_BYTES: u64 = 1024 * 1024;
    const MAX_BYTES: u64 = 16 * Self::BLOCK_BYTES;
    const MAX_RUNS: usize = 1024;

    fn upload(
        &mut self,
        gpu: &Gpu,
        id: ResidentVertexKey,
        bytes: &[u8],
    ) -> Result<(VertexSlice, u32), Status> {
        let size = u64::try_from(bytes.len()).map_err(|_| Status::OutOfMemory)?;
        let mut created = 0;
        if self.entries.len() >= Self::MAX_RUNS
            || self
                .blocks
                .back()
                .is_none_or(|block| block.used + size > block.buffer.size())
        {
            let capacity = size.max(Self::BLOCK_BYTES);
            while self.bytes + capacity > Self::MAX_BYTES || self.entries.len() >= Self::MAX_RUNS {
                let block = self.blocks.pop_front().ok_or(Status::OutOfMemory)?;
                self.bytes -= block.buffer.size();
                for id in block.ids {
                    self.entries.remove(&id);
                }
            }
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("impasto resident vertex block"),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.blocks.push_back(ResidentVertexBlock {
                buffer,
                used: 0,
                ids: Vec::new(),
            });
            self.bytes += capacity;
            created = 1;
        }
        let block = self.blocks.back_mut().ok_or(Status::OutOfMemory)?;
        let slice = VertexSlice {
            buffer: block.buffer.clone(),
            start: block.used,
            end: block.used + size,
        };
        gpu.queue.write_buffer(&block.buffer, slice.start, bytes);
        block.used = slice.end;
        block.ids.push(id);
        self.entries.insert(
            id,
            ResidentVertices {
                slice: slice.clone(),
                verified: matches!(id, ResidentVertexKey::Glyph(..)).then(|| bytes.into()),
            },
        );
        Ok((slice, created))
    }
}

pub struct FrameArena {
    ring: FrameRing,
    vertices: Pool,
    streamed_meshes: FxHashMap<u64, GpuMeshBuffer>,
    previous_meshes: FxHashSet<u64>,
    resident_vertices: ResidentVertexPool,
    resident_vertex_bytes: u64,
    seen_vertices: FxHashSet<ResidentVertexKey>,
    previous_vertices: FxHashSet<ResidentVertexKey>,
    pub mesh_upload_bytes: u64,
    uniforms: Pool,
    uniforms_replaced: bool,
    views: [Option<ViewEntry>; VIEW_CACHE_SLOTS],
    recent_view: Option<usize>,
    stops: Pool,
    stop_entries: FxHashMap<(u64, usize), Address>,
    paint: Pool,
    paint_entries: FxHashMap<[u32; size_of::<PaintExtra>() / 4], Address>,
    groups: FxHashMap<(usize, Globals), wgpu::BindGroup>,
    effect_value_groups: FxHashMap<usize, wgpu::BindGroup>,
    pub buffers_created: u32,
    pub bind_groups_created: u32,
}

impl FrameArena {
    pub fn new(gpu: &Gpu) -> Self {
        let mut paint = Pool::new(
            EXTRA_BYTES,
            if gpu.caps.paint_storage {
                wgpu::BufferUsages::STORAGE
            } else {
                wgpu::BufferUsages::UNIFORM
            },
        );
        paint.max_slab = if gpu.caps.paint_storage {
            usize::try_from(gpu.caps.max_storage_binding)
                .unwrap_or(MAX_SLAB)
                .min(MAX_SLAB)
                / 16
                * 16
        } else {
            EXTRA_BYTES
        };
        if gpu.caps.paint_storage {
            paint.block = (64 * 1024).min(paint.max_slab);
            paint.initial = paint.block;
        }

        Self {
            ring: FrameRing::new(gpu),
            vertices: Pool::new(
                640 * 1024,
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX,
            ),
            streamed_meshes: FxHashMap::default(),
            previous_meshes: FxHashSet::default(),
            resident_vertices: ResidentVertexPool::default(),
            resident_vertex_bytes: 0,
            seen_vertices: Default::default(),
            previous_vertices: Default::default(),
            mesh_upload_bytes: 0,
            uniforms_replaced: false,
            uniforms: Pool::new(256 * 1024, wgpu::BufferUsages::UNIFORM),
            views: [None; VIEW_CACHE_SLOTS],
            recent_view: None,
            stops: Pool {
                max_slab: STOPS_BYTES,
                ..Pool::new(STOPS_BYTES, wgpu::BufferUsages::UNIFORM)
            },
            stop_entries: FxHashMap::default(),
            paint,
            paint_entries: FxHashMap::default(),
            groups: FxHashMap::default(),
            effect_value_groups: FxHashMap::default(),
            buffers_created: 0,
            bind_groups_created: 0,
        }
    }

    pub fn reset(&mut self) {
        std::mem::swap(&mut self.seen_vertices, &mut self.previous_vertices);
        self.seen_vertices.clear();
        self.resident_vertex_bytes = 0;
        self.previous_meshes.clear();
        self.previous_meshes
            .extend(self.streamed_meshes.drain().map(|(id, _)| id));
        self.mesh_upload_bytes = 0;
        self.vertices.reset();
        self.views.fill(None);
        self.recent_view = None;
        let uniforms_changed = self.uniforms.reset();
        let paint_changed = self.paint.reset();
        if uniforms_changed {
            self.uniforms_replaced = true;
            self.effect_value_groups.clear();
        }
        let stops_changed = self.stops.reset();
        if uniforms_changed || paint_changed || stops_changed {
            self.groups.clear();
        }
        self.stop_entries.clear();
        self.paint_entries.clear();
        self.buffers_created = 0;
        self.bind_groups_created = 0;
    }

    pub fn trim(&mut self) {
        self.resident_vertices = ResidentVertexPool::default();
        self.seen_vertices.clear();
        self.previous_vertices.clear();
        self.views.fill(None);
        self.recent_view = None;
        self.streamed_meshes.clear();
        self.previous_meshes.clear();
        for pool in [
            &mut self.vertices,
            &mut self.uniforms,
            &mut self.stops,
            &mut self.paint,
        ] {
            pool.block = pool.initial;
            pool.peak = 0;
            pool.active = 0;
            if pool
                .slabs
                .first()
                .is_some_and(|slab| slab.capacity == pool.initial)
            {
                pool.slabs.truncate(1);
                pool.slabs[0].data.clear();
            } else {
                pool.slabs.clear();
            }
        }
        self.groups.clear();
        self.effect_value_groups.clear();
        self.stop_entries.clear();
        self.paint_entries.clear();
    }

    pub fn flush(
        &mut self,
        gpu: &Gpu,
        prelude: &mut Option<wgpu::CommandEncoder>,
    ) -> Result<(), Status> {
        let immediate = [&self.vertices, &self.uniforms, &self.stops, &self.paint]
            .into_iter()
            .flat_map(|pool| &pool.slabs)
            .map(|slab| BufferUpload {
                buffer: &slab.buffer,
                offset: 0,
                data: &slab.data,
            });
        self.ring.encode(gpu, prelude, immediate)
    }

    pub fn submitted(&mut self, gpu: &Gpu) {
        self.ring.submitted(&gpu.queue);
    }

    pub fn bytes_uploaded(&self) -> [u64; 4] {
        let mut bytes = [&self.vertices, &self.uniforms, &self.stops, &self.paint]
            .map(|pool| pool.slabs.iter().map(|slab| slab.data.len() as u64).sum());
        bytes[0] += self.resident_vertex_bytes;
        bytes
    }

    pub fn vertex_limit<T: bytemuck::Pod>(gpu: &Gpu) -> usize {
        Pool::limit(gpu) / size_of::<T>()
    }

    pub fn vertices<T: bytemuck::Pod>(
        &mut self,
        gpu: &Gpu,
        data: &[T],
    ) -> Result<VertexSlice, Status> {
        let bytes = bytemuck::cast_slice(data);
        let (address, created) = self.vertices.push(gpu, bytes, 4)?;
        self.buffers_created += u32::from(created);
        let start = u64::from(address.offset);
        Ok(VertexSlice {
            buffer: self.vertices.slabs[address.slab].buffer.clone(),
            start,
            end: start + bytes.len() as u64,
        })
    }

    pub fn mesh(&mut self, gpu: &Gpu, buffer: &MeshBuffer) -> Result<GpuMeshBuffer, Status> {
        if let Some(resident) = buffer.resident() {
            return Ok(resident.clone());
        }
        let MeshBuffer::Streamed {
            id,
            vertices,
            indices,
            resident,
        } = buffer
        else {
            return Err(Status::BadScene);
        };
        if let Some(upload) = self.streamed_meshes.get(id) {
            return Ok(upload.clone());
        }
        // A picture replayed across frames benefits from persistent geometry.
        let upload = if self.previous_meshes.contains(id) {
            let upload = GpuMeshBuffer::upload(gpu, vertices, indices)?;
            resident.set(upload.clone()).map_err(|_| Status::BadScene)?;
            self.buffers_created += 2;
            upload
        } else {
            let upload = GpuMeshBuffer {
                vertices: self.vertices(gpu, vertices)?,
                indices: self.vertices(gpu, indices)?,
            };
            self.streamed_meshes.insert(*id, upload.clone());
            upload
        };
        self.mesh_upload_bytes += upload.vertices.size() + upload.indices.size();
        Ok(upload)
    }

    pub fn resident_rects(
        &mut self,
        gpu: &Gpu,
        id: u64,
        rects: &[crate::batch::RectVertex],
    ) -> Result<Option<VertexSlice>, Status> {
        self.resident_slice(
            gpu,
            ResidentVertexKey::Rect(id),
            bytemuck::cast_slice(rects),
        )
    }

    pub fn resident_glyphs(
        &mut self,
        gpu: &Gpu,
        glyphs: &[crate::batch::GlyphVertex],
    ) -> Result<Option<VertexSlice>, Status> {
        let bytes = bytemuck::cast_slice(glyphs);
        if bytes.len() < 1024 || bytes.len() > MAX_SLAB {
            return Ok(None);
        }
        // The complete vertex stream includes the UVs and atlas layers from
        // this frame. Keep using its live bindings even when vertices repeat.
        let mut hash = rustc_hash::FxHasher::default();
        hash.write(bytes);
        self.resident_slice(
            gpu,
            ResidentVertexKey::Glyph(hash.finish(), bytes.len()),
            bytes,
        )
    }

    fn resident_slice(
        &mut self,
        gpu: &Gpu,
        id: ResidentVertexKey,
        bytes: &[u8],
    ) -> Result<Option<VertexSlice>, Status> {
        if let Some(cached) = self.resident_vertices.entries.get(&id) {
            return Ok(cached
                .verified
                .as_deref()
                .is_none_or(|verified| verified == bytes)
                .then(|| cached.slice.clone()));
        }
        if bytes.len() > MAX_SLAB {
            return Ok(None);
        }
        if !self.previous_vertices.contains(&id) {
            self.seen_vertices.insert(id);
            return Ok(None);
        }
        let (slice, created) = self.resident_vertices.upload(gpu, id, bytes)?;
        self.buffers_created += created;
        self.resident_vertex_bytes += bytes.len() as u64;
        Ok(Some(slice))
    }

    pub fn view(&mut self, gpu: &Gpu, uniform: &ViewUniform) -> Result<Address, Status> {
        let bits: [u32; size_of::<ViewUniform>() / 4] = bytemuck::cast(*uniform);
        if let Some(index) = self.recent_view
            && let Some((previous, address)) = self.views[index]
            && previous == bits
        {
            return Ok(address);
        }
        let mut hash = rustc_hash::FxHasher::default();
        bits.hash(&mut hash);
        let first = usize::try_from(hash.finish() % VIEW_CACHE_SLOTS as u64).unwrap_or_default();
        let mut slot = first;
        for offset in 0..VIEW_CACHE_SLOTS {
            let index = (first + offset) % VIEW_CACHE_SLOTS;
            match self.views[index] {
                Some((previous, address)) if previous == bits => {
                    self.recent_view = Some(index);
                    return Ok(address);
                }
                None => {
                    slot = index;
                    break;
                }
                _ => {}
            }
        }
        let address = self.uniform(gpu, uniform)?;
        self.views[slot] = Some((bits, address));
        self.recent_view = Some(slot);
        Ok(address)
    }

    pub fn uniform<T: bytemuck::Pod>(&mut self, gpu: &Gpu, value: &T) -> Result<Address, Status> {
        let (address, created) = self.uniforms.push(
            gpu,
            bytemuck::bytes_of(value),
            gpu.caps.min_uniform_align.max(256) as usize,
        )?;
        self.buffers_created += u32::from(created);
        Ok(address)
    }

    pub fn uniform_buffer(&self, address: Address) -> (&wgpu::Buffer, u32) {
        (&self.uniforms.slabs[address.slab].buffer, address.offset)
    }

    pub fn effect_values(
        &mut self,
        gpu: &Gpu,
        layouts: &Layouts,
        values: &[[f32; 4]; 5],
    ) -> Result<DynamicGroup, Status> {
        let address = self.uniform(gpu, values)?;
        let group = self
            .effect_value_groups
            .entry(address.slab)
            .or_insert_with(|| {
                self.bind_groups_created += 1;
                gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("impasto effect values"),
                    layout: &layouts.effect_values,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.uniforms.slabs[address.slab].buffer,
                            offset: 0,
                            size: wgpu::BufferSize::new(EFFECT_VALUE_BYTES),
                        }),
                    }],
                })
            });
        Ok(DynamicGroup {
            group: group.clone(),
            offsets: [address.offset, 0],
            count: 1,
        })
    }

    pub fn take_uniform_replacements(&mut self) -> bool {
        std::mem::take(&mut self.uniforms_replaced)
    }

    pub fn owns_uniform_buffer(&self, buffer: &wgpu::Buffer) -> bool {
        self.uniforms
            .slabs
            .iter()
            .any(|slab| &slab.buffer == buffer)
    }

    pub fn stops(&mut self, gpu: &Gpu, values: &[[f32; 4]]) -> Result<Address, Status> {
        if values.is_empty() && !self.stops.slabs.is_empty() {
            return Ok(Address {
                slab: self.stops.active,
                offset: 0,
            });
        }
        let bytes = bytemuck::cast_slice(values);
        let mut hash = rustc_hash::FxHasher::default();
        bytes.hash(&mut hash);
        let key = (hash.finish(), bytes.len());
        if let Some(&address) = self.stop_entries.get(&key) {
            let start = address.offset as usize;
            if self.stops.slabs[address.slab]
                .data
                .get(start..start + bytes.len())
                == Some(bytes)
            {
                return Ok(address);
            }
        }
        let (address, created) = self.stops.push(gpu, bytes, 16)?;
        self.stop_entries.insert(key, address);
        self.buffers_created += u32::from(created);
        Ok(address)
    }

    pub fn stop_index(address: Address) -> f32 {
        (address.offset / 16) as f32
    }

    pub fn paint(
        &mut self,
        gpu: &Gpu,
        stops: Address,
        value: Option<PaintExtra>,
    ) -> Result<(PaintPage, u32), Status> {
        let (extra, index) = if let Some(value) = value {
            let key = bytemuck::cast(value);
            let extra = if let Some(&address) = self.paint_entries.get(&key) {
                address
            } else {
                let address = self.push_paint(gpu, &value)?;
                self.paint_entries.insert(key, address);
                address
            };
            (extra, extra.offset / PAINT_EXTRA_BYTES)
        } else {
            if self.paint.slabs.is_empty() {
                let (_, created) = self.paint.push(gpu, &[], 16)?;
                self.buffers_created += u32::from(created);
            }
            (
                Address {
                    slab: self.paint.active,
                    offset: 0,
                },
                u32::MAX,
            )
        };
        Ok((PaintPage { stops, extra }, index))
    }

    fn push_paint(&mut self, gpu: &Gpu, value: &PaintExtra) -> Result<Address, Status> {
        let (address, created) = self.paint.push(gpu, bytemuck::bytes_of(value), 16)?;
        self.buffers_created += u32::from(created);
        Ok(address)
    }

    pub fn compiled_paint(
        &mut self,
        gpu: &Gpu,
        stops: Address,
        value: PaintExtra,
    ) -> Result<(PaintPage, u32), Status> {
        let extra = self.push_paint(gpu, &value)?;
        Ok((PaintPage { stops, extra }, extra.offset / PAINT_EXTRA_BYTES))
    }

    pub fn mesh_paints(
        &mut self,
        gpu: &Gpu,
        stops: Address,
        values: &[PaintExtra],
    ) -> Result<(PaintPage, u32), Status> {
        let (extra, created) = self.paint.push(gpu, bytemuck::cast_slice(values), 16)?;
        self.buffers_created += u32::from(created);
        Ok((PaintPage { stops, extra }, extra.offset / PAINT_EXTRA_BYTES))
    }

    pub fn group(
        &mut self,
        gpu: &Gpu,
        layouts: &Layouts,
        view: Address,
        extra: Extra,
    ) -> DynamicGroup {
        let (kind, offset) = match extra {
            Extra::Paint(page) => (
                Globals::Paint {
                    stops: page.stops.slab,
                    extra: page.extra.slab,
                },
                0,
            ),
            Extra::Params(params) => (Globals::Params(params.slab), params.offset),
            Extra::RuntimeEffect(params) => (Globals::RuntimeEffect(params.slab), params.offset),
            Extra::None => (Globals::View, 0),
        };
        let key = (view.slab, kind);
        if self.groups.len() >= MAX_GLOBAL_GROUPS
            && !self.groups.contains_key(&key)
            && let Some(evicted) = self.groups.keys().next().copied()
        {
            // Encoded and pending draws own their handles independently of this cache.
            self.groups.remove(&evicted);
        }
        let group = self.groups.entry(key).or_insert_with(|| {
            self.bind_groups_created += 1;
            let binding = |binding, buffer, size| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size),
                }),
            };
            let mut entries = vec![binding(
                0,
                &self.uniforms.slabs[view.slab].buffer,
                size_of::<ViewUniform>() as u64,
            )];
            let layout = match kind {
                Globals::View => &layouts.view,
                Globals::Paint { stops, extra } => {
                    entries.push(binding(
                        1,
                        &self.stops.slabs[stops].buffer,
                        STOPS_BYTES as u64,
                    ));
                    entries.push(binding(
                        2,
                        &self.paint.slabs[extra].buffer,
                        self.paint.slabs[extra].capacity as u64,
                    ));
                    &layouts.paint
                }
                Globals::Params(slab) => {
                    entries.push(binding(
                        1,
                        &self.uniforms.slabs[slab].buffer,
                        size_of::<ParamsUniform>() as u64,
                    ));
                    &layouts.effects
                }
                Globals::RuntimeEffect(slab) => {
                    entries.push(binding(
                        1,
                        &self.uniforms.slabs[slab].buffer,
                        size_of::<crate::runtime_effect::EffectParams>() as u64,
                    ));
                    &layouts.runtime_effect
                }
            };
            gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("impasto frame globals"),
                layout,
                entries: &entries,
            })
        });
        DynamicGroup {
            group: group.clone(),
            offsets: [view.offset, offset],
            count: if kind == Globals::View { 1 } else { 2 },
        }
    }
}
