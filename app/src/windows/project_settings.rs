//! A project's settings, over its window: the printer, the filament type of
//! each color and, with several plates, each plate's own printer. And the
//! question "Open in Slicer" asks of a project without a printer.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{Column, Row, Space, container, scrollable, text};
use engine::project::materials::{self, EVERY_COLOR, Materials};

use super::project::Message;
use crate::fl;
use crate::parts_overlay::color_dot;
use crate::printer_choice::{self, PrinterChoice};
use crate::sheets::{callout, headline};
use crate::typography;
use crate::ui::button::{PushRole, push, push_as};
use crate::ui::{self, Backdrop, Tone, form, picker};
use crate::viewer_pane::{Message as Viewer, ViewerPane};

const WIDTH: f32 = 520.0;
/// The height the form scrolls beyond.
const FORM_HEIGHT: f32 = 440.0;
const ASK_WIDTH: f32 = 360.0;
const DOT: f32 = 12.0;
/// The room for the names of the parts in a color.
const COLOR_LABEL: f32 = 270.0;

/// The sheet up over a project's window.
#[derive(Debug, Clone)]
pub enum Sheet {
    Settings,
    /// Open in Slicer waits for a printer.
    SlicerPrinter(PrinterChoice),
}

/// What the slicer question answers.
#[derive(Debug, Clone)]
pub enum Ask {
    Choice(printer_choice::Message),
    /// Open without a printer, now and from now on.
    Without,
    Cancel,
}

pub fn view<'a>(sheet: &'a Sheet, viewer: &'a ViewerPane) -> Element<'a, Message> {
    match sheet {
        Sheet::Settings => view_settings(viewer),
        Sheet::SlicerPrinter(choice) => view_ask(choice).map(Message::SlicerPrinter),
    }
}

fn view_settings(viewer: &ViewerPane) -> Element<'_, Message> {
    let mut parts = vec![printer_section(&viewer.printer)];
    if !viewer.plate_printers.is_empty() {
        parts.push(caption(fl!("project-settings-plates")));
        let rows = viewer.plate_printers.iter().map(|plate| {
            let control = plate.choice.control(true);
            form::row(plate.title.clone(), wide(control))
                .map(|message| Viewer::PlatePrinter(plate.file.clone(), message))
        });
        parts.push(form::section(rows.collect()));
    }
    parts.push(filament_section(viewer));
    let form: Element<'_, Viewer> =
        scrollable(container(form::form(parts)).padding([0.0, 12.0, 0.0, 0.0])).into();
    let actions = Row::new()
        .push(Space::new().width(Length::Fill))
        .push(push_as(
            PushRole::Default,
            fl!("fine"),
            Some(Message::CloseSheet),
        ));
    let stack = Column::new()
        .spacing(14)
        .push(headline(fl!("project-settings-title")))
        .push(container(form.map(Message::Viewer)).max_height(FORM_HEIGHT))
        .push(actions);
    ui::surface::sheet_card(stack, WIDTH)
}

fn caption<'a>(label: String) -> Element<'a, Viewer> {
    text(label)
        .size(typography::BODY)
        .class(Tone::Secondary.text(Backdrop::Plain))
        .into()
}

fn wide<'a, M: 'a>(control: Element<'a, M>) -> Element<'a, M> {
    container(control).width(Length::Fixed(280.0)).into()
}

fn printer_section(choice: &PrinterChoice) -> Element<'_, Viewer> {
    form::section(printer_choice::form_rows(
        fl!("printer-label"),
        fl!("printer-filaments-help"),
        choice,
    ))
    .map(Viewer::Printer)
}

/// One row for every color without its own type, then one for each color when
/// there are several.
fn filament_section(viewer: &ViewerPane) -> Element<'_, Viewer> {
    let printer = viewer.project_prints_on().map(|(printer, _)| printer);
    let own = &viewer.filament_types;
    let designed = Materials::designed(viewer.manifest());
    let row = |label: Element<'static, Viewer>, color: Option<[u8; 3]>| {
        let key = color.map_or_else(|| EVERY_COLOR.to_string(), materials::key);
        let chosen = own.get(&key);
        let every = color.and(own.get(EVERY_COLOR));
        let design = match color {
            Some(color) => designed.of(color),
            None => designed.default.as_deref(),
        };
        let unset = match (every, design, &viewer.default_filament) {
            (Some(kind), _, _) => fl!("filament-as-project", kind = kind.as_str()),
            (_, Some(kind), _) => fl!("filament-from-design", kind = kind),
            (_, _, Some(kind)) => fl!("filament-default-named", kind = kind.as_str()),
            _ => fl!("filament-printers"),
        };
        let kinds = materials::offered(printer, chosen);
        let selected = chosen
            .and_then(|kind| kinds.iter().position(|one| one == kind))
            .map_or(0, |at| at + 1);
        let labels = std::iter::once(unset)
            .chain(kinds.iter().cloned())
            .collect();
        let control = picker::picker(labels, Some(selected), move |index| {
            let kind = index.checked_sub(1).map(|at| kinds[at].clone());
            Viewer::Material(color, kind)
        });
        form::styled_row(label, control)
    };
    let mut rows = vec![row(form::label_text(fl!("filament-type")).into(), None)];
    let colors = &viewer.printed_colors;
    // a color with a type of its own shows it even when it prints alone
    let has_own = |color: &[u8; 3]| {
        own.contains_key(&materials::key(*color)) || designed.colors.contains_key(color)
    };
    if colors.len() > 1 || colors.iter().any(|(color, _)| has_own(color)) {
        rows.extend(colors.iter().map(|(color, parts)| {
            let name = match parts.join(", ") {
                names if names.is_empty() => materials::key(*color),
                names => names,
            };
            let label = Row::new()
                .spacing(8)
                .width(Length::Fixed(COLOR_LABEL))
                .align_y(Alignment::Center)
                .push(color_dot(Some(*color), DOT))
                .push(
                    form::label_text(name)
                        .wrapping(Wrapping::None)
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
                );
            row(label.into(), Some(*color))
        }));
    }
    form::section(rows)
}

fn view_ask(choice: &PrinterChoice) -> Element<'_, Ask> {
    let mut stack = Column::new()
        .spacing(14)
        .push(headline(fl!("slicer-ask-title")))
        .push(callout(fl!("slicer-ask-note")))
        .push(choice.content().map(Ask::Choice));
    if !choice.is_typing() {
        stack = stack.push(
            Row::new()
                .spacing(ui::button::ACTION_GAP)
                .push(push(fl!("slicer-ask-without"), Some(Ask::Without)))
                .push(Space::new().width(Length::Fill))
                .push(push(fl!("annulla"), Some(Ask::Cancel))),
        );
    }
    ui::surface::sheet_card(stack, ASK_WIDTH)
}
