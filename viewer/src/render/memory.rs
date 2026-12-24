//! Running out of graphics memory. wgpu hands back an unusable resource when
//! an allocation fails and reports the failure on the side; unhandled, that
//! report is a panic. [`guarded`] turns it into a `Result` for everything the
//! viewer allocates, and [`install_handler`] covers the allocations iced
//! makes on the same device.

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often to draw again during a shortage, so that what did not fit is
/// tried again.
pub const RETRY_AFTER: Duration = Duration::from_secs(1);

/// How long a failed allocation rests. Every attempt costs a driver round
/// trip, too much to repeat on each frame. Shorter than [`RETRY_AFTER`], or
/// every other redraw would come just too soon.
const REST: Duration = Duration::from_millis(900);

/// At most one uncaptured-error line in this time: a resource iced could not
/// allocate raises follow-up errors on every frame that uses it.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// The graphics card had no room for an allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OutOfMemory;

/// Something the viewer allocates as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Item {
    /// The multisample attachments, at any size.
    Antialiasing,
    /// The single-sample attachments at a size.
    Targets((u32, u32)),
    /// A part or overlay, by content hash.
    Mesh(u64),
    /// The compare ghost, by scene identity.
    Ghost(u64),
}

/// The items that did not fit, each until its next attempt. One item's
/// failure never holds back another: several windows draw through one
/// pipeline, and a small part fits where the multisample attachments do not.
#[derive(Default)]
pub(super) struct Resting {
    until: HashMap<Item, Instant>,
    last_log: Option<Instant>,
}

impl Resting {
    pub(super) fn start_frame(&mut self) {
        let now = Instant::now();
        self.until.retain(|_, until| *until > now);
    }

    pub(super) fn may_try(&self, item: Item) -> bool {
        !self.until.contains_key(&item)
    }

    pub(super) fn failed(&mut self, item: Item) {
        let now = Instant::now();
        self.until.insert(item, now + REST);
        if self.last_log.is_none_or(|at| now - at >= LOG_EVERY) {
            self.last_log = Some(now);
            log(format_args!("not enough graphics memory for {item:?}"));
        }
    }
}

/// Run `make`, which creates GPU resources, and report whether they all fit.
/// Validation errors that follow from a failed allocation are part of it;
/// validation errors on their own are bugs and panic.
pub(super) fn guarded<T>(
    device: &wgpu::Device,
    make: impl FnOnce() -> T,
) -> Result<T, OutOfMemory> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let made = make();
    #[cfg(test)]
    let made = tests::injected_failure().map_or(Ok(made), Err)?;
    let memory = pollster::block_on(memory.pop());
    let validation = pollster::block_on(validation.pop());
    if memory.is_some() {
        return Err(OutOfMemory);
    }
    if let Some(error) = validation {
        panic!("wgpu error: {error}");
    }
    Ok(made)
}

/// A buffer holding `contents`. The bytes go through the queue:
/// `create_buffer_init` maps the new buffer, and mapping one that failed to
/// allocate panics even inside an error scope.
pub(super) fn filled_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> Result<wgpu::Buffer, OutOfMemory> {
    let buffer = guarded(device, || {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: contents.len() as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    })?;
    if !contents.is_empty() {
        guarded(device, || queue.write_buffer(&buffer, 0, contents))?;
    }
    Ok(buffer)
}

/// Told when the viewer starts or stops leaving things out of the picture
/// for lack of memory. Clones share one state.
#[derive(Clone)]
pub struct ShortageSignal(Arc<Signal>);

struct Signal {
    short: AtomicBool,
    on_change: Box<dyn Fn(bool) + Send + Sync>,
}

impl ShortageSignal {
    pub fn new(on_change: impl Fn(bool) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Signal {
            short: AtomicBool::new(false),
            on_change: Box::new(on_change),
        }))
    }

    /// Report the state of the last frame.
    pub fn set(&self, short: bool) {
        if self.0.short.swap(short, Ordering::Relaxed) != short {
            (self.0.on_change)(short);
        }
    }
}

impl Default for ShortageSignal {
    fn default() -> Self {
        Self::new(|_| {})
    }
}

impl std::fmt::Debug for ShortageSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ShortageSignal")
            .field(&self.0.short.load(Ordering::Relaxed))
            .finish()
    }
}

fn log(message: std::fmt::Arguments<'_>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    eprintln!("[{now:.3}] viewer: {message}");
}

/// Keep the app running when an allocation outside [`guarded`] fails. iced
/// keeps the unusable resource, so its window may stay blank until it is
/// reopened, but the other windows and any running agent carry on. Errors
/// that follow from the failure are logged too. Any other error is a bug and panics, as wgpu does by default. So does the
/// loss of the device, which wgpu declares when its own upload buffers do not
/// fit: nothing would ever draw again.
pub fn install_handler(device: &wgpu::Device) {
    device.on_uncaptured_error(Arc::new(uncaptured_handler()));
    device.set_device_lost_callback(|reason, message| {
        if reason != wgpu::DeviceLostReason::Destroyed {
            log(format_args!("the graphics device is lost: {message}"));
            panic!("graphics device lost: {message}");
        }
    });
}

fn uncaptured_handler() -> impl Fn(wgpu::Error) + Send + Sync + 'static {
    let ran_out = AtomicBool::new(false);
    let last_log: Mutex<Option<Instant>> = Mutex::new(None);
    move |error| {
        if matches!(error, wgpu::Error::OutOfMemory { .. }) {
            ran_out.store(true, Ordering::Relaxed);
        } else if !ran_out.load(Ordering::Relaxed) {
            panic!("wgpu error: {error}");
        }
        let mut last = last_log.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_none_or(|at| at.elapsed() >= LOG_EVERY) {
            *last = Some(Instant::now());
            let cause = std::error::Error::source(&error)
                .map(|source| format!(" ({source})"))
                .unwrap_or_default();
            let what = if matches!(error, wgpu::Error::OutOfMemory { .. }) {
                "graphics memory ran out"
            } else {
                "error after graphics memory ran out"
            };
            log(format_args!("{what}: {error}{cause}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::test_support::{cube_part, golden_3mf_parts};
    use crate::render::{
        Frame, MeshPipeline, ModelScene, NEUTRAL, Options, PartAppearance, PartScene,
        default_camera, gpu,
    };
    use std::cell::Cell;

    thread_local! {
        static FAILURES: Cell<u32> = const { Cell::new(0) };
    }

    /// The failure [`guarded`] reports in place of its result, while any are
    /// left to inject on this thread.
    pub(super) fn injected_failure() -> Option<OutOfMemory> {
        FAILURES.with(|left| {
            let now = left.get();
            left.set(now.saturating_sub(1));
            (now > 0).then_some(OutOfMemory)
        })
    }

    fn prepare(pipeline: &mut MeshPipeline, scene: &PartScene, side: u32, failures: u32) {
        let (device, queue) = gpu::device_queue();
        FAILURES.set(failures);
        pipeline.prepare_parts(
            device,
            queue,
            (side, side),
            &Frame {
                camera: &default_camera(scene, 1.0),
                scene,
                poses: &vec![Some(glam::Mat4::IDENTITY.to_cols_array_2d()); scene.parts.len()],
                appearances: &vec![PartAppearance::default(); scene.parts.len()],
                section: None,
                grid: None,
                markers: None,
                ghost: None,
                options: Options {
                    wireframe: false,
                    msaa: 4,
                },
            },
        );
        assert_eq!(FAILURES.replace(0), 0, "every injected failure was met");
    }

    fn pipeline() -> MeshPipeline {
        let (device, queue) = gpu::device_queue();
        MeshPipeline::new(device, queue, wgpu::TextureFormat::Rgba8Unorm)
    }

    fn golden() -> PartScene {
        PartScene::from_parts(&golden_3mf_parts(), NEUTRAL)
    }

    #[test]
    fn antialiasing_steps_down_and_comes_back() {
        let (mut pipeline, scene) = (pipeline(), golden());
        prepare(&mut pipeline, &scene, 64, 1);
        assert_eq!(pipeline.sample_count, 1);
        assert!(!pipeline.is_incomplete());
        assert_eq!(pipeline.drawn_part_count_for_tests(), 2);
        // too soon to try antialiasing again, also at a new size
        prepare(&mut pipeline, &scene, 80, 0);
        assert_eq!((pipeline.sample_count, pipeline.size), (1, (80, 80)));
        // a retry that fails keeps what is there
        pipeline.resting = Resting::default();
        prepare(&mut pipeline, &scene, 80, 1);
        assert_eq!(pipeline.sample_count, 1);
        assert!(pipeline.targets.is_some());
        pipeline.resting = Resting::default();
        prepare(&mut pipeline, &scene, 80, 0);
        assert_eq!(pipeline.sample_count, 4);
    }

    #[test]
    fn no_attachments_at_all_is_an_incomplete_frame() {
        let (mut pipeline, scene) = (pipeline(), golden());
        prepare(&mut pipeline, &scene, 64, 2);
        assert!(pipeline.targets.is_none());
        assert!(pipeline.is_incomplete());
        prepare(&mut pipeline, &scene, 64, 0);
        assert!(pipeline.targets.is_none(), "too soon to try again");
        prepare(&mut pipeline, &scene, 80, 0);
        assert!(pipeline.targets.is_some(), "a new size is tried at once");
    }

    /// Two windows alternate on the one pipeline, one of them with a new
    /// model, while antialiasing does not fit.
    #[test]
    fn lost_antialiasing_does_not_hold_back_a_model() {
        let (mut pipeline, scene) = (pipeline(), golden());
        let other = PartScene::from_parts(&[cube_part()], NEUTRAL);
        prepare(&mut pipeline, &scene, 64, 1);
        for _ in 0..2 {
            prepare(&mut pipeline, &other, 64, 0);
            assert_eq!(pipeline.drawn_part_count_for_tests(), 1);
            assert!(!pipeline.is_incomplete());
            prepare(&mut pipeline, &scene, 64, 0);
            assert_eq!(pipeline.drawn_part_count_for_tests(), 2);
            assert!(!pipeline.is_incomplete());
        }
    }

    #[test]
    fn a_drawn_frame_reports_its_shortage() {
        use iced::widget::shader::{Primitive, Program, Viewport};
        use iced::{Rectangle, Size, mouse};
        let (device, queue) = gpu::device_queue();
        let mut pipeline = pipeline();
        let mut model = ModelScene::new(Arc::new(golden()));
        let (sender, reports) = std::sync::mpsc::channel();
        model.shortage = ShortageSignal::new(move |short| sender.send(short).unwrap());
        let bounds = Rectangle::with_size(Size::new(64.0, 64.0));
        let viewport = Viewport::with_physical_size(Size::new(64, 64), 1.0);
        for failures in [1, 0] {
            FAILURES.set(failures);
            pipeline.resting = Resting::default();
            Program::<()>::draw(&model, &(), mouse::Cursor::Unavailable, bounds).prepare(
                &mut pipeline,
                device,
                queue,
                &bounds,
                &viewport,
            );
        }
        assert_eq!(reports.try_iter().collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn a_part_that_does_not_fit_is_left_out_until_the_retry() {
        let (mut pipeline, scene) = (pipeline(), golden());
        prepare(&mut pipeline, &PartScene::from_parts(&[], NEUTRAL), 64, 0);
        prepare(&mut pipeline, &scene, 64, 1);
        assert!(pipeline.is_incomplete());
        assert_eq!(pipeline.drawn_part_count_for_tests(), 1);
        prepare(&mut pipeline, &scene, 64, 0);
        assert!(pipeline.is_incomplete(), "too soon to try again");
        pipeline.resting = Resting::default();
        prepare(&mut pipeline, &scene, 64, 0);
        assert!(!pipeline.is_incomplete());
        assert_eq!(pipeline.drawn_part_count_for_tests(), 2);
    }

    fn validation_error() -> wgpu::Error {
        wgpu::Error::Validation {
            source: "invalid buffer".into(),
            description: String::new(),
        }
    }

    #[test]
    fn the_handler_survives_a_shortage_and_what_follows_from_it() {
        let handle = uncaptured_handler();
        handle(wgpu::Error::OutOfMemory {
            source: "no room".into(),
        });
        handle(validation_error());
    }

    #[test]
    #[should_panic(expected = "wgpu error")]
    fn the_handler_panics_on_an_error_without_a_shortage() {
        uncaptured_handler()(validation_error());
    }
}
