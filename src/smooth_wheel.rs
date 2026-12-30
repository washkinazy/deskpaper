use iced::{
    Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector,
    advanced::{
        Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer,
        widget::{Id, Operation, Tree, operation::Scrollable, tree},
    },
    touch,
    widget::scrollable::AbsoluteOffset,
    window,
};
use std::time::{Duration, Instant};

const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const MAX_FRAME_DELTA: Duration = Duration::from_millis(32);
const WHEEL_STEP: f32 = 60.0;
const SCROLL_TIME_CONSTANT: f32 = 0.038;

// Animate discrete wheel input on the widget's redraws. Iced still handles
// pixel-based touchpad input, touch gestures, and scrollbar operations.
pub fn smooth_wheel<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    revision: usize,
) -> Element<'a, Message> {
    Element::new(SmoothWheel {
        content: content.into(),
        revision,
    })
}

struct SmoothWheel<'a, Message> {
    content: Element<'a, Message>,
    revision: usize,
}

struct State {
    revision: usize,
    motion: Option<WheelMotion>,
}

struct WheelMotion {
    position: f32,
    target: f32,
    updated: Instant,
}

impl WheelMotion {
    fn redirect(&mut self, distance: f32, limit: f32) {
        if (self.target - self.position) * distance < 0.0 {
            self.target = self.position;
        }
        self.target = (self.target + distance).clamp(0.0, limit);
    }

    fn advance(&mut self, now: Instant, limit: f32) -> bool {
        // Resume with an eased step if rendering missed several frames.
        let dt = now
            .saturating_duration_since(self.updated)
            .min(MAX_FRAME_DELTA)
            .as_secs_f32();
        self.updated = now;
        self.target = self.target.min(limit);
        self.position = self.position.min(limit);
        let fraction = 1.0 - (-dt / SCROLL_TIME_CONSTANT).exp();
        self.position += (self.target - self.position) * fraction;
        if (self.target - self.position).abs() < 0.5 {
            self.position = self.target;
            true
        } else {
            false
        }
    }
}

enum Movement {
    Wheel(f32),
    Frame(Instant),
}

struct MoveScroll<'a> {
    movement: Movement,
    motion: &'a mut Option<WheelMotion>,
}

impl Operation for MoveScroll<'_> {
    fn traverse(&mut self, _operate: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        scrollable: &mut dyn Scrollable,
    ) {
        let limit = (content_bounds.height - bounds.height).max(0.0);
        match self.movement {
            Movement::Wheel(lines) => {
                let position = translation.y.clamp(0.0, limit);
                let motion = self.motion.get_or_insert_with(|| WheelMotion {
                    position,
                    target: position,
                    updated: Instant::now(),
                });
                motion.redirect(-lines * WHEEL_STEP, limit);
                if motion.position == motion.target {
                    *self.motion = None;
                }
            }
            Movement::Frame(now) => {
                if let Some(motion) = self.motion.as_mut() {
                    let settled = motion.advance(now, limit);
                    scrollable.scroll_to(AbsoluteOffset {
                        x: None,
                        y: Some(motion.position),
                    });
                    if settled {
                        *self.motion = None;
                    }
                }
            }
        }
    }
}

impl<Message> Widget<Message, Theme, Renderer> for SmoothWheel<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            revision: self.revision,
            motion: None,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.revision != self.revision {
            state.motion = None;
            state.revision = self.revision;
        }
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
        let state = tree.state.downcast_mut::<State>();
        if !shell.is_event_captured() {
            match *event {
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Lines { y, .. },
                }) if y != 0.0 && y.is_finite() && cursor.is_over(bounds) => {
                    self.content.as_widget_mut().operate(
                        &mut tree.children[0],
                        layout,
                        renderer,
                        &mut MoveScroll {
                            movement: Movement::Wheel(y),
                            motion: &mut state.motion,
                        },
                    );
                    if state.motion.is_some() {
                        shell.request_redraw();
                    }
                    shell.capture_event();
                    return;
                }
                Event::Window(window::Event::RedrawRequested(now)) if state.motion.is_some() => {
                    self.content.as_widget_mut().operate(
                        &mut tree.children[0],
                        layout,
                        renderer,
                        &mut MoveScroll {
                            movement: Movement::Frame(now),
                            motion: &mut state.motion,
                        },
                    );
                    if state.motion.is_some() {
                        shell.request_redraw_at(now + FRAME_INTERVAL);
                    }
                }
                Event::Mouse(
                    mouse::Event::WheelScrolled { .. } | mouse::Event::ButtonPressed(_),
                ) if cursor.is_over(bounds) => {
                    state.motion = None;
                }
                Event::Touch(touch::Event::FingerPressed { position, .. })
                    if bounds.contains(position) =>
                {
                    state.motion = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_animation_approaches_target_and_reverses_without_a_jump() {
        let now = Instant::now();
        let mut motion = WheelMotion {
            position: 100.0,
            target: 100.0,
            updated: now,
        };
        motion.redirect(WHEEL_STEP, 300.0);
        assert!(!motion.advance(now + Duration::from_millis(16), 300.0));
        let first_frame = motion.position;
        assert!(first_frame > 100.0 && first_frame < 160.0);
        motion.redirect(-WHEEL_STEP, 300.0);
        assert_eq!(motion.position, first_frame);
        assert!(motion.target < first_frame);
        assert!(!motion.advance(now + Duration::from_millis(220), 300.0));
        assert!(motion.position < first_frame && motion.position > motion.target);
        for frame in 1..=16 {
            motion.advance(
                now + Duration::from_millis(220) + FRAME_INTERVAL * frame,
                300.0,
            );
        }
        assert_eq!(motion.position, motion.target);
    }
}
