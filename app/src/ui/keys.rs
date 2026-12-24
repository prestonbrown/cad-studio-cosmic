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

/// `content` as a sheet covers it while `on`: still drawn, laid out and
/// scrolled, with no key presses, no open menu and nothing that Tab can reach.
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

impl<M> Keys<'_, M> {
    /// Close the content's open menu; `false` when none is. A pick list closes
    /// on a press that its menu did not take, wherever the pointer is, and
    /// with no pointer the press reaches nothing else.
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
        let open = content
            .overlay(tree, layout, renderer, viewport, Vector::ZERO)
            .is_some();
        if open {
            // through a shell of its own: taking the press is not taking the
            // event that led to it
            let mut messages = Vec::new();
            content.update(
                tree,
                &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                layout,
                mouse::Cursor::Unavailable,
                renderer,
                clipboard,
                &mut Shell::new(&mut messages),
                viewport,
            );
            for message in messages {
                shell.publish(message);
            }
            shell.request_redraw();
        }
        open
    }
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
        cursor: mouse::Cursor,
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
                if matches!(event, Event::Keyboard(_)) {
                    return;
                }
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
    use crate::ui::{Backdrop, picker};
    use cosmic::iced::Point;
    use cosmic::iced::advanced::widget::operation::focusable::focus;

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
}
