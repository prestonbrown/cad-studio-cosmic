//! The choice of a project's printer: the control showing it by name, the
//! card it opens (the printers set up in the slicers, or one typed in) and
//! how many filaments it loads at once. It holds no files: the host lists
//! the printers off the UI thread and keeps what was chosen.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{Column, Row, Space, container, popover, text};

use engine::printers::{Printer, PrinterSource, Slicer};
use engine::project::printer::MAX_SLOTS;
use engine::settings::Settings;

use crate::fl;
use crate::typography;
use crate::ui::surface::{self, Corner, Shadow};
use crate::ui::{self, Backdrop, Tone, button, picker};

/// The open card's width.
const CARD_WIDTH: f32 = 300.0;
/// The list's height cap.
const LIST_HEIGHT: f32 = 264.0;
/// A list longer than this gets a filter field.
const FILTER_FROM: usize = 10;
/// The size fields' width in the typed printer's form.
const NUMBER_WIDTH: f32 = 96.0;
/// The label column beside the two controls.
const LABEL_WIDTH: f32 = 64.0;
/// The control rows' height.
const ROW_HEIGHT: f32 = 20.0;
const BACKDROP: Backdrop = Backdrop::Material;

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Open,
    Close,
    /// The printers found for the listing with this number.
    Listed(u64, Vec<Printer>),
    Filter(String),
    /// A printer of the list, by its place in the whole list.
    Pick(usize),
    /// Show the form for a printer of the user's own description.
    Enter,
    Field(Field, String),
    /// Take the typed printer.
    Submit,
    /// Leave the form for the list.
    Back,
    /// Drop the printer, for the app-wide one.
    UseDefault,
    Slots(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Width,
    Depth,
    Height,
    Nozzle,
}

/// What a message asks of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// List the printers, and answer [`Message::Listed`] with this number.
    List(u64),
    /// The printer or its filaments changed.
    Changed,
}

/// The typed printer's fields as entered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Form {
    pub name: String,
    pub width: String,
    pub depth: String,
    pub height: String,
    pub nozzle: String,
}

impl Form {
    /// The form filled from a typed printer, so that it can be corrected;
    /// empty for any other.
    fn of(printer: Option<&Printer>) -> Form {
        match printer {
            Some(printer) if printer.source == PrinterSource::Manual => Form {
                name: printer.name.clone(),
                width: number(printer.bed[0]),
                depth: number(printer.bed[1]),
                height: printer.height.map(number).unwrap_or_default(),
                nozzle: printer
                    .nozzles
                    .first()
                    .copied()
                    .map(number)
                    .unwrap_or_default(),
            },
            _ => Form {
                nozzle: "0.4".to_string(),
                ..Form::default()
            },
        }
    }

    fn field(&mut self, field: Field) -> &mut String {
        match field {
            Field::Name => &mut self.name,
            Field::Width => &mut self.width,
            Field::Depth => &mut self.depth,
            Field::Height => &mut self.height,
            Field::Nozzle => &mut self.nozzle,
        }
    }

    /// The printer described, once every field holds a name or a size.
    pub fn printer(&self) -> Option<Printer> {
        let size = |text: &str| {
            text.trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|size| size.is_finite() && *size > 0.0)
        };
        let name = self.name.trim();
        (!name.is_empty()).then_some(())?;
        Some(Printer {
            source: PrinterSource::Manual,
            name: name.to_string(),
            bed: [size(&self.width)?, size(&self.depth)?],
            height: Some(size(&self.height)?),
            nozzles: vec![size(&self.nozzle)?],
            filaments: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct PrinterChoice {
    /// The printer chosen; `None` while the app-wide setting is in force.
    pub printer: Option<Printer>,
    /// How many filaments it loads at once.
    pub slots: u8,
    open: bool,
    /// The last printers found; `None` before the first answer.
    list: Option<Vec<Printer>>,
    /// The number of the last listing asked for.
    listing: u64,
    filter: String,
    form: Option<Form>,
}

impl PrinterChoice {
    pub fn new(printer: Option<Printer>, slots: Option<u8>) -> PrinterChoice {
        let slots = printer.as_ref().map_or(1, |printer| {
            engine::project::printer::slots_or_default(slots, printer)
        });
        PrinterChoice {
            printer,
            slots,
            ..PrinterChoice::default()
        }
    }

    /// The printer new projects start with: the one last chosen.
    pub fn last(settings: &Settings) -> PrinterChoice {
        let printer = settings.last_printer.clone();
        let slots = printer.as_ref().map(|printer| settings.slots_for(printer));
        PrinterChoice::new(printer, slots)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Take `printer` with the filaments `settings` remember for it.
    fn take(&mut self, printer: Printer, settings: &Settings) -> Outcome {
        self.slots = settings.slots_for(&printer);
        self.printer = Some(printer);
        self.open = false;
        self.form = None;
        Outcome::Changed
    }

    /// Fold one message in; `settings` are read for a newly chosen printer.
    pub fn update(&mut self, message: Message, settings: impl FnOnce() -> Settings) -> Outcome {
        match message {
            Message::Open if self.open => self.open = false,
            Message::Open => {
                self.open = true;
                self.filter.clear();
                self.form = None;
                self.listing += 1;
                return Outcome::List(self.listing);
            }
            Message::Close => {
                self.open = false;
                self.form = None;
            }
            Message::Listed(number, printers) => {
                if number == self.listing {
                    self.list = Some(printers);
                }
            }
            Message::Filter(filter) => self.filter = filter,
            Message::Pick(index) => {
                if let Some(printer) = self.list.as_ref().and_then(|list| list.get(index)) {
                    return self.take(printer.clone(), &settings());
                }
            }
            Message::Enter => self.form = Some(Form::of(self.printer.as_ref())),
            Message::Field(field, value) => {
                if let Some(form) = &mut self.form {
                    *form.field(field) = value;
                }
            }
            Message::Submit => {
                if let Some(printer) = self.form.as_ref().and_then(Form::printer) {
                    return self.take(printer, &settings());
                }
            }
            Message::Back => self.form = None,
            Message::UseDefault => {
                self.open = false;
                if self.printer.take().is_some() {
                    self.slots = 1;
                    return Outcome::Changed;
                }
            }
            Message::Slots(slots) => {
                if self.printer.is_some() && slots != self.slots && (1..=MAX_SLOTS).contains(&slots)
                {
                    self.slots = slots;
                    return Outcome::Changed;
                }
            }
        }
        Outcome::Nothing
    }

    /// The places in the list of the printers the filter lets through.
    fn matching(&self) -> Vec<usize> {
        let wanted = self.filter.trim().to_lowercase();
        self.list
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, printer)| printer.name.to_lowercase().contains(&wanted))
            .map(|(index, _)| index)
            .collect()
    }

    /// The button showing the printer's name; it opens the card.
    fn button(&self) -> Element<'_, Message> {
        let name = self
            .printer
            .as_ref()
            .map_or_else(|| fl!("printer-choose"), |printer| printer.name.clone());
        let face = picker::face(name, Tone::Primary);
        let pressed = button::borderless(face, Some(Message::Open)).width(Length::Fill);
        match &self.printer {
            Some(printer) => button::with_help(
                pressed,
                help(printer),
                cosmic::widget::tooltip::Position::Top,
            ),
            None => pressed.into(),
        }
    }

    /// The printer row and, once one is chosen, the filaments row. With
    /// `popup` the card floats under the button; a host with its own place
    /// for [`PrinterChoice::card`] passes `false`.
    pub fn rows(&self, popup: bool) -> Element<'_, Message> {
        let mut anchored = popover(self.button())
            .position(popover::Position::Bottom)
            .on_close(Message::Close);
        if popup && self.open {
            anchored = anchored.popup(self.card());
        }
        let mut rows = Column::new()
            .spacing(6)
            .push(labelled(fl!("printer-label"), anchored.into()));
        if let Some(printer) = &self.printer {
            // the name can be cut in the middle, where two presets differ
            rows = rows.push(
                text(details(printer))
                    .size(typography::CAPTION)
                    .wrapping(Wrapping::None)
                    .width(Length::Fill)
                    .align_x(Alignment::End)
                    .class(Tone::Secondary.text(BACKDROP)),
            );
            let counts: Vec<String> = (1..=MAX_SLOTS).map(|count| count.to_string()).collect();
            let slots = picker::picker(counts, Some(usize::from(self.slots) - 1), |index| {
                Message::Slots(index as u8 + 1)
            });
            let slots = button::with_help(
                container(slots).width(Length::Fill).align_x(Alignment::End),
                fl!("printer-filaments-help"),
                cosmic::widget::tooltip::Position::Bottom,
            );
            rows = rows.push(labelled(fl!("printer-filaments"), slots));
        }
        rows.into()
    }

    /// The open card: the list, or the form for a typed printer.
    pub fn card(&self) -> Element<'_, Message> {
        let content = match &self.form {
            Some(form) => form_view(form),
            None => self.list_view(),
        };
        container(content)
            .padding(8)
            .width(Length::Fixed(CARD_WIDTH))
            .class(surface::card(Corner::S, Shadow::Overlay { radius: 6.0 }))
            .into()
    }

    fn list_view(&self) -> Element<'_, Message> {
        let mut column = Column::new().spacing(6);
        let total = self.list.as_ref().map_or(0, Vec::len);
        if total > FILTER_FROM {
            column = column.push(
                ui::form::sheet_field(fl!("printer-filter"), &self.filter, typography::BODY)
                    .on_input(Message::Filter)
                    .width(Length::Fill),
            );
        }
        let status = |label: String| {
            container(
                text(label)
                    .size(typography::CAPTION)
                    .class(Tone::Secondary.text(BACKDROP)),
            )
            .padding([4.0, 6.0])
        };
        match &self.list {
            None => column = column.push(status(fl!("printer-loading"))),
            Some(list) if list.is_empty() => {
                column = column.push(status(fl!("printer-none-found")));
            }
            Some(list) => {
                let rows =
                    self.matching()
                        .into_iter()
                        .fold(Column::new().spacing(1), |rows, index| {
                            let printer = &list[index];
                            let chosen = self.printer.as_ref().is_some_and(|mine| {
                                mine.source == printer.source && mine.name == printer.name
                            });
                            rows.push(list_row(printer, index, chosen))
                        });
                column = column.push(
                    container(
                        cosmic::widget::scrollable::scrollable(
                            // clear of the scroll bar
                            container(rows.width(Length::Fill)).padding([0.0, 10.0, 0.0, 0.0]),
                        )
                        .width(Length::Fill),
                    )
                    .max_height(LIST_HEIGHT),
                );
            }
        }
        let action = |label: String, message: Message| {
            cosmic::widget::button::custom(
                text(label)
                    .size(typography::BODY)
                    .class(Tone::Primary.text(BACKDROP)),
            )
            .padding([4.0, 6.0])
            .width(Length::Fill)
            .class(button::hover_wash(false, Corner::Xs))
            .on_press(message)
        };
        column = column.push(surface::divider());
        if self.printer.is_some() {
            column = column.push(action(fl!("printer-default"), Message::UseDefault));
        }
        column
            .push(action(fl!("printer-enter"), Message::Enter))
            .into()
    }
}

/// A control with its short label before it.
fn labelled<'a>(label: String, control: Element<'a, Message>) -> Element<'a, Message> {
    Row::new()
        .spacing(8)
        .align_y(Alignment::Center)
        .height(Length::Fixed(ROW_HEIGHT))
        .push(
            text(label)
                .size(typography::BODY)
                .wrapping(Wrapping::None)
                .width(Length::Fixed(LABEL_WIDTH))
                .class(Tone::Primary.text(BACKDROP)),
        )
        .push(container(control).width(Length::Fill))
        .into()
}

/// A size without a needless decimal.
pub fn number(value: f64) -> String {
    ((value * 100.0).round() / 100.0).to_string()
}

/// A printer's second line: its slicer, its bed and its nozzles.
pub fn details(printer: &Printer) -> String {
    let mut parts = Vec::new();
    if let PrinterSource::Preset { slicer, .. } = &printer.source {
        parts.push(slicer_name(*slicer).to_string());
    }
    parts.push(format!(
        "{} × {} mm",
        number(printer.bed[0]),
        number(printer.bed[1])
    ));
    parts.extend(nozzles(&printer.nozzles));
    parts.join(" · ")
}

/// "0.4 mm", "4 × 0.4 mm" for several of one size, "0.4 + 0.6 mm" for sizes
/// that differ; `None` when no nozzle is known.
fn nozzles(sizes: &[f64]) -> Option<String> {
    let first = *sizes.first()?;
    Some(if sizes.iter().any(|size| *size != first) {
        let each: Vec<String> = sizes.iter().copied().map(number).collect();
        format!("{} mm", each.join(" + "))
    } else if sizes.len() > 1 {
        format!("{} × {} mm", sizes.len(), number(first))
    } else {
        format!("{} mm", number(first))
    })
}

/// The printer button's tooltip: the whole name over its details.
fn help(printer: &Printer) -> String {
    format!("{}\n{}", printer.name, details(printer))
}

pub fn slicer_name(slicer: Slicer) -> &'static str {
    match slicer {
        Slicer::BambuStudio => "Bambu Studio",
        Slicer::OrcaSlicer => "OrcaSlicer",
    }
}

fn list_row(printer: &Printer, index: usize, chosen: bool) -> Element<'_, Message> {
    let line = |value: String, size: f32, tone: Tone| {
        text(value)
            .size(size)
            .width(Length::Fill)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::Middle(EllipsizeHeightLimit::Lines(1)))
            .class(tone.text(BACKDROP))
    };
    let label = Column::new()
        .push(line(printer.name.clone(), typography::BODY, Tone::Primary))
        .push(line(details(printer), typography::CAPTION, Tone::Secondary));
    cosmic::widget::button::custom(label)
        .padding([3.0, 6.0])
        .width(Length::Fill)
        .class(button::held_wash(false, Corner::Xs, chosen))
        .on_press(Message::Pick(index))
        .into()
}

fn form_view(form: &Form) -> Element<'_, Message> {
    let field = |label: String, value: &'_ str, which: Field| {
        let input = ui::form::sheet_field("", value.to_string(), typography::BODY)
            .on_input(move |value| Message::Field(which, value))
            .on_submit(|_| Message::Submit)
            .width(if which == Field::Name {
                Length::Fill
            } else {
                Length::Fixed(NUMBER_WIDTH)
            });
        let mut row = Row::new().spacing(8).align_y(Alignment::Center).push(
            text(label)
                .size(typography::BODY)
                .wrapping(Wrapping::None)
                .class(Tone::Primary.text(BACKDROP)),
        );
        if which != Field::Name {
            row = row.push(Space::new().width(Length::Fill));
        }
        row.push(input)
    };
    Column::new()
        .spacing(8)
        .push(field(fl!("printer-name"), &form.name, Field::Name))
        .push(field(fl!("printer-width"), &form.width, Field::Width))
        .push(field(fl!("printer-depth"), &form.depth, Field::Depth))
        .push(field(fl!("printer-height"), &form.height, Field::Height))
        .push(field(fl!("printer-nozzle"), &form.nozzle, Field::Nozzle))
        .push(
            Row::new()
                .spacing(ui::button::ACTION_GAP)
                .push(Space::new().width(Length::Fill))
                .push(ui::button::push(fl!("annulla"), Some(Message::Back)))
                .push(ui::button::push_as(
                    ui::button::PushRole::Default,
                    fl!("printer-use"),
                    form.printer().map(|_| Message::Submit),
                )),
        )
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str, nozzles: &[f64]) -> Printer {
        Printer {
            source: PrinterSource::Preset {
                slicer: Slicer::OrcaSlicer,
                preset: name.to_string(),
            },
            name: name.to_string(),
            bed: [256.0, 256.5],
            height: Some(250.0),
            nozzles: nozzles.to_vec(),
            filaments: Vec::new(),
        }
    }

    fn send(choice: &mut PrinterChoice, message: Message) -> Outcome {
        choice.update(message, Settings::default)
    }

    #[test]
    fn a_stale_listing_is_dropped() {
        let mut choice = PrinterChoice::default();
        let Outcome::List(first) = send(&mut choice, Message::Open) else {
            panic!("opening lists");
        };
        send(&mut choice, Message::Close);
        let Outcome::List(second) = send(&mut choice, Message::Open) else {
            panic!("opening lists");
        };
        send(
            &mut choice,
            Message::Listed(second, vec![preset("new", &[0.4])]),
        );
        send(
            &mut choice,
            Message::Listed(first, vec![preset("old", &[0.4])]),
        );
        assert_eq!(send(&mut choice, Message::Pick(0)), Outcome::Changed);
        assert_eq!(choice.printer.unwrap().name, "new");
    }

    #[test]
    fn a_pick_takes_the_printers_remembered_filaments_else_its_nozzles() {
        let mut settings = Settings::default();
        settings.remember_printer(&preset("b", &[0.4]), 6);
        let mut choice = PrinterChoice::default();
        send(
            &mut choice,
            Message::Listed(0, vec![preset("a", &[0.4, 0.4]), preset("b", &[0.4])]),
        );
        choice.update(Message::Pick(0), || settings.clone());
        assert_eq!(choice.slots, 2);
        choice.update(Message::Pick(1), || settings.clone());
        assert_eq!(choice.slots, 6);
        assert_eq!(send(&mut choice, Message::Slots(16)), Outcome::Changed);
        assert_eq!(send(&mut choice, Message::Slots(17)), Outcome::Nothing);
        assert_eq!(send(&mut choice, Message::Slots(0)), Outcome::Nothing);
        assert_eq!(choice.slots, 16);
    }

    #[test]
    fn the_filter_keeps_the_places_in_the_whole_list() {
        let mut choice = PrinterChoice::default();
        let list = ["Voron", "Prusa MK4", "Prusa XL"].map(|name| preset(name, &[0.4]));
        send(&mut choice, Message::Listed(0, list.to_vec()));
        send(&mut choice, Message::Filter(" prusa ".into()));
        assert_eq!(choice.matching(), [1, 2]);
        assert_eq!(details(&list[0]), "OrcaSlicer · 256 × 256.5 mm · 0.4 mm");
    }

    #[test]
    fn a_typed_printer_needs_a_name_and_every_size() {
        let full = Form {
            name: " Mine ".into(),
            width: "220,5".into(),
            depth: "220".into(),
            height: "250".into(),
            nozzle: "0.6".into(),
        };
        let printer = full.printer().unwrap();
        assert_eq!(printer.name, "Mine");
        assert_eq!(printer.bed, [220.5, 220.0]);
        assert_eq!(
            (printer.height, printer.nozzles.clone()),
            (Some(250.0), vec![0.6])
        );
        // and it comes back as entered, to be corrected
        assert_eq!(Form::of(Some(&printer)).width, "220.5");
        for spoil in [
            |form: &mut Form| form.name = "  ".into(),
            |form: &mut Form| form.width = "0".into(),
            |form: &mut Form| form.depth = "-3".into(),
            |form: &mut Form| form.height = String::new(),
            |form: &mut Form| form.nozzle = "inf".into(),
        ] {
            let mut form = full.clone();
            spoil(&mut form);
            assert_eq!(form.printer(), None, "{form:?}");
        }
    }

    #[test]
    fn the_second_line_and_tooltip_tell_printers_apart_by_nozzle() {
        let k2 = |nozzles: &[f64]| preset("Creality K2 Plus - Garage", nozzles);
        let line = |nozzles: &[f64]| details(&k2(nozzles));
        let bed = "OrcaSlicer · 256 × 256.5 mm";
        assert_eq!(line(&[0.6]), format!("{bed} · 0.6 mm"));
        assert_eq!(line(&[0.4; 4]), format!("{bed} · 4 × 0.4 mm"));
        assert_eq!(line(&[0.4, 0.6]), format!("{bed} · 0.4 + 0.6 mm"));
        assert_eq!(line(&[]), bed);
        assert_eq!(
            help(&k2(&[0.6])),
            format!("Creality K2 Plus - Garage\n{bed} · 0.6 mm")
        );
    }

    #[test]
    fn using_the_default_drops_the_printer() {
        let mut choice = PrinterChoice::new(Some(preset("a", &[0.4])), Some(5));
        send(&mut choice, Message::Open);
        assert_eq!(send(&mut choice, Message::UseDefault), Outcome::Changed);
        assert_eq!((choice.printer.clone(), choice.slots), (None, 1));
        assert!(!choice.is_open());
        assert_eq!(send(&mut choice, Message::UseDefault), Outcome::Nothing);
    }
}
