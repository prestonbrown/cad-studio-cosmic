//! GPU residency: what each staged part, overlay, and ghost part holds on
//! the device, keyed by the content identity that decides re-upload.

use std::hash::Hasher;

use super::memory::{Item, OutOfMemory, Resting, filled_buffer, guarded};
use super::{GpuPart, GridVertex, Model, PartScene};

/// A part's GPU residency: its vertex buffer, draw count, and the content
/// identity the buffer currently holds — the transform is NOT part of it
/// (poses write the model uniform per frame). Built by `prepare_parts`
/// when a part's hash differs; untouched otherwise.
pub(super) struct ResidentPart {
    pub(super) content_hash: u64,
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) vertex_count: u32,
    /// The wireframe line list as a u32 index buffer into `vertex_buf`
    /// (2 indices per edge) and its index count.
    pub(super) edge_buf: wgpu::Buffer,
    pub(super) edge_count: u32,
    /// Group 1 for this part's draws: the model transform + appearance.
    pub(super) model_bg: wgpu::BindGroup,
    /// The model uniform behind `model_bg` — every prepare writes the
    /// frame's pose and appearance into it (80 B), the whole per-frame
    /// cost of moving or recoloring a part.
    pub(super) model_buf: wgpu::Buffer,
}

impl ResidentPart {
    pub(super) fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        model_layout: &wgpu::BindGroupLayout,
        part: &GpuPart,
    ) -> Result<Self, OutOfMemory> {
        let label = &part.name;
        let vertex_buf = filled_buffer(
            device,
            queue,
            &format!("part {label} vertices"),
            bytemuck::cast_slice(&part.vertices),
            wgpu::BufferUsages::VERTEX,
        )?;
        // the edge list derives from the staged vertices, so the content
        // hash covers it too
        let (edge_buf, edge_count) =
            edge_buffer(device, queue, &format!("part {label} edges"), &part.edges)?;
        // zeroed until the frame's pose write, which precedes any draw
        let model_buf = filled_buffer(
            device,
            queue,
            &format!("part {label} model"),
            bytemuck::bytes_of(&Model {
                transform: [[0.0; 4]; 4],
                collision: 0.0,
                alpha: 0.0,
                _pad: [0.0; 2],
            }),
            wgpu::BufferUsages::UNIFORM,
        )?;
        let model_bg = guarded(device, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                layout: model_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: model_buf.as_entire_binding(),
                }],
                label: Some(&format!("part {label} model bindings")),
            })
        })?;
        Ok(Self {
            content_hash: part.content_hash,
            vertex_buf,
            vertex_count: part.vertices.len() as u32,
            edge_buf,
            edge_count,
            model_bg,
            model_buf,
        })
    }
}

/// A line list as a u32 index buffer, with its index count.
fn edge_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    edges: &[[u32; 2]],
) -> Result<(wgpu::Buffer, u32), OutOfMemory> {
    let indices = edges.as_flattened();
    let buffer = filled_buffer(
        device,
        queue,
        label,
        bytemuck::cast_slice(indices),
        wgpu::BufferUsages::INDEX,
    )?;
    Ok((buffer, indices.len() as u32))
}

/// An overlay's GPU residency — the same content-identity contract as
/// [`ResidentPart`], over the unlit meshes staged by [`grid::geometry`]
/// and [`markers::geometry`].
pub(super) struct ResidentGrid {
    pub(super) content_hash: u64,
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) vertex_count: u32,
}

/// Content-hash-keyed overlay residency — the staging step both overlay
/// slots (`grid`, `marker`) share: (re)build the vertex buffer only when
/// the content identity differs from what the slot holds; `None` drops
/// the slot entirely. `label` names the buffer for debuggers.
///
/// A mesh that does not fit leaves the slot empty and rests in `resting`.
pub(super) fn stage_overlay(
    slot: &mut Option<ResidentGrid>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mesh: Option<(u64, &[GridVertex], &str)>,
    resting: &mut Resting,
) -> Result<(), OutOfMemory> {
    let Some((content_hash, vertices, label)) = mesh else {
        *slot = None;
        return Ok(());
    };
    if slot
        .as_ref()
        .is_some_and(|r| r.content_hash == content_hash)
    {
        return Ok(());
    }
    *slot = None;
    let item = Item::Mesh(content_hash);
    if !resting.may_try(item) {
        return Err(OutOfMemory);
    }
    *slot = Some(ResidentGrid {
        content_hash,
        vertex_buf: filled_buffer(
            device,
            queue,
            &format!("{label} vertices"),
            bytemuck::cast_slice(vertices),
            wgpu::BufferUsages::VERTEX,
        )
        .inspect_err(|_| resting.failed(item))?,
        vertex_count: vertices.len() as u32,
    });
    Ok(())
}

/// A ghost part's GPU residency — [`ResidentPart`] minus the model
/// uniform: the ghost draws through the camera-only layout (upstream
/// parents ghostEntity straight under `content`, so there is no per-part
/// pose to carry). The vertex buffer holds the ghost scene's staged
/// bytes; the edge index buffer is the line list this part draws.
pub(super) struct ResidentGhostPart {
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) edge_buf: wgpu::Buffer,
    pub(super) edge_count: u32,
}

impl ResidentGhostPart {
    pub(super) fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        part: &GpuPart,
    ) -> Result<Self, OutOfMemory> {
        let label = &part.name;
        let vertex_buf = filled_buffer(
            device,
            queue,
            &format!("ghost {label} vertices"),
            bytemuck::cast_slice(&part.vertices),
            wgpu::BufferUsages::VERTEX,
        )?;
        let (edge_buf, edge_count) =
            edge_buffer(device, queue, &format!("ghost {label} edges"), &part.edges)?;
        Ok(Self {
            vertex_buf,
            edge_buf,
            edge_count,
        })
    }
}

/// Whole-scene identity of a ghost [`PartScene`]: the part count and every
/// part's content hash — the key that stands in for upstream's ghostID
/// swap (ModelViewer.swift:171-174 restages the ghost when ghostID or the
/// mesh changes). The per-part identities are already computed at staging
/// (pin included), so this is O(parts), not O(vertices).
pub(super) fn ghost_identity(scene: &PartScene) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write_usize(scene.parts.len());
    for part in &scene.parts {
        h.write_u64(part.content_hash);
    }
    h.finish()
}
