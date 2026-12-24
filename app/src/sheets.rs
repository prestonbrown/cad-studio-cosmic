//! Modal sheets: the FULL AgentMissingSheet port (Agent/AgentMissingSheet.swift),
//! the first-run SetupSheet (App/SetupSheet.swift + PrintPreferences'
//! section), and the PythonSetupSheet port (Python/PythonSetupSheet.swift)
//! with the sheet-side half of PythonEnvironment's state machine — the
//! event-to-state reduction the engine's check/install drivers feed.
//! State machines are plain data the app layer folds messages into; the
//! views render them.
//!
//! The AgentMissingSheet is per-engine (upstream presents one locator per
//! engine; the sheet's `kind` picks the name, install commands, login
//! command, and path field): the custom-path field writes the ENGINE
//! settings key of that engine — the single-writer law's one sanctioned
//! path: the app itself saves the engine settings file. Verify re-locates
//! and dismisses only when a working executable turns up.
//!
//! Cosmetic port notes: upstream's `CodeBlock` becomes a mono block with a
//! copy button; pickers are form pickers ([`ui::picker`]), and the print-preferences
//! section renders as a grouped Form ([`ui::form`]). Sheets are COSMIC
//! dialog cards over the window's washed body ([`present`]); the python
//! and agent-missing sheets scroll their content above pinned action rows
//! so nothing clips in a short window; the
//! PythonSetupSheet's DisclosureGroup becomes a toggle button over the
//! mono log. User-visible strings read through `fl!` at render time (the
//! key names the en/main.ftl entry).

use std::collections::HashMap;
use std::path::PathBuf;

use cosmic::iced::Length;
use cosmic::iced::widget::text::Wrapping;
use cosmic::widget::{Column, Row, Space, container, scrollable};
use cosmic::{Element, Task};
use engine::agent::locator::{AgentKind, find_executable};
use engine::python::env::{EnvEvent, EnvFailure, EnvState};
use engine::settings::{MeasurementUnit, PrinterType, Settings};

use crate::ui::button::{PushRole, push_as};
use crate::ui::{self, Backdrop, Corner, Symbol, Tone};
use crate::{fl, typography};

/// This module's text widget, pinned to cosmic's theme/renderer (the bare
/// alias would default to iced's own theme and stop converting into
/// [`Element`]s — see chat_view.rs).
type Text<'a> = cosmic::iced::widget::Text<'a, cosmic::theme::Theme, cosmic::Renderer>;

/// The install commands the sheet shows per engine
/// (AgentMissingSheet.swift:14-19). The codex arm ports upstream's
/// `npm install -g @openai/codex` ONLY — the second upstream line
/// (`brew install --cask codex`) is macOS-only and does not port.
pub fn install_commands(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => &[
            "curl -fsSL https://claude.ai/install.sh | bash",
            "npm install -g @anthropic-ai/claude-code",
        ],
        AgentKind::Codex => &["npm install -g @openai/codex"],
        AgentKind::Acp => &[],
    }
}

/// The custom-path field's placeholder (upstream
/// `"~/.local/bin/\(engine.command)"`, catalog `local-bin`).
pub fn custom_path_placeholder(kind: AgentKind) -> String {
    fl!("local-bin", command = kind.command())
}

// ─── agent-missing sheet ───────────────────────────────────────────────────

/// AgentMissingSheet messages. The effects (locate, launch a terminal) are
/// the shell's: it acts on `OpenTerminal`/`Verify`, then folds the message
/// into the state.
#[derive(Debug, Clone)]
pub enum AgentMessage {
    CustomPath(String),
    OpenTerminal,
    Close,
    Verify,
    /// A Verify finished: `false` = still nothing working.
    Verified(bool),
    /// The copy button on an install-command block.
    Copy(String),
}

/// AgentMissingSheet state.
#[derive(Debug, Default)]
pub struct AgentMissing {
    /// The engine the sheet presents install instructions for (upstream
    /// one sheet per locator; the kind comes from the agent_engine setting
    /// when the sheet goes up).
    pub kind: AgentKind,
    /// The custom executable path field. Staged live; persisted into the
    /// engine's path setting (`claude_path`/`codex_path`) when Verify runs.
    pub custom_path: String,
    /// A Verify is in flight (upstream `locator.state == .checking`).
    pub checking: bool,
    /// The last Verify found nothing working (upstream's red
    /// "Nessun eseguibile funzionante trovato." line).
    pub last_verified_missing: bool,
}

impl AgentMissing {
    /// Stage the custom path into the engine settings (upstream's
    /// `@AppStorage` binding is live; the port batches the disk write to
    /// Verify, the only moment the value is consumed).
    pub fn stage_custom_path(&self, settings: &mut Settings) {
        let trimmed = self.custom_path.trim();
        settings.set_agent_path(
            self.kind,
            (!trimmed.is_empty()).then(|| trimmed.to_string()),
        );
    }
}

/// Fold one message into the sheet state. The shell-owned variants
/// (`OpenTerminal`, `Close`, `Verify`) change nothing here.
pub fn update_agent_missing(
    sheet: &mut AgentMissing,
    message: &AgentMessage,
) -> Task<AgentMessage> {
    match message {
        AgentMessage::CustomPath(path) => sheet.custom_path = path.clone(),
        AgentMessage::Verified(found) => {
            sheet.checking = false;
            sheet.last_verified_missing = !found;
        }
        AgentMessage::Copy(code) => return cosmic::iced::clipboard::write(code.clone()),
        AgentMessage::OpenTerminal | AgentMessage::Close | AgentMessage::Verify => {}
    }
    Task::none()
}

/// The agent sheet's path field: focused as the sheet comes up.
pub fn agent_path_field_id() -> cosmic::iced::widget::Id {
    cosmic::iced::widget::Id::new("agent-path")
}

/// AgentMissingSheet (AgentMissingSheet.swift:21-73): warning head, the
/// instruction paragraph, the engine's install command blocks, the
/// custom-path field, the missing line, and Terminal / Close / Verify.
pub fn view_agent_missing(sheet: &AgentMissing) -> Element<'_, AgentMessage> {
    let engine = sheet.kind.display_name();
    // `Label` with a `.yellow` triangle at the label icon size
    let head = Row::new()
        .spacing(LABEL_SPACING)
        .push(ui::icon::multicolor(
            Symbol::ExclamationmarkTriangleFillMulticolor,
            LABEL_ICON,
        ))
        .align_y(cosmic::iced::Alignment::Center)
        .push(headline(fl!("non-trovato", agent = engine)));
    // the catalog string is a markdown LocalizedStringKey upstream: the
    // backticked login command renders monospaced
    let intro = cosmic::iced::widget::rich_text(crate::chat_view::inline_spans(
        crate::markdown::to_ir(&fl!(
            "cad-studio-usa-installato-su-questo-mac-installalo-dal-terminale-con-uno-dei-comandi-seguenti-poi-esegui-per-effettuare-l-accesso",
            arg = engine,
            arg_2 = sheet.kind.login_command()
        )),
    ))
    .font(cosmic::font::default())
    .size(typography::CALLOUT)
    .width(Length::Fill)
    .wrapping(Wrapping::Word);

    let mut stack = Column::new().spacing(14).push(head).push(intro);
    for command in install_commands(sheet.kind) {
        stack = stack.push(ui::code_block::code_block(
            command,
            None,
            AgentMessage::Copy(command.to_string()),
        ));
    }
    // `LabeledContent` at `.callout`: the label beside the field
    // (AgentMissingSheet.swift:33-38)
    stack = stack
        .push(
            Row::new()
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center)
                .push(callout(fl!("percorso-dell-eseguibile")))
                .push(
                    ui::form::sheet_field(
                        custom_path_placeholder(sheet.kind),
                        &sheet.custom_path,
                        typography::CALLOUT,
                    )
                    .id(agent_path_field_id())
                    .on_input(AgentMessage::CustomPath)
                    // Return runs Verify (upstream's default action)
                    .on_submit(|_| AgentMessage::Verify)
                    .font(cosmic::font::mono())
                    .width(Length::Fill),
                ),
        )
        .push_maybe(sheet.last_verified_missing.then(|| {
            callout(fl!("nessun-eseguibile-funzionante-trovato"))
                .class(Tone::Danger.text(Backdrop::Plain))
        }));
    let actions = Row::new()
        .spacing(ui::button::ACTION_GAP)
        .align_y(cosmic::iced::Alignment::Center)
        .push(ui::button::push(
            fl!("apri-il-terminale"),
            Some(AgentMessage::OpenTerminal),
        ))
        .push(Space::new().width(Length::Fill))
        .push(ui::button::push(fl!("chiudi"), Some(AgentMessage::Close)))
        .push(push_as(
            PushRole::Default,
            fl!("verifica"),
            (!sheet.checking).then_some(AgentMessage::Verify),
        ));
    scrolling_card(stack, actions)
}

// ─── first-run setup sheet ─────────────────────────────────────────────────

/// SetupSheet messages.
#[derive(Debug, Clone)]
pub enum SetupMessage {
    PrinterType(PrinterType),
    PrinterModel(String),
    Unit(MeasurementUnit),
    Continue,
}

/// SetupSheet state: the print preferences form (PrintPreferences.swift's
/// section) starting from the engine settings' current values.
#[derive(Debug, Clone)]
pub struct Setup {
    pub printer_type: PrinterType,
    pub printer_model: String,
    pub unit: MeasurementUnit,
}

impl Setup {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            printer_type: settings.printer_type,
            printer_model: settings.printer_model.clone().unwrap_or_default(),
            unit: settings.measurement_unit,
        }
    }

    /// Fold the form into the engine settings for "Continua"
    /// (SetupSheet.swift:31-34 writes the three preference keys).
    pub fn apply(&self, settings: &mut Settings) {
        settings.printer_type = self.printer_type;
        settings.printer_model =
            (!self.printer_model.trim().is_empty()).then(|| self.printer_model.trim().to_string());
        settings.measurement_unit = self.unit;
    }

    pub fn update(&mut self, message: &SetupMessage) {
        match message {
            SetupMessage::PrinterType(kind) => self.printer_type = *kind,
            SetupMessage::PrinterModel(model) => self.printer_model = model.clone(),
            SetupMessage::Unit(unit) => self.unit = *unit,
            SetupMessage::Continue => {}
        }
    }
}

/// Upstream `PrinterType.title` (PrintPreferences.swift:66-72), catalog
/// keys per option.
pub fn printer_type_title(kind: PrinterType) -> String {
    match kind {
        PrinterType::Fdm => fl!("fdm-filamento"),
        PrinterType::FdmMultiMaterial => fl!("fdm-multimateriale-ams-mmu"),
        PrinterType::Resin => fl!("resina-sla-dlp-msla"),
        PrinterType::Sls => fl!("sls-polvere"),
    }
}

/// Upstream `MeasurementUnit.title` (PrintPreferences.swift:22-30),
/// catalog keys per option.
pub fn measurement_unit_title(unit: MeasurementUnit) -> String {
    match unit {
        MeasurementUnit::Millimeters => fl!("millimetri-mm"),
        MeasurementUnit::Centimeters => fl!("centimetri-cm"),
        MeasurementUnit::Meters => fl!("metri-m"),
        MeasurementUnit::Inches => fl!("pollici-in"),
    }
}

pub const PRINTER_TYPES: [PrinterType; 4] = [
    PrinterType::Fdm,
    PrinterType::FdmMultiMaterial,
    PrinterType::Resin,
    PrinterType::Sls,
];

pub const MEASUREMENT_UNITS: [MeasurementUnit; 4] = [
    MeasurementUnit::Millimeters,
    MeasurementUnit::Centimeters,
    MeasurementUnit::Meters,
    MeasurementUnit::Inches,
];

/// One print-preferences edit (the shared section's message): the same
/// three writes upstream's `PrintPreferencesSection` binds with
/// @AppStorage; WHERE they persist is the caller's policy (the first-run
/// sheet batches to Continue, the settings window writes live).
#[derive(Debug, Clone)]
pub enum PrintPrefMessage {
    PrinterType(PrinterType),
    PrinterModel(String),
    Unit(MeasurementUnit),
}

/// The PrintPreferencesSection port (PrintPreferences.swift:111-134): one
/// grouped section — the printer-type picker, the model field, the unit
/// picker — and its footer. One renderer for both surfaces that embed it:
/// the first-run SetupSheet and the settings window's Generale tab
/// (SettingsView.swift:57). Returns the section and the footer as two
/// form parts, for the caller's [`ui::form::form`].
pub fn print_preferences_parts<'a>(
    printer_type: PrinterType,
    model_label: String,
    printer_model: &'a str,
    unit: MeasurementUnit,
) -> [Element<'a, PrintPrefMessage>; 2] {
    let printer_types = PRINTER_TYPES.map(printer_type_title).to_vec();
    let units = MEASUREMENT_UNITS.map(measurement_unit_title).to_vec();
    let section = ui::form::section(vec![
        ui::form::row(
            fl!("tipo-di-stampante"),
            ui::picker::picker(printer_types, Some(printer_type as usize), |index| {
                PrintPrefMessage::PrinterType(PRINTER_TYPES[index])
            }),
        ),
        ui::form::row(
            model_label,
            ui::form::field(
                fl!("facoltativo-ad-esempio-bambu-lab-p1s"),
                printer_model,
                false,
                PrintPrefMessage::PrinterModel,
            ),
        ),
        ui::form::row(
            fl!("unit-di-misura"),
            ui::picker::picker(units, Some(unit as usize), |index| {
                PrintPrefMessage::Unit(MEASUREMENT_UNITS[index])
            }),
        ),
    ]);
    let footer = ui::form::footer(fl!(
        "l-agente-adatta-spessori-giochi-e-consigli-di-stampa-alla-tua-stampante-e-usa-l-unit-scelta-nelle-risposte-e-nella-tavola-i-file-stl-e-3mf-restano-sempre-in-millimetri"
    ));
    [section, footer]
}

/// SetupSheet (SetupSheet.swift:6-41): the 64 px app icon beside the
/// headline/callout stack (`HStack(spacing: 14)`, :8-22), the
/// print-preferences section as a grouped Form 20 px below it (:23-28),
/// and Continue bottom-right (:29-36), on upstream's 520-wide frame
/// (:39). The picks batch into the settings on Continue (the port's
/// staged write; upstream's section binds @AppStorage live and Continue
/// writes only hasCompletedSetup).
pub fn view_setup(sheet: &Setup) -> Element<'_, SetupMessage> {
    let head = sheet_head(
        fl!("benvenuto-in-cad-studio"),
        fl!("indica-come-stampi-potrai-cambiarlo-in-qualsiasi-momento-nelle-impostazioni"),
        cosmic::iced::Alignment::Center,
    );
    let form = ui::form::form(
        print_preferences_parts(
            sheet.printer_type,
            fl!("modello-2"),
            &sheet.printer_model,
            sheet.unit,
        )
        .into_iter()
        .collect(),
    );
    let form: Element<'_, SetupMessage> = form.map(|message| match message {
        PrintPrefMessage::PrinterType(kind) => SetupMessage::PrinterType(kind),
        PrintPrefMessage::PrinterModel(model) => SetupMessage::PrinterModel(model),
        PrintPrefMessage::Unit(unit) => SetupMessage::Unit(unit),
    });

    let actions = Row::new()
        .push(Space::new().width(Length::Fill))
        .push(push_as(
            PushRole::Default,
            fl!("continua"),
            Some(SetupMessage::Continue),
        ));
    // the form's footer carries its own bottom gap before Continue
    let stack = Column::new()
        .push(head)
        .push(Space::new().height(ui::form::MARGIN))
        .push(form)
        .push(actions);
    ui::surface::sheet_card(stack, SHEET_WIDTH)
}

/// The sheets' frame width (`.frame(width: 520)`).
const SHEET_WIDTH: f32 = 520.0;

/// A `Label`'s icon at callout and headline sizes: 13 px
/// (shots/upstream/python-sheet.png and agent-missing.png, 1x).
const LABEL_ICON: f32 = 13.0;
/// One callout line's height (the text widget's 1.3 line height).
const CALLOUT_LINE: f32 = typography::CALLOUT * 1.3;
/// A `Label`'s gap between icon and title.
const LABEL_SPACING: f32 = 8.0;

/// The app-icon head the setup and python sheets open with: the 64 px icon
/// beside the `.headline` title over the secondary `.callout` description
/// (`HStack(spacing: 14)` / `VStack(alignment: .leading, spacing: 4)`).
fn sheet_head<'a, M: 'a>(
    title: String,
    description: String,
    align: cosmic::iced::Alignment,
) -> Element<'a, M> {
    Row::new()
        .spacing(14)
        .align_y(align)
        .push(ui::icon::app(64.0))
        .push(
            Column::new()
                .spacing(4)
                .push(headline(title))
                .push(callout(description).class(Tone::Secondary.text(Backdrop::Plain))),
        )
        .into()
}

/// The share of the window content's contrast that shows through a
/// sheet's scrim: macOS washes a window behind a sheet to about 38% of its
/// contrast in both appearances (white paper to the window gray, a red
/// face to a muted rose in light, to a dark maroon in dark).
pub const SHEET_CONTENT_RETAINED: f32 = 0.38;

/// The scrim a sheet lays over its window, from the theme's window
/// `background` and its dialog `shade` alpha: content keeps
/// [`SHEET_CONTENT_RETAINED`] of its contrast and washes toward the window
/// background, and the window background itself ends exactly under the
/// theme's shade. A shade already darker than that wash is drawn alone.
pub fn sheet_scrim(background: cosmic::iced::Color, shade_alpha: f32) -> cosmic::iced::Color {
    let kept = 1.0 - shade_alpha;
    if kept <= SHEET_CONTENT_RETAINED {
        return cosmic::iced::Color::from_rgba(0.0, 0.0, 0.0, shade_alpha);
    }
    let alpha = 1.0 - SHEET_CONTENT_RETAINED;
    // over any pixel x: x·retained + background·(kept − retained)
    let gain = (kept - SHEET_CONTENT_RETAINED) / alpha;
    cosmic::iced::Color::from_rgba(
        background.r * gain,
        background.g * gain,
        background.b * gain,
        alpha,
    )
}

/// Between a sheet's parts, and above its action row.
const SHEET_SPACING: f32 = 14.0;

/// How tall a sheet's content grows before it scrolls.
const CONTENT_CAP: f32 = 420.0;

/// A sheet card of `content` over one row of push buttons. The content
/// scrolls past [`CONTENT_CAP`], or sooner in a short window. A column
/// gives its last child only the height the others leave, so the content
/// is padded by the row's height instead and the row is laid over that.
fn scrolling_card<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    actions: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let reserved = SHEET_SPACING + ui::button::PUSH_HEIGHT;
    let content = container(scrollable(content.into()))
        .padding(cosmic::iced::Padding::ZERO.bottom(reserved))
        .max_height(CONTENT_CAP + reserved);
    let actions = container(actions.into())
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(cosmic::iced::Alignment::End);
    ui::surface::sheet_card(
        cosmic::iced::widget::Stack::new()
            .push(content)
            .push(actions),
        SHEET_WIDTH,
    )
}

/// `card`, when there is one, presented as a sheet over `body`, which keeps
/// its place in the window either way, and with it its scroll positions and
/// other widget state. The body is washed under
/// [`sheet_scrim`], the card centered on it. Presses and wheel
/// scrolls that miss the card land on the shade (`swallow`), never on the
/// body below, which gets no keys either ([`crate::ui::keys::covered`]).
pub fn present<'a, M: Clone + 'a>(
    body: Element<'a, M>,
    card: Option<Element<'a, M>>,
    swallow: M,
) -> Element<'a, M> {
    let layers = cosmic::iced::widget::Stack::new()
        .push(crate::ui::keys::covered(body, card.is_some()))
        .width(Length::Fill)
        .height(Length::Fill);
    let Some(card) = card else {
        return layers.into();
    };
    let shade = cosmic::widget::mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(cosmic::iced::Alignment::Center)
            .align_y(cosmic::iced::Alignment::Center)
            .class(cosmic::theme::Container::custom(|theme| {
                cosmic::iced::widget::container::Style {
                    background: Some(cosmic::iced::Background::Color(sheet_scrim(
                        theme.cosmic().bg_color().into(),
                        theme.cosmic().shade.alpha,
                    ))),
                    ..Default::default()
                }
            })),
    )
    .on_press(swallow.clone())
    .on_scroll(move |_| swallow.clone());
    layers.push(shade).into()
}

// ─── python setup sheet ─────────────────────────────────────────────────────

/// The app icon's freedesktop name, which the desktop file and the
/// installed icon carry. Keep in sync with `CadStudio::APP_ID`.
pub const APP_ICON: &str = "net.brownhouse.CadStudio";

/// PythonSetupSheet messages. The driver kicks are the shell's: it acts on
/// `Install` (reinstall through the engine seams) and folds `Event`s into
/// the state as they arrive.
#[derive(Debug, Clone)]
pub enum PythonMessage {
    /// "Fine"/"Più tardi": `isSetupSheetPresented = false` — ignored while
    /// an install runs (upstream `interactiveDismissDisabled`).
    Close,
    /// "Installa": reinstall (the button's action, PythonSetupSheet.swift:78).
    Install,
    /// The "Mostra dettagli" disclosure.
    ToggleLog,
    /// One driver event, in arrival order.
    Event(EnvEvent),
}

/// The sheet-side environment state (upstream `PythonEnvironment`'s
/// observed fields): the reduced [`EnvState`], the appended log, and the
/// progress bar's value + step label. The drivers emit [`EnvEvent`]s; this
/// reducer is the ONLY writer of the state a Ready terminal leaves behind.
#[derive(Debug, Clone, PartialEq)]
pub struct SetupSheetState {
    pub state: EnvState,
    pub log: String,
    pub progress: f64,
    pub step: String,
}

impl SetupSheetState {
    pub fn new() -> Self {
        Self {
            state: EnvState::Unknown,
            log: String::new(),
            progress: 0.0,
            step: String::new(),
        }
    }

    /// Fold one driver event (upstream's appendLog/advance/state writes):
    /// a log line appends with its newline, a progress milestone sets the
    /// bar and the step together, and a terminal sets the state — `Ok`
    /// maps to `Ready`, and the typed failures split `Missing` (its own
    /// state, the presentation gate upstream reads) from the
    /// message-carrying `CheckFailed`/`InstallFailed`.
    pub fn apply(&mut self, event: &EnvEvent) {
        match event {
            EnvEvent::Log(line) => {
                self.log.push_str(&crate::engine_text::env_log(line));
                self.log.push('\n');
            }
            EnvEvent::Progress { value, step } => {
                self.progress = *value;
                self.step = crate::engine_text::env_step(*step);
            }
            EnvEvent::Finished(Ok(ready)) => {
                self.state = EnvState::Ready {
                    build123d_version: ready.build123d_version.clone(),
                };
            }
            EnvEvent::Finished(Err(EnvFailure::Missing)) => self.state = EnvState::Missing,
            EnvEvent::Finished(Err(failure)) => {
                self.state = EnvState::Failed(crate::engine_text::env_failure(failure));
            }
        }
    }

    /// Enter `Checking` — the app's own kick of `check` (the drivers never
    /// emit this; upstream `check()` sets `.checking` first thing,
    /// PythonEnvironment.swift:35). The log is kept: a check adds nothing
    /// to it, and a retry after a failed install should not lose the run.
    pub fn begin_checking(&mut self) {
        self.state = EnvState::Checking;
    }

    /// Enter `Installing` with the previous run cleared (upstream
    /// install()'s `state = .installing; log = ""; progress = 0`,
    /// PythonEnvironment.swift:56-58) — a failed run's log and bar never
    /// bleed into the retry.
    pub fn begin_installing(&mut self) {
        self.state = EnvState::Installing;
        self.log.clear();
        self.progress = 0.0;
        self.step.clear();
    }
}

impl Default for SetupSheetState {
    fn default() -> Self {
        Self::new()
    }
}

/// The sheet's button machine (PythonSetupSheet.swift:61-82): Done when
/// ready, one disabled Installing… while a check or install runs, Later +
/// Install in every other state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupButtons {
    Done,
    Busy,
    LaterAndInstall,
}

/// Classify a state's button row (PythonSetupSheet.swift:63-81).
pub fn buttons(state: &EnvState) -> SetupButtons {
    match state {
        EnvState::Ready { .. } => SetupButtons::Done,
        EnvState::Installing | EnvState::Checking => SetupButtons::Busy,
        EnvState::Unknown | EnvState::Missing | EnvState::Failed(_) => {
            SetupButtons::LaterAndInstall
        }
    }
}

/// Whether the sheet may be dismissed: blocked while an install runs ONLY
/// (upstream `interactiveDismissDisabled(python.isInstalling)`,
/// PythonSetupSheet.swift:58 — a check does NOT block dismissal).
pub fn dismiss_blocked(state: &EnvState) -> bool {
    matches!(state, EnvState::Installing)
}

/// The PythonSetupSheet's whole state: the reduced environment state plus
/// the sheet's own log disclosure (upstream `@State private var showsLog`)
/// and presentation flag (upstream `PythonEnvironment.isSetupSheetPresented`
/// — the state outlives the sheet, so a check runs at startup whether or
/// not the sheet is up).
#[derive(Debug, Default)]
pub struct PythonSetup {
    pub state: SetupSheetState,
    pub shows_log: bool,
    pub presented: bool,
}

/// PythonSetupSheet (PythonSetupSheet.swift:7-59): the app-icon head with
/// the corpus description, the progress bar + step while an install runs
/// (or the bar already moved), the failure line, the "Show Details"
/// disclosure over the monospaced log, and the state-driven button row.
/// Width 520, padding 20.
pub fn view_python_setup(sheet: &PythonSetup) -> Element<'_, PythonMessage> {
    let head = sheet_head(
        fl!("installazione-componenti"),
        fl!(
            "cad-studio-usa-un-ambiente-python-dedicato-con-build123d-matplotlib-e-numpy-per-generare-modelli-e-tavole-tecniche-l-installazione-scarica-circa-200-mb"
        ),
        cosmic::iced::Alignment::Start,
    );
    let state = &sheet.state;
    let mut stack = Column::new().spacing(14).push(head);
    // the bar shows while installing, or once any progress moved (a failed
    // run keeps its last position — upstream's same condition, :23)
    let installing = matches!(state.state, EnvState::Installing);
    if installing || state.progress > 0.0 {
        stack = stack.push(
            Column::new()
                .spacing(4)
                .push(cosmic::iced::widget::progress_bar(
                    0.0..=1.0,
                    state.progress as f32,
                ))
                .push(callout(state.step.clone()).class(Tone::Secondary.text(Backdrop::Plain))),
        );
    }
    if let EnvState::Failed(message) = &state.state {
        stack = stack.push(
            Row::new()
                .spacing(LABEL_SPACING)
                // the icon centered on the first line, as a Label does
                .push(
                    container(ui::icon::multicolor(
                        Symbol::XmarkOctagonFillMulticolor,
                        LABEL_ICON,
                    ))
                    .height(Length::Fixed(CALLOUT_LINE))
                    .align_y(cosmic::iced::Alignment::Center),
                )
                .push(callout(message.clone()).class(Tone::Danger.text(Backdrop::Plain))),
        );
    }
    // the disclosure (upstream DisclosureGroup at `.callout`): a chevron
    // and the primary label toggle the mono log; the label stays
    // "Show Details" either way
    stack = stack.push(crate::chat_view::disclosure_label(
        sheet.shows_log,
        callout(fl!("mostra-dettagli"))
            .class(Tone::Primary.text(Backdrop::Plain))
            .into(),
        PythonMessage::ToggleLog,
    ));
    // the log box exists only with content: an empty log (nothing checked
    // or installed yet) must not reserve a blank rectangle
    if sheet.shows_log && !state.log.trim().is_empty() {
        stack = stack.push(
            container(
                cosmic::widget::scrollable(
                    cosmic::widget::text(state.log.clone())
                        .font(cosmic::font::mono())
                        .size(11)
                        .wrapping(Wrapping::Glyph),
                )
                .width(Length::Fill)
                // short enough that the sheet itself need not scroll in the
                // welcome window
                .height(160.0),
            )
            .padding(8)
            .width(Length::Fill)
            // `textBackgroundColor` in a 6 pt rounded rectangle
            .class(ui::surface::text_background_class(Corner::S)),
        );
    }
    let actions = Row::new()
        .spacing(ui::button::ACTION_GAP)
        .push(Space::new().width(Length::Fill))
        .push(python_buttons(&state.state));
    scrolling_card(stack, actions)
}

/// The button row for one state (PythonSetupSheet.swift:61-82): the busy
/// button carries no press handler, matching upstream's `.disabled(true)`.
fn python_buttons(state: &EnvState) -> Element<'static, PythonMessage> {
    match buttons(state) {
        SetupButtons::Done => push_as(PushRole::Default, fl!("fine"), Some(PythonMessage::Close)),
        SetupButtons::Busy => ui::button::push(fl!("installazione-in-corso"), None),
        SetupButtons::LaterAndInstall => Row::new()
            .spacing(ui::button::ACTION_GAP)
            .push(ui::button::push(
                fl!("pi-tardi"),
                Some(PythonMessage::Close),
            ))
            .push(push_as(
                PushRole::Default,
                fl!("installa"),
                Some(PythonMessage::Install),
            ))
            .into(),
    }
}

// ─── terminal launch ───────────────────────────────────────────────────────

/// The terminal emulators "Open Terminal" tries, most preferred first:
/// COSMIC's own terminal, then the Debian-style metaname, then the common
/// desktop terminals, ending at the X11 fallback (upstream opens
/// Terminal.app — macOS has exactly one).
pub const TERMINAL_PREFERENCE: [&str; 9] = [
    "cosmic-term",
    "x-terminal-emulator",
    "kgx",
    "gnome-terminal",
    "konsole",
    "foot",
    "kitty",
    "alacritty",
    "xterm",
];

/// The first terminal in preference order the environment can actually run
/// (engine `ShellEnvironment.locate` semantics: PATH order with
/// `~/.local/bin` appended).
pub fn terminal_launcher(env: &HashMap<String, String>) -> Option<PathBuf> {
    TERMINAL_PREFERENCE
        .into_iter()
        .find_map(|name| find_executable(name, env))
}

// ─── shared view helpers (chat_view.rs's idioms) ──────────────────────────

/// Default-body text that wraps at word boundaries, owned.
fn body<'a>(label: impl Into<String>) -> Text<'a> {
    cosmic::widget::text(label.into()).wrapping(Wrapping::Word)
}

/// `.headline`: semibold at body size.
fn headline<'a>(label: impl Into<String>) -> Text<'a> {
    typography::headline(body(label))
}

/// `.callout`.
fn callout<'a>(label: impl Into<String>) -> Text<'a> {
    body(label).size(typography::CALLOUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::drawn::Drawn;
    use cosmic::iced::advanced::widget::Operation;
    use cosmic::iced::advanced::widget::operation::{Scrollable, scrollable as scrolling};
    use cosmic::iced::{Rectangle, Size, Vector};
    use std::os::unix::fs::PermissionsExt;

    /// How far the first scrollable is scrolled down.
    struct ScrolledBy(f32);

    impl Operation for ScrolledBy {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn scrollable(
            &mut self,
            _id: Option<&cosmic::widget::Id>,
            _bounds: Rectangle,
            _content_bounds: Rectangle,
            translation: Vector,
            _state: &mut dyn Scrollable,
        ) {
            self.0 = translation.y;
        }
    }

    #[test]
    fn what_a_sheet_covers_stays_scrolled_where_it_was() {
        let id = cosmic::widget::Id::new("list");
        let view = |sheet: bool| {
            let list = scrollable(Space::new().width(10.0).height(900.0))
                .id(id.clone())
                .height(Length::Fill);
            let card = sheet.then(|| Element::from(Space::new().width(20.0).height(20.0)));
            present(Element::from(list), card, ())
        };
        let mut drawn = Drawn::new(Size::new(100.0, 100.0));
        let offset = scrolling::AbsoluteOffset {
            x: None,
            y: Some(300.0),
        };
        drawn.operate(
            view(false),
            &mut scrolling::scroll_to::<()>(id.clone(), offset),
        );
        for sheet in [false, true, false] {
            let mut scrolled = ScrolledBy(0.0);
            drawn.operate(view(sheet), &mut scrolled);
            assert_eq!(scrolled.0, 300.0, "with a sheet up: {sheet}");
        }
    }

    /// `scrim` source-over `under`, one channel.
    fn over(
        scrim: cosmic::iced::Color,
        under: f32,
        channel: fn(cosmic::iced::Color) -> f32,
    ) -> f32 {
        channel(scrim) * scrim.a + under * (1.0 - scrim.a)
    }

    #[test]
    fn sheet_scrim_keeps_the_measured_contrast_and_lands_the_background_under_the_shade() {
        let light = cosmic::iced::Color::from_rgb(0.84, 0.84, 0.84);
        let dark = cosmic::iced::Color::from_rgb(0.11, 0.11, 0.11);
        for (background, shade) in [(light, 0.08), (dark, 0.32)] {
            let scrim = sheet_scrim(background, shade);
            let red = |c: cosmic::iced::Color| c.r;
            let white = over(scrim, 1.0, red);
            let black = over(scrim, 0.0, red);
            assert!(
                (white - black - SHEET_CONTENT_RETAINED).abs() < 1e-5,
                "{white} {black}"
            );
            let window = over(scrim, background.r, red);
            assert!(
                (window - background.r * (1.0 - shade)).abs() < 1e-5,
                "{window}"
            );
            // a wash toward the window color, not a plain black dim
            assert!(black > 0.0);
        }
        // light washes toward a light gray, dark toward a near black
        assert!(over(sheet_scrim(light, 0.08), 0.0, |c| c.r) > 0.4);
        assert!(over(sheet_scrim(dark, 0.32), 0.0, |c| c.r) < 0.06);
    }

    #[test]
    fn sheet_scrim_past_the_wash_is_the_shade_alone() {
        let scrim = sheet_scrim(cosmic::iced::Color::WHITE, 0.7);
        assert_eq!(scrim, cosmic::iced::Color::from_rgba(0.0, 0.0, 0.0, 0.7));
    }

    /// The custom path field round-trips into the engine settings: a typed
    /// path lands verbatim (trimmed), an emptied field clears the setting
    /// (upstream's empty string reads as "no custom path").
    #[test]
    fn agent_missing_custom_path_round_trips_into_settings() {
        let mut sheet = AgentMissing::default();
        let mut settings = Settings::default();
        assert_eq!(settings.claude_path, None);

        sheet.custom_path = "  ~/.local/bin/claude  ".into();
        sheet.stage_custom_path(&mut settings);
        assert_eq!(settings.claude_path.as_deref(), Some("~/.local/bin/claude"));

        sheet.custom_path.clear();
        sheet.stage_custom_path(&mut settings);
        assert_eq!(
            settings.claude_path, None,
            "an emptied field clears the path"
        );

        // the staged value survives an engine save/load round trip
        sheet.custom_path = "/opt/claude".into();
        sheet.stage_custom_path(&mut settings);
        let dir = std::env::temp_dir().join(format!("cad-sheet-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        settings.save(&path).unwrap();
        let reloaded = Settings::load(&path).unwrap();
        assert_eq!(reloaded.claude_path.as_deref(), Some("/opt/claude"));

        // the codex sheet stages into the CODEX key and never touches
        // claude's (upstream binds the field to engine.pathKey)
        let mut sheet = AgentMissing {
            kind: AgentKind::Codex,
            custom_path: "  ~/.cargo/bin/codex  ".into(),
            ..Default::default()
        };
        sheet.stage_custom_path(&mut settings);
        assert_eq!(settings.codex_path.as_deref(), Some("~/.cargo/bin/codex"));
        assert_eq!(settings.claude_path.as_deref(), Some("/opt/claude"));
        sheet.custom_path.clear();
        sheet.stage_custom_path(&mut settings);
        assert_eq!(settings.codex_path, None);
    }

    /// The install command blocks per engine (AgentMissingSheet.swift:14-19)
    /// — the Claude pair verbatim; the codex arm upstream pairs
    /// `npm install -g @openai/codex` with `brew install --cask codex`,
    /// which is macOS-only and does not port (on Linux npm is the one
    /// codex command).
    #[test]
    fn install_commands_per_engine() {
        assert_eq!(
            install_commands(AgentKind::Claude),
            [
                "curl -fsSL https://claude.ai/install.sh | bash",
                "npm install -g @anthropic-ai/claude-code",
            ]
        );
        assert_eq!(
            install_commands(AgentKind::Codex),
            ["npm install -g @openai/codex"],
            "brew is macOS-only; npm only on Linux"
        );
    }

    /// The terminal preference order: COSMIC's terminal first, the X11
    /// fallback last, and lookup takes the first PRESENT candidate — not
    /// merely the first in the table.
    #[test]
    fn terminal_launch_preference_order() {
        assert_eq!(TERMINAL_PREFERENCE[0], "cosmic-term");
        assert_eq!(TERMINAL_PREFERENCE.last(), Some(&"xterm"));
        assert_eq!(TERMINAL_PREFERENCE.len(), 9);
        // no duplicates would make the order meaningless
        let mut sorted = TERMINAL_PREFERENCE.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), TERMINAL_PREFERENCE.len());

        let dir = std::env::temp_dir().join(format!("cad-term-{}", uuid::Uuid::new_v4()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // only a lower-preference terminal exists
        for name in ["gnome-terminal", "xterm"] {
            let p = bin.join(name);
            std::fs::write(&p, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env: HashMap<String, String> =
            HashMap::from([("PATH".to_string(), bin.to_string_lossy().into_owned())]);
        assert_eq!(
            terminal_launcher(&env),
            Some(bin.join("gnome-terminal")),
            "the first present candidate in preference order wins"
        );

        let empty: HashMap<String, String> = HashMap::new();
        // a found launcher is always one of the table's names
        let found = terminal_launcher(&empty);
        let known = TERMINAL_PREFERENCE.contains(
            &found
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        );
        assert!(
            found.is_none() || known,
            "a found launcher is always one of the table's names: {found:?}"
        );
    }

    /// The SetupSheet folds its form into the engine settings, matching
    /// upstream's three preference keys (SetupSheet.swift:31-34).
    #[test]
    fn setup_applies_print_preferences_into_settings() {
        let mut settings = Settings::default();
        let mut setup = Setup::from_settings(&settings);
        assert_eq!(setup.printer_type, PrinterType::Fdm);
        assert_eq!(setup.unit, MeasurementUnit::Millimeters);

        setup.update(&SetupMessage::PrinterType(PrinterType::Resin));
        setup.update(&SetupMessage::PrinterModel("  Bambu Lab P1S ".into()));
        setup.update(&SetupMessage::Unit(MeasurementUnit::Inches));
        setup.apply(&mut settings);

        assert_eq!(settings.printer_type, PrinterType::Resin);
        assert_eq!(settings.printer_model.as_deref(), Some("Bambu Lab P1S"));
        assert_eq!(settings.measurement_unit, MeasurementUnit::Inches);

        setup.update(&SetupMessage::PrinterModel("   ".into()));
        setup.apply(&mut settings);
        assert_eq!(
            settings.printer_model, None,
            "a blank model clears the field"
        );
    }

    /// Element construction is pure (the python sheet's construction-test
    /// pattern): the setup sheet builds a frame for every option its
    /// pickers offer, in both the shared section's own context and the
    /// sheet's.
    #[test]
    fn setup_sheet_view_builds_in_every_picker_shape() {
        let mut sheet = Setup::from_settings(&Settings::default());
        let _ = view_setup(&sheet);
        for kind in PRINTER_TYPES {
            sheet.printer_type = kind;
            let _ = view_setup(&sheet);
        }
        for unit in MEASUREMENT_UNITS {
            sheet.unit = unit;
            let _ = view_setup(&sheet);
        }
        sheet.printer_model = "Bambu Lab P1S".into();
        let _ = view_setup(&sheet);
        let _ = print_preferences_parts(
            PrinterType::FdmMultiMaterial,
            "Model".to_string(),
            &String::new(),
            MeasurementUnit::Inches,
        );
    }

    /// Every button of `view`, top to bottom, laid out over a window
    /// `height` px tall, and the height the sheet's card took.
    fn buttons_in<M: Clone + 'static>(
        view: Element<'_, M>,
        height: f32,
    ) -> (Vec<cosmic::iced::Rectangle>, f32) {
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::operation::Focusable;
        use cosmic::iced::advanced::widget::{Operation, Tree};
        use cosmic::iced::advanced::{Layout, layout};
        use cosmic::iced::{Rectangle, Size};

        struct Buttons(Vec<Rectangle>);
        impl Operation for Buttons {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn focusable(
                &mut self,
                _id: Option<&cosmic::widget::Id>,
                bounds: Rectangle,
                _state: &mut dyn Focusable,
            ) {
                self.0.push(bounds);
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
        let mut view = view;
        let mut tree = Tree::new(view.as_widget());
        view.as_widget_mut().diff(&mut tree);
        let limits = layout::Limits::new(Size::ZERO, Size::new(780.0, height));
        let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let mut found = Buttons(Vec::new());
        view.as_widget_mut()
            .operate(&mut tree, Layout::new(&node), &renderer, &mut found);
        (found.0, node.size().height)
    }

    /// However much a sheet has to say, its action buttons keep their full
    /// height inside the card in the welcome window, the shortest window a
    /// sheet opens over.
    #[test]
    fn a_long_sheet_never_squeezes_its_action_buttons() {
        let window = crate::windows::welcome::WINDOW_HEIGHT;
        let mut python = PythonSetup::default();
        python.shows_log = true;
        python.state.progress = 1.0;
        python.state.step = "installed".into();
        python.state.log = "package==1.0\n".repeat(80);
        let agent = AgentMissing {
            last_verified_missing: true,
            ..Default::default()
        };
        for (name, (short, card), (tall, _)) in [
            (
                "python",
                buttons_in(view_python_setup(&python), window),
                buttons_in(view_python_setup(&python), 2000.0),
            ),
            (
                "agent",
                buttons_in(view_agent_missing(&agent), 300.0),
                buttons_in(view_agent_missing(&agent), 2000.0),
            ),
        ] {
            let (short, tall) = (short.last().unwrap(), tall.last().unwrap());
            assert!(tall.height > 18.0, "{name}: a natural button, {tall:?}");
            assert_eq!(short.height, tall.height, "{name}");
            assert!(
                short.y + short.height <= card - 20.0,
                "{name}: {short:?} runs past the card's padding, {card}"
            );
        }
    }

    /// A sheet with little to say is no taller than what it holds, and the
    /// button row ends at the card's padding.
    #[test]
    fn a_short_sheet_wraps_its_content() {
        let (buttons, card) = buttons_in(view_python_setup(&PythonSetup::default()), 2000.0);
        let last = buttons.last().unwrap();
        assert!(card < 250.0, "{card}");
        assert!(
            (card - 20.0 - last.y - last.height).abs() < 0.5,
            "{last:?} in {card}"
        );
        assert!(
            (last.height - ui::button::PUSH_HEIGHT).abs() < 0.5,
            "the height reserved for the row is the button's own, {last:?}"
        );
    }
}
