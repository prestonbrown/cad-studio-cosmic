//! 3D pane — the embedded viewer: [`ViewerPane`] owns the viewer crate's
//! `ModelScene` behind a `mouse_area`, drives it through the pure
//! [`viewer::camera_input`] state machine, and reloads the model from the
//! project's `output/` directory through the engine's watcher.
//!
//! Upstream shape (fixtures/upstream-source/Viewer3D/ModelPane.swift): the
//! pane is the shader canvas plus a bottom status bar — the preset picker,
//! the grid/wireframe/measure/section toggles and the color legend left,
//! the size-only info label right (ModelPane.swift:120-152, 215-219;
//! Shared/PaneStatusBar.swift). The bar's toggle state and the overlay
//! family that floats over the canvas (parts panel top-leading, measure
//! badge top-center, section controls bottom-center — [`crate::parts_overlay`])
//! read from [`tools`](ViewerTools), the viewer's tool state. The mesh pass
//! renders at 4× MSAA (`MeshPipeline::with_msaa`, the spec §5 decision),
//! as SceneKit's macOS SCNView multisamples 4× by default; upstream has no
//! control for it, so neither does the bar.
//!
//! Output reload: `engine::watch::watch_directory(output, 300 ms)` (upstream
//! 0.3 s), forwarded through the same relay pattern the schematic pane
//! established. The reload is IDEMPOTENT by re-parse-and-replace: a starved
//! burst can split into two watcher emissions, and each one re-parses the
//! directory and REPLACES the scene — identical content short-circuits
//! before the scene `Arc` (and its GPU residency) is touched, so a burst
//! rebuilds once. 3MF is preferred, STL is the fallback.
//!
//! The pane mounts the PARAMETERS OVERLAY (upstream ModelPane's
//! `topTrailing` ParametersOverlay, ModelPane.swift:41-44) over the canvas
//! through a `stack`, showing it only while a model exists, parameters
//! exist, and `parameters_visible` holds (⌥⌘I toggles it — the app's key
//! router owns the binding app-wide, Commands.swift:69-73, delivering the
//! pane's [`Message::ToggleParameters`] through the window's command
//! table). The pane owns the overlay's widget state ([`parameters`]
//! rows, field drafts, the committed values commits round against); the
//! SHELL owns everything the bridge knows — it feeds
//! [`ViewerPane::sync_parameters`] on every parameter refresh and
//! intercepts [`Message::ParameterCommit`] (→ `Bridge::set_parameter`),
//! `Message::Parameters(parameters_view::Message::Collapse)` (persist
//! `Settings.parameters_collapsed`, then forward), and `…::Compare` (the
//! compare wiring). The shell passes the rest — comparison values, busy,
//! versions, compare selection — at view time via
//! [`parameters_view::OverlayContext`].
//!
//! Measure (ModelPane's `onPick` flow): while the tool measures, a
//! primary-button CLICK (release under 4 px of travel) casts
//! [`camera::Orbit::pick_ray`] at the release cursor and runs
//! [`picking::first_hit`] on a named std thread — click-driven and
//! off-thread per spec §5, never the cosmic executor — with the answer
//! returning as [`Message::Picked`] through the pane's relay, the same
//! channel reloads and resizes ride. One pick is in flight at a time; a
//! click during a pending pick is dropped. The landed point joins
//! `tools.measure_points`, restages the orange markers
//! ([`ViewerPane::rebuild_markers`], the single writer), and Esc clears
//! the measurement (ModelPane.swift:54-58 — ignored otherwise).
//!
//! The pane's user-visible strings go through [`crate::fl`] with the
//! extracted ftl keys.
//!
//! The pane owns the ARRANGEMENT wiring — [`ViewerTools`] (the
//! ModelViewerState port) drives `viewer::tools::arrangement`, and
//! [`ViewerPane::apply_arrangement`] pushes the answer as per-part pose
//! uniforms (explode offsets, hidden visibility) without touching staged
//! bytes; a print plate swaps in a staged plate scene (the bed outline riding
//! the grid in plate view; which plate, and from which file in `output/`, is
//! [`crate::plate_choice`]'s, parsed on a named std thread), the grid itself FREEZES at
//! scene/layout/plate-identity changes (upstream rebuilds on sceneID, never
//! on explode/hidden), the section plane follows the effective aabb through
//! the live scene pin, and a layout change re-frames at the current preset
//! against the CURRENT arranged aabb (a forced framing reference, not the
//! reload gate). `parts_layout`/`parts_collapsed` persist through the
//! pane's settings path — [`ViewerPane::new_with_settings`] is the test
//! seam that keeps that off the developer's real config.
//!
//! The pane owns motion PLAYBACK — the study reload
//! ([`ViewerPane::reload_motion`]: a missing file or single-frame snapshot
//! is inert, a parse failure surfaces the localized error), the playback
//! clock (a `time::every(TICK)` subscription mounted only while
//! [`ViewerPane::wants_tick`] — animating, playing, an active study — whose
//! [`Message::Tick`] arm advances the player by REAL elapsed time,
//! baselines on the first tick after every start/resume, and re-poses only
//! when the player's time actually moved, upstream's posedTime gate), and
//! [`ViewerPane::apply_poses`], the one pose writer during playback: hidden
//! group members never draw (hidden wins over pose and collision), static
//! parts render translucent, colliding parts flat red. Upstream's timer
//! keeps firing while paused (those ticks are posedTime no-ops); the pane
//! instead mounts the subscription only while playing — behavior-identical,
//! without waking the runtime 60×/s for nothing. Upstream's Space shortcut
//! (MotionControls.swift:19) is a SwiftUI button shortcut, inert while a
//! text field has focus — and the pane's key path is scoped the same way
//! by the pin itself, no focus query needed: the app's `key_events`
//! forwards only widget-IGNORED key presses, tagged with their window, and
//! a focused text editor or input consumes bare Space as an insert
//! (captured), so Space typed into the chat draft never arrives — only
//! editor-unfocused Space does, which is exactly upstream's rule. The
//! window's key router hands the press to its own pane as
//! [`Message::Key`], so a background project window never sees it.
//!
//! The mounts: the bottom-center overlay slot is upstream's either/or
//! (ModelPane.swift:39-45) — animating with a study floats
//! [`view_motion_controls`], otherwise the section controls keep it — and
//! the status bar carries the animation slot between the section toggle
//! and the legend (:136-147): the Animazione toggle when motion is
//! available, else the ask-the-agent icon button (busy-gated) for a
//! multi-part model. Animating disables the measure/section toggles and
//! the parts layout picker (:133-135; PartsOverlay.swift:23). With no
//! model the WHOLE bar is disabled (:151 — `.disabled(output.mesh ==
//! nil)`, the port's drawn-`parts.is_empty()`, which a parse failure
//! also leaves): every pressable routes through [`bar_on_press`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::futures::StreamExt;
use cosmic::iced::futures::stream::BoxStream;
use cosmic::iced::keyboard::{self, Modifiers};
use cosmic::iced::mouse::ScrollDelta;
use cosmic::iced::stream;
use cosmic::iced::widget::{Stack, responsive, shader};
use cosmic::iced::{Length, Point, Size, Subscription, Task};
use cosmic::widget::{Column, Row, Space, container, mouse_area, text};
use engine::parsing::animation::MotionStudy;
use engine::parsing::slicer::Plate;
use engine::parsing::stl::parse_stl;
use engine::parsing::threemf::parse_3mf;
use engine::parsing::{Box3, Part};
use engine::printers::Printer;
use engine::project::folder;
use engine::project::manifest::Manifest;
use engine::project::materials;
use engine::project::outputs::{self, MissingCtx};
use engine::project::parameters::ModelParameter;
use engine::project::plates::{self, Listing};
use engine::project::printer::{self, TooTall, too_tall};
use engine::project::store::{self, ProjectMetadata, ProjectStoreError};
use engine::settings::{MeasurementUnit, PartsLayout, Settings};
use engine::slicing::check::Problem;
use engine::slicing::fit::Needs;
use engine::slicing::write::{color_need, slots_with_parts};
use engine::watch::{ReloadKind, WatchHandle, watch_directory};
use viewer::camera_input::CameraInput;
use viewer::render::markers;
use viewer::render::{
    ModelScene, PartAppearance, PartPose, PartScene, RETRY_AFTER, SectionPlane, ShortageSignal,
    camera, camera::Preset,
};
use viewer::tools::arrangement::{self, PartGroup};
use viewer::tools::picking;
use viewer::tools::section::{self, SectionAxis};

use crate::filaments::{self, Excess};
use crate::fl;
use crate::motion_controls::view_motion_controls;
use crate::parameters::ParametersPanel;
use crate::parameters_view::{self, OverlayContext};
use crate::parts_overlay;
use crate::plate_choice::{self, PlateChoice, Plates, Step};
use crate::printer_choice::{self, Outcome, PrinterChoice};
use crate::settings_store::SettingsStore;
use crate::slicer_printers::{self, Found};
use crate::slicer_project;
use crate::ui::{
    self, Backdrop, Symbol, Tone,
    icon::icon,
    segmented::{self, Look, segmented},
};
use crate::viewer_tools::{EXPLODE_RANGE, ViewerTools, is_double_click};

/// Output watcher debounce (upstream FileWatcher's 0.3 s).
pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// Relay retry cadence when the stream channel is momentarily full (same
/// policy as the schematic pane's raster relay).
pub const RELAY_RETRY_MIN: Duration = Duration::from_millis(1);
pub const RELAY_RETRY_MAX: Duration = Duration::from_millis(64);
/// Total time to keep retrying one full-channel message before dropping it
/// (liveness over completeness; the next event re-derives dropped state).
pub const RELAY_RETRY_BUDGET: Duration = Duration::from_secs(2);
/// The playback clock's interval (upstream's `Timer(timeInterval: 1/60)`,
/// ModelViewer.swift:236): [`Message::Tick`] advances by REAL elapsed
/// time, so the interval is a smoothness knob, not a correctness one.
/// `from_nanos` because `from_secs_f64` is not a const fn (1/60 s is
/// 16,666,666.7 ns).
pub const TICK: Duration = Duration::from_nanos(16_666_667);

/// The pane message a key press maps to: bare Space toggles playback
/// (MotionControls.swift:19; the update arm's animating gate no-ops it on
/// an idle pane — winit reports no Named::Space, the logical key is the
/// character " "), Esc clears an in-flight measurement.
pub fn key_message(key: &keyboard::Key, modifiers: Modifiers) -> Option<Message> {
    match key {
        keyboard::Key::Character(c) if modifiers.is_empty() && c.as_str() == " " => {
            Some(Message::TogglePlayback)
        }
        keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Message::Escape),
        _ => None,
    }
}

/// The pane's messages. Pane focus and viewer preset/fit menu commands are
/// the shell's on top of these.
#[derive(Clone, Debug)]
pub enum Message {
    /// Primary-button press; pan vs orbit is decided from the modifier
    /// state at update time (upstream gates on option/shift,
    /// CameraInputView.swift:43-47).
    Pressed,
    RightPressed,
    MiddlePressed,
    Released,
    Moved(Point),
    Scrolled(ScrollDelta),
    /// A trackpad pinch. No platform event reaches this today (iced's winit
    /// shell translates no magnify gesture); the variant exists so the
    /// parity formula in [`CameraInput::magnify`] is wired the day one
    /// does — facts #116.
    Magnified(f32),
    /// The keyboard modifier set changed in this pane's window (the app's
    /// router delivers it; mouse_area messages carry no modifiers of their
    /// own).
    ModifiersChanged(Modifiers),
    Preset(Preset),
    Fit,
    /// A watched output file settled (engine watcher → relay).
    Reload(ReloadKind),
    /// The canvas area's size, reported from layout — iced has no resize
    /// event for panes.
    Resized(Size),
    /// A parameters-overlay interaction (see [`parameters_view`]): the pane
    /// owns the widget state; the SHELL intercepts `Collapse` (persist, then
    /// forward) and `Compare` (the bridge wiring) before these arrive.
    Parameters(parameters_view::Message),
    /// A parameter commit settled — delivered via `Task` from the overlay's
    /// release/submit path. The SHELL drives `Bridge::set_parameter` from
    /// it; the pane's own arm is a no-op (the local half — value snap,
    /// draft clear — already applied when it was emitted).
    ParameterCommit(String, f64),
    /// ⌥⌘I — toggles the parameters overlay's visibility
    /// (Commands.swift:69-73); the app's key router delivers it through the
    /// window's command table (an app-wide binding, not a
    /// subscription of this pane's).
    ToggleParameters,
    /// The plate pickers: show this plate.
    ChoosePlate(PlateChoice),
    /// A plate file was read (the viewer-plate thread → relay).
    PlateLoaded(plate_choice::Stamp, Option<Arc<plate_choice::Contents>>),
    /// The plate files were listed (the viewer-plates thread → relay).
    PlatesListed(u64, Listing),
    /// The project's printer control and its card.
    Printer(printer_choice::Message),
    /// The same for the printer of the plate in this file.
    PlatePrinter(String, printer_choice::Message),
    /// The filament type of a color, or of every other; `None` goes back to
    /// the design's.
    Material(Option<[u8; 3]>, Option<String>),
    /// Open the project's settings.
    ShowProjectSettings,
    /// The colors of all the plates.
    ColorsRead(Vec<([u8; 3], Vec<String>)>),
    /// The notice with this number has been up long enough.
    NoticeExpired(u64),
    /// A measure pick settled (the viewer-pick thread → relay): the
    /// MODEL-space hit, or `None` when the ray missed everything.
    Picked(Option<[f32; 3]>),
    /// Esc — clears an in-flight measurement (ModelPane.swift:54-58);
    /// ignored when the tool is not measuring.
    Escape,
    /// An editor-unfocused key press, delivered by the owning project
    /// window's key router ([`key_message`] maps it).
    Key(keyboard::Key, Modifiers),
    // ── tool controls (the parts overlay draws the widgets; the pane arms
    // the semantics) ──────────────────────────────────────────────────────
    /// Upstream `showsGrid` (facts #38): the parity grid overlay.
    ToggleGrid,
    /// Upstream `showsWireframe` (facts #44).
    ToggleWireframe,
    /// The measure tool's mode toggle — points clear on any change
    /// (ModelViewerState.swift:51-53); the click flow is [`Message::Released`]'s.
    ToggleMeasure,
    /// Upstream `sectioning`: on/off for the GPU section plane.
    ToggleSection,
    /// The section plane's axis (upstream `sectionAxis`).
    SetSectionAxis(SectionAxis),
    /// The section plane's slider position, 0..1 along the axis.
    SetSectionPosition(f32),
    /// The layout picker (upstream `layout` didSet — the pane re-arranges,
    /// persists, and re-frames).
    SetLayout(PartsLayout),
    /// The explode slider, 0..=2 (PartsOverlay.swift:28).
    SetExplode(f32),
    /// Eye toggle on a parts row: hide/show one group.
    ToggleHiddenGroup(String),
    /// Attach toggle on a parts row (OriginsOverlay): keep a group at its
    /// assembled origin through explodes.
    ToggleAttachedGroup(String),
    /// A parts row was clicked — a double-click isolates the group
    /// (PartsOverlay.swift:145-148).
    RowClicked(String),
    /// The parts drawer's collapse chevron (persisted as
    /// `Settings.parts_collapsed`).
    TogglePartsCollapsed,
    // ── motion playback ──────────────────────────────────────────────────
    /// The Animazione toolbar toggle (ModelPane.swift:136-137): starts or
    /// stops the study — the mutual exclusion with measuring/sectioning
    /// and the clock reset live in [`ViewerTools::set_animating`].
    ToggleAnimation,
    /// The motion controls' play/pause button, Space while animating
    /// (MotionControls.swift:19).
    TogglePlayback,
    /// The scrub slider (MotionControls.swift:24-30): scrubs PAUSE — never
    /// auto-resume; the clamp keeps a dragged thumb inside the study.
    Scrub(f64),
    /// The speed menu (MotionControls.swift:7).
    SetSpeed(f64),
    /// The Ripeti loop toggle (MotionControls.swift:43).
    ToggleLoops,
    /// One beat of the playback clock — the pane's `time::every(TICK)`
    /// subscription while [`ViewerPane::wants_tick`] holds.
    Tick(Instant),
    /// The canvas ran out of graphics memory (`true`), or everything fits
    /// again.
    MemoryShortage(bool),
    /// Time to draw again during a shortage: the update itself makes iced
    /// redraw, and the viewer retries what did not fit.
    RetryDraw,
    /// The ask-the-agent "create animation" button
    /// (ModelPane.swift:138-146) — the SHELL intercepts it (it sends
    /// the chat prompt); the pane's own arm is a no-op.
    RequestMotionStudy,
}

/// Events crossing the pane's std channel into the subscription: watcher
/// reloads (bridged from the engine's own channel), the canvas size
/// reports, and the measure picks' answers (the viewer-pick thread).
enum PaneEvent {
    Reload(ReloadKind),
    Resized(Size),
    Picked(Option<[f32; 3]>),
    PlateLoaded(plate_choice::Stamp, Option<Arc<plate_choice::Contents>>),
    PlatesListed(u64, Listing),
    PrintersListed(PrinterOf, u64, Found, Option<Needs>),
    MemoryShortage(bool),
    ColorsRead(Vec<([u8; 3], Vec<String>)>),
}

/// One plate's own printer.
pub struct PlatePrinter {
    pub file: String,
    pub title: String,
    pub choice: PrinterChoice,
}

impl PlatePrinter {
    /// Take what `metadata` stores for the plate.
    fn read(&mut self, metadata: &ProjectMetadata) {
        let own = metadata.plate_printers.get(&self.file).cloned();
        let slots = own.as_ref().and_then(|own| own.slots);
        self.choice.show(own.map(|own| own.printer), slots);
    }
}

/// Which printer control is meant: the project's, or that of the plate in a
/// file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PrinterOf {
    Project,
    Plate(String),
}

impl PrinterOf {
    fn message(self, message: printer_choice::Message) -> Message {
        match self {
            PrinterOf::Project => Message::Printer(message),
            PrinterOf::Plate(file) => Message::PlatePrinter(file, message),
        }
    }
}

/// The PaneEvent → Message translation every consumer of the relay uses
/// (the subscription's drain thread and the tests' pump).
fn relay_message(event: PaneEvent) -> Message {
    match event {
        PaneEvent::Reload(kind) => Message::Reload(kind),
        PaneEvent::Resized(size) => Message::Resized(size),
        PaneEvent::Picked(hit) => Message::Picked(hit),
        PaneEvent::PlateLoaded(stamp, contents) => Message::PlateLoaded(stamp, contents),
        PaneEvent::PlatesListed(scan, listing) => Message::PlatesListed(scan, listing),
        PaneEvent::PrintersListed(of, number, found, needs) => {
            of.message(printer_choice::Message::Listed(number, found, needs))
        }
        PaneEvent::MemoryShortage(short) => Message::MemoryShortage(short),
        PaneEvent::ColorsRead(colors) => Message::ColorsRead(colors),
    }
}

/// The subscription's identity + the event receiver slot it takes once
/// (same pattern as the schematic pane's raster relay).
struct OutputRelay {
    id: u64,
    events: Mutex<Option<Receiver<PaneEvent>>>,
}

impl OutputRelay {
    fn take_events(&self) -> Option<Receiver<PaneEvent>> {
        self.events.lock().unwrap().take()
    }

    /// Seat a receiver back after [`OutputRelay::take_events`] — the test
    /// pump's borrow-and-return; production takes exactly once.
    #[cfg(test)]
    fn restore_events(&self, events: Receiver<PaneEvent>) {
        *self.events.lock().unwrap() = Some(events);
    }
}

impl std::hash::Hash for OutputRelay {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// The 3D pane state.
pub struct ViewerPane {
    /// The embedded viewer scene (pose pushed from `input` after every
    /// event; the pane never mutates the pose fields directly).
    pub scene: ModelScene,
    /// The camera state machine — the single owner of the pose.
    pub input: CameraInput,
    /// The preset picker's selection (upstream keeps the last picked).
    pub preset: Preset,
    /// Display unit for the status-bar size label and the measure badge,
    /// read at view time (upstream reads `@AppStorage` live): the settings
    /// window's change reaches an open pane by assigning this field.
    pub unit: MeasurementUnit,
    /// The last model parse failure's text (upstream `meshError`,
    /// ProjectOutput.swift:150-160): set by a failed parse, cleared by a
    /// successful one or by the model files disappearing. The pane shows
    /// it only while no model has ever loaded — a later failure keeps the
    /// last good model on screen (ModelPane.swift:76-106).
    pub mesh_error: Option<String>,
    /// Missing-output notes count for the status bar (from
    /// [`outputs::missing_requirements`], refreshed on every reload).
    pub warnings: usize,
    /// The parameters overlay's row state (upstream `project.parameters` →
    /// sliders). Synced from the bridge's parameters via
    /// [`ViewerPane::sync_parameters`]; `collapsed` initializes from
    /// `Settings.parameters_collapsed`.
    pub parameters: ParametersPanel,
    /// Live text-field drafts, one per parameter name (the field commits on
    /// submit; the raw text needs to survive between frames).
    pub parameter_drafts: HashMap<String, String>,
    /// The last-synced committed parameter values — what `commit` rounds
    /// against and what the previous-value comparison reads.
    committed_parameters: BTreeMap<String, f64>,
    /// Whether the parameters overlay shows at all (upstream
    /// `areParametersVisible`, Project.swift:71 — default true; ⌥⌘I
    /// toggles).
    pub parameters_visible: bool,
    // ── arrangement state ─────────────────────────────────────────────────
    /// The toolbar/overlay state behind the pane (the ModelViewerState
    /// port).
    pub tools: ViewerTools,
    /// The last cursor position the pane saw (iced top-down, canvas-local)
    /// — the aim a measure click casts its pick ray through. Hover moves
    /// reach it too, so a press without any drag still knows where it
    /// happened.
    last_cursor: Point,
    /// Which button the open press started with: the pane funnels
    /// right/middle releases into [`Message::Released`] the same as
    /// primary ones, and upstream picks on LEFT mouseUp only
    /// (CameraInputView.swift:50-53) — the press kind is the gate.
    last_press_primary: bool,
    /// A measure pick is in flight on the viewer-pick thread. Single
    /// in-flight: a click while this is set is dropped, and the flag
    /// clears when the pick reports back.
    pick_pending: bool,
    // Comparison state (compare_pane owns the full machinery; this is the
    // window-facing surface project.rs calls)
    pub(crate) ghost_version: Option<(i64, std::path::PathBuf)>,
    /// The parsed MODEL parts — the arrangement's input and the grouping
    /// source, kept so re-arranging never re-parses.
    pub model_parts: Vec<Part>,
    /// The cached staged MODEL scene (`model_parts` staged once per reload;
    /// `scene.scene` swaps between it and the plate scene).
    model_scene: Arc<PartScene>,
    /// The plate files in `output/` and which of their plates is in view.
    pub plates: Plates,
    /// The parsed parts of the plate in view (empty until one loads).
    pub plate_parts: Vec<Part>,
    /// Whether that plate has parts (the Plate layout's plate-scene gate;
    /// the flat fallback draws otherwise).
    pub plate_loaded: bool,
    /// The bed the plate's slicer project was saved for; it outranks the
    /// manifest's.
    plate_bed: Option<[f64; 2]>,
    /// The project's printer: it sets the bed and the height the plate is
    /// checked against, unless the plate has one of its own.
    pub printer: PrinterChoice,
    /// The plates that can have a printer of their own.
    pub plate_printers: Vec<PlatePrinter>,
    /// The colors that print, a filament each, with the parts in each: read
    /// for the project's settings.
    pub printed_colors: Vec<([u8; 3], Vec<String>)>,
    /// The filament types the user set, by color.
    pub filament_types: BTreeMap<String, String>,
    /// The filament type of projects that name none.
    pub default_filament: Option<String>,
    /// The printer of projects without one, and its filaments.
    default_printer: Option<(Printer, u8)>,
    plate_too_tall: Vec<TooTall>,
    /// The colors the plate in view prints.
    plate_colors: usize,
    /// What keeps the plate in view from printing as drawn.
    plate_problems: Vec<Problem>,
    /// The staged plate scene while it is (or was last) the drawn one —
    /// rebuilt only when its inputs move (plate reload, hidden filter).
    plate_scene_cache: Option<Arc<PartScene>>,
    /// Compare mode (the shell owns the comparison): comparing forces
    /// the Assembled layout (ModelViewerState.swift:78-86).
    pub comparing: bool,
    /// The settings this pane reads and writes its persisted keys through
    /// (`parts_layout`, `parts_collapsed`) — the project window's store in
    /// production; tests inject a temp one
    /// ([`ViewerPane::new_with_settings`]) so parallel pane tests never
    /// race the developer's config.
    pub settings: SettingsStore,
    /// The effective MODEL aabb of the drawn arrangement (the section
    /// plane's domain; plate-derived in plate view, zero-offset at the
    /// all-hidden fallback).
    pub effective_aabb: Box3,
    /// The scene-space aabb of what is drawn — the re-frame input
    /// ([`ViewerPane::set_layout`] pushes it as the forced framing
    /// reference).
    pub frame_aabb: Box3,
    /// The FROZEN grid box (MODEL): captured only when `grid_stamp` moves,
    /// re-fed verbatim afterwards — upstream rebuilds the grid on sceneID,
    /// never on explode/hidden (ModelViewer.swift:165-170).
    pub grid_aabb: Box3,
    /// The bed the overlay was last stamped with (plate layout only).
    pub grid_bed: Option<[f64; 2]>,
    /// (scene Arc identity, effective layout, plate_loaded) — the
    /// sceneID stand-in that gates `grid_aabb` recapture.
    grid_stamp: Option<(usize, PartsLayout, bool)>,
    /// The last parts-row click (Instant, group) — the double-click window.
    last_row_click: Option<(Instant, String)>,
    // ── motion playback state ────────────────────────────────────────────
    /// The loaded motion study (`output/animation.json`), when it parsed to
    /// more than one frame — the controls and the clock read it.
    pub study: Option<MotionStudy>,
    /// Why the study failed to load, localized and substituted — upstream
    /// surfaces it as a project issue (Project.swift:123-124), which the
    /// window's issue list reads from here.
    pub motion_error: Option<String>,
    /// The study's moving parts (`movingParts`): only these render opaque
    /// during playback; refreshed on every study load.
    moving: BTreeSet<String>,
    /// The clock's last tick — `None` until the next tick baselines (start,
    /// resume, and a re-mounted subscription all reset it, so the first
    /// tick after a pause measures nothing).
    last_tick: Option<Instant>,
    /// The player time the current poses were written at — the posedTime
    /// gate: a tick whose advance didn't move the time re-poses nothing.
    posed_time: Option<f64>,
    project_root: PathBuf,
    output_dir: PathBuf,
    printer_model: Option<String>,
    manifest: Option<Manifest>,
    modifiers: Modifiers,
    /// Keeps the platform watch alive; dropped with the pane.
    watch: Option<WatchHandle>,
    events: Sender<PaneEvent>,
    /// The canvas lacks something for want of graphics memory.
    memory_short: bool,
    /// The passing notice over the canvas, numbered so that an earlier one's
    /// expiry leaves a later one up.
    notice: Option<String>,
    notices: u64,
    relay: Arc<OutputRelay>,
    last_size: Mutex<Size>,
}

impl ViewerPane {
    /// The pane over `project_root`'s outputs (`root/output`, which
    /// `create_project`'s scaffolding guarantees): loads whatever model is
    /// already there, starts the 300 ms watcher, and computes the status
    /// bar's warning count. A missing output directory only means no watch
    /// (and no model) — the pane still works. Settings persist through the
    /// global settings file.
    pub fn new(project_root: &Path, unit: MeasurementUnit, printer_model: Option<String>) -> Self {
        Self::new_with_settings(project_root, unit, printer_model, SettingsStore::global())
    }

    /// [`ViewerPane::new`] over an explicit settings store — the pane's
    /// persisted keys (`parts_layout`, `parts_collapsed`) load from it at
    /// construction and save back through it on change. The project window
    /// hands in its own store; tests inject a per-project temp file.
    pub fn new_with_settings(
        project_root: &Path,
        unit: MeasurementUnit,
        printer_model: Option<String>,
        settings: SettingsStore,
    ) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let output_dir = folder::output_dir(&project_root);
        let (events, receiver) = channel::<PaneEvent>();
        // The engine watcher delivers into its own channel; a bridge thread
        // folds it into the pane's single event channel so the relay below
        // drains one receiver. Dropping the pane drops the WatchHandle (the
        // engine channel disconnects, the bridge ends) and the event
        // senders (the relay ends).
        let watch = watch_directory(&output_dir, WATCH_DEBOUNCE)
            .ok()
            .map(|(handle, reloads)| {
                let events = events.clone();
                let _ = thread::Builder::new()
                    .name("viewer-watch-bridge".into())
                    .spawn(move || {
                        while let Ok(kind) = reloads.recv() {
                            if events.send(PaneEvent::Reload(kind)).is_err() {
                                return; // pane gone
                            }
                        }
                    });
                handle
            });
        let empty = Arc::new(PartScene::from_parts(&[], neutral()));
        let stored = settings.load();
        let mut pane = ViewerPane {
            scene: ModelScene::new(empty.clone()),
            input: CameraInput::new(Box3::ZERO),
            preset: Preset::Iso,
            unit,
            mesh_error: None,
            warnings: 0,
            parameters: ParametersPanel::from_parameters(&[], false),
            parameter_drafts: HashMap::new(),
            committed_parameters: BTreeMap::new(),
            parameters_visible: true,
            tools: ViewerTools::new(stored.parts_layout, stored.parts_collapsed),
            last_cursor: Point::ORIGIN,
            last_press_primary: false,
            pick_pending: false,
            comparing: false,
            ghost_version: None,
            model_parts: Vec::new(),
            model_scene: empty,
            plates: Plates::default(),
            plate_parts: Vec::new(),
            plate_loaded: false,
            plate_bed: None,
            printer: {
                let metadata = store::load_metadata_or_new(project_root);
                let mut choice = PrinterChoice::new(metadata.printer, metadata.filament_slots);
                choice.set_wider(printer_model.clone());
                choice
            },
            plate_printers: Vec::new(),
            printed_colors: Vec::new(),
            filament_types: store::load_metadata_or_new(project_root).filament_types,
            default_filament: stored.filament_type.clone(),
            default_printer: (stored.default_printer())
                .map(|(printer, slots)| (printer.clone(), slots)),
            plate_too_tall: Vec::new(),
            plate_colors: 0,
            plate_problems: Vec::new(),
            plate_scene_cache: None,
            settings,
            effective_aabb: Box3::ZERO,
            frame_aabb: Box3::ZERO,
            grid_aabb: Box3::ZERO,
            grid_bed: None,
            grid_stamp: None,
            last_row_click: None,
            study: None,
            motion_error: None,
            moving: BTreeSet::new(),
            last_tick: None,
            posed_time: None,
            project_root: project_root.to_path_buf(),
            output_dir,
            printer_model,
            manifest: None,
            modifiers: Modifiers::empty(),
            watch,
            events,
            memory_short: false,
            notice: None,
            notices: 0,
            relay: Arc::new(OutputRelay {
                id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                events: Mutex::new(Some(receiver)),
            }),
            last_size: Mutex::new(Size::default()),
        };
        // everything already on disk loads at open, as upstream's first
        // `reload()` sees every output as changed (ProjectOutput.swift:
        // 38-64): the model, then the plate and the motion study over it
        pane.scene.msaa = MSAA_SAMPLES;
        let events = pane.events.clone();
        pane.scene.shortage = ShortageSignal::new(move |short| {
            let _ = events.send(PaneEvent::MemoryShortage(short));
        });
        pane.reload_outputs();
        pane.reload_plate();
        pane.reload_motion();
        pane
    }

    /// Upstream's overlay gates (ModelPane.swift:21-45): every one needs a
    /// model rendering; the parts panel also needs more than one part or
    /// plate parts to speak of.
    fn shows_measure_badge(&self) -> bool {
        self.tools.measuring && !self.scene.scene.parts.is_empty()
    }

    fn shows_parts_panel(&self) -> bool {
        !self.scene.scene.parts.is_empty()
            && (self.model_parts.len() > 1
                || !self.plate_parts.is_empty()
                // an empty plate must still leave the way to another one
                || !self.plates.menu().plates.is_empty())
    }

    fn shows_section_controls(&self) -> bool {
        self.tools.sectioning && !self.scene.scene.parts.is_empty()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Pressed => {
                self.last_press_primary = true;
                self.input.press(self.pan_modifiers());
                self.sync_pose();
            }
            Message::RightPressed | Message::MiddlePressed => {
                self.last_press_primary = false;
                self.input.press(true);
                self.sync_pose();
            }
            Message::Released => self.released(),
            Message::Moved(point) => {
                self.last_cursor = point;
                self.input.move_to(point.x, point.y);
                self.sync_pose();
            }
            Message::Scrolled(delta) => {
                let (x, y, precise) = match delta {
                    ScrollDelta::Lines { x, y } => (x, y, false),
                    ScrollDelta::Pixels { x, y } => (x, y, true),
                };
                self.input.scroll(x, y, precise, self.pan_modifiers());
                self.sync_pose();
            }
            Message::Magnified(m) => {
                self.input.magnify(m);
                self.sync_pose();
            }
            Message::ModifiersChanged(modifiers) => self.modifiers = modifiers,
            Message::Preset(preset) => {
                self.preset = preset;
                self.input.preset(preset);
                self.sync_pose();
            }
            Message::Fit => {
                // frame the CURRENT arrangement (upstream fitToView,
                // ModelViewer.swift:322-337): explode/hidden moves
                // frame_aabb without touching the framing reference, so
                // re-point it here rather than frame whatever a layout
                // change or scene swap last pushed
                self.input.set_framing_reference(self.frame_aabb);
                self.input.fit();
                self.sync_pose();
            }
            Message::Reload(kind) => self.reload(kind),
            Message::Resized(size) => {
                // the relay delivers what report_size already deduped
                // through last_size; recording it here keeps the message
                // self-consistent — anything that drives Resized directly
                // aims picks at the right viewport
                *self.last_size.lock().unwrap() = size;
                self.input.set_view_height(size.height);
            }
            Message::ToggleParameters => {
                self.parameters_visible = !self.parameters_visible;
            }
            Message::Picked(hit) => self.picked(hit),
            Message::ChoosePlate(choice) => {
                self.plates.pick(choice);
                self.show_plate();
            }
            Message::PlateLoaded(stamp, contents) => {
                if self.plates.loaded(stamp, contents) {
                    self.show_plate();
                }
            }
            Message::PlatesListed(scan, listing) => {
                if self.plates.listed(scan, listing) {
                    self.show_plate();
                }
            }
            Message::Key(key, modifiers) => {
                if let Some(message) = key_message(&key, modifiers) {
                    return self.update(message);
                }
            }
            Message::Escape => {
                if self.tools.measuring {
                    self.tools.clear_measurement();
                    self.rebuild_markers();
                }
            }
            Message::ToggleGrid => {
                self.tools.shows_grid = !self.tools.shows_grid;
                self.scene.show_grid = self.tools.shows_grid;
            }
            Message::ToggleWireframe => {
                self.tools.wireframe = !self.tools.wireframe;
                self.scene.wireframe = self.tools.wireframe;
            }
            Message::ToggleMeasure => {
                // any change drops the collected points
                // (ModelViewerState.swift:51-53), markers with them
                self.tools.toggle_measuring();
                self.rebuild_markers();
            }
            Message::ToggleSection => {
                self.tools.set_sectioning(!self.tools.sectioning);
                self.apply_arrangement();
            }
            Message::SetSectionAxis(axis) => {
                self.tools.section_axis = axis;
                self.apply_arrangement();
            }
            Message::SetSectionPosition(position) => {
                // the slider's own range is SLIDER_MIN..=SLIDER_MAX; a
                // direct message clamps to the same window so the cut
                // always keeps geometry (ModelPane.swift:191)
                self.tools.section_position =
                    position.clamp(section::SLIDER_MIN, section::SLIDER_MAX);
                self.apply_arrangement();
            }
            Message::SetLayout(layout) => self.set_layout(layout),
            Message::SetExplode(amount) => {
                self.tools.explode_amount =
                    amount.clamp(*EXPLODE_RANGE.start(), *EXPLODE_RANGE.end());
                self.apply_arrangement();
            }
            Message::ToggleHiddenGroup(group) => {
                self.tools.toggle_hidden(&group);
                // the plate scene stages the hidden filter, so its cache
                // went stale with the set
                self.plate_scene_cache = None;
                self.apply_arrangement();
            }
            Message::ToggleAttachedGroup(group) => {
                self.tools.toggle_attached(&group);
                self.apply_arrangement();
            }
            Message::RowClicked(group) => self.row_clicked(group),
            Message::TogglePartsCollapsed => {
                self.tools.collapsed = !self.tools.collapsed;
                self.persist_setting(|s| s.parts_collapsed = self.tools.collapsed);
            }
            Message::ToggleAnimation => self.toggle_animation(),
            Message::TogglePlayback => self.toggle_playback(),
            Message::Scrub(time) => self.scrub(time),
            Message::SetSpeed(speed) => self.tools.player.speed = speed,
            Message::ToggleLoops => self.tools.player.loops = !self.tools.player.loops,
            Message::Tick(now) => self.tick(now),
            Message::MemoryShortage(short) => self.memory_short = short,
            Message::Printer(message) => return self.update_printer(PrinterOf::Project, message),
            Message::PlatePrinter(file, message) => {
                return self.update_printer(PrinterOf::Plate(file), message);
            }
            Message::Material(color, kind) => {
                let saved = materials::choose(&self.project_root, color, kind.as_deref());
                self.filament_types =
                    store::load_metadata_or_new(&self.project_root).filament_types;
                if saved.is_err() {
                    return self.pass_notice(fl!("printer-not-saved"));
                }
            }
            Message::ColorsRead(colors) => self.printed_colors = colors,
            // the shell's
            Message::ShowProjectSettings => {}
            Message::NoticeExpired(number) => {
                if number == self.notices {
                    self.notice = None;
                }
            }
            Message::RetryDraw => {}
            Message::RequestMotionStudy => {}
            // The shell acts on commits; the pane's local half (value snap,
            // draft clear) was applied when the message was emitted.
            Message::ParameterCommit(_, _) => {}
            Message::Parameters(message) => return self.update_parameters(message),
        }
        Task::none()
    }

    /// Step back out of the open printer card; `false` when it is closed.
    pub fn take_escape(&mut self) -> bool {
        let settings = self.settings.clone();
        let plates = self
            .plate_printers
            .iter_mut()
            .map(|plate| &mut plate.choice);
        let Some(open) = std::iter::once(&mut self.printer)
            .chain(plates)
            .find(|choice| choice.is_open())
        else {
            return false;
        };
        open.update(printer_choice::Message::Escape, || settings.load());
        true
    }

    /// One message for the printer control: a listing it asks for is read
    /// off this thread, and a change is kept and drawn at once.
    fn update_printer(&mut self, of: PrinterOf, message: printer_choice::Message) -> Task<Message> {
        let settings = self.settings.clone();
        let choice = match &of {
            PrinterOf::Project => &mut self.printer,
            PrinterOf::Plate(file) => {
                let plate = self
                    .plate_printers
                    .iter_mut()
                    .find(|plate| plate.file == *file);
                let Some(plate) = plate else {
                    return Task::none();
                };
                &mut plate.choice
            }
        };
        let outcome = choice.update(message, || settings.load());
        let saved = match outcome {
            Outcome::Nothing => return Task::none(),
            Outcome::List(number) => {
                let events = self.events.clone();
                let root = self.project_root.clone();
                let _ = thread::Builder::new()
                    .name("viewer-printers".into())
                    .spawn(move || {
                        let plate = match &of {
                            PrinterOf::Project => None,
                            PrinterOf::Plate(file) => Some(file.as_str()),
                        };
                        let found = slicer_printers::find(&slicer_printers::here());
                        let needs = slicer_project::needs(&root, plate);
                        let _ = events.send(PaneEvent::PrintersListed(of, number, found, needs));
                    });
                return Task::none();
            }
            Outcome::Changed => self.save_printer(&of, true),
            // the preset changed, not the user's choice: the printer new
            // projects start with stays theirs
            Outcome::Refreshed => self.save_printer(&of, false),
        };
        self.printer_changed(saved)
    }

    /// Make `printer` the project's, as a pick in its card does.
    pub fn give_printer(&mut self, printer: Printer, slots: u8) -> Task<Message> {
        self.printer.show(Some(printer), Some(slots));
        let saved = self.save_printer(&PrinterOf::Project, true);
        self.printer_changed(saved)
    }

    /// Check and draw the plate for the printers as they are now, going back
    /// to the stored ones when the change could not be `saved`.
    fn printer_changed(&mut self, saved: Result<(), ProjectStoreError>) -> Task<Message> {
        let notice = saved.err().map(|_| {
            let metadata = store::load_metadata_or_new(&self.project_root);
            for plate in &mut self.plate_printers {
                plate.read(&metadata);
            }
            self.printer.show(metadata.printer, metadata.filament_slots);
            self.pass_notice(fl!("printer-not-saved"))
        });
        self.show_plate();
        self.check_heights();
        self.apply_arrangement();
        self.refresh_warnings();
        notice.unwrap_or_else(Task::none)
    }

    /// Keep the card's printer in the project; `chosen` when the user picked
    /// it, which new projects then start with.
    fn save_printer(&mut self, of: &PrinterOf, chosen: bool) -> Result<(), ProjectStoreError> {
        if let PrinterOf::Plate(file) = of {
            let plate = self.plate_printers.iter().find(|plate| plate.file == *file);
            let choice = plate.map(|plate| &plate.choice);
            let own = choice.and_then(|choice| Some((choice.printer.as_ref()?, choice.slots)));
            return printer::choose_for_plate(&self.project_root, file, own);
        }
        let Some(printer) = self.printer.printer.clone() else {
            // this project only: new ones keep the last one chosen
            return printer::clear(&self.project_root);
        };
        let slots = self.printer.slots;
        printer::choose(&self.project_root, &printer, slots)?;
        if chosen {
            self.persist_setting(|s| s.remember_printer(&printer, slots));
        }
        Ok(())
    }

    /// Have a printer control for each of the plates there are.
    fn follow_plates(&mut self) {
        let plates = self.plates.several();
        let had = self.plate_printers.iter();
        if had
            .map(|plate| (&plate.file, &plate.title))
            .eq(plates.iter().map(|(a, b)| (a, b)))
        {
            return;
        }
        let metadata = store::load_metadata_or_new(&self.project_root);
        let mut had = std::mem::take(&mut self.plate_printers);
        self.plate_printers = plates
            .into_iter()
            .map(|(file, title)| {
                if let Some(at) = had.iter().position(|plate| plate.file == file) {
                    return PlatePrinter {
                        title,
                        ..had.swap_remove(at)
                    };
                }
                let mut plate = PlatePrinter {
                    file,
                    title,
                    choice: PrinterChoice::of_plate(None, None),
                };
                plate.read(&metadata);
                plate
            })
            .collect();
    }

    /// Take the default printer and filament from the settings.
    pub fn set_defaults(&mut self, settings: &Settings) {
        self.default_filament = settings.filament_type.clone();
        self.default_printer =
            (settings.default_printer()).map(|(printer, slots)| (printer.clone(), slots));
        self.printer_model = settings.printer_model.clone();
        self.printer.set_wider(settings.printer_model.clone());
        self.show_plate();
        self.check_heights();
        self.apply_arrangement();
        self.refresh_warnings();
    }

    /// The printer of the project, with its filaments: its own, else the
    /// default one.
    pub fn project_prints_on(&self) -> Option<(&Printer, u8)> {
        let own = self.printer.printer.as_ref();
        own.map(|printer| (printer, self.printer.slots))
            .or_else(|| (self.default_printer.as_ref()).map(|(printer, slots)| (printer, *slots)))
    }

    /// The printer the plate in view prints on, with its filaments.
    fn plate_prints_on(&self) -> Option<(&Printer, u8)> {
        let shown = self.plates.chosen();
        let file = shown.as_ref().and_then(|choice| choice.path.file_name());
        let plate = (self.plate_printers.iter())
            .find(|plate| file.is_some_and(|file| file == plate.file.as_str()));
        plate
            .and_then(|plate| Some((plate.choice.printer.as_ref()?, plate.choice.slots)))
            .or_else(|| self.project_prints_on())
    }

    /// Read the colors that print, for the project's settings: the parts' now
    /// and, once read, those of all the plates.
    pub fn read_colors(&mut self) {
        self.printed_colors = slots_with_parts(&[Plate {
            name: String::new(),
            parts: self.model_parts.clone(),
        }]);
        let events = self.events.clone();
        let root = self.project_root.clone();
        let _ = thread::Builder::new()
            .name("viewer-colors".into())
            .spawn(move || {
                let colors = slicer_project::colors(&root);
                if !colors.is_empty() {
                    let _ = events.send(PaneEvent::ColorsRead(colors));
                }
            });
    }

    /// What the design wrote about its filaments and plates.
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// The bed for a plate whose file names none: its printer's, else the
    /// manifest's.
    fn fallback_bed(&self) -> Option<[f64; 2]> {
        self.plate_prints_on()
            .map(|(printer, _)| printer.bed)
            .or_else(|| self.manifest.as_ref().and_then(|manifest| manifest.bed))
    }

    /// Colors of the plate in view that its printer cannot load;
    /// nothing without one, or for a slicer project of the user's, which
    /// carries filaments of its own.
    fn filament_excess(&self) -> Option<Excess> {
        let (_, slots) = self.plate_prints_on()?;
        if self.plates.shows_slicer_project() {
            return None;
        }
        filaments::excess(self.plate_colors, slots)
    }

    /// The printer the overlay names: the shown plate's, else the project's.
    fn printer_in_view(&self, layout: PartsLayout) -> Option<&Printer> {
        let prints_on = match layout {
            PartsLayout::Plate => self.plate_prints_on(),
            _ => self.project_prints_on(),
        };
        prints_on.map(|(printer, _)| printer)
    }

    fn check_heights(&mut self) {
        let height = (self.plate_prints_on()).and_then(|(printer, _)| printer.height);
        self.plate_too_tall =
            height.map_or_else(Vec::new, |height| too_tall(&self.plate_parts, height));
    }

    /// A button came up. A click (< 4 px travel) while measuring fires the
    /// pick; the pane funnels right/middle releases here too, so the PRESS
    /// kind gates (upstream picks on left mouseUp only,
    /// CameraInputView.swift:50-53), and one pick at a time — a click
    /// during a pending pick is dropped.
    fn released(&mut self) {
        let was_click = self.input.release();
        if was_click && self.last_press_primary && self.tools.measuring && !self.pick_pending {
            self.spawn_pick();
        }
    }

    /// The pane's output watch saw a settled change.
    fn reload(&mut self, kind: ReloadKind) {
        match kind {
            // model-shaped outputs rebuild the scene; the manifest
            // feeds the status bar's warning count, the plate-view bed and
            // the plates' titles. Schematic reloads are the schematic
            // pane's (its own watcher wiring).
            ReloadKind::Mesh => self.reload_outputs(),
            ReloadKind::Manifest => {
                self.reload_outputs();
                self.reload_plate();
            }
            ReloadKind::Plate => self.reload_plate(),
            // a CHANGED study keeps playing — upstream has no stop on
            // change, only on disappearance (ModelPane.swift:69-73)
            ReloadKind::Motion => {
                self.reload_motion();
                if self.tools.animating {
                    self.apply_poses();
                }
            }
            ReloadKind::Schematic => {}
        }
    }

    /// A parts-panel row click; the second of a double click isolates
    /// that group.
    fn row_clicked(&mut self, group: String) {
        let now = Instant::now();
        let double = is_double_click(self.last_row_click.take(), now, &group);
        self.last_row_click = Some((now, group.clone()));
        if double {
            let names = self
                .groups()
                .into_iter()
                .map(|g| g.name)
                .collect::<Vec<_>>();
            self.tools.isolate(&group, &names);
            self.plate_scene_cache = None;
            self.apply_arrangement();
        }
    }

    /// A measure pick came back from the GPU readback.
    fn picked(&mut self, hit: Option<[f32; 3]>) {
        self.pick_pending = false;
        // the flight can outlive the mode it was fired under (Esc, a
        // toggle mid-pick): a stale pick never lands
        if let (true, Some(p)) = (self.tools.measuring, hit) {
            self.tools.add_measure_point(p);
            self.rebuild_markers();
        }
    }

    /// The motion-study toggle. No re-frame: upstream's isAnimating didSet
    /// bumps no cameraID; set_animating owns the player reset and the
    /// measuring/sectioning exclusion; the exclusion clears the points
    /// through isMeasuring's didSet chain (ModelViewerState.swift:28-38,
    /// 51-53) — the markers go with them or they'd render through playback.
    fn toggle_animation(&mut self) {
        let was_measuring = self.tools.measuring;
        self.tools.set_animating(!self.tools.animating);
        if was_measuring && self.tools.animating {
            self.tools.measure_points.clear();
            self.rebuild_markers();
        }
        self.last_tick = None;
        self.apply_poses();
    }

    fn toggle_playback(&mut self) {
        if self.tools.animating {
            if let Some(study) = self.study.as_ref() {
                let duration = study.duration();
                self.tools.player.toggle_playback(duration);
                // the subscription re-mounts on resume; its first tick
                // baselines instead of leaping across the gap
                self.last_tick = None;
            }
        }
    }

    fn scrub(&mut self, time: f64) {
        if self.tools.animating {
            if let Some(study) = self.study.as_ref() {
                let duration = study.duration();
                self.tools.player.time = time.min(duration);
                self.tools.player.is_playing = false;
                self.posed_time = Some(self.tools.player.time);
                self.apply_poses();
            }
        }
    }

    /// The playback clock: advance the player and re-pose on a new time.
    fn tick(&mut self, now: Instant) {
        if !self.wants_tick() {
            // a straggler tick after pause/stop: baseline afresh
            self.last_tick = None;
        } else if let Some(last) = self.last_tick.replace(now) {
            let duration = self.study.as_ref().map_or(0.0, MotionStudy::duration);
            self.tools
                .player
                .advance(now.duration_since(last).as_secs_f64(), duration);
            if self.posed_time != Some(self.tools.player.time) {
                self.posed_time = Some(self.tools.player.time);
                self.apply_poses();
            }
        }
    }

    /// Whether the playback clock should run: animation on, the player
    /// playing, an active study. Upstream's timer idles only on study
    /// disappearance — its paused ticks are posedTime no-ops — so gating on
    /// playing too is behavior-identical without waking the runtime
    /// 60×/s for nothing.
    pub fn wants_tick(&self) -> bool {
        self.tools.animating
            && self.tools.player.is_playing
            && self.study.as_ref().is_some_and(|s| s.is_active())
    }

    /// The localized, already-substituted motion error for the header's
    /// issue list (upstream `output.motionError`, Project.swift:123-125) —
    /// the pane's reload owns the substitution.
    pub fn motion_error(&self) -> Option<&str> {
        self.motion_error.as_deref()
    }

    /// The study's collision frame count (upstream `study.collisionCount`,
    /// Project.swift:126-128) — zero with no study.
    pub fn collision_frames(&self) -> usize {
        self.study.as_ref().map_or(0, MotionStudy::collision_count)
    }

    /// The loaded manifest's warnings (upstream `output.manifest?.warnings`,
    /// Project.swift:120) — the pane reloads the manifest on every
    /// output change, so this is the fresh copy the issue list reads.
    pub fn manifest_warnings(&self) -> &[String] {
        self.manifest.as_ref().map_or(&[], |m| &m.warnings)
    }

    /// The pane's subscriptions: the output-event relay and the playback
    /// clock while [`Self::wants_tick`]. Keyboard input arrives from the
    /// owning window's router: Space and Esc as [`Message::Key`], modifier
    /// changes as [`Message::ModifiersChanged`], so only the key window's
    /// pane reacts. The ⌥⌘I parameters toggle is NOT here — the app's key
    /// router owns it app-wide (Commands.swift:69-73), routed through the
    /// window's command table.
    pub fn subscription(&self) -> Subscription<Message> {
        let relay = Subscription::run_with(self.relay.clone(), relay_stream);
        // The playback clock: mounted only while a frame can actually
        // move — the subscription's presence IS the timer (upstream
        // invalidates its Timer on the same disappearance).
        let clock = self
            .wants_tick()
            .then(|| cosmic::iced::time::every(TICK).map(Message::Tick));
        let retry = self
            .memory_short
            .then(|| cosmic::iced::time::every(RETRY_AFTER).map(|_| Message::RetryDraw));
        Subscription::batch(std::iter::once(relay).chain(clock).chain(retry))
    }

    // ── parameters overlay ───────────────────────────────────────────────

    /// Follow the bridge's parameter refresh: committed values update
    /// (clearing any draft whose value changed — upstream's bound field
    /// text follows `parameter.value`), and the panel rows sync (keeping
    /// mid-drag edits, re-fitting only escaped ranges).
    /// Seed the overlay's collapse state from the persisted setting —
    /// the window hands it in at open ([`Settings::parameters_collapsed`];
    /// the field's own doc). `sync` preserves it across parameter refreshes.
    pub fn set_parameters_collapsed(&mut self, collapsed: bool) {
        self.parameters.collapsed = collapsed;
    }

    pub fn sync_parameters(&mut self, params: &[ModelParameter]) {
        for param in params {
            if self.committed_parameters.get(&param.name) != Some(&param.value) {
                self.parameter_drafts.remove(&param.name);
            }
        }
        self.committed_parameters = params
            .iter()
            .map(|param| (param.name.clone(), param.value))
            .collect();
        // a removed parameter's row is gone; its draft goes with it
        self.parameter_drafts
            .retain(|name, _| self.committed_parameters.contains_key(name));
        self.parameters.sync(params);
    }

    /// One overlay message. `Release`/`Submit` return the settled commit
    /// (if any) as a [`Message::ParameterCommit`] task for the shell to
    /// intercept.
    fn update_parameters(&mut self, message: parameters_view::Message) -> Task<Message> {
        match message {
            parameters_view::Message::Drag(name, value) => {
                if let Some((_, state)) = self.slider_mut(&name) {
                    state.value = value;
                    state.editing = true;
                }
            }
            parameters_view::Message::Release(name) => {
                if let Some((name, value)) = self.commit_parameter(&name) {
                    return Task::done(Message::ParameterCommit(name, value));
                }
            }
            parameters_view::Message::Draft(name, text) => {
                // The thumb follows valid field text live (upstream's
                // binding); the raw string stages until submit.
                if let Ok(value) = text.parse::<f64>() {
                    if let Some((_, state)) = self.slider_mut(&name) {
                        state.value = value;
                    }
                }
                self.parameter_drafts.insert(name, text);
            }
            parameters_view::Message::Submit(name) => {
                if let Some((name, value)) = self.submit_parameter(&name) {
                    return Task::done(Message::ParameterCommit(name, value));
                }
            }
            parameters_view::Message::Collapse(collapsed) => {
                self.parameters.collapsed = collapsed;
            }
            parameters_view::Message::Close => self.parameters_visible = false,
            // The shell owns compare state; the picker's report stops here.
            parameters_view::Message::Compare(_) => {}
            // The busy-gated slider's placeholder (parameters_view docs).
            parameters_view::Message::Inert => {}
        }
        Task::none()
    }

    fn slider_mut(&mut self, name: &str) -> Option<&mut (String, crate::parameters::SliderState)> {
        self.parameters.sliders.iter_mut().find(|(n, _)| n == name)
    }

    /// The release path: end the drag, commit against the parameter's
    /// committed value, and apply the local half (the value snaps and the
    /// range re-fits when the commit escaped it — together the round-trip
    /// of upstream's in-commit refit plus onChange). The returned pair is
    /// what the shell forwards to the bridge.
    fn commit_parameter(&mut self, name: &str) -> Option<(String, f64)> {
        let current = *self.committed_parameters.get(name)?;
        let (_, state) = self.slider_mut(name)?;
        state.editing = false;
        let value = state.commit(current)?;
        state.sync_from(value);
        Some((name.to_string(), value))
    }

    /// The field's submit path: stage the draft's value (an unparseable
    /// one just clears — upstream's numeric formatter never stages one),
    /// then the release path's commit. A submit with NO draft commits the
    /// live value, like upstream's field bound to `$value`.
    fn submit_parameter(&mut self, name: &str) -> Option<(String, f64)> {
        if let Some(draft) = self.parameter_drafts.remove(name) {
            if let Some(value) = draft.parse::<f64>().ok().filter(|value| value.is_finite()) {
                if let Some((_, state)) = self.slider_mut(name) {
                    state.value = value;
                }
            }
        }
        self.commit_parameter(name)
    }

    /// The 3D pane's element: the shader canvas in a mouse area with the
    /// overlay family stacked over it, over the status bar (upstream
    /// ModelPane's VStack: content then PaneStatusBar, ModelPane.swift:17-49).
    pub fn view_model_3d(&self, overlay: Option<OverlayContext<'_>>) -> Element<'_, Message> {
        // The shell's busy gate rides the overlay context; the bar's ask
        // button is the only consumer here (upstream disables just that
        // button on isBusy, ModelPane.swift:144).
        let busy = overlay.as_ref().map_or(false, |ctx| ctx.busy);
        let content: Element<'_, Message> = if self.scene.scene.parts.is_empty() {
            // upstream's two ContentUnavailableViews (ModelPane.swift:
            // 101-112): a parse failure with nothing ever loaded names the
            // error; otherwise the no-model invitation
            match &self.mesh_error {
                Some(error) => content_unavailable(
                    Symbol::ExclamationmarkTriangle,
                    fl!("modello-non-leggibile"),
                    error.clone(),
                ),
                None => content_unavailable(
                    Symbol::CubeTransparent,
                    fl!("nessun-modello"),
                    fl!("descrivi-un-oggetto-nella-chat-per-iniziare"),
                ),
            }
        } else {
            self.view_canvas()
        };
        // The overlay stack, in upstream's z-order: measure badge top,
        // parts panel top-leading, parameters top-trailing, section bottom.
        let mut stack = Stack::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(content);
        if self.memory_short && !self.scene.scene.parts.is_empty() {
            let notice = parts_overlay::view_notice(fl!("memoria-grafica-insufficiente"));
            stack = stack.push(bottom_center(container(notice).padding([60, 10])));
        }
        if let Some(notice) = &self.notice {
            let notice = parts_overlay::view_notice(notice.clone());
            stack = stack.push(bottom_center(container(notice).padding([100, 10])));
        }
        if self.shows_measure_badge() {
            let badge = parts_overlay::view_measure_badge(&self.tools.measure_points, self.unit);
            stack = stack.push(top_center(container(badge).padding(10)));
        }
        if self.shows_parts_panel() {
            let groups = arrangement::groups(&self.model_parts);
            let effective = self
                .tools
                .effective_layout(self.model_parts.len(), self.comparing);
            // the picker's disabled gate is upstream's union — animating OR
            // comparing (PartsOverlay.swift:23)
            let panel = parts_overlay::view_parts_panel(
                &self.tools,
                &groups,
                effective,
                // the fallback note waits for a plate still being read
                !self.plate_parts.is_empty() || self.plates.is_loading(),
                self.comparing || self.tools.animating,
                self.plates.menu(),
                &self.plate_problems,
                &self.plate_too_tall,
                self.filament_excess(),
                self.printer_in_view(effective),
                self.unit,
            );
            stack = stack.push(
                Row::new()
                    .push(container(panel).padding([32.0, 0.0, 0.0, 10.0]))
                    .push(Space::new().width(Length::Fill))
                    .width(Length::Fill),
            );
        }
        // the printer stays in view with nothing to list parts of
        if !self.shows_parts_panel() {
            let card = parts_overlay::view_printer_card(
                self.project_prints_on().map(|(printer, _)| printer),
            );
            stack = stack.push(container(card).padding([32.0, 0.0, 0.0, 10.0]));
        }
        if let Some(ctx) = overlay.filter(|_| self.show_parameters_overlay()) {
            let parameters = parameters_view::view_parameters(
                &self.parameters,
                &self.parameter_drafts,
                &self.committed_parameters,
                &ctx,
            )
            .map(Message::Parameters);
            let positioned = Row::new()
                .push(Space::new().width(Length::Fill))
                .push(container(parameters).padding(10))
                .width(Length::Fill);
            stack = stack.push(positioned);
        }
        // The bottom-center slot is upstream's either/or (ModelPane.swift:
        // 39-45): animating with a study floats the motion controls,
        // otherwise the section controls keep it. set_animating's exclusion
        // clears sectioning, so both gates cannot hold at once — the else
        // states upstream's precedence regardless.
        let motion = self
            .tools
            .animating
            .then(|| self.study.as_ref())
            .flatten()
            .map(|study| view_motion_controls(&self.tools.player, study));
        if let Some(controls) = motion {
            stack = stack.push(bottom_center(
                container(controls)
                    .padding(10)
                    .align_x(cosmic::iced::alignment::Horizontal::Center),
            ));
        } else if self.shows_section_controls() {
            let controls = parts_overlay::view_section_controls(&self.tools);
            stack = stack.push(bottom_center(container(controls).padding(10)));
        }
        Column::new()
            .push(stack)
            .push(self.view_status_bar(busy))
            .into()
    }

    /// Upstream's overlay gate: visible AND parameters exist AND a model
    /// renders (ModelPane.swift:41-44).
    fn show_parameters_overlay(&self) -> bool {
        self.parameters_visible
            && !self.parameters.sliders.is_empty()
            && !self.scene.scene.parts.is_empty()
    }

    /// Re-read everything model-shaped from `output/` and replace the model
    /// scene — idempotent by construction (see the module docs): the change
    /// check runs against the cached MODEL scene, never the drawn one (in
    /// plate view the drawn scene is the plate's, and identical model
    /// content must not masquerade as a change). The >50 % re-frame gate
    /// stays the RELOAD rule ([`CameraInput::mesh_changed`]); the
    /// arrangement then re-applies over the new parts (which is also what
    /// swaps the drawn scene when a plate view is active). Also refreshes
    /// the manifest, the status bar's warning count, and drops measure
    /// points collected against the old geometry.
    fn reload_outputs(&mut self) {
        self.manifest = Manifest::load(&self.output_dir.join(folder::MANIFEST)).ok();
        let loaded = match load_model(&self.output_dir) {
            ModelLoad::Loaded(parts) => {
                self.mesh_error = None;
                Some(parts)
            }
            ModelLoad::Absent => {
                self.mesh_error = None;
                None
            }
            ModelLoad::Unreadable(why) => {
                self.mesh_error = Some(why);
                None
            }
        };
        if let Some(parts) = loaded {
            let next = Arc::new(PartScene::from_parts(&parts, neutral()));
            if scenes_differ(&self.model_scene, &next) {
                self.model_parts = parts;
                self.input.mesh_changed(next.aabb());
                self.tools.mesh_changed();
                // points collected against the old geometry are gone
                // (ModelViewerState.swift:128) — their markers go with them
                self.rebuild_markers();
                self.model_scene = next;
                if self.tools.animating {
                    // upstream's motionStudy is parts.count > 1-gated
                    // (ModelPane.swift:13-15): a model that drops to a
                    // single part makes it disappear, and the disappearance
                    // stops animating (:69-73) — without this the study
                    // stays Some, wants_tick keeps firing, and a lone static
                    // part even renders translucent (not in `moving`).
                    if self.model_parts.len() <= 1 {
                        self.tools.set_animating(false);
                    }
                    // a new model re-poses immediately (measure markers
                    // already cleared by mesh_changed above)
                    self.apply_poses();
                }
            }
        }
        self.apply_arrangement();
        // after the arrangement: the drawn scene (a plate view holds the
        // plate's parts) is what the warning count describes
        self.refresh_warnings();
    }

    /// Show a notice for a while.
    fn pass_notice(&mut self, notice: String) -> Task<Message> {
        let number = self.show_notice(notice);
        Task::future(async move {
            tokio::time::sleep(crate::windows::project::NOTICE_TIME).await;
            Message::NoticeExpired(number)
        })
    }

    /// Put a notice over the canvas in place of any there; the number
    /// returned takes it down with [`Message::NoticeExpired`].
    pub fn show_notice(&mut self, notice: String) -> u64 {
        self.notice = Some(notice);
        self.notices += 1;
        self.notices
    }

    /// The passing notice now up.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The plate files changed: list them again and bring the view up to
    /// date.
    fn reload_plate(&mut self) {
        let scan = self.plates.begin_scan();
        let events = self.events.clone();
        let output_dir = self.output_dir.clone();
        let spawned = thread::Builder::new()
            .name("viewer-plates".into())
            .spawn(move || {
                let _ = events.send(PaneEvent::PlatesListed(scan, plates::list(&output_dir)));
            });
        if spawned.is_err() {
            self.plates.abandon_scan();
        }
    }

    /// Draw the chosen plate, or start reading its file on the
    /// `viewer-plate` thread. A well-formed read REPLACES the plate outright —
    /// empty parts included; an empty plate has nothing on it, so the flat
    /// fallback lays the model out instead. An unreadable or unparseable
    /// file keeps the LAST GOOD plate (the pane's established model law).
    fn show_plate(&mut self) {
        self.follow_plates();
        self.plates.set_bed(self.fallback_bed());
        match self.plates.advance() {
            Some(Step::Load(stamp, kind)) => {
                let events = self.events.clone();
                let request = stamp.clone();
                let spawned = thread::Builder::new()
                    .name("viewer-plate".into())
                    .spawn(move || {
                        let contents = plate_choice::load(&request, kind);
                        let _ = events.send(PaneEvent::PlateLoaded(request, contents));
                    });
                if spawned.is_err() {
                    self.plates.loaded(stamp, None);
                }
            }
            Some(Step::Show {
                parts,
                bed,
                problems,
                changed,
            }) => {
                self.plate_problems = problems;
                self.plate_loaded = !parts.is_empty();
                let plate = Plate {
                    name: String::new(),
                    parts,
                };
                self.plate_colors = color_need(std::slice::from_ref(&plate)).plates[0];
                self.plate_parts = plate.parts;
                self.plate_bed = bed;
                self.check_heights();
                self.plate_scene_cache = None;
                self.apply_arrangement();
                self.refresh_warnings();
                let layout = self
                    .tools
                    .effective_layout(self.model_parts.len(), self.comparing);
                // another plate frames the camera as a layout change does
                if changed && layout == PartsLayout::Plate {
                    self.reframe();
                }
            }
            None => {}
        }
    }

    // ── motion playback ──────────────────────────────────────────────────

    /// Read `output/animation.json` (ProjectOutput.swift:122-136): missing
    /// → no study, no error; parsed to more than one frame → the study
    /// (replacing any previous one) plus a refreshed moving set and a
    /// cleared error; a single-frame study is a snapshot, dropped at load;
    /// anything unreadable or unparseable → no study and the localized
    /// error with the engine's text substituted. A study that ended up
    /// absent stops a running animation (ModelPane.swift:69-73).
    fn reload_motion(&mut self) {
        let path = self.output_dir.join("animation.json");
        if !path.exists() {
            self.study = None;
            self.motion_error = None;
        } else {
            match std::fs::read(&path)
                .map_err(|why| why.to_string())
                .and_then(|bytes| MotionStudy::parse(&bytes))
            {
                Ok(study) if study.is_active() => {
                    self.moving = study.moving_parts();
                    self.study = Some(study);
                    self.motion_error = None;
                }
                Ok(_) => {
                    self.study = None;
                    self.motion_error = None;
                }
                Err(why) => {
                    self.study = None;
                    self.motion_error = Some(fl!("animation-json-non-valido", error = why));
                }
            }
        }
        // a fresh study restarts the pose stream: the dedupe gate must not
        // compare a new study's first frame against the old one's last
        if self.study.is_some() {
            self.posed_time = None;
        }
        if self.study.is_none() && self.tools.animating {
            self.tools.set_animating(false);
            self.apply_poses();
        }
    }

    /// THE one pose writer during playback (ModelViewer.swift:206-233's
    /// pane half): the arrangement first — while animating its effective
    /// layout is Assembled, so it writes identity/hidden-only poses and
    /// keeps the grid stamp frozen — then, with animation on and a study
    /// present, the study state at the player's time REPLACES poses and
    /// appearances (hidden members never draw; static parts go
    /// translucent; colliding parts flat red). Otherwise appearances
    /// reset to the opaque defaults (playback may have written flags).
    fn apply_poses(&mut self) {
        self.apply_arrangement();
        let playback = self
            .tools
            .animating
            .then(|| {
                let study = self.study.as_ref()?;
                Some(viewer::playback::poses(
                    &self.scene.scene,
                    &study.state_at(self.tools.player.time),
                    &self.moving,
                    &self.hidden_members(),
                ))
            })
            .flatten();
        match playback {
            Some((poses, appearances)) => {
                self.scene.poses = poses.into();
                self.scene.appearances = appearances.into();
            }
            None => {
                self.scene.appearances =
                    vec![PartAppearance::default(); self.scene.scene.parts.len()].into();
            }
        }
    }

    /// The hidden set expanded from groups to member names (upstream
    /// `hiddenMembers`, ModelPane.swift:116-118): hiding a GROUP hides
    /// every member part, during arrangement and playback alike.
    fn hidden_members(&self) -> BTreeSet<String> {
        arrangement::groups(&self.model_parts)
            .iter()
            .filter(|group| self.tools.hidden.contains(&group.name))
            .flat_map(|group| group.members.iter().cloned())
            .collect()
    }

    // ── arrangement wiring ────────────────────────────────────────────────

    /// THE pose push (ModelPane.swift:70-85's port): recompute the
    /// arrangement for the current tools state, select the drawn scene
    /// (model vs the agent's plate), write per-part pose uniforms, the
    /// effective aabbs, the frozen grid stamp, and the section uniform.
    /// Called after every layout, explode, hidden, attached, section,
    /// comparing, and scene change; it never moves the camera by itself —
    /// only [`Self::set_layout`] and a scene swap touch the framing
    /// reference.
    fn apply_arrangement(&mut self) {
        let layout = self
            .tools
            .effective_layout(self.model_parts.len(), self.comparing);
        let arranged = arrangement::arrange(
            &self.model_parts,
            &self.plate_parts,
            layout,
            self.tools.explode_amount,
            &self.tools.hidden,
            &self.tools.attached,
        );
        let all_hidden = !arranged.visible.iter().any(|v| *v);
        // ModelPane.swift:78-80: an arrangement whose visible set is empty
        // draws the assembled MODEL (`output.mesh`), never the plate — the
        // model scene stages ahead of the plate whenever every group hides.
        let draw_plate = arranged.plate_scene && !all_hidden;

        // Scene selection: the plate replaces the model when the
        // arrangement calls for it, hidden-filtered by group like the model
        // slots. The caches keep a scene swap off the explode/hidden sweep
        // path — those write poses only.
        let mut swapped = false;
        if draw_plate {
            if self.plate_scene_cache.is_none() {
                self.plate_scene_cache = Some(Arc::new(PartScene::from_parts(
                    &self.visible_plate_parts(),
                    neutral(),
                )));
            }
            let plate = self.plate_scene_cache.clone().expect("built above");
            if !Arc::ptr_eq(&self.scene.scene, &plate) {
                self.scene.replace_scene(plate);
                swapped = true;
            }
        } else if !Arc::ptr_eq(&self.scene.scene, &self.model_scene) {
            let model = self.model_scene.clone();
            self.scene.replace_scene(model);
            swapped = true;
        }

        // Poses: MODEL offsets as scene translations; hidden slots drop out
        // of the draw.
        let identity = || Some(glam::Mat4::IDENTITY.to_cols_array_2d());
        let poses: Vec<PartPose> = if draw_plate {
            // the plate scene stages pre-arranged geometry
            vec![identity(); self.scene.scene.parts.len()]
        } else if all_hidden {
            // ModelPane.swift:79-80: all-hidden falls back to the assembled
            // model — identity poses, everything visible
            vec![identity(); self.model_parts.len()]
        } else {
            arranged
                .offsets
                .iter()
                .zip(&arranged.visible)
                .map(|(&offset, visible)| {
                    if *visible {
                        PartScene::model_offset_pose(offset)
                    } else {
                        None
                    }
                })
                .collect()
        };
        self.scene.poses = poses.into();

        // The SECTION's effective box (MODEL): the plate scene's staged box
        // mapped back when it is the drawn geometry (upstream's arranged
        // mesh IS the plate mesh, ModelViewerState.swift:116-121); the
        // ZERO-offset all-parts union at all-hidden (the fallback draws the
        // assembled model — the plane must not keep the exploded aabb);
        // the visible-only arrangement otherwise.
        let eff = if draw_plate {
            let scene = &self.scene.scene;
            scene.scene_box_to_model(scene.aabb())
        } else if all_hidden {
            arrangement::effective_model_aabb(
                &self.model_parts,
                &arrangement::Arranged {
                    offsets: vec![[0.0; 3]; self.model_parts.len()],
                    visible: vec![true; self.model_parts.len()],
                    plate_scene: false,
                },
            )
        } else {
            arrangement::effective_model_aabb(&self.model_parts, &arranged)
        };
        // The FRAMING box instead takes effective_model_aabb's own answer:
        // at all-hidden that KEEPS the arrangement offsets (the
        // arrangement module's caller contract — the degrade feeds framing only, so the all-hidden
        // frame matches the layout the user lands in on unhiding).
        let framing_eff = if draw_plate {
            eff
        } else {
            arrangement::effective_model_aabb(&self.model_parts, &arranged)
        };
        self.effective_aabb = eff;
        self.frame_aabb = if draw_plate {
            self.scene.scene.aabb()
        } else {
            self.scene.scene.model_box_to_scene(framing_eff)
        };
        if swapped {
            // replace_scene re-derived the framing fields against the new
            // scene; `input` owns the pose, so re-assert it — and adopt the
            // drawn box as the framing reference outright (the plate swap
            // is not a mesh reload; no >50 % gate applies).
            self.input.set_framing_reference(self.frame_aabb);
            self.sync_pose();
            self.restage_ghost();
        }

        // The frozen grid stamp — upstream's sceneID (mesh + layout + plate
        // identity, ModelViewer.swift:165-170 via ModelPane.swift:83): the
        // grid box is captured ONLY when this stamp moves and re-fed
        // verbatim afterwards (set_overlay_frame's own change gate makes
        // the repeats free). The bed, by contrast, follows the manifest
        // live and only draws in the plate layout.
        let stamp = (
            Arc::as_ptr(&self.scene.scene) as usize,
            layout,
            self.plate_loaded,
        );
        if self.grid_stamp != Some(stamp) {
            self.grid_stamp = Some(stamp);
            self.grid_aabb = eff;
        }
        self.grid_bed = (layout == PartsLayout::Plate)
            .then_some(self.plate_bed.or_else(|| self.fallback_bed()))
            .flatten();
        self.scene.set_overlay_frame(
            self.scene.scene.model_box_to_scene(self.grid_aabb).pair(),
            self.grid_bed,
        );

        // The section: the plane over the effective MODEL box in the live
        // scene's pinned frame, its cap spanning that box.
        let section_plane = self.tools.sectioning.then(|| {
            section::pinned_plane(
                self.tools.section_axis,
                self.tools.section_position,
                eff,
                &self.scene.scene,
            )
        });
        self.scene.set_section(section_plane);
    }

    /// The plate parts the hidden filter keeps — group-keyed like the model
    /// slots (a plate part outside every model group falls back to its own
    /// base name, mirroring arrange()'s mapping). Never called all-hidden:
    /// that fallback draws the assembled MODEL, so the plate stages nothing.
    fn visible_plate_parts(&self) -> Vec<Part> {
        let group_of: HashMap<String, String> = arrangement::groups(&self.model_parts)
            .iter()
            .flat_map(|g| g.members.iter().map(move |m| (m.clone(), g.name.clone())))
            .collect();
        self.plate_parts
            .iter()
            .filter(|p| {
                let group = group_of
                    .get(&p.name)
                    .cloned()
                    .unwrap_or_else(|| arrangement::group_name(&p.name));
                !self.tools.hidden.contains(&group)
            })
            .cloned()
            .collect()
    }

    /// Layout change (ModelViewerState.swift:42, `layout` didSet): the
    /// tools state, persistence, the re-arrangement — then ALWAYS re-frame
    /// at the current preset against the CURRENT arranged aabb, pushed as a
    /// FORCED framing reference (upstream's cameraID bump re-frames against
    /// the ARRANGED mesh unconditionally, ModelViewer.swift:77 → :328-337 —
    /// `preset` alone would re-frame against whatever `mesh_changed` last
    /// pushed, the assembled scene, leaving Plate/Exploded mis-framed).
    fn set_layout(&mut self, layout: PartsLayout) {
        self.tools.set_layout(layout);
        self.persist_setting(|s| s.parts_layout = layout);
        self.apply_arrangement();
        self.reframe();
    }

    /// Frame what is drawn now at the current preset.
    fn reframe(&mut self) {
        self.input.set_framing_reference(self.frame_aabb);
        self.input.preset(self.preset);
        self.sync_pose();
    }

    /// The parts tree's groups — the parts panel and the row-click
    /// isolate consume them.
    pub fn groups(&self) -> Vec<PartGroup> {
        arrangement::groups(&self.model_parts)
    }

    /// The compare-mode flag (the shell owns the comparison state): it
    /// forces the Assembled layout (ModelViewerState.swift:78-86), so the
    /// arrangement re-applies when it flips.
    pub fn set_comparing(&mut self, comparing: bool) {
        if self.comparing != comparing {
            self.comparing = comparing;
            self.apply_arrangement();
        }
    }

    /// Persist the pane's settings keys through its store (this pane owns
    /// `parts_layout`/`parts_collapsed` only; the store keeps every other
    /// field and reports a failed save).
    fn persist_setting(&self, edit: impl FnOnce(&mut Settings)) {
        let _ = self.settings.update(edit);
    }

    /// Recompute the missing-output count from the outputs on disk.
    fn refresh_warnings(&mut self) {
        let ctx = MissingCtx {
            project_root: &self.project_root,
            output_dir: &self.output_dir,
            parts_count: self.scene.scene.parts.len(),
            // the project's printer names a bed as the app-wide one does
            printer_model: (self.printer.printer.as_ref())
                .map(|printer| printer.name.as_str())
                .or(self.printer_model.as_deref()),
            manifest: self.manifest.as_ref(),
        };
        self.warnings = outputs::missing_requirements(&ctx).len();
    }

    /// Whether the output watcher is running (false when the output
    /// directory was missing at construction — `create_project`'s
    /// scaffolding makes that the exception).
    pub fn is_watching(&self) -> bool {
        self.watch.is_some()
    }

    /// Push the state machine's settled pose into the scene.
    fn sync_pose(&mut self) {
        self.scene.orbit = self.input.orbit;
    }

    // ── measure ─────────────────────────────────────────────────────────

    /// Fire the measure pick: click-driven and OFF-THREAD per spec §5 — a
    /// named std thread runs [`picking::first_hit`] over an immutable
    /// snapshot (the scene `Arc`, the poses, the section plane, the ray),
    /// never the cosmic executor — and the answer returns as
    /// [`PaneEvent::Picked`] through the pane's relay. The caller gates:
    /// primary click, measuring, no pick in flight.
    fn spawn_pick(&mut self) {
        let size = *self.last_size.lock().unwrap();
        if size.width <= 0.0 || size.height <= 0.0 {
            return; // no layout pass yet: nothing to aim at
        }
        let (origin, dir) = self.input.orbit.pick_ray(
            (self.last_cursor.x, self.last_cursor.y),
            (size.width, size.height),
        );
        let scene = self.scene.scene.clone();
        let poses = self.scene.poses.to_vec();
        let section = self.pick_section();
        let events = self.events.clone();
        self.pick_pending = true;
        let spawned = thread::Builder::new()
            .name("viewer-pick".into())
            .spawn(move || {
                let hit = picking::first_hit(&scene, &poses, section.as_ref(), origin, dir);
                let _ = events.send(PaneEvent::Picked(hit));
            });
        if spawned.is_err() {
            // never left the ground: let the next click try again
            self.pick_pending = false;
        }
    }

    /// The section plane a pick honors — the same discard plane the mesh
    /// pass is running (what [`ModelScene::set_section`] last stored), so
    /// a click never answers through geometry the user cannot see; with
    /// sectioning off every pick runs the whole scene.
    fn pick_section(&self) -> Option<SectionPlane> {
        self.scene.section()
    }

    /// Restage the measure markers from the tool's points — the ONE writer
    /// of `scene.markers`, so every `measure_points` clear site (toggle,
    /// Esc, mesh change) funnels here and an empty measurement stages
    /// nothing. Radius rides the assembled scene's framing radius
    /// (ModelViewer.swift:383: `max(radius · 0.03, 0.4)`); upstream's
    /// `modelRadius` is the last-REFRAMED size, so marker size carries a
    /// bounded cosmetic drift across layouts, an accepted
    /// divergence.
    fn rebuild_markers(&mut self) {
        let radius = markers::marker_radius(camera::framing_radius(self.scene.scene.aabb()));
        let points = self
            .tools
            .measure_points
            .iter()
            .map(|&p| self.scene.scene.to_scene(p))
            .collect::<Vec<_>>();
        self.scene.markers =
            (!points.is_empty()).then(|| Arc::new(markers::geometry(&points, radius)));
    }

    /// shift/option held — the scroll/primary-drag pan gate
    /// (CameraInputView.swift:43-47,63-66).
    pub(crate) fn pan_modifiers(&self) -> bool {
        self.modifiers.shift() || self.modifiers.alt()
    }

    fn view_canvas(&self) -> Element<'_, Message> {
        let area = responsive(move |size: Size| self.canvas_element(size));
        mouse_area(area)
            .on_press(Message::Pressed)
            .on_right_press(Message::RightPressed)
            .on_middle_press(Message::MiddlePressed)
            .on_release(Message::Released)
            .on_right_release(Message::Released)
            .on_middle_release(Message::Released)
            .on_move(|point| Message::Moved(point))
            .on_scroll(|delta| Message::Scrolled(delta))
            .interaction(if self.input.is_pressed() {
                cosmic::iced::mouse::Interaction::Grabbing
            } else {
                cosmic::iced::mouse::Interaction::Grab
            })
            .into()
    }

    fn canvas_element(&self, size: Size) -> Element<'_, Message> {
        self.report_size(size);
        // upstream follows the system appearance: the viewport background
        // (ModelViewer.swift:88), the grid line color (:429-430) and the
        // bed's controlAccentColor (:198) all come from the live theme
        let theme = cosmic::theme::active();
        let dark = theme.cosmic().is_dark;
        let accent = theme.cosmic().accent_color();
        let palette = viewer::render::Palette::new(
            dark,
            [accent.red, accent.green, accent.blue].map(viewer::render::srgb_to_linear_f),
        );
        let [r, g, b] = viewer::render::grid::background_srgb(dark);
        let background = cosmic::iced::Color::from_rgb8(r, g, b);
        container(
            shader(self.scene.themed(palette))
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .class(cosmic::theme::Container::custom(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(cosmic::iced::Background::Color(background)),
                ..Default::default()
            }
        }))
        .into()
    }

    /// The canvas area's size, reported from layout — deduped through
    /// `last_size`.
    fn report_size(&self, size: Size) {
        let mut last = self.last_size.lock().unwrap();
        if *last != size {
            *last = size;
            let _ = self.events.send(PaneEvent::Resized(size));
        }
    }

    /// The bar under the viewport (upstream PaneStatusBar.swift around
    /// ModelPane's controls, ModelPane.swift:47-49, 120-152): a top
    /// divider, then a 28 pt row on the pane's text background — preset
    /// picker, the icon toggles (misura/sezione disabled while animating,
    /// :133-135), the animation slot (:136-147), the color legend, and
    /// the monospaced size label right. The
    /// row is disabled with no model (:151): every pressable routes its
    /// message through [`bar_on_press`].
    fn view_status_bar(&self, busy: bool) -> Element<'_, Message> {
        let parts_empty = self.scene.scene.parts.is_empty();
        let mut bar = Row::new()
            .spacing(BAR_SPACING)
            .height(Length::Fill)
            .align_y(cosmic::iced::Alignment::Center)
            .push(self.preset_picker(parts_empty))
            .push(tool_toggle(
                Symbol::Grid,
                self.tools.shows_grid,
                fl!("griglia"),
                fl!("mostra-la-griglia"),
                bar_on_press(parts_empty, Some(Message::ToggleGrid)),
            ))
            .push(tool_toggle(
                Symbol::CubeTransparent,
                self.tools.wireframe,
                fl!("wireframe"),
                fl!("mostra-il-wireframe"),
                bar_on_press(parts_empty, Some(Message::ToggleWireframe)),
            ))
            .push(tool_toggle(
                Symbol::Ruler,
                self.tools.measuring,
                fl!("misura"),
                fl!("misura-la-distanza-tra-due-punti"),
                bar_on_press(
                    parts_empty,
                    (!self.tools.animating).then_some(Message::ToggleMeasure),
                ),
            ))
            .push(tool_toggle(
                Symbol::SquareSplitDiagonal,
                self.tools.sectioning,
                fl!("sezione"),
                fl!("mostra-una-sezione-del-modello"),
                bar_on_press(
                    parts_empty,
                    (!self.tools.animating).then_some(Message::ToggleSection),
                ),
            ));
        // The animation slot (ModelPane.swift:136-147): the Animazione
        // toggle when motion is available, else the ask-the-agent button
        // for a multi-part model — both the play.circle glyph.
        if self
            .tools
            .motion_available(self.model_parts.len(), self.study.is_some())
        {
            bar = bar.push(tool_toggle(
                Symbol::PlayCircle,
                self.tools.animating,
                fl!("animazione"),
                fl!("riproduci-l-animazione-con-la-simulazione-fisica"),
                bar_on_press(parts_empty, Some(Message::ToggleAnimation)),
            ));
        } else if self.model_parts.len() > 1 {
            bar = bar.push(tool_toggle(
                Symbol::PlayCircle,
                false,
                fl!("crea-animazione"),
                fl!("chiedi-all-agente-di-simulare-e-animare-il-meccanismo"),
                bar_on_press(parts_empty, (!busy).then_some(Message::RequestMotionStudy)),
            ));
        }
        let info = self.status_text();
        bar = bar
            .push(view_legend(&arrangement::legend_colors(&self.model_parts)))
            .push(Space::new().width(Length::Fill))
            .push(
                text(info)
                    .size(BAR_FONT_SIZE)
                    .font(cosmic::font::mono())
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(Tone::Secondary.text(BACKDROP)),
            );
        let row = container(bar)
            .padding([0.0, BAR_PADDING])
            .width(Length::Fill)
            .height(Length::Fixed(BAR_HEIGHT));
        container(
            Column::new()
                .push(ui::surface::divider())
                .push(row)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .class(ui::surface::text_background_class(
            ui::surface::Corner::None,
        ))
        .into()
    }

    /// The bar's size label: the ASSEMBLED model's size whatever the
    /// layout draws (upstream `info` reads `output.mesh.size`,
    /// ModelPane.swift:215-219); empty with no model.
    fn status_text(&self) -> String {
        let shown = !self.scene.scene.parts.is_empty();
        status_info(shown.then(|| model_size(&self.model_scene)), self.unit)
    }

    /// The iso/front/top/right preset picker (upstream's segmented
    /// `Picker("Vista")` at the bar's small control size, ModelPane.swift:
    /// 121-129). Inside the controls row, so the no-model disable gates it
    /// (:151).
    fn preset_picker(&self, parts_empty: bool) -> Element<'_, Message> {
        let items = PRESETS
            .iter()
            .map(|preset| {
                (
                    preset_label(*preset),
                    bar_on_press(parts_empty, Some(Message::Preset(*preset))),
                )
            })
            .collect();
        let selected = PRESETS.iter().position(|preset| *preset == self.preset);
        segmented(
            items,
            selected,
            Look::Raised,
            segmented::Size::Small,
            Length::Shrink,
        )
    }
}

// ---------------------------------------------------------------------------
// Pure status-bar + reload helpers
// ---------------------------------------------------------------------------

/// The unit's short symbol (upstream `MeasurementUnit.symbol`; the engine
/// type exposes only the long `prompt_name`).
pub fn unit_symbol(unit: MeasurementUnit) -> &'static str {
    match unit {
        MeasurementUnit::Millimeters => "mm",
        MeasurementUnit::Centimeters => "cm",
        MeasurementUnit::Meters => "m",
        MeasurementUnit::Inches => "in",
    }
}

/// One millimeter length in the display unit, formatted with the unit's
/// fraction digits and (optionally) its symbol — upstream ModelPane's
/// `length(_:symbol:)` (ModelPane.swift:221-225).
pub fn format_length(millimeters: f64, unit: MeasurementUnit, symbol: bool) -> String {
    let value = millimeters / unit.mm_per_unit();
    let digits = unit.fraction_digits() as usize;
    let formatted = format!("{value:.digits$}");
    if symbol {
        format!("{formatted} {}", unit_symbol(unit))
    } else {
        formatted
    }
}

/// The MODEL size (Z up) of a staged scene: its box crossed back to MODEL.
pub fn model_size(scene: &PartScene) -> [f64; 3] {
    scene.scene_box_to_model(scene.aabb()).size().map(f64::from)
}

/// The status bar's info label (upstream ModelPane.info,
/// ModelPane.swift:215-219): the model size `X × Y × Z unit` when a model
/// shows — the size string ONLY (issues live in the header's
/// ActivityViewer; no " · N warnings" suffix). Empty when no model shows.
pub fn status_info(size: Option<[f64; 3]>, unit: MeasurementUnit) -> String {
    match size {
        // upstream puts the symbol on the last term only
        Some([x, y, z]) => format!(
            "{} × {} × {}",
            format_length(x, unit, false),
            format_length(y, unit, false),
            format_length(z, unit, true),
        ),
        None => String::new(),
    }
}

/// The controls row's no-model disable (ModelPane.swift:151): upstream
/// wraps the whole controls `HStack` in `.disabled(output.mesh == nil)` —
/// nothing parsed yet OR a parse failure, both leaving the drawn scene's
/// parts empty (the expression the info label already keys on) — composed
/// with each pressable's own gate (`own`: misura/sezione's animating
/// disable, :133-135; the ask button's busy disable, :144). A disabled row
/// makes a control inert even when its own gate would allow the press, so
/// the message survives only when BOTH allow it: `None` builds the button
/// without `on_press`, iced's disabled state.
fn bar_on_press(parts_empty: bool, own: Option<Message>) -> Option<Message> {
    if parts_empty { None } else { own }
}

/// What the output directory's model files hold (upstream `loadMesh` +
/// `parseMesh`, ProjectOutput.swift:139-187).
#[derive(Debug)]
pub enum ModelLoad {
    /// Neither `model.3mf` nor `model.stl` exists.
    Absent,
    /// `model.3mf` (one part per build item) or the `model.stl` fallback.
    Loaded(Vec<Part>),
    /// A model file exists but nothing parses. The text is the STL
    /// fallback's error when an STL exists (upstream's `Result { try
    /// STLParser.parse(stl) }`); with no STL it names the 3MF's own failure
    /// rather than the missing STL's file-not-found.
    Unreadable(String),
}

/// Parse the output directory's model: `model.3mf` preferred, `model.stl`
/// the fallback — including when the 3MF parses but yields ZERO parts (a
/// well-formed-but-empty file is not a model).
pub fn load_model(output_dir: &Path) -> ModelLoad {
    let three_mf = output_dir.join(folder::MODEL_3MF);
    let stl = output_dir.join(folder::MODEL_STL);
    if !three_mf.exists() && !stl.exists() {
        return ModelLoad::Absent;
    }
    let three_mf_error = match std::fs::read(&three_mf) {
        Ok(bytes) => match parse_3mf(&bytes) {
            Ok(parts) if !parts.is_empty() => return ModelLoad::Loaded(parts),
            Ok(_) => "model.3mf: no parts".to_string(),
            Err(why) => format!("model.3mf: {why}"),
        },
        Err(why) => format!("model.3mf: {why}"),
    };
    if !stl.exists() {
        return ModelLoad::Unreadable(three_mf_error);
    }
    match std::fs::read(&stl) {
        Ok(bytes) => match parse_stl(&bytes) {
            Ok(part) => ModelLoad::Loaded(vec![part]),
            Err(why) => ModelLoad::Unreadable(format!("model.stl: {why}")),
        },
        Err(why) => ModelLoad::Unreadable(format!("model.stl: {why}")),
    }
}

/// [`load_model`]'s parts, `None` for anything else (the comparison
/// ghost has no error state).
pub fn load_model_parts(output_dir: &Path) -> Option<Vec<Part>> {
    match load_model(output_dir) {
        ModelLoad::Loaded(parts) => Some(parts),
        ModelLoad::Absent | ModelLoad::Unreadable(_) => None,
    }
}

/// Whether two staged scenes differ in content: part count, or any part's
/// name, staged-vertex identity, or aabb. The content hash covers every
/// staged byte (colors, normals, the floor pin), so equal parts mean an
/// identical upload — the reload's short-circuit. Poses are per-frame
/// uniforms, not content, and do not belong here.
pub fn scenes_differ(current: &PartScene, next: &PartScene) -> bool {
    current.parts.len() != next.parts.len()
        || current.parts.iter().zip(&next.parts).any(|(a, b)| {
            a.name != b.name
                || a.content_hash != b.content_hash
                || a.aabb_min != b.aabb_min
                || a.aabb_max != b.aabb_max
        })
}

/// The relay stream: one thread draining the std event channel into the
/// subscription. It ends when the pane closes (the pane's sender drops, the
/// watcher bridge's sends fail, and this recv errors) — the schematic
/// pane's established pattern (bounded retry on a transiently full channel:
/// liveness over completeness; a dropped resize or reload is re-derived by
/// the next event or the next layout pass).
fn relay_stream(relay: &Arc<OutputRelay>) -> BoxStream<'static, Message> {
    stream::channel(64, {
        let relay = relay.clone();
        async move |output| {
            let Some(events) = relay.take_events() else {
                // a second subscription over the same relay: the first one
                // owns the receiver, this stream idles forever
                std::future::pending::<()>().await;
                return;
            };
            let mut sender = output.clone();
            let _ = thread::Builder::new()
                .name("viewer-events".to_string())
                .spawn(move || {
                    while let Ok(event) = events.recv() {
                        let message = relay_message(event);
                        let mut backoff = RELAY_RETRY_MIN;
                        let started = std::time::Instant::now();
                        loop {
                            match sender.try_send(message.clone()) {
                                Ok(()) => break,
                                Err(err) if err.is_disconnected() => return,
                                Err(err) => {
                                    if started.elapsed() > RELAY_RETRY_BUDGET {
                                        break; // drop this message, keep serving
                                    }
                                    let _ = err.into_inner();
                                    thread::sleep(backoff);
                                    backoff = (backoff * 2).min(RELAY_RETRY_MAX);
                                }
                            }
                        }
                    }
                });
            std::future::pending::<()>().await;
        }
    })
    .boxed()
}

/// Test-only STL fixture writer, shared with the project window's test
/// module — every caller sits behind `cfg(test)`.
#[cfg(test)]
pub(crate) fn stl_of_box(bounds: [[f64; 3]; 2]) -> Vec<u8> {
    fn push_f32s(out: &mut Vec<u8>, fs: &[f32]) {
        for f in fs {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    let mn = bounds[0].map(|c| c as f32);
    let mx = bounds[1].map(|c| c as f32);
    // corner (i, j, k) picks min/max per axis; the six faces as quads
    let corner = |i: u8, j: u8, k: u8| {
        [
            [mn[0], mx[0]][i as usize],
            [mn[1], mx[1]][j as usize],
            [mn[2], mx[2]][k as usize],
        ]
    };
    let quads: [[(u8, u8, u8); 4]; 6] = [
        [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)], // z = min
        [(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], // z = max
        [(0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1)], // y = min
        [(0, 1, 0), (1, 1, 0), (1, 1, 1), (0, 1, 1)], // y = max
        [(0, 0, 0), (0, 1, 0), (0, 1, 1), (0, 0, 1)], // x = min
        [(1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1)], // x = max
    ];
    let mut out = Vec::new();
    out.extend_from_slice(&[0u8; 80]);
    out.extend_from_slice(&12u32.to_le_bytes());
    for quad in quads {
        for tri in [(0usize, 1, 2), (0, 2, 3)] {
            push_f32s(&mut out, &[0.0; 3]); // normal: unused by the parser
            for idx in [tri.0, tri.1, tri.2] {
                push_f32s(&mut out, &corner(quad[idx].0, quad[idx].1, quad[idx].2));
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
    }
    out
}

/// A Stack layer pinned top-center: a shrinking element sits centered; a
/// filling one (the motion capsule's `maxWidth: 560` frame) takes the
/// width it is allowed, centered in what is left.
fn top_center<'a>(layer: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(layer)
        .width(Length::Fill)
        .align_x(cosmic::iced::alignment::Horizontal::Center)
        .into()
}

/// A Stack layer pinned bottom-center: fill space above a centered row.
fn bottom_center<'a>(layer: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Column::new()
        .push(Space::new().height(Length::Fill))
        .push(top_center(layer))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The legend's dots: the first 12 colors (ModelPane.swift:204,
/// `prefix(12)`).
pub fn legend_dots(colors: &[[u8; 3]]) -> &[[u8; 3]] {
    &colors[..colors.len().min(12)]
}

/// The legend's accessibility text (ModelPane.swift:212): the count of
/// EVERY distinct color.
pub fn legend_label(total: usize) -> String {
    fl!("lld-colori", count = total)
}

/// A preset's picker label (CameraPreset.title,
/// ModelPane.swift:122-129): `iso`/`fronte`/`alto`/`destra`.
fn preset_label(preset: Preset) -> String {
    match preset {
        Preset::Iso => fl!("iso"),
        Preset::Front => fl!("fronte"),
        Preset::Top => fl!("alto"),
        Preset::Right => fl!("destra"),
    }
}

/// The status bar's color legend (ModelPane.swift:202-213): ten-point
/// dots, 3 pt apart, for the first twelve distinct colors; the tooltip
/// carries the count label (the a11y stand-in).
fn view_legend(colors: &[[u8; 3]]) -> Element<'static, Message> {
    let mut dots = Row::new().spacing(3);
    for color in legend_dots(colors) {
        dots = dots.push(parts_overlay::color_dot(Some(*color), 10.0));
    }
    ui::button::with_help(
        dots,
        legend_label(colors.len()),
        cosmic::widget::tooltip::Position::FollowCursor,
    )
}

// ── the viewer bar's controls ────────────────────────────────────────────
//
// Measured against shots/upstream/project-model.png (2x, halved): the bar
// is a 1 pt divider over a 28 pt row, 8 pt side padding and spacing
// (PaneStatusBar.swift:10-23); the small segmented preset picker; the
// toggle glyphs in 14 pt cells; the size label in 11 pt monospaced
// secondary text, all on the text background.

/// The mesh pass's sample count (docs/research/msaa-decision.md).
const MSAA_SAMPLES: u32 = 4;

const PRESETS: [Preset; 4] = [Preset::Iso, Preset::Front, Preset::Top, Preset::Right];

const BAR_HEIGHT: f32 = 28.0;
const BAR_PADDING: f32 = 8.0;
const BAR_SPACING: f32 = ui::BAR_ITEM_SPACING;
/// PaneStatusBar's `.system(size: 11)`.
const BAR_FONT_SIZE: f32 = crate::typography::scaled(11.0);
const TOGGLE_CELL: f32 = 14.0;
/// The bar and the empty states sit on the text background.
const BACKDROP: Backdrop = Backdrop::Plain;

/// The theme's neutral for uncolored parts (ModelViewer.swift:401-403).
fn neutral() -> [f32; 3] {
    viewer::render::neutral(cosmic::theme::active().cosmic().is_dark)
}

/// One bar toggle (upstream's `Toggle(...).toggleStyle(.button)` with an
/// SF Symbol, borderless, ModelPane.swift:154-161): the glyph alone,
/// accent while on, secondary while off, tertiary while disabled;
/// `title` is the accessibility label and `help` the tooltip.
/// `message: None` is upstream's `.disabled`.
fn tool_toggle(
    symbol: Symbol,
    on: bool,
    title: String,
    help: String,
    message: Option<Message>,
) -> Element<'static, Message> {
    let tone = ui::button::content_tone(if on { Tone::Accent } else { Tone::Secondary }, &message);
    let cell = container(icon(symbol, TOGGLE_CELL, tone, BACKDROP))
        .width(Length::Fixed(TOGGLE_CELL))
        .height(Length::Fixed(BAR_HEIGHT))
        .align_y(cosmic::iced::alignment::Vertical::Center);
    ui::button::with_help(
        ui::button::borderless(cell, message).description(title),
        help,
        cosmic::widget::tooltip::Position::FollowCursor,
    )
}

/// The model pane's `ContentUnavailableView` (ModelPane.swift:101-112)
/// on the pane's text background.
fn content_unavailable<'a>(
    symbol: Symbol,
    title: String,
    description: String,
) -> Element<'a, Message> {
    ui::content_unavailable::content_unavailable(symbol, title, description, BACKDROP)
        .class(ui::surface::text_background_class(
            ui::surface::Corner::None,
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::project::versions::ProjectVersion;
    use viewer::render::SceneAxis;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("cad-viewer-pane-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fixture(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures")
            .join(rel)
    }

    fn mk_project(tag: &str, root_files: &[&str], output_files: &[&str]) -> PathBuf {
        let root = tmp_dir(tag);
        std::fs::create_dir_all(root.join("output")).unwrap();
        for name in root_files {
            std::fs::write(root.join(name), b"# model\n").unwrap();
        }
        for rel in output_files {
            // fixture-relative paths like "golden/model.3mf" land flat in
            // output/ under their file name
            std::fs::copy(
                fixture(rel),
                root.join("output")
                    .join(Path::new(rel).file_name().unwrap()),
            )
            .unwrap();
        }
        root
    }

    /// The pane with the project's own temp dir as its settings path — the
    /// ONE-writer rule's test half: layout/collapse persistence rounds
    /// through a disposable file, never the developer's real config
    /// (parallel pane tests would race it).
    fn pane(tag: &str, root_files: &[&str], output_files: &[&str]) -> (PathBuf, ViewerPane) {
        let root = mk_project(tag, root_files, output_files);
        let pane = ViewerPane::new_with_settings(
            &root,
            MeasurementUnit::Millimeters,
            None,
            SettingsStore::at(root.join("settings.json")),
        );
        let mut pane = pane;
        pane.settle_plate();
        (root, pane)
    }

    /// A shortage reported by the draw path reaches the pane, and so does
    /// its end.
    #[test]
    fn a_memory_shortage_shows_until_it_ends() {
        let (_, mut pane) = pane("memory-shortage", &[], &["golden/model.3mf"]);
        let signal = pane.scene.shortage.clone();
        signal.set(true);
        pane.pump_pending_pick(Duration::from_secs(5), |pane| pane.memory_short);
        let _ = pane.view_model_3d(None);
        signal.set(false);
        pane.pump_pending_pick(Duration::from_secs(5), |pane| !pane.memory_short);
    }

    #[test]
    fn unit_symbol_table() {
        assert_eq!(unit_symbol(MeasurementUnit::Millimeters), "mm");
        assert_eq!(unit_symbol(MeasurementUnit::Centimeters), "cm");
        assert_eq!(unit_symbol(MeasurementUnit::Meters), "m");
        assert_eq!(unit_symbol(MeasurementUnit::Inches), "in");
    }

    #[test]
    fn format_length_uses_mm_per_unit_and_fraction_digits() {
        // ModelPane.swift:221-225: value = mm / mmPerUnit, fraction digits
        // from the unit, symbol appended on request.
        assert_eq!(
            format_length(12.34, MeasurementUnit::Millimeters, false),
            "12.3"
        );
        assert_eq!(
            format_length(12.34, MeasurementUnit::Millimeters, true),
            "12.3 mm"
        );
        assert_eq!(
            format_length(25.4, MeasurementUnit::Inches, true),
            "1.00 in"
        );
        assert_eq!(
            format_length(1500.0, MeasurementUnit::Meters, true),
            "1.500 m"
        );
        assert_eq!(
            format_length(15.0, MeasurementUnit::Centimeters, false),
            "1.50"
        );
    }

    #[test]
    fn model_size_permutes_scene_yup_back_to_model_zup() {
        // The (x, z, -y) remap stages MODEL (x, y, z) as SCENE (x, z, y):
        // the MODEL size is the staged extents permuted (sx, sz, sy).
        let part = Part {
            name: "p".into(),
            positions: vec![[0.0; 3], [10.0, 20.0, 30.0], [5.0, 5.0, 5.0]],
            triangle_colors: vec![None],
        };
        let scene = PartScene::from_parts(&[part], viewer::render::NEUTRAL);
        assert_eq!(
            [
                scene.aabb_max[0],
                scene.aabb_max[1],
                scene.aabb_max[2] - scene.aabb_min[2]
            ],
            [5.0, 30.0, 20.0]
        );
        assert_eq!(model_size(&scene), [10.0, 20.0, 30.0]);
    }

    #[test]
    fn status_info_is_the_size_string_only() {
        // Upstream's info is the size alone (ModelPane.swift:215-219);
        // no " · N warnings" suffix — issues live in the header's
        // ActivityViewer, not the status bar.
        let unit = MeasurementUnit::Millimeters;
        assert_eq!(
            status_info(Some([30.0, 15.5, 15.5]), unit),
            "30.0 × 15.5 × 15.5 mm"
        );
        assert_eq!(status_info(None, unit), "");
    }

    #[test]
    fn legend_view_wraps_at_twelve() {
        // 13 distinct colors -> 12 dots, the a11y count says 13; asserted
        // through the pure legend_colors input the view consumes.
        let _lang = crate::localize::pin_en();
        let parts: Vec<Part> = (0..13u8)
            .map(|i| Part {
                name: format!("p{i}"),
                positions: vec![[0.0; 3], [1.0; 3], [0.0, 1.0, 0.0]],
                triangle_colors: vec![Some([i, 255 - i, i * 17])],
            })
            .collect();
        let colors = arrangement::legend_colors(&parts);
        assert_eq!(colors.len(), 13);
        assert_eq!(legend_dots(&colors).len(), 12);
        assert_eq!(legend_label(13), "13 colors");
        let _ = view_legend(&colors);
    }

    #[test]
    fn a_project_opens_with_its_plate_and_motion_study_loaded() {
        let root = mk_project(
            "open-all",
            &[],
            &[
                "golden/model.3mf",
                "golden/animation.json",
                "golden/plate.3mf",
            ],
        );
        let mut pane = ViewerPane::new_with_settings(
            &root,
            MeasurementUnit::Millimeters,
            None,
            SettingsStore::at(root.join("settings.json")),
        );
        pane.settle_plate();
        assert!(
            pane.study.is_some(),
            "animation.json on disk at open is the study"
        );
        assert!(
            pane.tools
                .motion_available(pane.model_parts.len(), pane.study.is_some()),
            "the bar offers the Animazione toggle, not the ask button"
        );
        assert!(
            !pane.plate_parts.is_empty(),
            "plate.3mf on disk at open is the plate"
        );
    }

    #[test]
    fn load_model_classifies_absent_loaded_and_unreadable() {
        let neither = tmp_dir("load-neither");
        assert!(matches!(load_model(&neither), ModelLoad::Absent));

        let good = tmp_dir("load-good");
        std::fs::copy(fixture("golden/model.3mf"), good.join("model.3mf")).unwrap();
        assert!(matches!(load_model(&good), ModelLoad::Loaded(parts) if parts.len() == 2));

        // a broken 3MF with no STL beside it names the 3MF's failure
        let bad_3mf = tmp_dir("load-bad-3mf");
        std::fs::write(bad_3mf.join("model.3mf"), b"not a zip").unwrap();
        match load_model(&bad_3mf) {
            ModelLoad::Unreadable(why) => assert!(why.starts_with("model.3mf: "), "{why}"),
            other => panic!("expected Unreadable, got {other:?}"),
        }

        // with an STL present, the STL's own error is the text (upstream
        // parseMesh's fallback Result)
        let bad_both = tmp_dir("load-bad-both");
        std::fs::write(bad_both.join("model.3mf"), b"not a zip").unwrap();
        std::fs::write(bad_both.join("model.stl"), b"short").unwrap();
        match load_model(&bad_both) {
            ModelLoad::Unreadable(why) => assert!(why.starts_with("model.stl: "), "{why}"),
            other => panic!("expected Unreadable, got {other:?}"),
        }
        assert!(load_model_parts(&bad_both).is_none());
    }

    #[test]
    fn unreadable_first_model_sets_the_error_and_a_good_one_clears_it() {
        let (root, mut pane) = pane("mesh-error", &[], &[]);
        assert_eq!(pane.mesh_error, None, "no files: the no-model state");
        std::fs::write(root.join("output/model.stl"), b"garbage").unwrap();
        pane.reload_outputs();
        assert!(pane.scene.scene.parts.is_empty());
        assert!(
            pane.mesh_error
                .as_deref()
                .is_some_and(|why| why.starts_with("model.stl: ")),
            "a first-load parse failure is the unreadable state: {:?}",
            pane.mesh_error
        );
        let _ = pane.view_model_3d(None);

        std::fs::copy(fixture("golden/model.stl"), root.join("output/model.stl")).unwrap();
        pane.reload_outputs();
        assert_eq!(pane.mesh_error, None, "a successful parse clears it");
        assert_eq!(pane.scene.scene.parts.len(), 1);

        // a later failure records the error but keeps the last good model
        // on screen (the content shows the mesh whenever one exists)
        std::fs::write(root.join("output/model.stl"), b"garbage").unwrap();
        pane.reload_outputs();
        assert!(pane.mesh_error.is_some());
        assert_eq!(pane.scene.scene.parts.len(), 1, "last good model kept");

        // the files disappearing clears the error
        std::fs::remove_file(root.join("output/model.stl")).unwrap();
        pane.reload_outputs();
        assert_eq!(pane.mesh_error, None);
    }

    #[test]
    fn size_label_reports_the_assembled_model_in_every_layout() {
        let (_root, mut pane) = pane("info-plate", &[], &["golden/model.3mf", "golden/plate.3mf"]);
        let assembled = model_size(&pane.model_scene);
        pane.set_layout(PartsLayout::Plate);
        let drawn = model_size(&pane.scene.scene);
        assert_ne!(
            drawn, assembled,
            "fixture truth: the plate lays the parts out wider"
        );
        assert_eq!(
            pane.status_text(),
            status_info(Some(assembled), MeasurementUnit::Millimeters)
        );
    }

    #[test]
    fn load_model_parts_prefers_3mf_over_stl() {
        let both = tmp_dir("both");
        std::fs::copy(fixture("golden/model.3mf"), both.join("model.3mf")).unwrap();
        std::fs::copy(fixture("golden/model.stl"), both.join("model.stl")).unwrap();
        assert_eq!(load_model_parts(&both).unwrap().len(), 2, "3MF: 2 parts");

        // an empty-parts 3MF is a fallback, not a model: upstream parseMesh
        // reads the STL beside it rather than rendering nothing
        let empty_3mf = tmp_dir("empty-3mf");
        std::fs::copy(fixture("handmade/empty.3mf"), empty_3mf.join("model.3mf")).unwrap();
        assert_eq!(
            parse_3mf(&std::fs::read(empty_3mf.join("model.3mf")).unwrap()).unwrap(),
            Vec::<Part>::new(),
            "fixture truth: the 3MF parses, to zero parts"
        );
        std::fs::copy(fixture("golden/model.stl"), empty_3mf.join("model.stl")).unwrap();
        assert_eq!(
            load_model_parts(&empty_3mf).unwrap().len(),
            1,
            "empty 3MF: the STL beside it loads"
        );

        let stl_only = tmp_dir("stl");
        std::fs::copy(fixture("golden/model.stl"), stl_only.join("model.stl")).unwrap();
        assert_eq!(load_model_parts(&stl_only).unwrap().len(), 1, "STL: 1 part");

        let neither = tmp_dir("none");
        assert!(load_model_parts(&neither).is_none());
    }

    #[test]
    fn scenes_differ_compares_staged_content() {
        let a = PartScene::from_parts(
            &[parse_stl(&std::fs::read(fixture("golden/model.stl")).unwrap()).unwrap()],
            viewer::render::neutral(false),
        );
        let a_again = PartScene::from_parts(
            &[parse_stl(&std::fs::read(fixture("golden/model.stl")).unwrap()).unwrap()],
            viewer::render::neutral(false),
        );
        assert!(!scenes_differ(&a, &a_again), "same bytes, same staging");

        let b = PartScene::from_parts(
            &parse_3mf(&std::fs::read(fixture("golden/model.3mf")).unwrap()).unwrap(),
            viewer::render::neutral(false),
        );
        assert!(scenes_differ(&a, &b));
    }

    #[test]
    fn reload_is_idempotent_across_a_split_burst() {
        // A starved burst reaches the pane as two Reload messages with the
        // same content: the first replaces the scene, the second
        // short-circuits — ONE scene rebuild (same Arc identity).
        let (root, mut pane) = pane("burst", &[], &[]);
        assert!(pane.scene.scene.parts.is_empty(), "starts empty");

        std::fs::copy(fixture("golden/model.3mf"), root.join("output/model.3mf")).unwrap();
        let before = Arc::as_ptr(&pane.scene.scene);
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        let after_first = Arc::as_ptr(&pane.scene.scene);
        assert_ne!(before, after_first, "first emission builds the scene");
        assert_eq!(pane.scene.scene.parts.len(), 2);

        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        let after_second = Arc::as_ptr(&pane.scene.scene);
        assert_eq!(
            after_first, after_second,
            "the burst's second emission rebuilds nothing"
        );
        assert_eq!(pane.scene.scene.parts.len(), 2);
    }

    #[test]
    fn reload_follows_content_changes() {
        let (root, mut pane) = pane("swap", &[], &["golden/model.3mf"]);
        assert_eq!(pane.scene.scene.parts.len(), 2);

        // a different model on disk replaces the scene
        std::fs::remove_file(root.join("output/model.3mf")).unwrap();
        std::fs::copy(fixture("golden/model.stl"), root.join("output/model.stl")).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        assert_eq!(pane.scene.scene.parts.len(), 1, "STL fallback reloads");
    }

    #[test]
    fn new_loads_existing_outputs_and_watches() {
        let (_, pane) = pane("existing", &["model.py"], &["golden/model.3mf"]);
        assert_eq!(pane.scene.scene.parts.len(), 2);
        assert!(pane.is_watching(), "output dir exists -> watch runs");

        // model.py present + most outputs missing -> warnings counted
        let ctx = MissingCtx {
            project_root: pane.project_root.as_path(),
            output_dir: pane.output_dir.as_path(),
            parts_count: pane.scene.scene.parts.len(),
            printer_model: pane.printer_model.as_deref(),
            manifest: pane.manifest.as_ref(),
        };
        assert_eq!(pane.warnings, outputs::missing_requirements(&ctx).len());
        assert!(pane.warnings > 0);
    }

    #[test]
    fn the_mesh_pass_renders_at_4x_msaa() {
        let (_, pane) = pane("msaa", &[], &[]);
        assert_eq!(pane.scene.msaa, 4, "with_msaa's pipeline set by default");
    }

    #[test]
    fn preset_message_drives_the_scene_pose() {
        let (_, mut pane) = pane("preset", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::Preset(Preset::Top));
        assert!((pane.scene.orbit.pitch - 1.5607).abs() < 1e-4);
        assert!((pane.scene.orbit.yaw - 0.0).abs() < 1e-4);
        assert!((pane.scene.orbit.pitch - pane.input.orbit.pitch).abs() < 1e-6);
        assert!((pane.scene.orbit.yaw - pane.input.orbit.yaw).abs() < 1e-6);

        // Fit frames the CURRENT arranged box (upstream fitToView,
        // ModelViewer.swift:322-337): an explode change moves the arranged
        // box through apply_arrangement WITHOUT touching the framing
        // reference (only a layout change or scene swap does), so the Fit
        // arm must re-point the reference at frame_aabb itself — else the
        // spread model frames at its pre-explode size
        let _ = pane.update(Message::SetExplode(2.0));
        let _ = pane.update(Message::Fit);
        let (_, spread) = viewer::render::camera::frame(pane.frame_aabb);
        assert!(
            (pane.scene.orbit.distance - spread).abs() < 1e-4,
            "Fit frames the exploded arrangement, not the pre-explode reference"
        );
        let (_, staged) = viewer::render::camera::frame(pane.scene.scene.aabb());
        assert!(
            (spread - staged).abs() > 1e-4,
            "this fixture's spread and staged boxes differ (else the pin is void)"
        );
    }

    #[test]
    fn modifier_scroll_pans_plain_scroll_zooms() {
        let (_, mut pane) = pane("scroll", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::Preset(Preset::Front));
        // the pan formula scales by the viewport height, normally reported
        // from the first layout pass
        pane.input.set_view_height(600.0);
        let d0 = pane.scene.orbit.distance;
        let t0 = pane.input.orbit.target;

        // plain scroll zooms (facts #20)
        let _ = pane.update(Message::Scrolled(ScrollDelta::Pixels { x: 0.0, y: 24.0 }));
        assert!((pane.scene.orbit.distance - d0 * 0.9f32.powf(2.0)).abs() < 1e-3);

        // shift+scroll pans without zooming (CameraInputView.swift:63-66)
        let _ = pane.update(Message::ModifiersChanged(Modifiers::SHIFT));
        let _ = pane.update(Message::Scrolled(ScrollDelta::Pixels { x: 0.0, y: -24.0 }));
        assert!(
            (pane.scene.orbit.distance - d0 * 0.9f32.powf(2.0)).abs() < 1e-3,
            "modifier scroll never zooms"
        );
        assert!(pane.input.orbit.target != t0, "the target moved");
    }

    #[test]
    fn view_builds_with_and_without_a_model() {
        // Element construction is pure — the shader program only reaches
        // the GPU at draw time.
        let (_, pane_empty) = pane("view-empty", &[], &[]);
        let _ = pane_empty.view_model_3d(None);

        let (_, pane_full) = pane("view-full", &[], &["golden/model.3mf"]);
        let _ = pane_full.view_model_3d(None);
    }

    #[test]
    fn parameters_visible_by_default_and_option_command_i_toggles() {
        // areParametersVisible default true (Project.swift:71); ⌥⌘I flips
        // it (Commands.swift:69-73).
        let (_, mut pane) = pane("opt-cmd-i", &[], &["golden/model.3mf"]);
        assert!(pane.parameters_visible);
        let _ = pane.update(Message::ToggleParameters);
        assert!(!pane.parameters_visible);
        let _ = pane.update(Message::ToggleParameters);
        assert!(pane.parameters_visible);
    }

    #[test]
    fn drag_then_release_commits_against_the_committed_value() {
        // The full release path: drag (live, editing), release → commit
        // computed against the SYNCED committed value, the local half
        // applied (editing cleared, value snapped to the commit).
        let (_, mut pane) = pane("drag-release", &[], &["golden/model.3mf"]);
        pane.sync_parameters(&[ModelParameter {
            name: "wall".into(),
            value: 3.0,
        }]);

        let _ = pane.update(Message::Parameters(parameters_view::Message::Drag(
            "wall".into(),
            4.4,
        )));
        let (state_value, editing) = {
            let (_, state) = &pane.parameters.sliders[0];
            (state.value, state.editing)
        };
        assert_eq!((state_value, editing), (4.4, true), "drag is live");

        let commit = pane.commit_parameter("wall");
        assert_eq!(commit, Some(("wall".to_string(), 4.0)), "integer rule");
        let (_, state) = &pane.parameters.sliders[0];
        assert_eq!(
            (state.value, state.editing),
            (4.0, false),
            "snapped, settled"
        );
    }

    #[test]
    fn typed_draft_follows_the_thumb_and_submits() {
        let (_, mut pane) = pane("draft-submit", &[], &["golden/model.3mf"]);
        pane.sync_parameters(&[ModelParameter {
            name: "wall".into(),
            value: 0.5,
        }]);

        let _ = pane.update(Message::Parameters(parameters_view::Message::Draft(
            "wall".into(),
            "30".into(),
        )));
        assert!(pane.parameter_drafts.contains_key("wall"));
        assert_eq!(pane.parameters.sliders[0].1.value, 30.0, "thumb follows");

        let commit = pane.submit_parameter("wall");
        assert_eq!(commit, Some(("wall".to_string(), 30.0)), "3-decimal rule");
        assert!(
            !pane.parameter_drafts.contains_key("wall"),
            "draft consumed"
        );
        let (_, state) = &pane.parameters.sliders[0];
        assert_eq!((state.min, state.max), (0.0, 60.0), "escaped range re-fit");

        // an unparseable draft clears without moving the commit: the field
        // falls back to the live value (still 30; the committed map stays
        // at 0.5 until the shell syncs the refresh)
        pane.parameter_drafts.insert("wall".into(), "-".into());
        let commit = pane.submit_parameter("wall");
        assert_eq!(
            commit,
            Some(("wall".to_string(), 30.0)),
            "garbage draft falls back to the live value"
        );
    }

    #[test]
    fn sync_clears_drafts_whose_value_changed() {
        let (_, mut pane) = pane("sync-drafts", &[], &["golden/model.3mf"]);
        pane.sync_parameters(&[
            ModelParameter {
                name: "wall".into(),
                value: 2.0,
            },
            ModelParameter {
                name: "height".into(),
                value: 10.0,
            },
        ]);
        pane.parameter_drafts.insert("wall".into(), "2.5".into());
        pane.parameter_drafts.insert("height".into(), "12".into());

        // wall changed externally (a refused build left it rewritten);
        // height did not
        pane.sync_parameters(&[
            ModelParameter {
                name: "wall".into(),
                value: 2.5,
            },
            ModelParameter {
                name: "height".into(),
                value: 10.0,
            },
        ]);
        assert!(
            !pane.parameter_drafts.contains_key("wall"),
            "changed → cleared"
        );
        assert!(pane.parameter_drafts.contains_key("height"), "kept");

        // a REMOVED parameter drops its draft with its row (a fresh draft,
        // so the value-change rule alone would keep it)
        pane.parameter_drafts.insert("wall".into(), "3".into());
        pane.sync_parameters(&[ModelParameter {
            name: "height".into(),
            value: 10.0,
        }]);
        assert!(
            !pane.parameter_drafts.contains_key("wall"),
            "removed → dropped"
        );
        assert!(pane.parameter_drafts.contains_key("height"));

        // collapse and close round-trip through the overlay messages
        let _ = pane.update(Message::Parameters(parameters_view::Message::Collapse(
            true,
        )));
        assert!(pane.parameters.collapsed);
        let _ = pane.update(Message::Parameters(parameters_view::Message::Collapse(
            false,
        )));
        assert!(!pane.parameters.collapsed);
        let _ = pane.update(Message::Parameters(parameters_view::Message::Close));
        assert!(!pane.parameters_visible);
    }

    #[test]
    fn overlay_view_builds_in_every_shape() {
        // Element construction is pure; the shapes: collapsed, comparing
        // with versions, busy, and an empty previous map.
        let (_, mut pane) = pane("overlay-view", &[], &["golden/model.3mf"]);
        pane.sync_parameters(&[
            ModelParameter {
                name: "wall".into(),
                value: 2.0,
            },
            ModelParameter {
                name: "height".into(),
                value: 10.0,
            },
        ]);
        let previous = BTreeMap::from([("wall".to_string(), 1.5)]);
        let versions = vec![ProjectVersion {
            number: 1,
            created_at: time::OffsetDateTime::now_utc(),
            prompt: "a bracket".into(),
            session_id: None,
        }];
        for collapsed in [false, true] {
            pane.parameters.collapsed = collapsed;
            for busy in [false, true] {
                let ctx = OverlayContext {
                    previous: &previous,
                    busy,
                    versions: &versions,
                    compare: Some(1),
                };
                let _ = pane.view_model_3d(Some(ctx));
            }
        }
        // hidden → the overlay layer never mounts
        pane.parameters_visible = false;
        let ctx = OverlayContext {
            previous: &previous,
            busy: false,
            versions: &versions,
            compare: None,
        };
        let _ = pane.view_model_3d(Some(ctx));
    }

    // ── arrangement wiring (layouts, explode, hidden, plate, bed,
    // section) — the tests below drive the pane's messages end to end ──────

    /// A minimal manifest carrying only a bed rectangle.
    fn manifest_with_bed(width: f64, depth: f64) -> String {
        format!("{{\"bed\": [{width}, {depth}]}}")
    }

    #[test]
    fn layout_change_reframes_at_preset_and_rebuilds_grid() {
        let (_root, mut pane) = pane("layout", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::Preset(Preset::Front));
        // orbit away from the preset — the press must precede the moves:
        // the first move after a press only anchors the reference point
        // (hover moves are ignored entirely)
        let _ = pane.update(Message::Pressed);
        let _ = pane.update(Message::Moved(Point::new(300.0, 300.0)));
        let _ = pane.update(Message::Moved(Point::new(340.0, 300.0)));
        let yaw_before = pane.input.orbit.yaw;
        assert!(yaw_before.abs() > 1e-3);
        let dist_before = pane.input.orbit.distance;
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        assert!(
            (pane.input.orbit.yaw - 0.0).abs() < 1e-4,
            "front preset yaw restored"
        );
        assert!((pane.input.orbit.pitch - 0.0).abs() < 1e-4);
        assert!(
            pane.input.orbit.distance > dist_before,
            "re-frame used the CURRENT arranged aabb: the plate fallback lays parts side by side (wider than assembled), so the camera pulls BACK"
        );
        assert_eq!(pane.tools.layout, PartsLayout::Plate);
        // persisted — through the pane's injected TEMP settings path, never the
        // developer's real global file (parallel pane tests would race it)
        let s = pane.settings.load();
        assert_eq!(
            s.parts_layout,
            PartsLayout::Plate,
            "ONE writer: the pane's settings path"
        );
    }

    #[test]
    fn explode_sweep_leaves_the_grid_frozen() {
        let (_root, mut pane) = pane("grid-freeze", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Exploded));
        let identity = pane.scene.grid_identity_for_tests();
        let _ = pane.update(Message::SetExplode(2.0));
        let _ = pane.update(Message::ToggleHiddenGroup("lid".into()));
        assert_eq!(
            pane.scene.grid_identity_for_tests(),
            identity,
            "grid freezes at the layout-switch-time aabb (upstream rebuilds only on sceneID, not explode/hidden)"
        );
    }

    #[test]
    fn explode_updates_poses_without_a_scene_swap() {
        let (_root, mut pane) = pane("explode", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Exploded));
        let scene_ptr = Arc::as_ptr(&pane.scene.scene);
        let pose_at_one = pane.scene.poses[1];
        // to_cols_array_2d is column-major: the translation is column 3, so
        // read it back through from_cols_array_2d's w_axis — indexing
        // m[0][3]/m[1][3]/m[2][3] reads the BOTTOM row, zeros for a
        // translation matrix
        let mag = |p: viewer::render::PartPose| {
            p.map_or(0.0, |m| {
                glam::Mat4::from_cols_array_2d(&m)
                    .w_axis
                    .truncate()
                    .length()
            })
        };
        let _ = pane.update(Message::SetExplode(2.0));
        assert_eq!(
            Arc::as_ptr(&pane.scene.scene),
            scene_ptr,
            "no scene rebuild"
        );
        assert!(
            (mag(pane.scene.poses[1]) - 2.0 * mag(pose_at_one)).abs() < 1e-3,
            "offset scales with explode: {} vs {}",
            mag(pane.scene.poses[1]),
            2.0 * mag(pose_at_one)
        );
        let _ = pane.update(Message::SetExplode(0.5));
        assert!(
            mag(pane.scene.poses[1]) < mag(pose_at_one),
            "monotone in explode"
        );
        let _ = pane.update(Message::SetExplode(0.0));
        assert_eq!(
            mag(pane.scene.poses[1]),
            0.0,
            "explode 0 = assembled positions (+lift)"
        );
    }

    #[test]
    fn hiding_every_group_falls_back_to_assembled() {
        let (_root, mut pane) = pane("hide-all", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Exploded));
        let _ = pane.update(Message::ToggleHiddenGroup("base".into()));
        let _ = pane.update(Message::ToggleHiddenGroup("lid".into()));
        assert!(
            pane.scene.poses.iter().all(|p| p.is_some()),
            "quirk: all-hidden shows assembled"
        );
        // and unhiding base leaves exactly ONE group out of the draw set:
        // hidden == {"lid"} — the lid's pose drops, base draws
        let _ = pane.update(Message::ToggleHiddenGroup("base".into()));
        assert!(
            pane.scene
                .poses
                .iter()
                .enumerate()
                .all(|(i, p)| pane.scene.scene.parts[i].name == "base" || p.is_none())
        );
    }

    #[test]
    fn plate_reload_stages_the_plate_scene_and_bed() {
        let (root, mut pane) = pane("plate", &[], &["golden/model.3mf"]);
        std::fs::copy(fixture("golden/plate.3mf"), root.join("output/plate.3mf")).unwrap();
        // manifest with a bed
        std::fs::write(
            root.join("output/manifest.json"),
            manifest_with_bed(220.0, 220.0),
        )
        .unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Plate));
        pane.settle_plate();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        assert!(pane.plate_loaded);
        assert_eq!(
            pane.scene.bed,
            Some([220.0, 220.0]),
            "bed outline in plate view"
        );
        let _ = pane.update(Message::SetLayout(PartsLayout::Assembled));
        assert_eq!(pane.scene.bed, None, "bed only in plate view");
    }

    /// A slicer project whose plate `n` holds one square of side
    /// `sides[n]`, for a 200 x 100 bed when `bed`.
    fn slicer_project(sides: &[f32], bed: bool) -> Vec<u8> {
        let meta = |k: &str, v: usize| format!(r#"<metadata key="{k}" value="{v}"/>"#);
        let (mut objects, mut items, mut plates) = (String::new(), String::new(), String::new());
        for (index, side) in sides.iter().enumerate() {
            let id = index + 1;
            objects.push_str(&format!(
                r#"<object id="{id}"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="{side}" y="0" z="0"/><vertex x="0" y="{side}" z="5"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#
            ));
            items.push_str(&format!(r#"<item objectid="{id}"/>"#));
            plates.push_str(&format!(
                "<plate>{}<model_instance>{}{}</model_instance></plate>",
                meta("plater_id", id),
                meta("object_id", id),
                meta("instance_id", 0),
            ));
        }
        let settings = if bed {
            r#"{"printable_area": ["0x0", "200x0", "200x100", "0x100"]}"#
        } else {
            "{}"
        };
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in [
            (
                "3D/3dmodel.model",
                format!("<model><resources>{objects}</resources><build>{items}</build></model>"),
            ),
            (
                "Metadata/model_settings.config",
                format!("<config>{plates}</config>"),
            ),
            ("Metadata/project_settings.config", settings.to_string()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The width of the plate in view.
    fn plate_width(pane: &ViewerPane) -> f32 {
        let bounds = pane.plate_parts[0].aabb().unwrap();
        bounds.max[0] - bounds.min[0]
    }

    fn reload_plates(pane: &mut ViewerPane) {
        let _ = pane.update(Message::Reload(ReloadKind::Plate));
        pane.settle_plate();
    }

    /// Type a printer into the pane's control, as its card does.
    fn enter_printer(pane: &mut ViewerPane, width: &str, height: &str) {
        use printer_choice::{Field, Message as Choice};
        let _ = pane.update(Message::Printer(Choice::Enter));
        for (field, value) in [
            (Field::Name, "Mine"),
            (Field::Width, width),
            (Field::Depth, "300"),
            (Field::Height, height),
            (Field::Nozzle, "0.4"),
        ] {
            let _ = pane.update(Message::Printer(Choice::Field(field, value.to_string())));
        }
        let _ = pane.update(Message::Printer(Choice::Submit));
        pane.settle_plate();
    }

    #[test]
    fn the_projects_printer_sets_the_bed_at_once_below_a_slicer_projects_own() {
        let (root, mut pane) = pane("printer-bed", &[], &["golden/model.3mf"]);
        std::fs::write(
            root.join("output/manifest.json"),
            manifest_with_bed(220.0, 220.0),
        )
        .unwrap();
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        std::fs::write(root.join("output/b.3mf"), slicer_project(&[30.0], false)).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        pane.settle_plate();
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        enter_printer(&mut pane, "300", "250");
        assert_eq!(pane.scene.bed, Some([200.0, 100.0]), "the file's own bed");
        let other = pane.plates.menu().files[1].1.clone();
        let _ = pane.update(Message::ChoosePlate(other));
        pane.settle_plate();
        assert_eq!(pane.scene.bed, Some([300.0, 300.0]), "over the manifest's");
        enter_printer(&mut pane, "150", "250");
        assert_eq!(pane.scene.bed, Some([150.0, 300.0]));

        let metadata = store::load_metadata_or_new(&root);
        assert_eq!(metadata.printer.unwrap().bed, [150.0, 300.0]);
        let settings = SettingsStore::at(root.join("settings.json")).load();
        assert_eq!(settings.last_printer.unwrap().name, "Mine");
    }

    #[test]
    fn going_back_to_the_default_printer_clears_the_projects_alone() {
        let (root, mut pane) = pane("printer-default", &[], &["golden/model.3mf"]);
        std::fs::write(
            root.join("output/manifest.json"),
            manifest_with_bed(220.0, 220.0),
        )
        .unwrap();
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], false)).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        pane.settle_plate();
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        enter_printer(&mut pane, "300", "3");
        assert_eq!(pane.scene.bed, Some([300.0, 300.0]));
        assert_eq!(pane.plate_too_tall.len(), 1);

        let _ = pane.update(Message::Printer(printer_choice::Message::UseDefault));
        pane.settle_plate();
        assert_eq!(pane.scene.bed, Some([220.0, 220.0]));
        assert!(pane.plate_too_tall.is_empty());
        let metadata = store::load_metadata_or_new(&root);
        assert_eq!((metadata.printer, metadata.filament_slots), (None, None));
        let settings = SettingsStore::at(root.join("settings.json")).load();
        assert_eq!(settings.last_printer.unwrap().name, "Mine");
    }

    #[test]
    fn a_plate_loaded_later_is_checked_against_the_printers_height() {
        let (root, mut pane) = pane("printer-later-plate", &[], &["golden/model.3mf"]);
        enter_printer(&mut pane, "300", "3");
        assert!(pane.plate_too_tall.is_empty());
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        reload_plates(&mut pane);
        assert_eq!(pane.plate_too_tall.len(), 1);
    }

    #[test]
    fn a_projects_printer_wants_its_bed_in_the_manifest() {
        let (root, mut pane) = pane("printer-bed-warning", &["model.py"], &["golden/model.3mf"]);
        std::fs::write(root.join("output/manifest.json"), "{}").unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        let without = pane.warnings;
        enter_printer(&mut pane, "300", "300");
        assert_eq!(pane.warnings, without + 1);
    }

    #[test]
    fn a_plate_of_more_colors_than_loaded_is_named_until_they_fit() {
        let (_root, mut pane) = pane("printer-colors", &[], &["golden/model.3mf"]);
        pane.plate_colors = 3;
        assert_eq!(pane.filament_excess(), None, "no printer, no warning");
        enter_printer(&mut pane, "300", "300");
        pane.plate_colors = 3;
        let excess = filaments::Excess {
            needed: 3,
            loads: 1,
        };
        assert_eq!(pane.filament_excess(), Some(excess));
        let _ = pane.update(Message::Printer(printer_choice::Message::Slots(3)));
        assert_eq!(pane.filament_excess(), None);
    }

    #[test]
    fn a_plates_own_printer_checks_that_plate_alone() {
        use printer_choice::Message as Choice;
        let (root, mut pane) = pane("plate-printer", &[], &["golden/plate.3mf"]);
        assert!(pane.plate_printers.is_empty(), "one plate has none");
        let output = folder::output_dir(&root);
        std::fs::copy(output.join("plate.3mf"), output.join("plate-2.3mf")).unwrap();
        reload_plates(&mut pane);
        enter_printer(&mut pane, "300", "300");
        let outside = |pane: &ViewerPane| {
            let past = |problem: &Problem| matches!(problem, Problem::OutsideBed { .. });
            (
                pane.plate_problems.iter().any(past),
                !pane.plate_too_tall.is_empty(),
            )
        };
        assert_eq!(outside(&pane), (false, false));

        let small = Printer {
            bed: [1.0, 1.0],
            height: Some(1.0),
            ..pane.printer.printer.clone().unwrap()
        };
        let own = "plate-2.3mf".to_string();
        let _ = pane.update(Message::PlatePrinter(own.clone(), Choice::Pick(small)));
        pane.settle_plate();
        assert_eq!(outside(&pane), (false, false), "the first is in view");
        let _ = pane.update(Message::ChoosePlate(PlateChoice {
            path: output.join(&own),
            plate: 0,
        }));
        pane.settle_plate();
        assert_eq!(outside(&pane), (true, true));
        let stored = store::load_metadata_or_new(&root);
        assert_eq!(stored.plate_printers.keys().collect::<Vec<_>>(), [&own]);
        assert_eq!(stored.printer.unwrap().bed[0], 300.0);

        let _ = pane.update(Message::PlatePrinter(own, Choice::UseDefault));
        pane.settle_plate();
        assert_eq!(outside(&pane), (false, false));
    }

    /// Every text the model view lays out.
    fn texts(pane: &ViewerPane) -> Vec<String> {
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::{Operation, Tree};
        use cosmic::iced::advanced::{Layout, layout};
        use cosmic::iced::{Rectangle, Size};

        struct Texts(Vec<String>);
        impl Operation for Texts {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn text(&mut self, _id: Option<&cosmic::widget::Id>, _bounds: Rectangle, text: &str) {
                self.0.push(text.to_string());
            }
        }

        let renderer = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(<cosmic::Renderer as Headless>::new(
                cosmic::font::default(),
                14.0.into(),
                Some("tiny-skia"),
            ))
            .expect("the software renderer");
        let mut view = pane.view_model_3d(None);
        let mut tree = Tree::new(view.as_widget());
        view.as_widget_mut().diff(&mut tree);
        let limits = layout::Limits::new(Size::ZERO, Size::new(900.0, 900.0));
        let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let mut found = Texts(Vec::new());
        view.as_widget_mut()
            .operate(&mut tree, Layout::new(&node), &renderer, &mut found);
        found.0
    }

    #[test]
    fn the_parts_card_names_a_plate_of_too_many_colors() {
        let _lang = crate::localize::pin_en();
        let files = &["golden/model.3mf", "golden/plate.3mf"];
        let (_root, mut pane) = pane("colors-card", &[], files);
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        enter_printer(&mut pane, "300", "300");
        let named = |pane: &ViewerPane| {
            let texts = texts(pane);
            assert!(!texts.is_empty(), "the card's texts are found");
            texts.iter().any(|text| text.contains("This plate needs"))
        };
        pane.plate_colors = 1;
        assert!(!named(&pane));
        pane.plate_colors = 3;
        assert!(named(&pane));
    }

    #[test]
    fn each_plate_shown_is_counted_for_its_own_colors() {
        let (root, mut pane) = pane("color-count", &[], &["golden/model.3mf"]);
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        pane.plate_colors = 7;
        reload_plates(&mut pane);
        assert!(!pane.plate_parts.is_empty());
        assert_eq!(pane.plate_colors, 1);
    }

    #[test]
    fn a_printer_that_cannot_be_saved_is_told_and_not_shown() {
        let _lang = crate::localize::pin_en();
        use std::os::unix::fs::PermissionsExt as _;
        let (root, mut pane) = pane("printer-unsaved", &[], &["golden/model.3mf"]);
        let folder = root.join(".cadstudio");
        std::fs::create_dir_all(&folder).unwrap();
        let mode = |bits| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(bits)).unwrap()
        };
        mode(0o500);
        enter_printer(&mut pane, "300", "300");
        mode(0o700);
        assert_eq!(pane.printer.printer, None);
        assert!(pane.notice().is_some_and(|notice| notice.contains("saved")));
        assert_eq!(pane.settings.load().last_printer, None);
    }

    #[test]
    fn a_preset_read_anew_updates_the_project_and_not_the_next_ones_printer() {
        let (root, mut pane) = pane("printer-refresh", &[], &["golden/model.3mf"]);
        let preset = |side: f64| engine::printers::Printer {
            source: engine::printers::PrinterSource::Preset {
                slicer: engine::printers::Slicer::OrcaSlicer,
                preset: "mine".into(),
            },
            name: "mine".into(),
            bed: [side, side],
            height: None,
            nozzles: vec![0.4],
            filaments: Vec::new(),
        };
        pane.printer.show(Some(preset(200.0)), Some(3));
        let listed = printer_choice::Message::Listed(
            0,
            Found {
                printers: vec![preset(250.0)],
                unreadable: Vec::new(),
            },
            None,
        );
        let _ = pane.update(Message::Printer(listed));
        let metadata = store::load_metadata_or_new(&root);
        assert_eq!(metadata.printer, Some(preset(250.0)));
        assert_eq!(metadata.filament_slots, Some(3));
        assert_eq!(pane.settings.load().last_printer, None);
    }

    #[test]
    fn a_slicer_project_in_view_is_not_warned_about() {
        let (root, mut pane) = pane("colors-project", &[], &["golden/model.3mf"]);
        enter_printer(&mut pane, "300", "300");
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        reload_plates(&mut pane);
        pane.plate_colors = 3;
        assert_eq!(pane.filament_excess(), None);
    }

    #[test]
    fn a_part_above_the_printers_height_is_a_problem_until_it_fits() {
        let (root, mut pane) = pane("printer-height", &[], &["golden/model.3mf"]);
        // the fixture's parts are 5 mm high
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        reload_plates(&mut pane);
        enter_printer(&mut pane, "300", "3");
        assert_eq!(pane.plate_too_tall.len(), 1);
        assert_eq!(pane.plate_too_tall[0].by, 2.0);
        enter_printer(&mut pane, "300", "5");
        assert!(pane.plate_too_tall.is_empty());
    }

    #[test]
    fn choosing_a_plate_draws_it_reframes_and_survives_a_reload() {
        let (root, mut pane) = pane("choose", &[], &["golden/model.3mf", "golden/plate.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        let project = root.join("output/print.3mf");
        std::fs::write(&project, slicer_project(&[20.0, 150.0], true)).unwrap();
        reload_plates(&mut pane);
        assert_eq!(plate_width(&pane), 20.0, "a project outranks plate.3mf");

        let small = pane.input.orbit.distance;
        let second = pane.plates.menu().plates[1].1.clone();
        let _ = pane.update(Message::ChoosePlate(second.clone()));
        pane.settle_plate();
        assert_eq!(plate_width(&pane), 150.0);
        let drawn = pane.scene.scene.aabb();
        assert_eq!(
            drawn.max[0] - drawn.min[0],
            150.0,
            "the drawn scene follows"
        );
        assert!(pane.input.orbit.distance > small, "the camera re-framed");

        std::fs::write(&project, slicer_project(&[20.0, 90.0], true)).unwrap();
        // two writes can share a coarse file time
        std::fs::File::options()
            .write(true)
            .open(&project)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        let framed = pane.input.orbit.distance;
        reload_plates(&mut pane);
        assert_eq!(pane.plates.chosen(), Some(second));
        assert_eq!(plate_width(&pane), 90.0);
        assert_eq!(
            pane.input.orbit.distance, framed,
            "new content of the same plate leaves the camera alone"
        );
    }

    #[test]
    fn an_unreadable_plate_file_keeps_the_last_good_plate() {
        let (root, mut pane) = pane("plate-broken", &[], &["golden/model.3mf"]);
        let project = root.join("output/print.3mf");
        std::fs::write(&project, slicer_project(&[20.0], true)).unwrap();
        reload_plates(&mut pane);
        std::fs::write(&project, b"half written").unwrap();
        reload_plates(&mut pane);
        assert_eq!(plate_width(&pane), 20.0);
    }

    #[test]
    fn the_bed_is_the_slicer_projects_own_else_the_manifests() {
        let (root, mut pane) = pane("plate-bed", &[], &["golden/model.3mf"]);
        std::fs::write(
            root.join("output/manifest.json"),
            manifest_with_bed(220.0, 220.0),
        )
        .unwrap();
        std::fs::write(root.join("output/a.3mf"), slicer_project(&[20.0], true)).unwrap();
        std::fs::write(root.join("output/b.3mf"), slicer_project(&[30.0], false)).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        pane.settle_plate();
        assert_eq!(pane.scene.bed, Some([200.0, 100.0]));
        let other = pane.plates.menu().files[1].1.clone();
        let _ = pane.update(Message::ChoosePlate(other));
        pane.settle_plate();
        assert_eq!(pane.scene.bed, Some([220.0, 220.0]));
    }

    #[test]
    fn problems_are_those_of_the_plate_in_view_and_go_when_it_is_fixed() {
        let (root, mut pane) = pane("plate-problems", &[], &["golden/model.3mf"]);
        let project = root.join("output/print.3mf");
        // the project names its own bed, which outranks this one
        std::fs::write(
            root.join("output/manifest.json"),
            manifest_with_bed(1.0, 1.0),
        )
        .unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Manifest));
        // the fixture leaves the second plate's part off its bed
        std::fs::write(&project, slicer_project(&[20.0, 20.0], true)).unwrap();
        reload_plates(&mut pane);
        let off_the_edge = |pane: &ViewerPane| {
            pane.plate_problems
                .iter()
                .filter(|p| matches!(p, Problem::OutsideBed { .. }))
                .count()
        };
        assert_eq!(off_the_edge(&pane), 0);
        let second = pane.plates.menu().plates[1].1.clone();
        let _ = pane.update(Message::ChoosePlate(second));
        pane.settle_plate();
        assert_eq!(off_the_edge(&pane), 1);

        std::fs::write(&project, slicer_project(&[30.0], true)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&project)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        reload_plates(&mut pane);
        assert_eq!(off_the_edge(&pane), 0);
    }

    #[test]
    fn a_plain_plate_is_checked_against_the_manifests_bed_as_it_changes() {
        let (root, mut pane) = pane("plate-manifest-bed", &[], &["golden/model.3mf"]);
        std::fs::copy(fixture("golden/plate.3mf"), root.join("output/plate.3mf")).unwrap();
        let mut off_the_edge = |manifest: &str| {
            std::fs::write(root.join("output/manifest.json"), manifest).unwrap();
            let _ = pane.update(Message::Reload(ReloadKind::Manifest));
            pane.settle_plate();
            pane.plate_problems
                .iter()
                .any(|p| matches!(p, Problem::OutsideBed { .. }))
        };
        assert!(off_the_edge(&manifest_with_bed(1.0, 1.0)));
        assert!(!off_the_edge(&manifest_with_bed(2000.0, 2000.0)));
        assert!(off_the_edge(&manifest_with_bed(1.0, 1.0)));
        assert!(!off_the_edge("{}"), "no bed, no edges");
    }

    #[test]
    fn a_notice_is_taken_down_by_its_own_expiry_only() {
        let (_root, mut pane) = pane("notice", &[], &["golden/model.3mf"]);
        let first = pane.show_notice("one".into());
        let second = pane.show_notice("two".into());
        let _ = pane.update(Message::NoticeExpired(first));
        assert_eq!(pane.notice(), Some("two"));
        let _ = pane.update(Message::NoticeExpired(second));
        assert_eq!(pane.notice(), None);
    }

    #[test]
    fn all_hidden_in_plate_view_falls_back_to_the_assembled_model() {
        // ModelPane.swift:78-80: an arrangement whose visible set is empty
        // draws `output.mesh` — the assembled MODEL, not the unfiltered
        // plate — so the drawn scene swaps back with identity poses and a
        // model-derived effective box (the section/framing domain follows)
        let (root, mut pane) = pane("plate-hide-all", &[], &["golden/model.3mf"]);
        std::fs::copy(fixture("golden/plate.3mf"), root.join("output/plate.3mf")).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Plate));
        pane.settle_plate();
        let _ = pane.update(Message::SetLayout(PartsLayout::Plate));
        assert!(
            !Arc::ptr_eq(&pane.scene.scene, &pane.model_scene),
            "precondition: the plate scene draws"
        );
        let _ = pane.update(Message::ToggleHiddenGroup("base".into()));
        let _ = pane.update(Message::ToggleHiddenGroup("lid".into()));
        assert!(
            Arc::ptr_eq(&pane.scene.scene, &pane.model_scene),
            "all-hidden draws the assembled model, never the plate"
        );
        assert!(
            pane.scene.poses.iter().all(|p| p.is_some()),
            "the fallback shows everything: identity poses"
        );
        // the effective box is the assembled MODEL's (the whole staged
        // scene mapped back), not the plate's
        let scene = &pane.scene.scene;
        let want = scene.scene_box_to_model(scene.aabb());
        for axis in 0..3 {
            assert!(
                (pane.effective_aabb.min[axis] - want.min[axis]).abs() < 1e-3
                    && (pane.effective_aabb.max[axis] - want.max[axis]).abs() < 1e-3,
                "axis {axis}: effective {:?} vs the assembled model {:?}",
                pane.effective_aabb,
                want
            );
        }
    }

    #[test]
    fn section_slider_maps_through_the_arranged_aabb() {
        let (_root, mut pane) = pane("section", &[], &["golden/model.3mf"]);
        // settings default the pane to Exploded; pin the layout so the
        // assert below states the ASSEMBLED mid
        let _ = pane.update(Message::SetLayout(PartsLayout::Assembled));
        let _ = pane.update(Message::ToggleSection);
        let _ = pane.update(Message::SetSectionAxis(SectionAxis::Z));
        let _ = pane.update(Message::SetSectionPosition(0.5));
        let plane = pane.scene.section().expect("sectioning on");
        let (axis, pos) = (plane.axis, plane.pos);
        assert_eq!(axis, SceneAxis::Y, "MODEL Z -> scene y");
        // golden: model z in [-4, 22]; assembled aabb mid = 9. The frame
        // carries the STAGED plane, so the live scene pin rides along (the
        // golden pin is +4 along scene y — floor z=-4 pins to y=0) — 9 + 4,
        // not the raw 9.
        let pin_y = pane.scene.scene.pin[1];
        assert!((pin_y - 4.0).abs() < 1e-4, "golden's scene pin: {pin_y}");
        assert!(
            (pos - (9.0 + pin_y)).abs() < 1.0,
            "plane at the arranged mid, pin included: {pos}"
        );
        // exploding moves the aabb hence the plane for the SAME t (upstream
        // quirk): the lid pushes +z while the lift holds min z at -4, so the
        // mid rises
        let _ = pane.update(Message::SetLayout(PartsLayout::Exploded));
        let exploded = pane.scene.section().expect("still sectioning");
        assert!(
            exploded.pos > pos,
            "same t, moved plane: {pos} -> {}",
            exploded.pos
        );
        // and the cap spans the exploded box, not the assembled one
        assert_eq!(
            exploded.cap,
            pane.scene.scene.model_box_to_scene(pane.effective_aabb)
        );
        assert!(
            exploded.cap.max[1] > pane.scene.scene.aabb_max[1] + 1.0,
            "the pushed lid rises past the assembled box: {:?}",
            exploded.cap
        );
    }

    #[test]
    fn y_axis_section_maps_negated() {
        let (_root, mut pane) = pane("section-y", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Assembled));
        let _ = pane.update(Message::ToggleSection);
        let _ = pane.update(Message::SetSectionAxis(SectionAxis::Y));
        let _ = pane.update(Message::SetSectionPosition(0.5));
        let plane = pane.scene.section().expect("sectioning on");
        assert_eq!(plane.axis, SceneAxis::Z, "MODEL Y -> scene z");
    }

    #[test]
    fn row_double_click_isolates_the_group() {
        let (_root, mut pane) = pane("row-click", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::SetLayout(PartsLayout::Assembled));
        // two clicks on DIFFERENT rows inside the window: not a double
        let _ = pane.update(Message::RowClicked("base".into()));
        let _ = pane.update(Message::RowClicked("lid".into()));
        assert!(pane.tools.hidden.is_empty(), "different groups: no isolate");
        // the same row again, inside the window: everything else hides
        let _ = pane.update(Message::RowClicked("lid".into()));
        assert_eq!(
            pane.tools.hidden.iter().collect::<Vec<_>>(),
            [&"base".to_string()],
            "isolate = exactly-others"
        );
        // and the draw set follows: the lid draws, the base's pose drops
        assert!(
            pane.scene
                .poses
                .iter()
                .enumerate()
                .all(|(i, p)| pane.scene.scene.parts[i].name == "lid" || p.is_none())
        );
        // a second double-click on the same row restores (compare-and-assign
        // toggles per double: a THIRD would isolate again)
        let _ = pane.update(Message::RowClicked("lid".into()));
        assert!(pane.tools.hidden.is_empty(), "second double-click clears");
    }

    #[test]
    fn tool_toggles_drive_scene_flags_and_persist_collapse() {
        let (_root, mut pane) = pane("tool-toggles", &[], &["golden/model.3mf"]);
        assert!(
            pane.scene.show_grid && !pane.scene.wireframe,
            "ModelViewerState defaults"
        );
        let _ = pane.update(Message::ToggleGrid);
        let _ = pane.update(Message::ToggleWireframe);
        assert!(!pane.scene.show_grid && pane.scene.wireframe);
        assert!(
            !pane.tools.shows_grid && pane.tools.wireframe,
            "tools and scene stay in sync"
        );
        // the parts drawer's chevron persists through the pane's path
        let _ = pane.update(Message::TogglePartsCollapsed);
        let s = pane.settings.load();
        assert!(s.parts_collapsed, "ONE writer: the pane's settings path");
    }

    // ── the playback clock and pose application ───────────────────────────

    fn load_golden_animation(root: &std::path::Path) {
        std::fs::copy(
            fixture("golden/animation.json"),
            root.join("output/animation.json"),
        )
        .unwrap();
    }

    fn write_animation(root: &std::path::Path, json: &[u8]) {
        std::fs::write(root.join("output/animation.json"), json).unwrap();
    }

    #[test]
    fn motion_reload_parses_activates_and_reports_errors() {
        let (root, mut pane) = pane("motion-load", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        assert!(pane.study.is_some());
        assert!(pane.motion_error.is_none());
        assert_eq!(pane.moving.iter().next().map(String::as_str), Some("lid"));
        // single-frame study is inert (upstream drops it at load)
        write_animation(&root, br#"{"frames":[{"t":0}]}"#);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        assert!(pane.study.is_none() && pane.motion_error.is_none());
        // malformed: the study clears and the error surfaces, substituted
        write_animation(&root, b"{ not json");
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        assert!(pane.study.is_none());
        let error = pane.motion_error.as_deref().unwrap();
        assert!(
            error.starts_with("animation.json"),
            "substituted fl! text: {error}"
        );
        assert!(!error.contains("%@"), "placeholder substituted");
    }

    #[test]
    fn study_disappearing_mid_playback_stops_cleanly() {
        let (root, mut pane) = pane("motion-stop", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        // the pre-animation arrangement (settings default: Exploded) — what
        // the pane must return to: upstream re-renders at the user's
        // effectiveLayout when isAnimating flips off, not at assembled
        // (ModelViewerState.swift:78-86)
        let arranged = pane.scene.poses.clone();
        let _ = pane.update(Message::ToggleAnimation);
        assert!(pane.tools.animating && pane.tools.player.is_playing);
        assert!(pane.wants_tick());
        std::fs::remove_file(root.join("output/animation.json")).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        assert!(!pane.tools.animating, "disappearance stops playback");
        assert!(!pane.wants_tick());
        assert!(
            pane.scene
                .poses
                .iter()
                .zip(arranged.iter())
                .all(|(p, q)| p == q),
            "poses revert to the arranged layout"
        );
        assert!(
            pane.scene
                .appearances
                .iter()
                .all(|a| *a == Default::default())
        );
    }

    #[test]
    fn study_swap_keeps_playing() {
        let (root, mut pane) = pane("motion-swap", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        // a DIFFERENT two-frame study (lid to MODEL z 20): keeps playing
        write_animation(
            &root,
            br#"{"frames":[
            {"t":0,"parts":{"lid":{"translate":[0,0,0]}}},
            {"t":1,"parts":{"lid":{"translate":[0,0,20]}}}]}"#,
        );
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        assert!(pane.tools.animating, "a changed study never stops playback");
        assert!(pane.study.as_ref().unwrap().duration() == 1.0);
    }

    #[test]
    fn starting_animation_clears_a_live_measurement() {
        // the recap finding: isMeasuring's didSet chain clears the points
        // when the exclusion fires (ModelViewerState.swift:28-38) — the
        // markers must not render through playback
        let (_root, mut pane) = pane("anim-measure", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::Resized(Size::new(800.0, 600.0)));
        let _ = pane.update(Message::ToggleMeasure);
        let _ = pane.update(Message::Moved(Point::new(400.0, 300.0)));
        let _ = pane.update(Message::Pressed);
        let _ = pane.update(Message::Moved(Point::new(401.0, 300.0)));
        let _ = pane.update(Message::Released);
        pane.pump_pending_pick(Duration::from_secs(2), |p| {
            p.tools.measure_points.len() == 1
        });
        let _ = pane.update(Message::ToggleAnimation);
        assert!(pane.tools.animating && !pane.tools.measuring);
        assert!(
            pane.tools.measure_points.is_empty(),
            "the exclusion clears the points"
        );
        assert!(pane.scene.markers.is_none(), "and the markers go with them");
    }

    #[test]
    fn parts_drop_to_one_stops_playback() {
        // study_swap's sibling: the STUDY persists but the MODEL drops to a
        // single part — upstream re-gates motionStudy on parts.count > 1 and
        // its disappearance stops animating (ModelPane.swift:13-15, :69-73)
        let (root, mut pane) = pane("motion-drop", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        assert!(pane.tools.animating && pane.wants_tick());
        // swap to the single-part STL output (load_model_parts' fallback)
        std::fs::remove_file(root.join("output/model.3mf")).unwrap();
        std::fs::copy(fixture("golden/model.stl"), root.join("output/model.stl")).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        assert!(!pane.tools.animating, "a <=1-part model stops playback");
        assert!(!pane.wants_tick());
        assert!(
            pane.scene
                .appearances
                .iter()
                .all(|a| *a == Default::default()),
            "appearances reset with the poses"
        );
    }

    // ── the measure click flow ────────────────────────────────────────────

    impl ViewerPane {
        /// Deliver relay events until no plate file is being read.
        fn settle_plate(&mut self) {
            self.pump_pending_pick(Duration::from_secs(10), |pane| !pane.plates.is_loading());
        }

        /// Drain the pane's relay until `done` holds or `timeout` elapses,
        /// translating each event exactly as `relay_stream` does — tests
        /// never start the subscription, so the receiver still sits in the
        /// relay to borrow (take → pump → restore). Panics on timeout: the
        /// pick thread stalled or never answered.
        fn pump_pending_pick(&mut self, timeout: Duration, done: impl Fn(&ViewerPane) -> bool) {
            let events = self
                .relay
                .take_events()
                .expect("relay receiver still seated");
            let started = std::time::Instant::now();
            while !done(self) {
                assert!(
                    started.elapsed() < timeout,
                    "pump timed out after {timeout:?}"
                );
                match events.try_recv() {
                    Ok(event) => {
                        let _ = self.update(relay_message(event));
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        panic!("relay disconnected before the pick answered")
                    }
                }
            }
            self.relay.restore_events(events);
        }
    }

    #[test]
    fn click_while_measuring_adds_a_model_space_point() {
        let (_, mut pane) = pane("pick", &[], &["golden/model.3mf"]);
        // settings default the pane to Exploded; pin Assembled so the
        // camera's center ray runs at the geometry the framing derived
        let _ = pane.update(Message::SetLayout(PartsLayout::Assembled));
        let _ = pane.update(Message::Resized(Size::new(800.0, 600.0)));
        let _ = pane.update(Message::ToggleMeasure);
        // aim at the canvas center: the golden base's top face is under the
        // iso camera's center ray; drive press + tiny move + release
        let _ = pane.update(Message::Moved(Point::new(400.0, 300.0)));
        let _ = pane.update(Message::Pressed);
        let _ = pane.update(Message::Moved(Point::new(401.0, 300.0))); // < 4px: still a click
        let _ = pane.update(Message::Released);
        assert!(pane.pick_pending, "the pick spawned off-thread");
        // the pick ran on a thread and reports through the relay: drain its
        // message into update until Picked lands (bounded, house pattern)
        pane.pump_pending_pick(Duration::from_secs(2), |pane| {
            pane.tools.measure_points.len() == 1
        });
        let p = pane.tools.measure_points[0];
        // golden base spans MODEL z -4..4 (lid 12..22): the center ray with
        // the section OFF hits the lid top at z=22 or the base — assert on-model
        assert!(p[2] > -5.0 && p[2] < 23.0, "hit the model region: {p:?}");
        assert!(pane.scene.markers.is_some(), "markers staged");
        assert!(!pane.pick_pending, "single in-flight cleared on the report");
        // second click completes the pair; the pair stages the link box
        // (the badge's ΔX/ΔY/ΔZ delta form over the pair is parts_overlay's
        // own pinned test — the badge mounts over exactly this state)
        let _ = pane.update(Message::Moved(Point::new(430.0, 300.0)));
        let _ = pane.update(Message::Pressed);
        let _ = pane.update(Message::Released);
        let one_point = pane.scene.markers.as_ref().unwrap().vertices.len();
        pane.pump_pending_pick(Duration::from_secs(2), |pane| {
            pane.tools.measure_points.len() == 2
        });
        let markers = pane.scene.markers.as_ref().unwrap();
        // the second sphere (24 segments x 16 rings x 2 triangles) plus the
        // 12-triangle link box (markers.rs geometry)
        let sphere = 24 * 16 * 2 * 3;
        assert_eq!(
            markers.vertices.len() - one_point,
            sphere + 36,
            "two spheres plus the two-point link"
        );
    }

    #[test]
    fn drag_is_not_a_click() {
        let (_, mut pane) = pane("drag", &[], &["golden/model.3mf"]);
        // a real viewport, so a gate removal actually spawns (pick_pending
        // is the observable) instead of dying at spawn_pick's 0x0 early-out
        let _ = pane.update(Message::Resized(Size::new(800.0, 600.0)));
        let _ = pane.update(Message::ToggleMeasure);
        let _ = pane.update(Message::Moved(Point::new(100.0, 100.0)));
        let _ = pane.update(Message::Pressed);
        // the first post-press move only anchors; the second accumulates
        // the travel (CameraInput.move_to) — 199 px is a drag, not a click
        let _ = pane.update(Message::Moved(Point::new(101.0, 100.0)));
        let _ = pane.update(Message::Moved(Point::new(200.0, 200.0)));
        let _ = pane.update(Message::Released);
        assert!(
            !pane.pick_pending,
            "199 px of travel is a drag — the was_click gate must hold the pick"
        );
        // a stationary NON-primary release is not a pick either: the right
        // press is the production path that records the press kind (the pane
        // funnels right releases into Released; upstream picks on left
        // mouseUp only, CameraInputView.swift:50-53)
        let _ = pane.update(Message::Moved(Point::new(400.0, 300.0)));
        let _ = pane.update(Message::RightPressed);
        let _ = pane.update(Message::Released);
        assert!(
            !pane.pick_pending,
            "stationary right release never spawns a pick"
        );
        assert!(pane.tools.measure_points.is_empty());
    }

    #[test]
    fn escape_clears_only_when_measuring() {
        let (_, mut pane) = pane("esc", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::ToggleMeasure);
        pane.tools.measure_points = vec![[1.0; 3], [2.0; 3]];
        pane.rebuild_markers(); // test seam, or set via the same private path
        assert!(pane.scene.markers.is_some());
        let _ = pane.update(Message::Escape);
        assert!(pane.tools.measure_points.is_empty());
        assert!(pane.scene.markers.is_none());
        // Esc with measure off: no panic, no state change
        let _ = pane.update(Message::Escape);
    }

    #[test]
    fn toggling_measure_drops_the_points_and_markers() {
        // ModelViewerState.swift:51-53: ANY toggle — on or off — drops the
        // points collected under the old mode, and the markers follow
        let (_, mut pane) = pane("measure-toggle", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::ToggleMeasure);
        pane.tools.measure_points = vec![[0.0; 3], [1.0, 0.0, 0.0]];
        pane.rebuild_markers();
        assert!(pane.scene.markers.is_some());
        let _ = pane.update(Message::ToggleMeasure);
        assert!(pane.tools.measure_points.is_empty());
        assert!(pane.scene.markers.is_none());
    }

    #[test]
    fn a_miss_or_a_stale_pick_lands_no_point() {
        let (_, mut pane) = pane("miss", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::ToggleMeasure);
        // the ray missed: pending clears, nothing lands
        pane.pick_pending = true;
        let _ = pane.update(Message::Picked(None));
        assert!(!pane.pick_pending, "pending cleared on the report");
        assert!(pane.tools.measure_points.is_empty());
        // a pick that settles after the tool toggled off drops its point —
        // the flight outlived the mode it was fired under
        let _ = pane.update(Message::ToggleMeasure); // off
        pane.pick_pending = true;
        let _ = pane.update(Message::Picked(Some([1.0, 2.0, 3.0])));
        assert!(!pane.pick_pending);
        assert!(
            pane.tools.measure_points.is_empty(),
            "stale pick never lands"
        );
        assert!(pane.scene.markers.is_none());
    }

    #[test]
    fn mesh_reload_clears_the_measurement() {
        let (root, mut pane) = pane("measure-reload", &[], &["golden/model.3mf"]);
        let _ = pane.update(Message::ToggleMeasure);
        pane.tools.measure_points = vec![[0.0; 3], [1.0, 0.0, 0.0]];
        pane.rebuild_markers();
        assert!(pane.scene.markers.is_some());
        // a different model on disk: points collected against the old
        // geometry are meaningless (ModelViewerState.swift:128)
        std::fs::remove_file(root.join("output/model.3mf")).unwrap();
        std::fs::copy(fixture("golden/model.stl"), root.join("output/model.stl")).unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        assert!(pane.tools.measure_points.is_empty());
        assert!(pane.scene.markers.is_none());
    }

    // ── the compare ghost ─────────────────────────────────────────────────

    /// A version-store snapshot for the compare tests:
    /// `.cadstudio/versions/<n>/output/model.stl` holding one box, returning
    /// the version directory (the handoff shape the window passes the pane).
    fn write_version(root: &Path, number: i64, bounds: [[f64; 3]; 2]) -> PathBuf {
        let dir = root
            .join(".cadstudio")
            .join("versions")
            .join(number.to_string());
        std::fs::create_dir_all(dir.join("output")).unwrap();
        std::fs::write(dir.join("output").join("model.stl"), stl_of_box(bounds)).unwrap();
        dir
    }

    #[test]
    fn ghost_uses_the_current_scene_pin() {
        let (root, mut pane) = pane("ghost", &[], &["golden/model.3mf"]);
        // a "version" whose model floats at MODEL z 40..60 — above the
        // current scene's z -4..22. Staged with the CURRENT pin it keeps
        // the current floor: golden's pin lifts model z -4 to scene y 0, so
        // the version's z 40 stages at scene y 44. Its OWN pin would read
        // 0 (from_parts grounds every scene at its own floor).
        let vdir = write_version(&root, 1, [[0.0, 0.0, 40.0], [10.0, 10.0, 60.0]]);
        pane.set_compare(Some((1, vdir)));
        let ghost = pane.scene.ghost.as_ref().unwrap();
        assert!(
            (ghost.aabb_min[1] - 44.0).abs() < 1e-3,
            "current pin kept (golden floor model z -4 -> scene y 0): {:?}",
            ghost.aabb_min
        );
        assert_eq!(ghost.parts.len(), 1, "the ghost mesh is the version's STL");
        assert!(pane.comparing);
    }

    #[test]
    fn compare_stages_and_clears_on_none() {
        let (root, mut pane) = pane("ghost2", &[], &["golden/model.3mf"]);
        // the settings default leaves the pane Exploded: construction
        // staged non-identity poses, the precondition for the forcing
        // assertion below
        let identity = || glam::Mat4::IDENTITY.to_cols_array_2d();
        let all_identity = |pane: &ViewerPane| {
            pane.scene
                .poses
                .iter()
                .all(|p| p.map_or(false, |m| m == identity()))
        };
        assert!(
            !all_identity(&pane),
            "precondition: the exploded default scatters the poses"
        );
        let vdir = write_version(&root, 1, [[0.0, 0.0, 40.0], [10.0, 10.0, 60.0]]);
        pane.set_compare(Some((1, vdir)));
        assert!(pane.scene.ghost.is_some(), "a version with a mesh stages");
        assert!(pane.comparing);
        assert!(
            all_identity(&pane),
            "entering compare re-arranges: the effective layout forces Assembled (ModelViewerState.swift:78-86), so the exploded poses collapse under the ghost"
        );
        // None is the ONLY clear: the flag, the ghost, the recorded
        // version, and the arrangement all go together
        pane.set_compare(None);
        assert!(pane.scene.ghost.is_none());
        assert!(!pane.comparing);
        assert!(pane.ghost_version.is_none());
        assert!(!all_identity(&pane), "clearing re-explodes the scene");
        // clearing with nothing staged settles the same way
        pane.set_compare(None);
        assert!(pane.scene.ghost.is_none() && !pane.comparing);
    }

    #[test]
    fn mesh_reload_keeps_the_comparison_restaging_at_the_new_pin() {
        let (root, mut pane) = pane("ghost-reload", &[], &["golden/model.3mf"]);
        let vdir = write_version(&root, 1, [[0.0, 0.0, 40.0], [10.0, 10.0, 60.0]]);
        pane.set_compare(Some((1, vdir)));
        assert!(
            (pane.scene.ghost.as_ref().unwrap().aabb_min[1] - 44.0).abs() < 1e-3,
            "precondition: staged at golden's pin"
        );

        // a different model lands in output/: the scene swaps, and the
        // comparison SURVIVES it (upstream clears on nothing but the
        // picker's None) with the ghost re-staged at the NEW pin — the flat
        // box's floor is model z 0, so the version's z 40 stages at y 40
        std::fs::remove_file(root.join("output/model.3mf")).unwrap();
        std::fs::write(
            root.join("output/model.stl"),
            stl_of_box([[0.0, 0.0, 0.0], [20.0, 20.0, 10.0]]),
        )
        .unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        assert!(pane.comparing, "the selection survives a mesh reload");
        let ghost = pane.scene.ghost.as_ref().unwrap();
        assert!(
            (ghost.aabb_min[1] - 40.0).abs() < 1e-3,
            "re-staged at the new pin: {:?}",
            ghost.aabb_min
        );
        assert!(
            (ghost.aabb_max[1] - 60.0).abs() < 1e-3,
            "still the VERSION's mesh (its model z 40..60 box)"
        );

        // an idempotent reload (same content) never re-stages: the ghost
        // keeps its Arc identity through the short-circuit
        let ghost_before = pane.scene.ghost.clone().unwrap();
        let _ = pane.update(Message::Reload(ReloadKind::Mesh));
        assert!(
            Arc::ptr_eq(&ghost_before, pane.scene.ghost.as_ref().unwrap()),
            "identical content rebuilds nothing"
        );
    }

    #[test]
    fn tick_advances_and_poses_the_study() {
        let (root, mut pane) = pane("motion-tick", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        let t0 = std::time::Instant::now();
        let _ = pane.update(Message::Tick(t0)); // baseline
        assert_eq!(pane.tools.player.time, 0.0);
        // 0.4 s real elapsed: strictly inside the first span, where the
        // nearest frame is the collision-free t=0 one (the span-midpoint
        // tie takes the LATER frame, so t=0.5 already collides)
        let _ = pane.update(Message::Tick(t0 + Duration::from_millis(400)));
        assert!(
            (pane.tools.player.time - 0.4).abs() < 0.05,
            "elapsed-driven: {}",
            pane.tools.player.time
        );
        // golden at t=0.4: lid interpolated to MODEL z 4 -> scene +y 4; the
        // static base translucent, the moving lid opaque. to_cols_array_2d
        // is column-major: the translation is the w_axis (column 3)
        let lid = pane.scene.poses[1].expect("lid posed");
        let m = glam::Mat4::from_cols_array_2d(&lid);
        assert!(
            (m.w_axis.y - 4.0).abs() < 1e-3,
            "scene +y 4: {}",
            m.w_axis.y
        );
        assert!(pane.scene.appearances[0].translucent);
        assert!(
            !pane.scene.appearances[1].translucent,
            "moving lid stays opaque"
        );
        // past the midpoint the t=1 collision is live before t=1
        let _ = pane.update(Message::Tick(t0 + Duration::from_millis(900)));
        assert!(pane.scene.appearances[0].collision && pane.scene.appearances[1].collision);
        // scrub to the colliding frame: pauses + flags both members
        let _ = pane.update(Message::Scrub(1.0));
        assert!(
            !pane.tools.player.is_playing,
            "scrub pauses, no auto-resume"
        );
        assert!(pane.scene.appearances[0].collision && pane.scene.appearances[1].collision);
        assert!(!pane.wants_tick());
    }

    #[test]
    fn first_tick_after_resume_baselines_instead_of_jumping() {
        let (root, mut pane) = pane("motion-resume", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        let t0 = std::time::Instant::now();
        let _ = pane.update(Message::Tick(t0));
        let _ = pane.update(Message::Tick(t0 + Duration::from_millis(250)));
        let mid = pane.tools.player.time;
        // pause across a LONG gap, then resume: the first tick must baseline
        let _ = pane.update(Message::TogglePlayback);
        let later = t0 + Duration::from_secs(30);
        let _ = pane.update(Message::TogglePlayback);
        let _ = pane.update(Message::Tick(later));
        assert!(
            (pane.tools.player.time - mid).abs() < 1e-9,
            "no teleport across the pause: {} vs {mid}",
            pane.tools.player.time
        );
        let _ = pane.update(Message::Tick(later + Duration::from_millis(100)));
        assert!((pane.tools.player.time - mid - 0.1).abs() < 0.02);
    }

    #[test]
    fn non_loop_end_stops_and_replay_restarts() {
        let (root, mut pane) = pane("motion-end", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleLoops);
        let _ = pane.update(Message::ToggleAnimation);
        let t0 = std::time::Instant::now();
        let _ = pane.update(Message::Tick(t0));
        let _ = pane.update(Message::Tick(t0 + Duration::from_secs(3)));
        assert!(
            (pane.tools.player.time - 2.0).abs() < 1e-9,
            "clamped at duration"
        );
        assert!(!pane.tools.player.is_playing && !pane.wants_tick());
        let _ = pane.update(Message::TogglePlayback);
        assert_eq!(pane.tools.player.time, 0.0, "replay restarts from 0");
        assert!(pane.tools.player.is_playing);
    }

    #[test]
    fn hidden_group_stays_hidden_during_playback() {
        let (root, mut pane) = pane("motion-hidden", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleHiddenGroup("lid".into()));
        let _ = pane.update(Message::ToggleAnimation);
        let _ = pane.update(Message::Scrub(1.0));
        assert!(
            pane.scene.poses[1].is_none(),
            "hidden member never draws — even colliding and keyed by the study"
        );
        assert!(pane.scene.poses[0].is_some());
    }

    #[test]
    fn scrub_clamps_past_duration() {
        let (root, mut pane) = pane("motion-clamp", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        let _ = pane.update(Message::Scrub(999.0));
        assert!((pane.tools.player.time - 2.0).abs() < 1e-9);
    }

    #[test]
    fn subscription_builds_with_and_without_the_clock() {
        // Subscription construction is pure (recipes only — streams spawn
        // on the runtime), and referencing it here instantiates the
        // keyboard filter's closure in the TEST build too, where iced's
        // compile-time non-capturing check would catch a regression the
        // lib-only tests otherwise never codegen.
        let (root, mut pane) = pane("motion-subs", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.subscription();
        let _ = pane.update(Message::ToggleAnimation);
        let _ = pane.subscription();
    }

    /// The Space/focus parity (module docs) rests on the pin's editor
    /// behavior: the key router receives only widget-IGNORED events,
    /// and the FOCUSED editor's binding for bare Space is an insert —
    /// captured, so it never reaches the key router.
    /// `Binding::from_key_press` is that editor decision function (the
    /// chat draft's `key_binding` falls through to it for every
    /// non-shortcut character), so pinning it here guards the pin's
    /// BINDING half: an editor rev that stopped *binding* Space (mapping
    /// it to something else, or nothing) trips this test. The other two
    /// halves — the binding arm's capture call and key_events'
    /// Ignored-only forwarding — are doc-only coverage (untestable without a
    /// GUI at this repo's test bar); if either ever changes, re-derive
    /// the module doc's mechanism paragraph with them.
    #[test]
    fn focused_editor_consumes_bare_space_unfocused_does_not() {
        use cosmic::widget::text_editor::{Binding, KeyPress, Status};
        let space_press = |status: Status| KeyPress {
            key: keyboard::Key::Character(" ".into()),
            modified_key: keyboard::Key::Character(" ".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Space),
            modifiers: Modifiers::empty(),
            text: Some(" ".into()),
            status,
        };
        // focused: an insert binding — the editor captures the press and
        // key_events drops it; Space in the chat draft cannot toggle playback
        assert!(matches!(
            Binding::<Message>::from_key_press(space_press(Status::Focused { is_hovered: false })),
            Some(Binding::Insert(' '))
        ));
        // unfocused: no binding — the press stays ignored and reaches the
        // key router, where the animating gate decides (upstream's rule)
        assert!(matches!(
            Binding::<Message>::from_key_press(space_press(Status::Active)),
            None
        ));
    }

    #[test]
    fn status_bar_shows_the_animation_toggle_only_with_a_study() {
        // (scoped: the brief's own snippet reuses the `pane` name for the
        // binding and the constructor)
        {
            let (_root, pane) = pane("slot-study", &[], &["golden/model.3mf"]);
            // no animation.json: two parts -> the ask button, not the toggle
            assert!(!pane.tools.motion_available(2, pane.study.is_some()));
            // view construction must not panic in either state (pure build)
            let _ = pane.view_model_3d(None);
            // the ask branch builds in both busy states (busy drops
            // on_press only, ModelPane.swift:144)
            let _ = pane.view_status_bar(false);
            let _ = pane.view_status_bar(true);
        }
        let (root2, mut pane2) = pane("slot-study2", &[], &["golden/model.3mf"]);
        load_golden_animation(&root2);
        let _ = pane2.update(Message::Reload(ReloadKind::Motion));
        assert!(pane2.tools.motion_available(2, pane2.study.is_some()));
        let _ = pane2.view_status_bar(false);
        let _ = pane2.update(Message::ToggleAnimation);
        let _ = pane2.view_model_3d(None); // animating: motion controls mounted
    }

    #[test]
    fn no_model_disables_every_bar_pressable() {
        // ModelPane.swift:151 — one .disabled(output.mesh == nil) over the
        // whole controls row: with the staged parts empty (nothing parsed
        // yet OR a parse failure) every pressable in the bar builds without
        // on_press, whatever its own gate says.
        let pressables = [
            Message::Preset(Preset::Iso),
            Message::Preset(Preset::Front),
            Message::Preset(Preset::Top),
            Message::Preset(Preset::Right),
            Message::ToggleGrid,
            Message::ToggleWireframe,
            Message::ToggleMeasure,
            Message::ToggleSection,
            Message::ToggleAnimation,
            Message::RequestMotionStudy,
        ];
        for message in pressables {
            assert!(
                bar_on_press(true, Some(message)).is_none(),
                "the row disable wins over any own gate"
            );
        }
        // row live: the own gate passes through unchanged — and the own
        // gates the row composes with (animating misura/sezione :133-135,
        // the busy ask :144) still close on their own
        assert!(matches!(
            bar_on_press(false, Some(Message::ToggleGrid)),
            Some(Message::ToggleGrid)
        ));
        assert!(bar_on_press(false, None).is_none());
    }

    #[test]
    fn status_bar_builds_with_no_model_in_both_busy_states() {
        // The row-disabled bar through the real pane: no model files in
        // output/, every slot's gated arm constructs (the behavior pin is
        // no_model_disables_every_bar_pressable; this one keeps the empty
        // path building, the study tests keep the model path building).
        let (_root, pane) = pane("bar-empty", &[], &[]);
        assert!(pane.scene.scene.parts.is_empty());
        let _ = pane.view_model_3d(None);
        let _ = pane.view_status_bar(false);
        let _ = pane.view_status_bar(true);
    }

    #[test]
    fn animating_mounts_motion_controls_over_section_controls() {
        let (root, mut pane) = pane("slot-mount", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleSection);
        let _ = pane.update(Message::ToggleAnimation);
        // upstream either/or: animating wins the bottom slot and sectioning
        // was cleared by set_animating — the pane builds cleanly either way
        assert!(!pane.tools.sectioning);
        let _ = pane.view_model_3d(None);
        let _ = pane.update(Message::ToggleAnimation);
        assert!(!pane.tools.animating);
        let _ = pane.view_model_3d(None);
    }

    #[test]
    fn section_and_measure_toggle_states_track_animating() {
        let (root, mut pane) = pane("slot-gates", &[], &["golden/model.3mf"]);
        load_golden_animation(&root);
        let _ = pane.update(Message::Reload(ReloadKind::Motion));
        let _ = pane.update(Message::ToggleAnimation);
        // the disabled state is a view-time function of tools.animating; the
        // model-side contract it renders: animating clears and holds them off
        assert!(!pane.tools.sectioning && !pane.tools.measuring);
        let _ = pane.update(Message::ToggleAnimation);
        assert!(!pane.tools.animating);
        let _ = pane.update(Message::ToggleSection); // re-enableable once off
        assert!(pane.tools.sectioning);
    }

    #[test]
    fn comparing_without_a_readable_version_mesh_has_no_ghost() {
        let (root, mut pane) = pane("ghost-none", &[], &["golden/model.3mf"]);
        // a picked version whose output never materialized: upstream's
        // `try?` leaves comparisonMesh nil (ProjectOutput.swift:177) while
        // the selection still holds (it gates the layout and the picker)
        pane.set_compare(Some((7, root.join(".cadstudio/versions/7"))));
        assert!(pane.comparing);
        assert!(pane.scene.ghost.is_none());
        // a real version still stages afterwards
        let vdir = write_version(&root, 8, [[0.0, 0.0, 40.0], [10.0, 10.0, 60.0]]);
        pane.set_compare(Some((8, vdir)));
        assert!(pane.scene.ghost.is_some());
    }
}
