//! Teams shows pulsing dots in place of the preview of a chat someone is typing in.
//! The sidebar is a cached view, so the dots are painted by [`ChatTypingPulse`], a
//! sibling of it: the animation repaints the dots, not the chat list.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::conversation::{typing_dot_span, typing_dots};
use crate::theme;

pub fn chat_typing_selector(chat_id: &str) -> String {
    format!("chat-typing/{chat_id}")
}

/// Where the dots of each typing chat row sit, relative to the sidebar.
#[derive(Default)]
pub struct ChatTypingMeasure {
    /// Window origin of the sidebar, sampled while it renders.
    origin: Cell<Option<Point<Pixels>>>,
    /// The scrolled chat list, relative to the sidebar. Dots outside it are cut off.
    viewport: Cell<Option<Bounds<Pixels>>>,
    /// Counts the sidebar's renders, so a slot no render placed again can go.
    render: Cell<u64>,
    slots: RefCell<HashMap<String, Slot>>,
}

#[derive(Clone, Copy)]
struct Slot {
    at: Point<Pixels>,
    render: u64,
}

impl ChatTypingMeasure {
    /// Call at the start of each sidebar render. The rows place their slots while the
    /// sidebar paints; on the next frame the slots of rows that are gone are dropped.
    pub fn start_render(self: &Rc<Self>, pulse: &Entity<ChatTypingPulse>, window: &mut Window) {
        let render = self.render.get() + 1;
        self.render.set(render);
        if self.slots.borrow().is_empty() {
            return;
        }
        let (measure, pulse) = (self.clone(), pulse.clone());
        window.on_next_frame(move |_, cx| {
            let mut slots = measure.slots.borrow_mut();
            let before = slots.len();
            slots.retain(|_, slot| slot.render >= render);
            if slots.len() != before {
                pulse.update(cx, |_, cx| cx.notify());
            }
        });
    }

    fn place(&self, chat_id: &str, at: Point<Pixels>, viewport: Bounds<Pixels>) -> bool {
        let moved_viewport = self.viewport.replace(Some(viewport)) != Some(viewport);
        let slot = Slot {
            at,
            render: self.render.get(),
        };
        let previous = self.slots.borrow_mut().insert(chat_id.to_owned(), slot);
        moved_viewport || previous.is_none_or(|previous| previous.at != at)
    }
}

/// Paints the dots at the slots the rows recorded.
pub struct ChatTypingPulse {
    measure: Rc<ChatTypingMeasure>,
}

impl ChatTypingPulse {
    pub fn new(measure: Rc<ChatTypingMeasure>) -> Self {
        ChatTypingPulse { measure }
    }
}

impl Render for ChatTypingPulse {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let slots = self.measure.slots.borrow();
        div().absolute().when_some(
            self.measure.viewport.get().filter(|_| !slots.is_empty()),
            |area, viewport| {
                area.left(viewport.origin.x)
                    .top(viewport.origin.y)
                    .w(viewport.size.width)
                    .h(viewport.size.height)
                    .overflow_hidden()
                    .children(slots.iter().map(|(chat_id, slot)| {
                        let selector = chat_typing_selector(chat_id);
                        div()
                            .debug_selector(move || selector)
                            .id(SharedString::from(format!("chat-typing-{chat_id}")))
                            .absolute()
                            .left(slot.at.x - viewport.origin.x)
                            .top(slot.at.y - viewport.origin.y)
                            .child(typing_dots(theme::accent_text()))
                    }))
            },
        )
    }
}

/// Fills the sidebar and records its window origin, which the slots are measured against.
pub fn sidebar_origin(measure: &Rc<ChatTypingMeasure>) -> impl IntoElement {
    let measure = measure.clone();
    canvas(
        move |bounds, _, _| measure.origin.set(Some(bounds.origin)),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Invisible stand-in for the dots of a chat row. Records where they sit, cut to the
/// chat list, so [`ChatTypingPulse`] paints them without the sidebar rendering again.
pub fn typing_slot(
    measure: &Rc<ChatTypingMeasure>,
    pulse: &Entity<ChatTypingPulse>,
    list: &ScrollHandle,
    chat_id: &str,
) -> impl IntoElement {
    let (width, height) = typing_dot_span();
    let (measure, pulse, list, chat_id) = (
        measure.clone(),
        pulse.clone(),
        list.clone(),
        chat_id.to_owned(),
    );
    div()
        .relative()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .child(
            canvas(
                move |bounds, window, _| {
                    let Some(origin) = measure.origin.get() else {
                        return;
                    };
                    let list = list.bounds();
                    let viewport = Bounds::new(list.origin - origin, list.size);
                    if measure.place(&chat_id, bounds.origin - origin, viewport) {
                        let pulse = pulse.clone();
                        window.on_next_frame(move |_, cx| pulse.update(cx, |_, cx| cx.notify()));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}
