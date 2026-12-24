//! Tests only: a view laid out by the software renderer and driven by events.

use cosmic::Element;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::widget::operation::Scrollable;
use cosmic::iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
use cosmic::iced::advanced::widget::{Operation, Tree};
use cosmic::iced::advanced::{Layout, Shell, clipboard, layout};
use cosmic::iced::event::Status;
use cosmic::iced::window::RedrawRequest;
use cosmic::iced::{Event, Point, Rectangle, Size, Vector, mouse};
use cosmic::widget::Id;

/// The widget state of a view across its redraws.
pub struct Drawn {
    tree: Tree,
    renderer: cosmic::Renderer,
    size: Size,
}

/// What one event did.
pub struct Outcome<M> {
    pub messages: Vec<M>,
    /// A widget took the event, so the window's shortcuts do not get it.
    pub captured: bool,
    /// A widget asked for another frame.
    pub redraw: bool,
}

impl Drawn {
    pub fn new(size: Size) -> Drawn {
        let renderer = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(<cosmic::Renderer as Headless>::new(
                cosmic::font::default(),
                14.0.into(),
                Some("tiny-skia"),
            ))
            .expect("the software renderer");
        Drawn {
            tree: Tree::empty(),
            renderer,
            size,
        }
    }

    fn lay_out<M>(&mut self, view: &mut Element<'_, M>) -> layout::Node {
        self.tree.diff(view.as_widget_mut());
        let limits = layout::Limits::new(Size::ZERO, self.size);
        view.as_widget_mut()
            .layout(&mut self.tree, &self.renderer, &limits)
    }

    /// Draw `view` and send it `event`, with the pointer at `at`.
    pub fn event<M>(&mut self, mut view: Element<'_, M>, event: Event, at: Point) -> Outcome<M> {
        let node = self.lay_out(&mut view);
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        view.as_widget_mut().update(
            &mut self.tree,
            &event,
            Layout::new(&node),
            mouse::Cursor::Available(at),
            &self.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(self.size),
        );
        let captured = shell.event_status() == Status::Captured;
        let redraw = shell.redraw_request() != RedrawRequest::Wait;
        Outcome {
            messages,
            captured,
            redraw,
        }
    }

    pub fn press<M>(&mut self, view: Element<'_, M>, at: Point) -> Outcome<M> {
        let press = mouse::Event::ButtonPressed(mouse::Button::Left);
        self.event(view, Event::Mouse(press), at)
    }

    pub fn escape<M>(&mut self, view: Element<'_, M>) -> Outcome<M> {
        self.event(view, super::keys::escape(), Point::ORIGIN)
    }

    /// Whether a menu or a tooltip floats over `view`.
    pub fn floats<M>(&mut self, mut view: Element<'_, M>) -> bool {
        let node = self.lay_out(&mut view);
        view.as_widget_mut()
            .overlay(
                &mut self.tree,
                Layout::new(&node),
                &self.renderer,
                &Rectangle::with_size(self.size),
                Vector::ZERO,
            )
            .is_some()
    }

    fn operate<M>(&mut self, mut view: Element<'_, M>, operation: &mut dyn Operation) {
        let node = self.lay_out(&mut view);
        view.as_widget_mut().operate(
            &mut self.tree,
            Layout::new(&node),
            &self.renderer,
            operation,
        );
    }

    /// Scroll the scrollable `id` down to `y`.
    pub fn scroll_to<M>(&mut self, view: Element<'_, M>, id: Id, y: f32) {
        let offset = AbsoluteOffset {
            x: None,
            y: Some(y),
        };
        self.operate(view, &mut scroll_to::<()>(id, offset));
    }

    /// How far the scrollable `id` is scrolled down.
    pub fn scrolled<M>(&mut self, view: Element<'_, M>, id: Id) -> f32 {
        let mut offset = Offset(id, None);
        self.operate(view, &mut offset);
        offset.1.expect("a scrollable with this id")
    }
}

struct Offset(Id, Option<f32>);

impl Operation for Offset {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        _bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.0) {
            self.1 = Some(translation.y);
        }
    }
}
