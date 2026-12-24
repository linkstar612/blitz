use crate::Document;
use crate::events::{DragMode, TouchPress};
use crate::scrolling::ScrollAnimationState;
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, DomEvent, DomEventData, EventState, Point, PointerCoords,
    UiEvent,
};
use blitz_traits::node_id::NodeId;
use std::collections::VecDeque;

pub trait EventHandler {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut DomEvent,
        doc: &mut dyn Document,
        event_state: &mut EventState,
    );
}

pub struct NoopEventHandler;
impl EventHandler for NoopEventHandler {
    fn handle_event(
        &mut self,
        _chain: &[NodeId],
        _event: &mut DomEvent,
        _doc: &mut dyn Document,
        _event_state: &mut EventState,
    ) {
        // Do nothing
    }
}

pub struct EventDriver<'doc, Handler: EventHandler> {
    doc: &'doc mut dyn Document,
    handler: Handler,
    queue: VecDeque<DomEvent>,
}

impl<'doc, Handler: EventHandler> EventDriver<'doc, Handler> {
    pub fn new(doc: &'doc mut dyn Document, handler: Handler) -> Self {
        EventDriver {
            doc,
            handler,
            queue: VecDeque::with_capacity(4),
        }
    }

    pub fn handle_pointer_move(&mut self, event: &BlitzPointerEvent) -> Option<NodeId> {
        let mut doc = self.doc.inner_mut();

        let prev_hover_node_id = doc.hover_node_id;
        let changed = doc.set_hover_to(event.page_x(), event.page_y());
        let hover_node_id = doc.hover_node_id;

        drop(doc);

        if !changed {
            return prev_hover_node_id;
        }

        let doc = self.doc.inner();
        let mut old_chain = prev_hover_node_id
            .map(|id| doc.node_chain(id))
            .unwrap_or_default();
        let mut new_chain = hover_node_id
            .map(|id| doc.node_chain(id))
            .unwrap_or_default();
        old_chain.reverse();
        new_chain.reverse();

        // Find the difference in the node chain of the last hovered objected and the newest
        let old_len = old_chain.len();
        let new_len = new_chain.len();

        let first_difference_index = old_chain
            .iter()
            .zip(&new_chain)
            .position(|(old, new)| old != new)
            .unwrap_or_else(|| old_len.min(new_len));

        drop(doc);

        let is_mouse = event.is_mouse();

        if let Some(target) = prev_hover_node_id {
            self.handle_dom_event(DomEvent::new(
                target,
                DomEventData::PointerOut(event.clone()),
            ));
            if is_mouse {
                self.handle_dom_event(DomEvent::new(target, DomEventData::MouseOut(event.clone())));
            }

            // Send an mouseleave event to all old elements on the chain
            for node_id in old_chain
                .get(first_difference_index..)
                .unwrap_or(&[])
                .iter()
            {
                self.handle_dom_event(DomEvent::new(
                    *node_id,
                    DomEventData::PointerLeave(event.clone()),
                ));
                if is_mouse {
                    self.handle_dom_event(DomEvent::new(
                        *node_id,
                        DomEventData::MouseLeave(event.clone()),
                    ));
                }
            }
        }

        if let Some(target) = hover_node_id {
            self.handle_dom_event(DomEvent::new(
                target,
                DomEventData::PointerOver(event.clone()),
            ));

            if is_mouse {
                self.handle_dom_event(DomEvent::new(
                    target,
                    DomEventData::MouseOver(event.clone()),
                ));
            }

            // Send an mouseenter event to all new elements on the chain
            for node_id in new_chain
                .get(first_difference_index..)
                .unwrap_or(&[])
                .iter()
            {
                self.handle_dom_event(DomEvent::new(
                    *node_id,
                    DomEventData::PointerEnter(event.clone()),
                ));

                if is_mouse {
                    self.handle_dom_event(DomEvent::new(
                        *node_id,
                        DomEventData::MouseEnter(event.clone()),
                    ));
                }
            }
        }

        hover_node_id
    }

    /// The pointer left the window (polyvox R-OJL.2). Hover is cleared, as
    /// it is when no element is under the pointer, and the hovered element
    /// gets `pointerout`/`mouseout` and its whole chain `pointerleave`/
    /// `mouseleave`, innermost first, as Chromium sends them. Without this
    /// the last hovered element kept `:hover` (and its `mouseenter` state)
    /// until the pointer came back.
    pub fn handle_pointer_leave(&mut self, event: &BlitzPointerEvent) {
        let prev_hover_node_id = self.doc.inner().hover_node_id;
        self.doc.inner_mut().clear_hover();
        let Some(target) = prev_hover_node_id else {
            return;
        };
        let chain = self.doc.inner().node_chain(target);
        let is_mouse = event.is_mouse();
        self.handle_dom_event(DomEvent::new(target, DomEventData::PointerOut(event.clone())));
        if is_mouse {
            self.handle_dom_event(DomEvent::new(target, DomEventData::MouseOut(event.clone())));
        }
        for node_id in chain {
            self.handle_dom_event(DomEvent::new(node_id, DomEventData::PointerLeave(event.clone())));
            if is_mouse {
                self.handle_dom_event(DomEvent::new(node_id, DomEventData::MouseLeave(event.clone())));
            }
        }
    }

    /// polyvox R-OLR.2: touch has no hover. While a finger is down, hover
    /// stays on the element the first finger went down on, the way a browser
    /// captures a touch pointer to its `pointerdown` target: no finger move,
    /// lift or second finger moves it, so no row the finger crosses (or that
    /// scrolls under it) gets a `pointerenter`, and the lift's `pointerleave`
    /// reaches exactly the chain that was entered. Mouse and pen hover follow
    /// the pointer as before.
    fn finger_is_held(&self, event: &BlitzPointerEvent) -> bool {
        event.is_finger() && self.doc.inner().touch_press.is_some()
    }

    /// polyvox R-PNJ.1: on X11 the first finger moves the core pointer too, so
    /// winit reports a mouse move before every move of that finger, with the
    /// finger's button held. Read as a mouse drag it armed a text selection
    /// 2 px in, and the pan a finger starts 8 px in never began: nothing
    /// scrolled by touch on a Steam Deck. A mouse move while a finger is down
    /// is that echo.
    fn is_echo_of_a_finger(&self, event: &BlitzPointerEvent) -> bool {
        event.is_mouse() && self.doc.inner().touch_press.is_some()
    }

    pub fn handle_ui_event(&mut self, event: UiEvent) {
        if let UiEvent::PointerLeave(data) = &event {
            self.handle_pointer_leave(data);
            return;
        }
        if let UiEvent::PointerMove(data) = &event
            && self.is_echo_of_a_finger(data)
        {
            return;
        }
        let doc = self.doc.inner();

        let mut should_clear_hover = false;
        let mut hover_node_id = doc.hover_node_id;
        let focussed_node_id = doc.focus_node_id;
        drop(doc);

        // Update document input state (hover, focus, active, etc)
        match &event {
            UiEvent::PointerMove(event) => {
                if event.is_finger() {
                    let mut doc = self.doc.inner_mut();
                    if let Some(press) = &mut doc.touch_press
                        && press.id == event.id
                        && press.travelled(event)
                    {
                        press.cancelled = true;
                    }
                }
                if !self.finger_is_held(event) {
                    hover_node_id = self.handle_pointer_move(event);
                }
            }
            UiEvent::PointerDown(event) => {
                let fingers = event.active_pointers.borrow().len();
                // polyvox R-OLR.2: a lone finger going down starts a fresh
                // gesture, so a press whose lift never arrived cannot hold
                // hover where it was.
                // polyvox R-PNJ.1: a mouse button is no finger's echo, so it
                // ends such a press too and the mouse moves again.
                if (event.is_finger() && fingers <= 1) || event.is_mouse() {
                    self.doc.inner_mut().touch_press = None;
                }
                if !self.finger_is_held(event) {
                    hover_node_id = self.handle_pointer_move(event);
                }
                let mut doc = self.doc.inner_mut();
                doc.active_node();
                doc.set_mousedown_node_id(hover_node_id);
                if event.is_finger() {
                    // polyvox R-OLR.2: a finger press stops any running scroll
                    // animation here, before script runs, so it holds even when
                    // pointerdown is cancelled and `handle_pointerdown` never
                    // runs. A press that stopped one is a catch, not a tap.
                    let stopped_scroll = doc.scroll_animation != ScrollAnimationState::None;
                    doc.scroll_animation = ScrollAnimationState::None;
                    match &mut doc.touch_press {
                        // A second finger: neither finger clicks.
                        Some(press) if fingers > 1 => press.cancelled = true,
                        _ => {
                            doc.touch_press = Some(TouchPress {
                                id: event.id,
                                screen: taffy::Point {
                                    x: event.screen_x(),
                                    y: event.screen_y(),
                                },
                                time: super::pointer::touch_ms(),
                                node: doc.mousedown_node_id,
                                cancelled: stopped_scroll || fingers > 1,
                            });
                        }
                    }
                }
            }
            UiEvent::PointerUp(event) => {
                if !self.finger_is_held(event) {
                    hover_node_id = self.handle_pointer_move(event);
                }
                let mut doc = self.doc.inner_mut();
                doc.unactive_node();

                // polyvox R-OLR.2: any finger lift ends hover, not only the
                // primary one, so `:hover` never sticks to a row after a drag.
                if matches!(event.id, BlitzPointerId::Finger(_)) {
                    should_clear_hover = true;
                }
            }
            UiEvent::PointerCancel(event) => {
                if !self.finger_is_held(event) {
                    hover_node_id = self.handle_pointer_move(event);
                }
                let mut doc = self.doc.inner_mut();
                doc.unactive_node();

                if matches!(event.id, BlitzPointerId::Finger(_)) {
                    should_clear_hover = true;
                }
            }
            _ => {}
        };

        let finger_lift = match &event {
            UiEvent::PointerUp(event) | UiEvent::PointerCancel(event) if event.is_finger() => {
                Some(event.clone())
            }
            _ => None,
        };

        let target = match event {
            UiEvent::PointerMove(_) => hover_node_id,
            UiEvent::PointerUp(_) => hover_node_id,
            UiEvent::PointerDown(_) => hover_node_id,
            UiEvent::PointerCancel(_) => hover_node_id,
            UiEvent::Wheel(_) => hover_node_id,
            UiEvent::KeyUp(_) => focussed_node_id,
            UiEvent::KeyDown(_) => focussed_node_id,
            UiEvent::Ime(_) => focussed_node_id,
            UiEvent::AppleStandardKeybinding(_) => focussed_node_id,
            UiEvent::PointerLeave(_) => return,
        };
        // Fall back to the root element. A document without a root element (e.g. an
        // empty iframe sub-document) has no event target, so there is nothing to do.
        let Some(target) = target.or_else(|| self.doc.inner().try_root_element().map(|el| el.id))
        else {
            return;
        };

        match event {
            UiEvent::PointerMove(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerMove,
                    Some(DomEventData::MouseMove),
                    DomEventData::TouchMove,
                );
            }
            UiEvent::PointerUp(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerUp,
                    Some(DomEventData::MouseUp),
                    DomEventData::TouchEnd,
                );
            }
            UiEvent::PointerDown(data) => {
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerDown,
                    Some(DomEventData::MouseDown),
                    DomEventData::TouchStart,
                );
            }
            UiEvent::PointerCancel(data) => {
                // `pointercancel` has no mouse-compatibility event, but does
                // generate a `touchcancel` for touch-like inputs.
                self.handle_pointer_event(
                    target,
                    data,
                    DomEventData::PointerCancel,
                    None::<fn(BlitzPointerEvent) -> DomEventData>,
                    DomEventData::TouchCancel,
                );
            }
            UiEvent::Wheel(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::Wheel(data)))
            }
            UiEvent::KeyUp(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::KeyUp(data)))
            }
            UiEvent::KeyDown(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::KeyDown(data)))
            }
            UiEvent::Ime(data) => {
                self.handle_dom_event(DomEvent::new(target, DomEventData::Ime(data)))
            }
            UiEvent::AppleStandardKeybinding(data) => {
                let mut dom_event =
                    DomEvent::new(target, DomEventData::AppleStandardKeybinding(data));
                self.run_default_action(&mut dom_event);
                self.process_queue();
            }
            UiEvent::PointerLeave(_) => {}
        };

        // Update document input state (hover, focus, active, etc)
        // polyvox R-OLR.2: a finger lift ends hover the way the pointer
        // leaving the window does, with `pointerout`/`pointerleave`, so an
        // element that lit itself on `pointerenter` (the settings rail's
        // rows) goes dark again. Clearing hover silently left every row a
        // drag ended on lit, so a scroll looked like it selected rows.
        if should_clear_hover {
            match &finger_lift {
                Some(lift) => self.handle_pointer_leave(lift),
                None => {
                    self.doc.inner_mut().clear_hover();
                }
            }
        }

        // polyvox R-OLR.2: the lifted finger's press is spent. Another finger
        // still down keeps no press, so its lift clicks nothing.
        if let Some(lift) = finger_lift {
            let mut doc = self.doc.inner_mut();
            if doc.touch_press.is_some_and(|press| press.id == lift.id) {
                doc.touch_press = None;
            }
        }
    }

    pub fn handle_dom_event(&mut self, event: DomEvent) {
        self.queue.push_back(event);
        self.process_queue();
    }

    fn handle_pointer_event(
        &mut self,
        target: NodeId,
        data: BlitzPointerEvent,
        make_ptr_data: impl FnOnce(BlitzPointerEvent) -> DomEventData,
        make_mouse_data: Option<impl FnOnce(BlitzPointerEvent) -> DomEventData>,
        make_touch_data: impl FnOnce(BlitzPointerEvent) -> DomEventData,
    ) {
        let mut ptr_event = DomEvent::new(target, make_ptr_data(data.clone()));
        let mut event_state = EventState::default();
        event_state = self.run_handler_event(&mut ptr_event, event_state);

        // Generate the corresponding compatibility event (mouse events for the
        // mouse, touch events for fingers and pen/stylus input) and expose it to
        // script. The default action is always run on the pointer event so that
        // the shell layer and default actions remain pointer-based.
        //
        // `pointercancel` has no mouse equivalent, so `make_mouse_data` is `None`
        // in that case and no mouse event is generated.
        if !event_state.is_cancelled() {
            if data.is_mouse() {
                if let Some(make_mouse_data) = make_mouse_data {
                    let mut mouse_event = DomEvent::new(target, make_mouse_data(data));
                    event_state = self.run_handler_event(&mut mouse_event, event_state);
                }
            } else if data.is_finger() || data.is_pen() {
                let mut touch_event = DomEvent::new(target, make_touch_data(data));
                event_state = self.run_handler_event(&mut touch_event, event_state);
            }
        }

        if !event_state.is_cancelled() {
            self.run_default_action(&mut ptr_event);
        } else if let DomEventData::PointerDown(down) = &ptr_event.data {
            // polyvox: a press whose pointerdown default was prevented is still
            // a press. `handle_pointerdown` (the default action) is what records
            // where it began and clears the last drag, so a finger's moves were
            // measured from the last unprevented press, read as a pan, and
            // `handle_pointerup` withheld the click. Every widget that prevents
            // pointerdown to keep focus (Polyvox's KitButton) lost all touch
            // clicks on Android. A mouse never pans, so desktop was unaffected.
            let mut doc = self.doc.inner_mut();
            doc.mousedown_position = taffy::Point { x: down.page_x(), y: down.page_y() };
            doc.drag_mode = DragMode::None;
        }
        self.process_queue();
    }

    fn process_queue(&mut self) {
        while let Some(mut event) = self.queue.pop_front() {
            let event_state = self.run_handler_event(&mut event, EventState::default());
            if !event_state.is_cancelled() {
                self.run_default_action(&mut event);
            }
        }
    }

    fn adjust_element_coords(
        &self,
        target: NodeId,
        coords: &PointerCoords,
        element: &mut Point<f32>,
    ) {
        if let Some(rect) = self.doc.inner().get_client_bounding_rect(target) {
            element.x = coords.client_x - rect.x as f32;
            element.y = coords.client_y - rect.y as f32;
        }
    }

    fn run_handler_event(
        &mut self,
        event: &mut DomEvent,
        initial_event_state: EventState,
    ) -> EventState {
        let chain = if event.bubbles {
            let doc = self.doc.inner();
            doc.node_chain(event.target)
        } else {
            vec![event.target]
        };

        match &mut event.data {
            DomEventData::PointerMove(data)
            | DomEventData::PointerDown(data)
            | DomEventData::PointerUp(data)
            | DomEventData::PointerCancel(data)
            | DomEventData::PointerEnter(data)
            | DomEventData::PointerLeave(data)
            | DomEventData::PointerOver(data)
            | DomEventData::PointerOut(data)
            | DomEventData::MouseMove(data)
            | DomEventData::MouseDown(data)
            | DomEventData::MouseUp(data)
            | DomEventData::MouseEnter(data)
            | DomEventData::MouseLeave(data)
            | DomEventData::MouseOver(data)
            | DomEventData::MouseOut(data)
            | DomEventData::TouchStart(data)
            | DomEventData::TouchEnd(data)
            | DomEventData::TouchMove(data)
            | DomEventData::TouchCancel(data)
            | DomEventData::Click(data)
            | DomEventData::ContextMenu(data)
            | DomEventData::DoubleClick(data) => {
                self.adjust_element_coords(event.target, &data.coords, &mut data.element)
            }
            DomEventData::Wheel(data) => {
                self.adjust_element_coords(event.target, &data.coords, &mut data.element)
            }
            _ => {}
        }

        let mut event_state = initial_event_state;
        self.handler
            .handle_event(&chain, event, self.doc, &mut event_state);

        event_state
    }

    fn run_default_action(&mut self, event: &mut DomEvent) {
        let mut doc = self.doc.inner_mut();
        doc.handle_dom_event(event, |new_evt| self.queue.push_back(new_evt));
    }
}
