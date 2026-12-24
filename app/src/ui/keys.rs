//! Who gets the keys: what a sheet covers gets none (its shade takes only the
//! pointer), and an open menu gets Escape before the window does.

use std::any::Any;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::widget::operation::{Focusable, Scrollable, TextInput};
use cosmic::iced::advanced::widget::{Operation, Tree, tree};
use cosmic::iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, mouse, window};
use cosmic::widget::Id;

/// `content` as a sheet covers it while `on`: still drawn and laid out, with
/// no pointer, no key presses, no open menu and nothing that Tab can reach.
/// Its widgets keep their state (a list its scroll position) as `on` changes.
pub fn covered<'a, M: 'a>(content: Element<'a, M>, on: bool) -> Element<'a, M> {
    let rule = if on { Rule::Covered } else { Rule::Open };
    Element::new(Keys { content, rule })
}

/// A pick list whose open menu closes on Escape. The press goes no further, so
/// it does not also do what Escape does in the window.
pub fn menu<'a, M: 'a>(list: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Keys {
        content: list.into(),
        rule: Rule::Menu,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Open,
    Covered,
    Menu,
}

/// Hands an operation on, except that a focusable widget only loses its focus.
struct NoFocus<'a>(&'a mut dyn Operation);

impl Operation for NoFocus<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        self.0.traverse(&mut |inner| operate(&mut NoFocus(inner)));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.0.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        self.0
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        state.unfocus();
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.0.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.0.custom(id, bounds, state);
    }

    fn set_window_id(&mut self, id: window::Id) {
        self.0.set_window_id(id);
    }

    fn pre_operation(&mut self, id: Option<&Id>) {
        self.0.pre_operation(id);
    }
}

struct Keys<'a, M> {
    content: Element<'a, M>,
    rule: Rule,
}

/// More levels than any menu here has.
const MENU_LEVELS: usize = 4;

impl<M> Keys<'_, M> {
    /// Close what the content has open over the window; `false` when nothing
    /// was, or it stays open. A pick list closes on a press that its menu did
    /// not take, wherever the pointer is, and with no pointer the press
    /// reaches nothing else. A menu bar closes a level at a time on Escape.
    #[allow(clippy::too_many_arguments)]
    fn close_menu(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) -> bool {
        let content = self.content.as_widget_mut();
        let open = |content: &mut dyn Widget<M, cosmic::Theme, cosmic::Renderer>,
                    tree: &mut Tree| {
            content
                .overlay(tree, layout, renderer, viewport, Vector::ZERO)
                .is_some()
        };
        if !open(content, tree) {
            return false;
        }
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        // through a shell of its own: taking these is not taking the event
        // that led to them
        let mut messages = Vec::new();
        for event in std::iter::once(press).chain(std::iter::repeat_n(escape(), MENU_LEVELS)) {
            content.update(
                tree,
                &event,
                layout,
                mouse::Cursor::Unavailable,
                renderer,
                clipboard,
                &mut Shell::new(&mut messages),
                viewport,
            );
            if !open(content, tree) {
                break;
            }
        }
        for message in messages {
            shell.publish(message);
        }
        // only for a change to show: a redraw is an event too, and asking for
        // one each time would never end
        let closed = !open(content, tree);
        if closed {
            shell.request_redraw();
        }
        closed
    }
}

/// An Escape press.
pub(super) fn escape() -> Event {
    let key = Key::Named(Named::Escape);
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    })
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Keys<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        let content = self.content.as_widget_mut();
        if self.rule == Rule::Covered {
            content.operate(tree, layout, renderer, &mut NoFocus(operation));
        } else {
            content.operate(tree, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        mut cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let escape = matches!(
            event,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                ..
            })
        );
        match self.rule {
            Rule::Covered => {
                self.close_menu(tree, layout, renderer, clipboard, shell, viewport);
                // a modifier let go under the sheet is not still held after it
                let typed = match event {
                    Event::Keyboard(event) => {
                        !matches!(event, keyboard::Event::ModifiersChanged(_))
                    }
                    Event::InputMethod(_) => true,
                    _ => false,
                };
                if typed {
                    return;
                }
                // the pointer is over the sheet's shade, not over this
                cursor = mouse::Cursor::Unavailable;
            }
            Rule::Menu if escape => {
                if self.close_menu(tree, layout, renderer, clipboard, shell, viewport) {
                    shell.capture_event();
                    return;
                }
            }
            Rule::Menu | Rule::Open => {}
        }
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        if self.rule == Rule::Covered {
            return None;
        }
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        rectangles: &mut DndDestinationRectangles,
    ) {
        self.content
            .as_widget()
            .drag_destinations(state, layout, renderer, rectangles);
    }

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::drawn::Drawn;
    use crate::ui::{Backdrop, button, picker};
    use cosmic::iced::Point;
    use cosmic::iced::advanced::widget::operation::focusable::focus;
    use cosmic::iced::core::input_method;
    use cosmic::widget::{Space, menu, tooltip::Position};
    use std::collections::HashMap;

    struct Field(bool);

    impl Focusable for Field {
        fn is_focused(&self) -> bool {
            self.0
        }
        fn focus(&mut self) {
            self.0 = true;
        }
        fn unfocus(&mut self) {
            self.0 = false;
        }
    }

    #[test]
    fn a_covered_field_loses_its_focus_and_cannot_be_given_it() {
        let id = Id::new("field");
        for before in [true, false] {
            let mut field = Field(before);
            let mut asked = focus::<()>(id.clone());
            NoFocus(&mut asked).focusable(Some(&id), Rectangle::default(), &mut field);
            assert!(!field.0);
            asked.focusable(Some(&id), Rectangle::default(), &mut field);
            assert!(field.0, "the same request works on what is not covered");
        }
    }

    /// The form's value picker and the pull-down.
    fn menus() -> [Element<'static, usize>; 2] {
        let rows = || vec!["one".to_string(), "two".to_string()];
        [
            picker::picker(rows(), Some(0), |index| index),
            picker::pulldown(rows(), "one".into(), 12.0, 12.0, Backdrop::Plain, |index| {
                index
            }),
        ]
    }

    #[test]
    fn escape_closes_an_open_menu_and_is_then_the_windows() {
        for kind in 0..2 {
            let view = || {
                let [picker, pulldown] = menus();
                if kind == 0 { picker } else { pulldown }
            };
            let mut drawn = Drawn::new(Size::new(200.0, 40.0));
            assert!(!drawn.escape(view()).captured, "closed, menu {kind}");
            drawn.press(view(), Point::new(5.0, 5.0));
            assert!(drawn.floats(view()), "open, menu {kind}");
            let escape = drawn.escape(view());
            assert!(escape.captured && escape.messages.is_empty());
            assert!(!drawn.floats(view()), "closed again, menu {kind}");
            assert!(!drawn.escape(view()).captured, "menu {kind}");
        }
    }

    #[test]
    fn a_sheet_closes_the_menu_it_covers_and_takes_its_keys() {
        let view = |on| {
            let [picker, _] = menus();
            covered(picker, on)
        };
        let mut drawn = Drawn::new(Size::new(200.0, 40.0));
        drawn.press(view(false), Point::new(5.0, 5.0));
        assert!(drawn.floats(view(false)));
        assert!(!drawn.floats(view(true)), "not over the sheet");
        assert!(!drawn.escape(view(true)).captured, "the sheet's own key");
        assert!(!drawn.floats(view(false)), "nor back after it");
    }

    #[test]
    fn a_sheet_closes_an_open_menu_bar_and_then_leaves_the_window_at_rest() {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        struct Pick;
        impl menu::action::MenuAction for Pick {
            type Message = ();
            fn message(&self) {}
        }
        let view = |on| {
            let binds = HashMap::new();
            let items = vec![menu::Item::Button("Open", None, Pick)];
            let file = menu::Tree::with_children(
                Element::from(menu::root("File")),
                menu::items(&binds, items),
            );
            covered(Element::from(menu::bar(vec![file])), on)
        };
        let mut drawn = Drawn::new(Size::new(300.0, 200.0));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        drawn.event(view(false), release, Point::new(10.0, 10.0));
        assert!(drawn.floats(view(false)), "the File menu is up");
        let moved = || Event::Mouse(mouse::Event::CursorLeft);
        let first = drawn.event(view(true), moved(), Point::ORIGIN);
        assert!(first.redraw, "drawn closed");
        assert!(!drawn.event(view(true), moved(), Point::ORIGIN).redraw);
        assert!(!drawn.floats(view(false)), "closed for good");
    }

    #[test]
    fn a_tooltip_does_not_come_up_under_a_sheet() {
        let view = |on| {
            let help = button::with_help(
                Space::new().width(100.0).height(40.0),
                "help".into(),
                Position::Bottom,
            );
            covered::<()>(help, on)
        };
        let at = Point::new(20.0, 20.0);
        let moved = || Event::Mouse(mouse::Event::CursorMoved { position: at });
        let mut drawn = Drawn::new(Size::new(200.0, 100.0));
        drawn.event(view(false), moved(), at);
        assert!(drawn.floats(view(false)));
        drawn.event(view(true), moved(), at);
        assert!(!drawn.floats(view(false)));
        assert!(!drawn.event(view(true), moved(), at).redraw);
    }

    /// What reaches a covered widget, by the events it reports.
    #[test]
    fn a_covered_widget_hears_modifiers_but_no_typing() {
        struct Heard;
        impl Widget<Event, cosmic::Theme, cosmic::Renderer> for Heard {
            fn size(&self) -> Size<Length> {
                Size::new(Length::Fill, Length::Fill)
            }
            fn layout(
                &mut self,
                _: &mut Tree,
                _: &cosmic::Renderer,
                limits: &layout::Limits,
            ) -> layout::Node {
                layout::Node::new(limits.max())
            }
            fn draw(
                &self,
                _: &Tree,
                _: &mut cosmic::Renderer,
                _: &cosmic::Theme,
                _: &renderer::Style,
                _: Layout<'_>,
                _: mouse::Cursor,
                _: &Rectangle,
            ) {
            }
            fn update(
                &mut self,
                _: &mut Tree,
                event: &Event,
                _: Layout<'_>,
                _: mouse::Cursor,
                _: &cosmic::Renderer,
                _: &mut dyn Clipboard,
                shell: &mut Shell<'_, Event>,
                _: &Rectangle,
            ) {
                shell.publish(event.clone());
            }
        }
        let mut drawn = Drawn::new(Size::new(10.0, 10.0));
        let mut heard = |event: Event, on| {
            let view = covered(Element::new(Heard), on);
            !drawn.event(view, event, Point::ORIGIN).messages.is_empty()
        };
        let released = keyboard::Event::ModifiersChanged(keyboard::Modifiers::empty());
        let dictated = input_method::Event::Commit("text".into());
        for (event, under_a_sheet) in [
            (Event::Keyboard(released), true),
            (Event::InputMethod(dictated), false),
            (escape(), false),
        ] {
            assert!(heard(event.clone(), false));
            assert_eq!(heard(event.clone(), true), under_a_sheet, "{event:?}");
        }
    }
}
