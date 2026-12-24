//! Parts-overlay widgets — the port of upstream `Viewer3D/PartsOverlay.swift`
//! plus the two ModelPane overlays that travel with it: the measurement
//! badge (ModelPane.swift:163-179) and the section controls
//! (ModelPane.swift:181-200). Pure MAPPING only: every behavioral rule
//! lives in [`crate::viewer_tools`] (the state hub) or the viewer's
//! arrangement math; these views render state verbatim and route every
//! interaction to a [`crate::viewer_pane::Message`].
//!
//! Icons, tones, the card surface, the segmented picker and the small
//! slider come from [`crate::ui`].
//!
//! The views copy every input into owned widget state and return
//! `Element<'static>` — callers may pass short-lived data (the pane
//! computes `groups` fresh per frame).

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::{Column, Row, Space, container, mouse_area, text, tooltip};
use engine::project::printer::TooTall;
use engine::settings::{MeasurementUnit, PartsLayout};
use engine::slicing::check::Problem;
use viewer::tools::arrangement::PartGroup;
use viewer::tools::section;

use crate::filaments::Excess;
use crate::fl;
use crate::plate_choice::{PlateChoice, PlateMenu};
use crate::printer_choice::PrinterChoice;
use crate::typography;
use crate::ui::picker;
use crate::ui::segmented::{Look, Size, segmented};
use crate::ui::slider::{small_slider, with_rail_ends};
use crate::ui::surface::{self, Corner, Shadow};
use crate::ui::tone::wash;
use crate::ui::{Backdrop, Symbol, Tone, button, icon::icon};
use crate::viewer_pane::{Message, format_length};
use crate::viewer_tools::{EXPLODE_RANGE, ViewerTools};

/// This module's text widget, pinned to cosmic's theme/renderer (the
/// chat pane's invariance note).
type Text<'a> = cosmic::iced::widget::Text<'a, cosmic::theme::Theme, cosmic::Renderer>;

/// The panel's fixed width when expanded (PartsOverlay.swift:47).
const PANEL_WIDTH: f32 = 250.0;
/// The part list's height cap (PartsOverlay.swift:87).
const LIST_MAX_HEIGHT: f32 = 220.0;
/// One group row: a 16 px callout line plus 2 px vertical padding each
/// side (PartsOverlay.swift:131), rows 2 px apart (:81). Fixed, so the
/// list's scroll height is exact.
const ROW_HEIGHT: f32 = 20.0;
const ROW_SPACING: f32 = 2.0;
/// The problems of a plate named one by one.
const PROBLEM_LINES: usize = 3;
/// The overlays float on a material.
const BACKDROP: Backdrop = Backdrop::Material;

// ─── parts panel (PartsOverlay.swift:12-51) ────────────────────────────────

/// The whole parts overlay: header, layout picker, plate pickers, explode
/// slider, the scrollable group list, and the plate note — the last three
/// gated on
/// the EFFECTIVE layout (upstream reads `viewer.effectiveLayout`, which
/// the pane passes as `effective`), while the picker's SELECTION reads
/// the raw `tools.layout`. `plate_ready` is "the agent produced plate
/// parts"; `comparing` disables the picker (PartsOverlay.swift:23).
/// `problems` are those of the plate in view, their lengths shown in `unit`.
#[allow(clippy::too_many_arguments)]
pub fn view_parts_panel<'a>(
    tools: &ViewerTools,
    groups: &[PartGroup],
    effective: PartsLayout,
    plate_ready: bool,
    comparing: bool,
    plates: PlateMenu,
    problems: &[Problem],
    too_tall: &[TooTall],
    excess: Option<Excess>,
    printer: &'a PrinterChoice,
    unit: MeasurementUnit,
) -> Element<'a, Message> {
    // The picker offers Exploded only with more than one PART
    // (PartsOverlay.swift:53-55) — the sum of group members, since groups
    // collapse same-base parts into one row.
    let parts_count: usize = groups.iter().map(|g| g.members.len()).sum();
    let mut panel = Column::new()
        .spacing(8)
        .push(header(tools, groups))
        .push(printer_rows(printer));
    if !tools.collapsed {
        panel = panel.push(layout_picker(tools, parts_count, comparing));
        // on the SELECTED layout, so that they stand disabled with the
        // layout picker rather than vanish
        if tools.layout == PartsLayout::Plate {
            if !plates.plates.is_empty() {
                let picker = plate_picker(plates.plates, plates.plate, comparing, plates.closes);
                panel = panel.push(picker);
            }
            if !plates.files.is_empty() {
                let picker = plate_picker(plates.files, plates.file, comparing, plates.closes);
                panel = panel.push(picker);
            }
        }
        if effective == PartsLayout::Plate
            && plate_ready
            && !(problems.is_empty() && too_tall.is_empty() && excess.is_none())
        {
            let lines = problem_lines(problems, too_tall, excess, unit);
            panel = panel.push(problem_list(lines));
        }
        if effective == PartsLayout::Exploded {
            panel = panel.push(explode_row(tools));
        }
        if groups.len() > 1 {
            panel = panel.push(part_list(tools, groups, effective));
        }
        if effective == PartsLayout::Plate && !plate_ready {
            panel = panel.push(plate_note());
        }
    }
    card(panel).into()
}

/// The overlay's card.
fn card<'a>(
    content: impl Into<Element<'a, Message>>,
) -> container::Container<'a, Message, cosmic::Theme> {
    container(content)
        .padding(10)
        .width(Length::Fixed(PANEL_WIDTH))
        .class(surface::card(Corner::S, Shadow::Overlay { radius: 6.0 }))
}

fn printer_rows(printer: &PrinterChoice) -> Element<'_, Message> {
    printer.rows(true).map(Message::Printer)
}

/// The printer alone, when there are no parts to list.
pub fn view_printer_card(printer: &PrinterChoice) -> Element<'_, Message> {
    card(printer_rows(printer)).into()
}

/// The header button: the layers glyph + semibold "Parts", the group
/// count when more than one group, and the chevron — the whole row
/// toggles `collapsed` (PartsOverlay.swift:57-77).
fn header(tools: &ViewerTools, groups: &[PartGroup]) -> Element<'static, Message> {
    let mut label = Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .push(icon(Symbol::SquareStack3dUp, 16.0, Tone::Primary, BACKDROP))
        .push(
            text(fl!("parti"))
                .size(typography::CALLOUT)
                .font(crate::typography::font(
                    cosmic::iced::font::Weight::Semibold,
                ))
                .class(Tone::Primary.text(BACKDROP)),
        );
    if groups.len() > 1 {
        label = label.push(count_badge(groups.len()));
    }
    label = label.push(icon(
        if tools.collapsed {
            Symbol::ChevronDown
        } else {
            Symbol::ChevronUp
        },
        14.0,
        Tone::Secondary,
        BACKDROP,
    ));
    let help = if tools.collapsed {
        fl!("mostra-le-parti")
    } else {
        fl!("nascondi-le-parti")
    };
    let header = button::borderless(label, Some(Message::TogglePartsCollapsed)).name(help.clone());
    button::with_help(header, help, cosmic::widget::tooltip::Position::Bottom)
}

/// The layout picker (PartsOverlay.swift:16-23): one segmented control
/// over the available layouts, disabled while animating or comparing.
fn layout_picker(
    tools: &ViewerTools,
    parts_count: usize,
    comparing: bool,
) -> Element<'static, Message> {
    let layouts = ViewerTools::available_layouts(parts_count);
    let selected = layouts.iter().position(|layout| *layout == tools.layout);
    let items = layouts
        .into_iter()
        .map(|layout| {
            (
                layout_label(layout),
                (!comparing).then_some(Message::SetLayout(layout)),
            )
        })
        .collect();
    tooltip(
        segmented(items, selected, Look::Filled, Size::Small, Length::Fill),
        text(fl!("vista-delle-parti")),
        cosmic::widget::tooltip::Position::Bottom,
    )
    .into()
}

/// One plate or plate-file picker, on the card's full width.
fn plate_picker(
    rows: Vec<(String, PlateChoice)>,
    selected: Option<usize>,
    disabled: bool,
    closes: u32,
) -> Element<'static, Message> {
    let (labels, choices): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let control = if disabled {
        let value = selected.and_then(|index| labels.get(index).cloned());
        picker::disabled(value.unwrap_or_default())
    } else {
        picker::tracked(
            labels,
            selected,
            move |index| Message::ChoosePlate(choices[index].clone()),
            Some(Message::PlateMenu(true)),
            Some(Message::PlateMenu(false)),
        )
    };
    // the menu's open state lives in its widget: moving the picker to the
    // other place in the row gives it a new one, and so closes it
    let gap = cosmic::widget::Space::new();
    let control = if closes.is_multiple_of(2) {
        Row::new().push(control).push(gap)
    } else {
        Row::new().push(gap).push(control)
    };
    // the picker is as wide as its widest row; it hugs the card's trailing
    // edge as a form row's does
    container(control)
        .width(Length::Fill)
        .align_x(Alignment::End)
        .height(Length::Fixed(ROW_HEIGHT))
        .into()
}

fn layout_label(layout: PartsLayout) -> String {
    match layout {
        PartsLayout::Assembled => fl!("montato"),
        PartsLayout::Exploded => fl!("esploso"),
        PartsLayout::Plate => fl!("piatto"),
    }
}

/// The explode-distance slider row, only in the effective Exploded
/// layout (PartsOverlay.swift:24-33): the inward-arrows glyph, the slider
/// over `EXPLODE_RANGE` (0 assembled … 2 fully spread), the outward
/// arrows.
fn explode_row(tools: &ViewerTools) -> Element<'static, Message> {
    let distance = small_slider(
        EXPLODE_RANGE,
        tools.explode_amount,
        Message::SetExplode,
        Length::Fill,
    );
    Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .push(icon(
            Symbol::ArrowDownRightAndArrowUpLeft,
            13.0,
            Tone::Secondary,
            BACKDROP,
        ))
        .push(with_rail_ends(
            tooltip(
                distance,
                text(fl!("distanza-tra-le-parti")),
                cosmic::widget::tooltip::Position::Bottom,
            ),
            Length::Fill,
        ))
        .push(icon(
            Symbol::ArrowUpLeftAndArrowDownRight,
            13.0,
            Tone::Secondary,
            BACKDROP,
        ))
        .into()
}

/// The scrollable group list (PartsOverlay.swift:79-89): one row per
/// group, capped at [`LIST_MAX_HEIGHT`].
fn part_list(
    tools: &ViewerTools,
    groups: &[PartGroup],
    effective: PartsLayout,
) -> Element<'static, Message> {
    let exploded = effective == PartsLayout::Exploded;
    let mut rows = Column::new().spacing(ROW_SPACING);
    for group in groups {
        rows = rows.push(group_row(tools, group, exploded));
    }
    cosmic::widget::scrollable::scrollable(rows.width(Length::Fill))
        .height(Length::Fixed(list_height(groups.len())))
        .width(Length::Fill)
        .into()
}

/// The list's height: every row plus the gaps between them, capped.
fn list_height(rows: usize) -> f32 {
    let rows = rows as f32;
    (rows * ROW_HEIGHT + (rows - 1.0).max(0.0) * ROW_SPACING).min(LIST_MAX_HEIGHT)
}

/// One group row (PartsOverlay.swift:91-135): color dot, name (dimmed
/// when hidden), `×N` for multi-member groups, then the attach button
/// (exploded layout only) and the show/hide button. The name cluster
/// reports [`Message::RowClicked`] on every press — the pane decodes the
/// double-click (`viewer_tools::is_double_click`) and isolates the group.
fn group_row(tools: &ViewerTools, group: &PartGroup, exploded: bool) -> Element<'static, Message> {
    let is_hidden = tools.hidden.contains(&group.name);
    let is_attached = tools.attached.contains(&group.name);
    let mut cluster = Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .push(color_dot(group.color, 9.0))
        .push(
            text(group.name.clone())
                .size(typography::CALLOUT)
                .wrapping(Wrapping::None)
                .ellipsize(cosmic::iced::core::text::Ellipsize::Middle(
                    cosmic::iced::core::text::EllipsizeHeightLimit::Lines(1),
                ))
                .class(if is_hidden {
                    Tone::Tertiary.text(BACKDROP)
                } else {
                    Tone::Primary.text(BACKDROP)
                }),
        );
    if group.members.len() > 1 {
        cluster = cluster.push(
            text(fl!("lld-3", count = group.members.len()))
                .size(typography::CAPTION)
                .class(Tone::Secondary.text(BACKDROP)),
        );
    }
    let name = group.name.clone();
    let mut row = Row::new()
        .spacing(6)
        .align_y(Alignment::Center)
        .height(Length::Fixed(ROW_HEIGHT))
        .push(
            mouse_area(
                container(cluster)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::RowClicked(name.clone())),
        );
    if exploded {
        row = row.push(button::icon(
            if is_attached {
                Symbol::Link
            } else {
                Symbol::LinkBadgePlus
            },
            16.0,
            if is_attached {
                Tone::Accent
            } else {
                Tone::Secondary
            },
            BACKDROP,
            if is_attached {
                fl!("separa-dal-resto")
            } else {
                fl!("tieni-unita-al-resto")
            },
            Some(Message::ToggleAttachedGroup(name.clone())),
        ));
    }
    // upstream's eye reads about half as dark as the link glyph beside it
    // (176 vs 129 on the card): SF's eye strokes are hairlines, so the
    // port's eye takes the tertiary ink to land at the same weight
    row = row.push(button::icon(
        if is_hidden {
            Symbol::EyeSlash
        } else {
            Symbol::Eye
        },
        18.0,
        Tone::Tertiary,
        BACKDROP,
        if is_hidden {
            fl!("mostra")
        } else {
            fl!("nascondi")
        },
        Some(Message::ToggleHiddenGroup(name)),
    ));
    row.into()
}

/// The caption count beside the header title (upstream
/// `.caption.monospacedDigit()`, secondary).
fn count_badge(count: usize) -> Text<'static> {
    text(count.to_string())
        .size(typography::CAPTION)
        .class(Tone::Secondary.text(BACKDROP))
}

/// The lines that name a plate's problems: [`PROBLEM_LINES`] of them, then
/// how many more there are.
pub fn problem_lines(
    problems: &[Problem],
    too_tall: &[TooTall],
    excess: Option<Excess>,
    unit: MeasurementUnit,
) -> Vec<String> {
    let length = |mm: f32| format_length(f64::from(mm), unit, true);
    let line = |problem: &Problem| match problem {
        Problem::OutsideBed { part, beyond, .. } => fl!(
            "plate-past-edge",
            part = part.as_str(),
            distance = length(beyond[0].max(beyond[1]))
        ),
        Problem::OffBed { part, bottom, .. } if *bottom > 0.0 => fl!(
            "plate-floats",
            part = part.as_str(),
            distance = length(*bottom)
        ),
        Problem::OffBed { part, bottom, .. } => fl!(
            "plate-sinks",
            part = part.as_str(),
            distance = length(-bottom)
        ),
        Problem::Overlap { parts, .. } => fl!(
            "plate-overlap",
            first = parts[0].as_str(),
            second = parts[1].as_str()
        ),
    };
    let tall = |tall: &TooTall| {
        fl!(
            "plate-too-tall",
            part = tall.part.as_str(),
            distance = length(tall.by)
        )
    };
    // the plate's colors head the list and are not among the counted
    let mut lines: Vec<String> = excess.iter().map(Excess::plate_line).collect();
    lines.extend(
        (too_tall.iter().map(tall))
            .chain(problems.iter().map(line))
            .take(PROBLEM_LINES),
    );
    let more = (problems.len() + too_tall.len()).saturating_sub(PROBLEM_LINES);
    if more > 0 {
        lines.push(fl!("plate-more-problems", count = more));
    }
    lines
}

fn problem_list(lines: Vec<String>) -> Element<'static, Message> {
    let text_column = lines
        .into_iter()
        .fold(Column::new().spacing(4), |column, line| {
            column.push(
                text(line)
                    .size(typography::CAPTION)
                    .class(Tone::Primary.text(BACKDROP))
                    .wrapping(Wrapping::Word)
                    .width(Length::Fill),
            )
        });
    Row::new()
        .spacing(6)
        .push(icon(
            Symbol::ExclamationmarkTriangleFill,
            13.0,
            Tone::Warning,
            BACKDROP,
        ))
        .push(text_column.width(Length::Fill))
        .into()
}

/// The plate note (PartsOverlay.swift:37-42): shown in the effective
/// Plate layout while the agent has produced no plate parts.
fn plate_note() -> Element<'static, Message> {
    text(fl!(
        "l-agente-non-ha-ancora-preparato-il-piatto-di-stampa-le-parti-sono-affiancate-senza-ruotarle-chiedi-di-prepararlo-nella-chat"
    ))
    .size(typography::CAPTION)
    .class(Tone::Secondary.text(BACKDROP))
    .wrapping(Wrapping::Word)
    .width(Length::Fill)
    .into()
}

// ─── measurement badge (ModelPane.swift:163-179) ───────────────────────────

/// The badge's text: with two points `total · ΔX dx · ΔY dy · ΔZ dz`
/// (Δ a literal glyph, matching upstream's badge), every term through
/// [`format_length`] WITH its unit symbol; otherwise the next-step prompt.
pub fn badge_text(points: &[[f32; 3]], unit: MeasurementUnit) -> String {
    match points.len() {
        0 => fl!("fai-clic-su-un-punto-del-modello"),
        1 => fl!("fai-clic-sul-secondo-punto"),
        _ => {
            // delta = abs(p1 - p0) per MODEL component; the total is the
            // delta's length (simd_length(abs(delta)) == simd_length(delta))
            let (p0, p1) = (points[0], points[1]);
            let delta = [
                (p1[0] - p0[0]).abs(),
                (p1[1] - p0[1]).abs(),
                (p1[2] - p0[2]).abs(),
            ];
            let total = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
            fl!(
                "x-y-z",
                total = format_length(total as f64, unit, true),
                dx = format_length(delta[0] as f64, unit, true),
                dy = format_length(delta[1] as f64, unit, true),
                dz = format_length(delta[2] as f64, unit, true),
            )
        }
    }
}

/// The floating measurement badge: a material capsule with the two-point
/// measurement in monospace (upstream `.fontDesign(.monospaced)`, on the
/// measurement arm only) or the next-step prompt, at `.callout` (12).
pub fn view_measure_badge(points: &[[f32; 3]], unit: MeasurementUnit) -> Element<'static, Message> {
    let body = text(badge_text(points, unit))
        .size(12)
        .class(Tone::Primary.text(BACKDROP));
    let body = if points.len() == 2 {
        body.font(cosmic::font::mono())
    } else {
        body
    };
    container(body)
        .padding([5.0, 10.0])
        .class(surface::material_fill(Corner::Capsule))
        .into()
}

/// A short notice over the canvas, in the measure badge's capsule.
pub fn view_notice(message: String) -> Element<'static, Message> {
    container(text(message).size(12).class(Tone::Primary.text(BACKDROP)))
        .padding([5.0, 10.0])
        .class(surface::material_fill(Corner::Capsule))
        .into()
}

// ─── section controls (ModelPane.swift:181-200) ────────────────────────────

/// The bottom-center section capsule: the X/Y/Z segmented picker
/// (`.fixedSize()`) and the position slider over
/// `section::SLIDER_MIN..=SLIDER_MAX`, width 220, 10 apart, in a material capsule
/// padded 12 × 6.
pub fn view_section_controls(tools: &ViewerTools) -> Element<'static, Message> {
    let selected = section::ALL
        .iter()
        .position(|axis| *axis == tools.section_axis);
    let axes = segmented(
        section::ALL
            .iter()
            .map(|axis| {
                (
                    axis.title().to_string(),
                    Some(Message::SetSectionAxis(*axis)),
                )
            })
            .collect(),
        selected,
        Look::Tinted,
        Size::Small,
        Length::Shrink,
    );
    let width = Length::Fixed(220.0);
    let position = small_slider(
        section::SLIDER_MIN..=section::SLIDER_MAX,
        tools.section_position,
        Message::SetSectionPosition,
        width,
    );
    let row = Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(axes)
        .push(with_rail_ends(
            tooltip(
                position,
                text(fl!("posizione-della-sezione")),
                cosmic::widget::tooltip::Position::Top,
            ),
            width,
        ));
    container(row.padding([6.0, 12.0]))
        .class(surface::material_fill(Corner::Capsule))
        .into()
}

// ─── color dot ─────────────────────────────────────────────────────────────

/// A `size`-pixel color swatch with a hairline separator ring (upstream's
/// stroked circles); `None` falls back to the dimmed secondary fill
/// (PartsOverlay.swift:95-98).
pub(crate) fn color_dot(color: Option<[u8; 3]>, size: f32) -> Element<'static, Message> {
    container(
        Space::new()
            .width(Length::Fixed(size))
            .height(Length::Fixed(size)),
    )
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .class(dot_style(
        color.map(|c| Color::from_rgb8(c[0], c[1], c[2])),
        size,
    ))
    .into()
}

fn dot_style(fill: Option<Color>, size: f32) -> cosmic::theme::Container<'static> {
    cosmic::theme::Container::custom(move |theme| {
        let fill = fill.unwrap_or_else(|| wash(theme, 0.4));
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                color: Tone::Separator.color(theme, BACKDROP),
                width: 1.0,
                radius: (size / 2.0).into(),
            },
            ..Default::default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list is sized to exactly its rows and gaps, capped at the
    /// upstream maximum (PartsOverlay.swift:87).
    #[test]
    fn list_height_fits_rows_and_caps() {
        assert_eq!(list_height(1), ROW_HEIGHT);
        assert_eq!(list_height(2), 2.0 * ROW_HEIGHT + ROW_SPACING);
        assert_eq!(list_height(100), LIST_MAX_HEIGHT);
    }

    #[test]
    fn too_many_colors_are_the_first_line() {
        let _lang = crate::localize::pin_en();
        let excess = Excess {
            needed: 6,
            loads: 4,
        };
        let lines = problem_lines(&[], &[], Some(excess), MeasurementUnit::Millimeters);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains('6') && lines[0].contains('4'),
            "{lines:?}"
        );
    }

    /// A press on a plate picker opens its menu; after a close from outside
    /// the same place holds a closed one.
    #[test]
    fn a_plate_menu_closed_from_outside_is_drawn_closed() {
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::Tree;
        use cosmic::iced::advanced::{Layout, Shell, clipboard, layout, mouse};
        use cosmic::iced::{Event, Point, Rectangle, Size, Vector};

        let renderer = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(<cosmic::Renderer as Headless>::new(
                cosmic::font::default(),
                14.0.into(),
                Some("tiny-skia"),
            ))
            .expect("the software renderer");
        let rows = || {
            vec![(
                "Plate 1".to_string(),
                PlateChoice {
                    path: "a.3mf".into(),
                    plate: 0,
                },
            )]
        };
        let limits = layout::Limits::new(Size::ZERO, Size::new(200.0, 100.0));
        let bounds = Rectangle::with_size(Size::new(200.0, 100.0));
        let mut tree = Tree::empty();
        // draw the picker after `closes` closes, press it or not, and say
        // whether its menu is up
        let mut drawn = |closes: u32, press: bool| {
            let mut view = plate_picker(rows(), Some(0), false, closes);
            view.as_widget_mut().diff(&mut tree);
            let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let layout = Layout::new(&node);
            if press {
                let mut messages = Vec::new();
                let mut shell = Shell::new(&mut messages);
                view.as_widget_mut().update(
                    &mut tree,
                    &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    layout,
                    mouse::Cursor::Available(Point::new(190.0, 10.0)),
                    &renderer,
                    &mut clipboard::Null,
                    &mut shell,
                    &bounds,
                );
            }
            view.as_widget_mut()
                .overlay(&mut tree, layout, &renderer, &bounds, Vector::ZERO)
                .is_some()
        };
        assert!(drawn(0, true), "the press opens the menu");
        assert!(drawn(0, false), "and it stays open");
        assert!(!drawn(1, false));
        assert!(drawn(1, true));
        assert!(!drawn(2, false));
    }

    #[test]
    fn problems_read_in_the_users_unit_three_at_most() {
        let _lang = crate::localize::pin_en();
        let off = |part: &str, bottom| Problem::OffBed {
            plate: 0,
            part: part.into(),
            bottom,
        };
        let problems = [
            Problem::OutsideBed {
                plate: 0,
                part: "lid".into(),
                beyond: [2.0, 25.4],
            },
            off("base", 25.4),
            off("pin", -50.8),
            Problem::Overlap {
                plate: 0,
                parts: ["a".into(), "b".into()],
                size: [1.0, 1.0],
            },
            off("c", 1.0),
        ];
        let lines = |problems| {
            problem_lines(problems, &[], None, MeasurementUnit::Inches)
                .into_iter()
                // the isolation marks fluent puts around each argument
                .map(|line| line.replace(['\u{2068}', '\u{2069}'], ""))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lines(&problems[..]),
            [
                "lid is 1.00 in past the edge of the bed",
                "base floats 1.00 in above the bed",
                "pin sinks 2.00 in into the bed",
                "and 2 more",
            ]
        );
        assert_eq!(lines(&problems[3..4]), ["a and b overlap"]);
        let tall = [TooTall {
            part: "mast".into(),
            by: 25.4,
        }];
        let both: Vec<String> = problem_lines(&problems[..], &tall, None, MeasurementUnit::Inches)
            .into_iter()
            .map(|line| line.replace(['\u{2068}', '\u{2069}'], ""))
            .collect();
        assert_eq!(both[0], "mast is 1.00 in too tall for the printer");
        assert_eq!(both[3], "and 3 more");
    }
}
