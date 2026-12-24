//! A grouped Form's `Picker` (macOS's menu-style pop-up in a form row):
//! the selected value in primary text, then the up/down chevron
//! (`chevron.up.chevron.down`) in a small rounded box, hugging the row's
//! trailing edge. A press opens the option list.
//!
//! Geometry off upstream (shots/upstream/settings-general.png, 1x): the
//! chevron box 16 x 16, 6 px after the value, filled one step darker than
//! the form box; the chevrons about 9 px tall.
//!
//! libcosmic's dropdown draws a fixed `pan-down-symbolic` glyph from the
//! icon theme (src/widget/dropdown/widget.rs:420 at the pinned rev), so
//! the picker is iced's `pick_list` with its handle hidden and its own
//! text left empty: the list keeps the hit area (as wide as the widest
//! option) and the option menu, and the face drawn over it, right-aligned,
//! shows the value and the chevron box.

use cosmic::Element;
use cosmic::iced::widget::Stack;
use cosmic::iced::widget::pick_list::{Handle, PickList};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::tooltip::Position;
use cosmic::widget::{Row, Space, container, text};

use super::button;
use super::icon::{self, Symbol};
use super::surface::{self, Corner};
use super::tone::{Backdrop, Tone};
use crate::typography;

/// The chevron box's side.
const BOX: f32 = 16.0;
/// The chevron symbol's height (its drawing fills about 9 px of it).
const GLYPH: f32 = BOX;
/// Between the value and the chevron box.
const GAP: f32 = 6.0;
/// The chevron box fill against [`Tone::Quaternary`] (upstream's box
/// reads 13 levels under the 232 form box).
const BOX_FILL: f32 = 0.7;

/// A form picker over `options`, showing `selected`; `on_select` gets the
/// chosen option's index.
pub fn picker<'a, M: Clone + 'a>(
    options: Vec<String>,
    selected: Option<usize>,
    on_select: impl Fn(usize) -> M + 'a,
) -> Element<'a, M> {
    list(options, selected, on_select, None, None).into()
}

/// Whether a picker's menu is up, as its host knows it. The widget keeps the
/// open state to itself and has no way to be told to close, and the window
/// gets Escape whether or not a menu is open: a host that wants Escape to
/// close the menu keeps one of these and draws the picker with [`tracked`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Menu {
    open: bool,
    /// How often it was closed from outside; a change gives the picker a new
    /// widget, which starts closed.
    closes: u32,
}

impl Menu {
    pub fn is_open(self) -> bool {
        self.open
    }

    /// The menu opened or closed by itself, a choice included.
    pub fn toggled(&mut self, open: bool) {
        self.open = open;
    }

    /// Close an open menu; `false` when none is.
    pub fn close(&mut self) -> bool {
        let open = std::mem::take(&mut self.open);
        if open {
            self.closes += 1;
        }
        open
    }

    /// A menu whose picker is no longer drawn went with it.
    pub fn keep(&mut self, drawn: bool) {
        self.open &= drawn;
    }
}

/// A [`picker`] whose host follows its menu: `toggled` is sent as it opens
/// and as it is closed without a choice, and `menu.close()` closes it. `help`
/// is its tooltip, kept off while the menu is up.
pub fn tracked<'a, M: Clone + 'a>(
    options: Vec<String>,
    selected: Option<usize>,
    on_select: impl Fn(usize) -> M + 'a,
    menu: Menu,
    toggled: impl Fn(bool) -> M,
    help: Option<String>,
) -> Element<'a, M> {
    let opened = Some(toggled(true));
    let mut control = list(options, selected, on_select, opened, Some(toggled(false)));
    if let Some(help) = help {
        // a layer of its own: taking the tooltip away leaves the list's
        // widget, and with it the open menu, as it is
        let area = Space::new().width(Length::Fill).height(Length::Fill);
        control = control.push(if menu.open {
            area.into()
        } else {
            button::with_help(area, help, Position::Bottom)
        });
    }
    // the menu's open state lives in the list's widget: moving the picker to
    // the other place in the row gives it a new one, and so closes it
    let gap = Space::new();
    if menu.closes.is_multiple_of(2) {
        Row::new().push(control).push(gap).into()
    } else {
        Row::new().push(gap).push(control).into()
    }
}

fn list<'a, M: Clone + 'a>(
    options: Vec<String>,
    selected: Option<usize>,
    on_select: impl Fn(usize) -> M + 'a,
    opened: Option<M>,
    closed: Option<M>,
) -> Stack<'a, M, cosmic::Theme> {
    let value = selected
        .and_then(|index| options.get(index))
        .cloned()
        .unwrap_or_default();
    let choices = Choice::list(options);
    // the list's selection is the current option with an empty label: it
    // equals that option (choices compare by index), so the open menu
    // starts on it highlighted, while the list's own face draws nothing
    // under the right-aligned one (the pinned theme's pick_list class is
    // `()`, src/theme/style/iced.rs:827, so no style can hide the label)
    let current = selected.map(Choice::marker);
    let mut list = PickList::new(choices, current, move |chosen: Choice| {
        on_select(chosen.index)
    })
    .placeholder("")
    .text_size(typography::BODY)
    // the list reserves one text size for its own (hidden) handle
    .padding([0.0, GAP + BOX - typography::BODY, 0.0, 0.0])
    .handle(Handle::None);
    if let Some(opened) = opened {
        list = list.on_open(opened);
    }
    if let Some(closed) = closed {
        list = list.on_close(closed);
    }
    cosmic::iced::widget::stack![
        list,
        container(face(value, Tone::Primary))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::Center),
    ]
}

/// A picker that cannot be opened: its value in the disabled ink.
pub fn disabled<'a, M: 'a>(value: String) -> Element<'a, M> {
    container(face(value, Tone::Tertiary))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .into()
}

/// The value and the chevron box, at the trailing edge; a value too long for
/// the room loses its middle.
pub(crate) fn face<'a, M: 'a>(value: String, tone: Tone) -> Row<'a, M, cosmic::Theme> {
    Row::new()
        .spacing(GAP)
        .align_y(Alignment::Center)
        .push(
            text(value)
                .size(typography::BODY)
                .width(Length::Fill)
                .align_x(Alignment::End)
                .wrapping(Wrapping::None)
                .ellipsize(cosmic::iced::core::text::Ellipsize::Middle(
                    cosmic::iced::core::text::EllipsizeHeightLimit::Lines(1),
                ))
                .class(tone.text(Backdrop::Plain)),
        )
        .push(chevron_box())
}

/// A borderless pull-down (`.menuStyle(.borderlessButton)`): `label` at
/// `size` followed by a `chevron` px `chevron.down`, opening `items`;
/// `on_select` gets the chosen item's index. The label is the list's
/// placeholder, so the closed face can read differently from the items
/// (the schematic's "n/N · title" over "n. title" entries, the motion
/// capsule's speed over its checked speed list). The list is as wide as
/// its widest entry or the label; the chevron, drawn over it and taking no
/// input, follows the label ([`chevron_offset`]).
pub fn pulldown<'a, M: Clone + 'a>(
    items: Vec<String>,
    label: String,
    size: f32,
    chevron: f32,
    backdrop: Backdrop,
    on_select: impl Fn(usize) -> M + 'a,
) -> Element<'a, M> {
    let offset = chevron_offset(&items, &label, size);
    let choices = Choice::list(items);
    let list = PickList::new(choices, None::<Choice>, move |chosen: Choice| {
        on_select(chosen.index)
    })
    .placeholder(label)
    .text_size(size)
    // the list reserves one text size for its own (hidden) handle
    .padding([0.0, chevron + 2.0 - size, 0.0, PULLDOWN_LEAD])
    .handle(Handle::None);
    let glyph = icon::icon(Symbol::ChevronDown, chevron, Tone::Primary, backdrop);
    let face = match offset {
        Some(offset) => container(glyph)
            .padding([0.0, 0.0, 0.0, offset])
            .align_x(Alignment::Start),
        None => container(glyph).align_x(Alignment::End),
    };
    cosmic::iced::widget::stack![
        list,
        face.width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center),
    ]
    .into()
}

/// The pull-down list's leading padding before its label.
const PULLDOWN_LEAD: f32 = 4.0;

/// Where the pull-down's chevron starts: `None` (the list's trailing
/// edge, exact) when the label is the list's widest text, else just past
/// the label's estimated advance, since an entry wider than the label
/// stretches the list beyond it.
fn chevron_offset(items: &[String], label: &str, size: f32) -> Option<f32> {
    let chars = |text: &str| text.chars().count();
    let widest = items.iter().map(|item| chars(item)).max().unwrap_or(0);
    (widest > chars(label)).then(|| {
        PULLDOWN_LEAD + typography::estimated_width(label, size, typography::Advance::Digits) + 2.0
    })
}

/// One option: its label, shown in the list, and its index, which the
/// selection reports (so a label never has to be looked up again). Two
/// choices are the same option when their indices match.
#[derive(Debug, Clone)]
struct Choice {
    index: usize,
    label: String,
}

impl Choice {
    /// One choice per label, indexed in order.
    fn list(labels: Vec<String>) -> Vec<Self> {
        labels
            .into_iter()
            .enumerate()
            .map(|(index, label)| Self { index, label })
            .collect()
    }

    /// The option at `index` with no label: the list's selection, which
    /// marks that option in the menu and draws nothing in the face.
    fn marker(index: usize) -> Self {
        Self {
            index,
            label: String::new(),
        }
    }
}

impl PartialEq for Choice {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// The rounded box holding the up/down chevron.
fn chevron_box<'a, M: 'a>() -> Element<'a, M> {
    container(icon::icon(
        Symbol::ChevronUpChevronDown,
        GLYPH,
        Tone::Primary,
        Backdrop::Plain,
    ))
    .width(Length::Fixed(BOX))
    .height(Length::Fixed(BOX))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .class(surface::fill(Tone::Quaternary, BOX_FILL, Corner::Xs, None))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chevron rides the trailing edge while the label is the widest
    /// text, and follows the label once an entry is wider.
    #[test]
    fn the_chevron_follows_a_label_narrower_than_the_list() {
        let pages = vec!["1. Assembly".to_string(), "2. Base".to_string()];
        assert_eq!(chevron_offset(&pages, "1/2 · Assembly", 11.0), None);
        let speeds = vec![
            "✓\u{2002}1×".to_string(),
            "\u{2002}\u{2002}Loop".to_string(),
        ];
        let offset = chevron_offset(&speeds, "1×", 12.0).unwrap();
        assert!((offset - (PULLDOWN_LEAD + 2.0 * 12.0 * 0.57 + 2.0)).abs() < 1e-4);
    }

    #[test]
    fn a_choice_shows_its_label_and_keeps_its_index() {
        let choice = Choice {
            index: 2,
            label: "Deutsch".to_string(),
        };
        assert_eq!(choice.to_string(), "Deutsch");
        assert_eq!(choice.index, 2);
    }

    /// The selection marker is the current option (the menu opens on it)
    /// and shows no label (the list's face stays blank under the value).
    #[test]
    fn the_marker_is_its_option_without_a_label() {
        let option = Choice {
            index: 1,
            label: "English".to_string(),
        };
        let marker = Choice::marker(1);
        assert_eq!(marker, option);
        assert_ne!(Choice::marker(0), option);
        assert_eq!(marker.to_string(), "");
        let options = [Choice::marker(0), option.clone(), Choice::marker(2)].map(|c| Choice {
            label: format!("o{}", c.index),
            ..c
        });
        assert_eq!(options.iter().position(|o| *o == marker), Some(1));
    }
}
