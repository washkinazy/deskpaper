use iced::{
    Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector,
    advanced::{
        Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer,
        widget::{Operation, Tree},
    },
    touch,
};

// Translate mouse wheel detents before Scrollable handles them. Touchpad
// pixels, touch gestures, and scrollbar drags are still handled by Iced.
pub fn smooth_wheel<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    wheel: fn(f32) -> Message,
    cancel: Option<fn() -> Message>,
) -> Element<'a, Message> {
    Element::new(SmoothWheel {
        content: content.into(),
        wheel,
        cancel,
    })
}

struct SmoothWheel<'a, Message> {
    content: Element<'a, Message>,
    wheel: fn(f32) -> Message,
    cancel: Option<fn() -> Message>,
}

impl<Message> Widget<Message, Theme, Renderer> for SmoothWheel<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !shell.is_event_captured() {
            match *event {
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Lines { y, .. },
                }) if y != 0.0 && cursor.is_over(bounds) => {
                    shell.publish((self.wheel)(y));
                    shell.capture_event();
                    return;
                }
                Event::Mouse(
                    mouse::Event::WheelScrolled { .. } | mouse::Event::ButtonPressed(_),
                ) if cursor.is_over(bounds) => {
                    if let Some(cancel) = self.cancel {
                        shell.publish(cancel());
                    }
                }
                Event::Touch(touch::Event::FingerPressed { position, .. })
                    if bounds.contains(position) =>
                {
                    if let Some(cancel) = self.cancel {
                        shell.publish(cancel());
                    }
                }
                _ => {}
            }
        }

        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
