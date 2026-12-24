//! The viewer on a full graphics card. Ignored by default, because other
//! programs move the card's free memory; run on a quiet card with
//! `cargo test -p viewer --test out_of_memory -- --ignored`. The unit tests of
//! `viewer::render::memory` cover the same behavior with injected failures.
//!
//! The device here is created with a
//! memory budget of 5 % of the card, so wgpu reports genuine out-of-memory
//! errors while the tests hold little real memory. This binary owns its one
//! wgpu instance (see `viewer::render::gpu` for why there is only one per
//! process), and the tests take turns because they share its budget.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Mutex, OnceLock};

use viewer::render::{
    Frame, MeshPipeline, NEUTRAL, Options, PartAppearance, PartScene, RETRY_AFTER, default_camera,
    install_handler,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const MIB: u64 = 1024 * 1024;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Run `test` on a device of its own, with the budget to itself. The budget
/// follows the card's free memory, which other programs change at any time: a
/// failure counts only if the budget held still meanwhile.
fn on_a_full_card(test: impl Fn(&Gpu)) {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let budget = || fill(&gpu().device).1;
    for attempts_left in (0..4).rev() {
        let before = budget();
        let gpu = gpu();
        let Err(failure) = catch_unwind(AssertUnwindSafe(|| test(&gpu))) else {
            return;
        };
        drop(gpu);
        let after = budget();
        if attempts_left == 0 || before.abs_diff(after) < 8 * MIB {
            resume_unwind(failure);
        }
        eprintln!("the budget moved from {before} to {after} bytes: again");
    }
}

fn gpu() -> Gpu {
    static ADAPTER: OnceLock<wgpu::Adapter> = OnceLock::new();
    let adapter = ADAPTER.get_or_init(|| {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds {
                for_resource_creation: Some(5),
                for_device_loss: None,
            },
            ..Default::default()
        });
        // the discrete GPU where there is one: RADV counts memory only once
        // it is written, so its budget never fills here
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("a Vulkan adapter")
    });
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .expect("a device");
    Gpu { device, queue }
}

fn try_buffer(device: &wgpu::Device, size: u64) -> Option<wgpu::Buffer> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hog"),
        size,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    pollster::block_on(scope.pop()).is_none().then_some(buffer)
}

/// Take the memory the budget still allows, leaving 32 to 40 MiB: wgpu gives
/// up the device when its own small upload buffers do not fit. Panics when
/// the driver enforces no budget: the tests would prove nothing.
fn fill(device: &wgpu::Device) -> (Vec<wgpu::Buffer>, u64) {
    let reserve = try_buffer(device, 32 * MIB).expect("room for the reserve");
    let mut held = Vec::new();
    let mut total = 0;
    let mut size = 128 * MIB;
    while size >= 8 * MIB {
        match try_buffer(device, size) {
            Some(buffer) => {
                held.push(buffer);
                total += size;
                assert!(
                    total < 2048 * MIB,
                    "no memory budget is enforced here (VK_EXT_memory_budget missing?)"
                );
            }
            None => size /= 2,
        }
    }
    drop(reserve);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    (held, total)
}

/// A surface side whose 4x targets exceed `free` bytes and whose 1x depth
/// texture fits well inside it.
fn side_too_big_for_msaa(free: u64) -> u32 {
    ((free / 20) as f64).sqrt() as u32
}

/// `triangles` separate triangles, staged.
fn scene(triangles: usize) -> PartScene {
    let positions = (0..triangles)
        .flat_map(|i| {
            let x = (i % 300) as f32;
            let y = (i / 300) as f32;
            [[x, y, 0.0], [x + 0.9, y, 0.0], [x, y + 0.9, 5.0]]
        })
        .collect();
    let part = engine::parsing::Part {
        name: "sheet".into(),
        positions,
        triangle_colors: vec![None; triangles],
    };
    PartScene::from_parts(std::slice::from_ref(&part), NEUTRAL)
}

/// Prepare and draw one frame into a target of `side` pixels, submit it, and
/// return how many pixels it changed. `target` is allocated by the caller so
/// that it exists before memory runs out.
struct Screen {
    texture: wgpu::Texture,
    readback: wgpu::Buffer,
    side: u32,
}

impl Screen {
    fn new(gpu: &Gpu, side: u32) -> Self {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screen"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from((side * 4).next_multiple_of(256)) * u64::from(side),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            texture,
            readback,
            side,
        }
    }

    fn draw(&self, gpu: &Gpu, pipeline: &mut MeshPipeline, scene: &PartScene, msaa: u32) -> usize {
        let camera = default_camera(scene, 1.0);
        let poses = vec![Some(glam::Mat4::IDENTITY.to_cols_array_2d()); scene.parts.len()];
        let looks = vec![PartAppearance::default(); scene.parts.len()];
        let frame = Frame {
            camera: &camera,
            scene,
            poses: &poses,
            appearances: &looks,
            section: None,
            grid: None,
            markers: None,
            ghost: None,
            options: Options {
                wireframe: false,
                msaa,
            },
        };
        pipeline.prepare_parts(&gpu.device, &gpu.queue, (self.side, self.side), &frame);
        let view = self.texture.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        let side = self.side as f32;
        pipeline.render(&mut encoder, &view, [0.0, 0.0, side, side]);
        let row = (self.side * 4).next_multiple_of(256);
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.texture.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let inked = self
            .readback
            .slice(..)
            .get_mapped_range()
            .chunks(row as usize)
            .flat_map(|line| line[..self.side as usize * 4].chunks(4))
            .filter(|pixel| pixel[3] != 0)
            .count();
        self.readback.unmap();
        inked
    }
}

/// Too little memory for the multisample targets: the model still draws.
#[test]
#[ignore = "needs a graphics card with steady free memory"]
fn antialiasing_that_does_not_fit_leaves_the_model_drawn() {
    on_a_full_card(|gpu| {
        let (held, free) = fill(&gpu.device);
        drop(held);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let screen = Screen::new(gpu, side_too_big_for_msaa(free));
        let mut pipeline = MeshPipeline::new(&gpu.device, &gpu.queue, FORMAT);
        let inked = screen.draw(gpu, &mut pipeline, &scene(300), 4);
        assert!(inked > 0, "the model must draw without antialiasing");
        assert!(!pipeline.is_incomplete());
    });
}

/// Too little memory for the mesh: the frame goes through without it, and the
/// model appears once memory is free again.
#[test]
#[ignore = "needs a graphics card with steady free memory"]
fn a_mesh_that_does_not_fit_appears_when_memory_returns() {
    on_a_full_card(|gpu| {
        let screen = Screen::new(gpu, 256);
        let mut pipeline = MeshPipeline::new(&gpu.device, &gpu.queue, FORMAT);
        let small = scene(1);
        assert!(screen.draw(gpu, &mut pipeline, &small, 1) > 0);
        let big = scene(500_000);
        let (held, _) = fill(&gpu.device);
        assert_eq!(screen.draw(gpu, &mut pipeline, &big, 1), 0);
        assert!(pipeline.is_incomplete());
        drop(held);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        std::thread::sleep(RETRY_AFTER);
        assert!(screen.draw(gpu, &mut pipeline, &big, 1) > 0);
        assert!(!pipeline.is_incomplete());
    });
}

/// iced allocates on the same device and never checks: with the handler in
/// place its failure costs a frame, and the viewer still draws.
#[test]
#[ignore = "needs a graphics card with steady free memory"]
fn a_failed_allocation_outside_the_viewer_is_survived() {
    on_a_full_card(|gpu| {
        install_handler(&gpu.device);
        let screen = Screen::new(gpu, 256);
        let mut pipeline = MeshPipeline::new(&gpu.device, &gpu.queue, FORMAT);
        let (held, _) = fill(&gpu.device);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("someone else's"),
            size: 64 * MIB,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&buffer, 0, None);
        gpu.queue.submit([encoder.finish()]);
        drop(held);
        assert!(screen.draw(gpu, &mut pipeline, &scene(300), 1) > 0);
    });
}
