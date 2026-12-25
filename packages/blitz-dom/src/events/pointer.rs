use blitz_traits::node_id::NodeId;
use std::collections::VecDeque;
use std::time::Duration;
use stylo_taffy::CopyStyleGetters;

use blitz_traits::{
    events::{
        BlitzInputEvent, BlitzPointerEvent, BlitzPointerId, DomEventData, MouseEventButton,
        MouseEventButtons, PointerKind,
    },
    input_clock,
    navigation::NavigationOptions,
    time::Timestamp,
};
use markup5ever::local_name;
use style::values::computed::{Overflow, TouchAction, UserSelect};
use style_dom::ElementState;
use taffy::AbsoluteAxis;

use crate::{
    BaseDocument,
    node::{ScrollbarRef, SpecialElementData},
    scrolling::{FlingState, ScrollAnimationState},
};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PanState {
    pub(crate) target: NodeId,
    pub(crate) last_x: f32,
    pub(crate) last_y: f32,
    /// Whether horizontal panning is permitted by the `touch-action` property.
    pub(crate) allow_x: bool,
    /// Whether vertical panning is permitted by the `touch-action` property.
    pub(crate) allow_y: bool,
    pub(crate) samples: VecDeque<PanSample>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PanSample {
    pub(crate) time: Timestamp,
    pub(crate) dx: f32,
    pub(crate) dy: f32,
}

/// Only pointer movement within this long before a touch is released contributes to the
/// velocity of the resulting fling.
const FLING_SAMPLE_WINDOW: Duration = Duration::from_millis(100);

/// Two clicks within this long of each other (and close enough together) count as a
/// double click.
const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollbarDragState {
    /// The thumb being dragged
    pub(crate) scrollbar: ScrollbarRef,
    /// Last pointer position along the drag axis, in page coordinates
    pub(crate) last_pos: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DragMode {
    /// We are not currently dragging
    None,
    /// We are currently dragging a selection (probably mouse)
    Selecting,
    /// We are currently panning the document with a drag (probably touch)
    Panning(PanState),
    /// We are currently dragging a scrollbar thumb
    ScrollbarDrag(ScrollbarDragState),
    /// A press paged a scrollbar track; its release clicks nothing under the
    /// overlay (polyvox R-OMS.40)
    ScrollbarTrack,
}

/// polyvox R-OLR.2: a finger press that may still become a click.
///
/// A finger that scrolls never selects. The press records where it went down
/// on SCREEN (page coordinates move under the finger while the page scrolls),
/// and which element it went down on. Any travel past the touch slop, a second
/// finger, or a press that stopped a running scroll animation cancels it, and
/// `handle_pointerup` sends no click for a cancelled press or a finger with no
/// press. Mouse and pen input never create one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TouchPress {
    pub(crate) id: BlitzPointerId,
    pub(crate) screen: taffy::Point<f32>,
    /// When the finger went down.
    pub(crate) time: Timestamp,
    pub(crate) node: Option<NodeId>,
    pub(crate) cancelled: bool,
}

/// Android's touch slop is 8 dp (ViewConfiguration.getScaledTouchSlop) and CSS
/// px are dp in the shell. Mouse and pen keep the 2 px selection threshold.
pub(crate) const FINGER_SLOP: f32 = 8.0;

impl TouchPress {
    /// Whether `event` (a move of this press's finger) left the slop square.
    pub(crate) fn travelled(&self, event: &BlitzPointerEvent) -> bool {
        (event.screen_x() - self.screen.x).abs() > FINGER_SLOP
            || (event.screen_y() - self.screen.y).abs() > FINGER_SLOP
    }
}

impl DragMode {
    pub(crate) fn take(&mut self) -> DragMode {
        std::mem::replace(self, DragMode::None)
    }
}

impl PanState {
    fn update(&mut self, time: Timestamp, screen_x: f32, screen_y: f32) -> (f64, f64) {
        // Constrain panning to the axes permitted by the `touch-action` property. Positions are
        // still tracked on both axes so that deltas remain correct after a disallowed movement.
        let dx = if self.allow_x {
            (screen_x - self.last_x) as f64
        } else {
            0.0
        };
        let dy = if self.allow_y {
            (screen_y - self.last_y) as f64
        } else {
            0.0
        };
        self.last_x = screen_x;
        self.last_y = screen_y;

        self.samples.push_back(PanSample {
            time,
            // TODO: account for scroll delta not applied due to clamping
            dx: dx as f32,
            dy: dy as f32,
        });

        // Remove samples older than the fling window
        let is_stale = |sample: &PanSample| (time - sample.time) > FLING_SAMPLE_WINDOW;
        if self.samples.len() > 50 && is_stale(self.samples.front().unwrap()) {
            let idx = self.samples.partition_point(is_stale);
            // FIXME: use truncate_front once stable
            for _ in 0..idx {
                self.samples.pop_front();
            }
        }

        (dx, dy)
    }

    /// The fling of a finger that left at `lifted`: at its speed over the time before that, and
    /// none for a finger that rested so long first. It starts at `now`, from what is on screen
    /// (polyvox R-PMQ.11).
    fn generate_fling(&self, lifted: Timestamp, now: Timestamp) -> Option<FlingState> {
        let age = |sample: &PanSample| lifted - sample.time;
        if age(self.samples.back()?) >= FLING_SAMPLE_WINDOW {
            return None;
        }
        let idx = self
            .samples
            .partition_point(|sample| age(sample) > FLING_SAMPLE_WINDOW);
        // In ms, at most the fling window.
        let pan_time = age(self.samples.get(idx)?).as_secs_f64() * 1000.0;
        if pan_time <= 0.0 {
            return None;
        }
        // The first sample's own distance was covered before its time.
        let (pan_x, pan_y) = self
            .samples
            .iter()
            .skip(idx + 1)
            .fold((0.0, 0.0), |(dx, dy), sample| {
                (dx + sample.dx as f64, dy + sample.dy as f64)
            });
        let (x, y) = if pan_x.abs() > pan_y.abs() {
            (pan_x, 0.0)
        } else {
            (0.0, pan_y)
        };
        FlingState::new(self.target, now, x / pan_time, y / pan_time)
    }
}

/// Compute which axes a touch pan gesture starting on `node_id` is allowed to scroll, according to
/// the `touch-action` property.
///
/// Per the Pointer Events spec the effective behaviour is the intersection of the `touch-action`
/// values of the target and its ancestors up to and including the nearest ancestor that implements
/// the pan (the nearest scroll container which can actually scroll on that axis), so the walk stops
/// per-axis at that scroller: `touch-action` values on elements *above* it do not restrict pans it
/// handles. `touch-action: none` blocks panning entirely, `pan-x`/`pan-y` restrict it to a single
/// axis, and `auto` / `manipulation` permit both.
fn touch_action_pan_axes(doc: &BaseDocument, node_id: NodeId) -> (bool, bool) {
    let pan_x_flags = TouchAction::AUTO | TouchAction::MANIPULATION | TouchAction::PAN_X;
    let pan_y_flags = TouchAction::AUTO | TouchAction::MANIPULATION | TouchAction::PAN_Y;

    let mut allow_x = true;
    let mut allow_y = true;
    // Whether the nearest scroller for the axis has been reached (its own `touch-action` counts,
    // but its ancestors' do not).
    let mut done_x = false;
    let mut done_y = false;
    let mut current = Some(node_id);
    while let Some(id) = current {
        let node = &doc.nodes[id];
        if let Some(style) = node.primary_styles() {
            let touch_action = style.clone_touch_action();
            if !done_x {
                allow_x &= touch_action.intersects(pan_x_flags);
            }
            if !done_y {
                allow_y &= touch_action.intersects(pan_y_flags);
            }

            let scrolls_x = matches!(style.clone_overflow_x(), Overflow::Scroll | Overflow::Auto)
                && node.scroll_width() > node.client_width();
            let scrolls_y = matches!(style.clone_overflow_y(), Overflow::Scroll | Overflow::Auto)
                && node.scroll_height() > node.client_height();
            done_x |= scrolls_x;
            done_y |= scrolls_y;

            if (done_x || !allow_x) && (done_y || !allow_y) {
                break;
            }
        }
        current = node.parent;
    }

    (allow_x, allow_y)
}

/// The scroller whose visible touch thumb the press went down on, from
/// `target` outward (polyvox R-PMQ.10).
fn touch_thumb_under_press(doc: &BaseDocument, target: NodeId) -> Option<NodeId> {
    crate::node::scrollbar::touch_lane()?;
    let at = doc.mousedown_position;
    doc.node_chain(target).into_iter().find(|&id| {
        doc.scrollbar_opacity(id) > 0.0 && {
            let node = &doc.nodes[id];
            let origin = node.own_origin();
            node.touch_thumb_at_local(at.x as f64 - origin.x, at.y as f64 - origin.y)
        }
    })
}

pub(crate) fn handle_pointermove(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &BlitzPointerEvent,
    timestamp: Timestamp,
) -> bool {
    let x = event.page_x();
    let y = event.page_y();
    let buttons = event.buttons;

    // polyvox R-OLR.2: a held finger does not move hover (see
    // `EventDriver::finger_is_held`). This default action used to re-resolve
    // it after the driver had, so hover could change with no boundary events.
    let mut changed = if event.is_finger() && doc.touch_press.is_some() {
        false
    } else {
        doc.set_pointer_hover_to(event.id, x, y)
    };

    // Check if we've moved enough to be considered a selection drag (2px threshold).
    // Only the primary button selects (polyvox R-OIP.5): Blink's
    // `HandleMouseDraggedEvent` ignores any other. A right press that jiggled
    // past the threshold used to arm `Selecting`, which re-anchored the
    // selection it was meant to keep and, by leaving `drag_mode` set, also
    // swallowed the `contextmenu` that `handle_pointerup` only sends for a
    // clean press. A captured pointer is being dragged by the application, so
    // it doesn't select text.
    if buttons.contains(MouseEventButtons::Primary)
        && doc.drag_mode == DragMode::None
        && doc.pointer_capture_target(event.id).is_none()
    {
        let dx = x - doc.mousedown_position.x;
        let dy = y - doc.mousedown_position.y;
        // polyvox: a fingertip rolls a few pixels during a tap, so a finger
        // starts a pan only past the 8 px touch slop. At 2 px most real taps
        // became pans and lost their click. Mouse and pen keep 2 px.
        // polyvox R-OLR.2: a finger with a recorded press measures its travel
        // on screen, so a page still moving under it cannot hide the drag.
        let moved = match doc.touch_press {
            Some(press) if press.id == event.id => press.travelled(event),
            _ => {
                let slop = if event.is_finger() { FINGER_SLOP } else { 2.0 };
                dx.abs() > slop || dy.abs() > slop
            }
        };
        if moved {
            match event.id.kind() {
                PointerKind::Mouse | PointerKind::Pen => {
                    if let Some(mousedown_node_id) = doc.mousedown_node_id {
                        let node = &doc.nodes[mousedown_node_id];
                        if let Some(style) = node.primary_styles() {
                            let user_select = style.clone_user_select();
                            if user_select == UserSelect::None {
                                // Do nothing. Continue with rest of function
                            } else if user_select == UserSelect::Auto {
                                if let Some(parent) = node.parent {
                                    let node = &doc.nodes[parent];
                                    if let Some(style) = node.primary_styles() {
                                        let user_select = style.clone_user_select();
                                        if user_select == UserSelect::None {
                                            // Do nothing. Continue with rest of function
                                        } else {
                                            doc.drag_mode = DragMode::Selecting;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // polyvox R-PMQ.10: a drag that began on a touch thumb moves
                // the thumb, from where the finger went down.
                PointerKind::Finger
                    if dy.abs() >= dx.abs() && touch_thumb_under_press(doc, target).is_some() =>
                {
                    if let Some(node_id) = touch_thumb_under_press(doc, target) {
                        doc.drag_mode = DragMode::ScrollbarDrag(ScrollbarDragState {
                            scrollbar: ScrollbarRef {
                                node_id,
                                axis: AbsoluteAxis::Vertical,
                            },
                            last_pos: doc.mousedown_position.y,
                        });
                    }
                }
                PointerKind::Finger => {
                    let (allow_x, allow_y) = touch_action_pan_axes(doc, target);
                    // If `touch-action` forbids panning on both axes (e.g. `touch-action: none`)
                    // there is nothing to scroll, so don't enter the panning drag mode.
                    if allow_x || allow_y {
                        // polyvox R-PMQ.11: the page follows from where the finger left
                        // the slop. After a slow frame one event may hold a whole flick.
                        let press = doc.touch_press.filter(|press| press.id == event.id);
                        let from = |at: f32, press: f32| {
                            press + (at - press).clamp(-FINGER_SLOP, FINGER_SLOP)
                        };
                        let (now_x, now_y) = (event.screen_x(), event.screen_y());
                        let mut samples = VecDeque::with_capacity(200);
                        samples.extend(press.map(|press| PanSample {
                            time: press.time,
                            dx: 0.0,
                            dy: 0.0,
                        }));
                        doc.drag_mode = DragMode::Panning(PanState {
                            target,
                            last_x: press.map_or(now_x, |press| from(now_x, press.screen.x)),
                            last_y: press.map_or(now_y, |press| from(now_y, press.screen.y)),
                            allow_x,
                            allow_y,
                            samples,
                        });
                    }
                }
            }
        }
    }

    if let DragMode::Panning(state) = &mut doc.drag_mode {
        let target = state.target;
        let (dx, dy) = state.update(timestamp, event.screen_x(), event.screen_y());

        let has_changed = doc.scroll_chain_by(Some(target), dx, dy, timestamp);
        return has_changed;
    }

    if let DragMode::ScrollbarDrag(state) = &mut doc.drag_mode {
        let ScrollbarRef { node_id, axis } = state.scrollbar;
        let pos = match axis {
            AbsoluteAxis::Horizontal => x,
            AbsoluteAxis::Vertical => y,
        };
        let delta_px = (pos - state.last_pos) as f64;
        state.last_pos = pos;

        // Thumb px -> content px. scroll_by uses wheel-delta semantics
        // (positive delta decreases the offset), so negate.
        let ratio = doc.nodes[node_id].scrollbar_drag_ratio(axis);
        let (dx, dy) = match axis {
            AbsoluteAxis::Horizontal => (-delta_px * ratio, 0.0),
            AbsoluteAxis::Vertical => (0.0, -delta_px * ratio),
        };
        let has_changed = doc.scroll_chain_by(Some(node_id), dx, dy, timestamp);
        return has_changed;
    }

    let Some(hit) = doc.hit(x, y) else {
        return changed;
    };

    if changed {
        doc.queue_ua_event(
            hit.node_id,
            DomEventData::MouseEnter(event.clone()),
            timestamp,
        );
    }

    // `target` is the event's canonicalized target (never a layout-generated
    // node), while the hit may be an anonymous block (e.g. bare text wrapped
    // in an anonymous box). Compare against the hit's canonical DOM ancestor
    // so selection drags keep working over anonymous blocks.
    if doc.nearest_non_anonymous_ancestor(hit.node_id) != Some(target) {
        return changed;
    }

    // By shared reference until something is written: a mutable one counts as a
    // content write, and a pointer that only moves writes nothing (polyvox
    // R-PMQ.34).
    let node = &doc.nodes[target];
    let Some(el) = node.data.downcast_element() else {
        // Handle text selection extension for non-element nodes
        if buttons != MouseEventButtons::None
            && doc.drag_mode == DragMode::Selecting
            && doc.extend_text_selection_to_point(x, y)
        {
            changed = true;
        }
        return changed;
    };

    let disabled = el.attr(local_name!("disabled")).is_some();
    if disabled {
        return changed;
    }

    let final_layout = el.layout_data().final_layout;
    if matches!(el.special_data, SpecialElementData::TextInput(_)) {
        if buttons == MouseEventButtons::None {
            return changed;
        }
        let Some(text_input_data) = doc.nodes[target]
            .data
            .downcast_element_mut()
            .and_then(|el| el.text_input_data_mut())
        else {
            return changed;
        };

        let content_box_offset = taffy::Point {
            x: final_layout.padding.left + final_layout.border.left,
            y: final_layout.padding.top
                + final_layout.border.top
                + text_input_data.vertical_centering_offset(final_layout.content_box_height()),
        };

        let scroll_offset = text_input_data.scroll_offset;
        let (scroll_x, scroll_y) = if text_input_data.is_multiline {
            (0.0, scroll_offset)
        } else {
            (scroll_offset, 0.0)
        };

        text_input_data.extend_selection_to_point(
            &mut doc.font_ctx.lock().unwrap(),
            &mut doc.layout_ctx,
            taffy::Point {
                x: hit.x - content_box_offset.x + scroll_x,
                y: hit.y - content_box_offset.y + scroll_y,
            },
        );

        changed = true;
    } else if event.is_mouse()
        && buttons != MouseEventButtons::None
        && doc.drag_mode == DragMode::Selecting
        && doc.extend_text_selection_to_point(x, y)
    {
        changed = true;
    }

    changed
}

/// Record that the pointer has pressed, for counting clicks and detecting drags, and stop
/// a scroll that is under way. Runs for every `pointerdown`, including one whose default
/// action was prevented.
pub(crate) fn record_pointerdown(
    doc: &mut BaseDocument,
    event: &BlitzPointerEvent,
    timestamp: Timestamp,
) {
    let (x, y) = (event.page_x(), event.page_y());
    // Compute click count using the previous mousedown position (before updating)
    // This handles both double-click detection and text input word/line selection
    // TODO: For text inputs, only increment click count if click maps to the same/similar caret position
    doc.click_count = if doc
        .last_mousedown_time
        .is_some_and(|last| timestamp >= last && (timestamp - last) < MULTI_CLICK_INTERVAL)
        && (doc.mousedown_position.x - x).abs() <= 2.0
        && (doc.mousedown_position.y - y).abs() <= 2.0
    {
        doc.click_count + 1
    } else {
        1
    };

    // Update mousedown tracking for next click and selection drag detection
    doc.last_mousedown_time = Some(timestamp);
    doc.mousedown_position = taffy::Point { x, y };
    doc.drag_mode = DragMode::None;
    doc.scroll_animation = ScrollAnimationState::None;
}

/// The default action of a `pointerdown`, which [`record_pointerdown`] has recorded.
pub(crate) fn handle_pointerdown(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &BlitzPointerEvent,
    timestamp: Timestamp,
) {
    let (x, y) = (event.page_x(), event.page_y());
    let (button, mods) = (event.button, event.mods);

    // A finger only moves focus once it is lifted without panning, as the default action
    // of its click (see `handle_click`)
    let moves_focus = button == MouseEventButton::Main && !event.is_finger();

    let Some(hit) = doc.hit(x, y) else {
        // Clear text selection when clicking outside any element
        doc.clear_text_selection();
        if moves_focus {
            doc.clear_focus_at(timestamp);
        }
        return;
    };

    // Scrollbar thumb drags take precedence over content interactions and
    // are not dispatched to the page (matching native scrollbars). A
    // faded-out thumb doesn't capture: the click goes to the content.
    // A finger takes a touch thumb once it drags (polyvox R-PMQ.10).
    let finger = crate::node::scrollbar::touch_lane().is_some() && doc.touch_press.is_some();
    if button == MouseEventButton::Main && !finger {
        let (_, probe) = doc.hit_with_scrollbar_parts(x, y);
        if let Some(scrollbar) = probe.thumb
            && doc.scrollbar_opacity(scrollbar.node_id) > 0.0
        {
            doc.drag_mode = DragMode::ScrollbarDrag(ScrollbarDragState {
                scrollbar,
                last_pos: match scrollbar.axis {
                    AbsoluteAxis::Horizontal => x,
                    AbsoluteAxis::Vertical => y,
                },
            });
            doc.shell_provider.request_redraw();
            return;
        }
        // A press on a visible track pages the scroller toward the press,
        // one 87.5% step per press, and does not reach the content under
        // the overlay (polyvox R-OMS.40). Held-press auto-repeat is not
        // replicated.
        if let Some((scrollbar, direction)) = probe.track
            && doc.scrollbar_opacity(scrollbar.node_id) > 0.0
        {
            let step = direction * doc.nodes[scrollbar.node_id].scrollbar_page_step(scrollbar.axis);
            let (dx, dy) = match scrollbar.axis {
                AbsoluteAxis::Horizontal => (step, 0.0),
                AbsoluteAxis::Vertical => (0.0, step),
            };
            doc.scroll_node_page(scrollbar.node_id, dx, dy, timestamp);
            doc.drag_mode = DragMode::ScrollbarTrack;
            doc.show_scrollbars(scrollbar.node_id);
            doc.shell_provider.request_redraw();
            return;
        }
    }

    // Use hit.node_id for determining the actual clicked element.
    // This may differ from `target` for anonymous blocks (which are layout children
    // but not DOM children), so we use the hit result for text selection.
    let actual_target = hit.node_id;

    // Check what kind of element we're dealing with and extract needed info
    enum ClickTarget {
        TextInput {
            content_box_offset: taffy::Point<f32>,
            /// Scroll offset of the input along each axis, in CSS pixels.
            scroll: taffy::Point<f32>,
        },
        Disabled,
        SelectableText,
    }

    let click_target = {
        let node = &doc.nodes[actual_target];
        match node.data.downcast_element() {
            Some(el) if el.has_attr(local_name!("disabled")) => ClickTarget::Disabled,
            Some(el) => {
                if let SpecialElementData::TextInput(ref text_input_data) = el.special_data {
                    let content_box_offset = taffy::Point {
                        x: node.final_layout().padding.left + node.final_layout().border.left,
                        y: node.final_layout().padding.top
                            + node.final_layout().border.top
                            + node.text_input_v_centering_offset() as f32,
                    };
                    let scroll_offset = text_input_data.scroll_offset;
                    let scroll = if text_input_data.is_multiline {
                        taffy::Point {
                            x: 0.0,
                            y: scroll_offset,
                        }
                    } else {
                        taffy::Point {
                            x: scroll_offset,
                            y: 0.0,
                        }
                    };
                    ClickTarget::TextInput {
                        content_box_offset,
                        scroll,
                    }
                } else {
                    ClickTarget::SelectableText
                }
            }
            None => ClickTarget::SelectableText,
        }
    };

    match click_target {
        ClickTarget::Disabled => (),
        // A press with any button but the primary one that lands inside the
        // current selection leaves it alone, so the context menu a right-click
        // opens still has the selection to copy. Outside one, a right press
        // collapses it to the press point exactly as a left press does: Blink
        // on Windows has no button test in `HandleSingleClick`, only the
        // `Selection().Contains` early return (polyvox R-OIP.5, measured with
        // `Input.dispatchMouseEvent` against Edge 141).
        ClickTarget::SelectableText
            if button != MouseEventButton::Main && doc.text_selection_contains_point(x, y) => {}
        ClickTarget::SelectableText => {
            // Handle text selection for non-input elements. A double click
            // selects the word and a triple click the line, as the TextInput
            // arm below does inside a field (polyvox R-OMS.40).
            if let Some((inline_root_id, range)) = doc.find_text_range(x, y, doc.click_count) {
                doc.set_text_selection(inline_root_id, range.start, inline_root_id, range.end);
                doc.shell_provider.request_redraw();
            } else if let Some((inline_root_id, byte_offset)) = doc.find_text_position(x, y) {
                doc.set_text_selection(inline_root_id, byte_offset, inline_root_id, byte_offset);
                doc.shell_provider.request_redraw();
            } else {
                doc.clear_text_selection();
            }

            if moves_focus {
                doc.focus_nearest_focussable_ancestor_at(target, timestamp);
            }
        }
        ClickTarget::TextInput {
            content_box_offset,
            scroll,
        } => {
            // Clear general text selection when focusing a text input
            doc.clear_text_selection();

            let point = taffy::Point {
                x: hit.x - content_box_offset.x + scroll.x,
                y: hit.y - content_box_offset.y + scroll.y,
            };

            // Now get mutable access to the text input
            let click_count = doc.click_count;
            let node = &mut doc.nodes[actual_target];
            let el = node.data.downcast_element_mut().unwrap();
            if let SpecialElementData::TextInput(ref mut text_input_data) = el.special_data {
                // Same rule inside a field: a non-primary press within the
                // field's own selection keeps it (polyvox R-OIP.5). Inclusive
                // at both ends, like `text_selection_contains_point`.
                // Layout coordinates, scaled the way `click_at_point` scales.
                let editor = &text_input_data.editor;
                let (tx, ty) = (point.x * editor.get_scale(), point.y * editor.get_scale());
                let keep = button != MouseEventButton::Main
                    && !editor.raw_selection().is_collapsed()
                    && editor.try_layout().is_some_and(|layout| {
                        let at = parley::Cursor::from_point(layout, tx, ty).index();
                        let range = editor.raw_selection().text_range();
                        range.start <= at && at <= range.end
                    });

                let mut font_ctx = doc.font_ctx.lock().unwrap();
                if !keep {
                    text_input_data.click_at_point(
                        &mut font_ctx,
                        &mut doc.layout_ctx,
                        point,
                        click_count,
                        mods.shift(),
                    );
                }
            }

            doc.set_focus_to_at(hit.node_id, timestamp);
        }
    }
}

/// Runs for every `pointerup`, including one whose default action was prevented: the drag
/// under way still ends and the click is still dispatched, as neither is `pointerup`'s
/// default action.
pub(crate) fn handle_pointerup(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &BlitzPointerEvent,
    default_prevented: bool,
    timestamp: Timestamp,
) {
    if doc.devtools().highlight_hover {
        let mut node = doc.get_node(target).unwrap();
        if event.button == MouseEventButton::Secondary {
            if let Some(parent_id) = node.layout_parent.get() {
                node = doc.get_node(parent_id).unwrap();
            }
        }
        doc.debug_log_node(node.id);
        doc.devtools_mut().highlight_hover = false;
        return;
    }

    // Reset Document's drag state to DragMode::None, storing the state
    // locally for use within this function
    let drag_mode = doc.drag_mode.take();

    // Don't dispatch click if we were doing a text selection drag or panning
    // the document with a touch. Nor for a prevented touch or pen: that may be a
    // prevented `touchend`, which does suppress the click.
    let mut do_click = drag_mode == DragMode::None && (!default_prevented || event.is_mouse());

    // polyvox R-OLR.2: a finger clicks only when its own press is still clean,
    // and only the element it went down on (or something inside it). A lift
    // over a neighbor after a short roll still clicks the pressed element; a
    // second finger, a scroll gesture or a stopped fling clicks nothing.
    let mut click_target = target;
    if event.is_finger() {
        match doc.touch_press {
            Some(press) if press.id == event.id && !press.cancelled => {
                if let Some(pressed) = press.node
                    && !doc.node_chain(target).contains(&pressed)
                {
                    click_target = pressed;
                }
            }
            _ => do_click = false,
        }
    }

    // Repaint so a dragged scrollbar thumb drops its active styling, and
    // restart its fade-out delay now that the drag no longer holds it shown
    if let DragMode::ScrollbarDrag(state) = &drag_mode {
        doc.show_scrollbars(state.scrollbar.node_id);
        doc.shell_provider.request_redraw();
    }

    if let DragMode::Panning(state) = &drag_mode
        && !default_prevented
        && let Some(fling) = state.generate_fling(timestamp, timestamp + input_clock::age())
    {
        doc.scroll_animation = ScrollAnimationState::Fling(fling);
        doc.shell_provider.request_redraw();
    }

    if do_click {
        match event.button {
            MouseEventButton::Main => {
                doc.queue_ua_event(click_target, DomEventData::Click(event.clone()), timestamp);
            }
            MouseEventButton::Secondary => {
                doc.queue_ua_event(target, DomEventData::AuxClick(event.clone()), timestamp);
                doc.queue_ua_event(target, DomEventData::ContextMenu(event.clone()), timestamp);
            }
            MouseEventButton::Auxiliary | MouseEventButton::Fourth | MouseEventButton::Fifth => {
                doc.queue_ua_event(target, DomEventData::AuxClick(event.clone()), timestamp);
            }
        }
    }
}

pub(crate) fn handle_click(
    doc: &mut BaseDocument,
    target: NodeId,
    event: &BlitzPointerEvent,
    timestamp: Timestamp,
) {
    // polyvox R-OZO.8: a finger's tap moves focus here, after the click's handlers, so a
    // page that prevents the click keeps the focused field (a picker whose rows leave its
    // search field, and the on-screen keyboard, alone). A prevented `pointerdown` does not
    // keep it: every Polyvox kit control prevents that one, and a tap on a control still
    // takes the focus from a field. A mouse and a pen moved focus on the press.
    if event.is_finger() {
        doc.focus_nearest_focussable_ancestor_at(target, timestamp);
    }

    let double_click_event = event.clone();

    let mut maybe_node_id = Some(target);
    'matched: {
        while let Some(node_id) = maybe_node_id {
            let maybe_element = {
                let node = &mut doc.nodes[node_id];
                node.data.downcast_element_mut()
            };

            let Some(el) = maybe_element else {
                maybe_node_id = doc.nodes[node_id].parent;
                continue;
            };

            let disabled = el.attr(local_name!("disabled")).is_some();
            if disabled {
                break 'matched;
            }

            if let SpecialElementData::TextInput(_) = el.special_data {
                break 'matched;
            }

            match el.name.local {
                local_name!("input") if el.attr(local_name!("type")) == Some("checkbox") => {
                    let mut is_checked = false;
                    doc.snapshot_node_and(node_id, ElementState::CHECKED, |node| {
                        if let Some(el) = node.element_data_mut() {
                            is_checked = BaseDocument::toggle_checkbox(el);
                        }
                        node.mark_ancestors_dirty();
                    });
                    let value = is_checked.to_string();
                    doc.queue_ua_event(
                        node_id,
                        DomEventData::Input(BlitzInputEvent {
                            value: value.clone(),
                        }),
                        timestamp,
                    );
                    doc.queue_ua_event(
                        node_id,
                        DomEventData::Change(BlitzInputEvent { value }),
                        timestamp,
                    );
                    doc.set_focus_to_at(node_id, timestamp);
                    break 'matched;
                }
                local_name!("input") if el.attr(local_name!("type")) == Some("radio") => {
                    let was_checked = el.checkbox_input_checked().unwrap_or(false);
                    if let Some(radio_set) = el.attr(local_name!("name")).map(str::to_string) {
                        BaseDocument::toggle_radio(doc, radio_set, node_id);
                    } else if el.checkbox_input_checked().is_some() {
                        doc.snapshot_node_and(node_id, ElementState::CHECKED, |node| {
                            if let Some(el) = node.element_data_mut() {
                                el.set_checkbox_input_checked(true);
                            }
                            node.mark_ancestors_dirty();
                        });
                    }

                    let is_checked = doc.nodes[node_id]
                        .element_data()
                        .and_then(|el| el.checkbox_input_checked())
                        .unwrap_or(false);
                    if !was_checked && is_checked {
                        let value = String::from("true");
                        doc.queue_ua_event(
                            node_id,
                            DomEventData::Input(BlitzInputEvent {
                                value: value.clone(),
                            }),
                            timestamp,
                        );
                        doc.queue_ua_event(
                            node_id,
                            DomEventData::Change(BlitzInputEvent { value }),
                            timestamp,
                        );
                    }

                    doc.set_focus_to_at(node_id, timestamp);

                    break 'matched;
                }
                // Activating the first <summary> of a <details> element toggles
                // the details' `open` attribute (expand/collapse).
                local_name!("summary") => {
                    if let Some(parent_id) = doc.nodes[node_id].parent {
                        let parent = &doc.nodes[parent_id];
                        let is_first_summary = parent
                            .data
                            .is_element_with_tag_name(&local_name!("details"))
                            && parent.children.iter().copied().find(|&child_id| {
                                doc.nodes[child_id]
                                    .data
                                    .is_element_with_tag_name(&local_name!("summary"))
                            }) == Some(node_id);

                        if is_first_summary {
                            doc.toggle_details_open(parent_id);
                            doc.set_focus_to_at(node_id, timestamp);
                            break 'matched;
                        }
                    }
                }
                // Clicking labels triggers click, and possibly input event, of associated input
                local_name!("label") => {
                    if let Some(target_node_id) =
                        doc.label_bound_input_element(node_id).map(|n| n.id)
                    {
                        // Apply default click event action for target node
                        let target_node = doc.get_node_mut(target_node_id).unwrap();
                        let disabled = target_node
                            .element_data()
                            .is_some_and(|el| el.has_attr(local_name!("disabled")));
                        let syn_event = target_node.synthetic_click_event_data(event.mods);
                        handle_click(doc, target_node_id, &syn_event, timestamp);
                        if !disabled {
                            doc.set_focus_to_at(target_node_id, timestamp);
                        }
                        break 'matched;
                    }
                }
                local_name!("a") => {
                    if let Some(href) = el.attr(local_name!("href")).map(str::to_string) {
                        if let Some(url) = doc.url.resolve_relative(&href) {
                            // If the link only differs from the current document URL by its
                            // fragment (this includes links whose href is just `#fragment`),
                            // perform in-page fragment navigation (scrolling) instead of a
                            // full navigation.
                            if url.fragment().is_some() && doc.url.is_same_document(&url) {
                                doc.scroll_to_fragment(url.fragment().unwrap_or_default());
                            } else {
                                doc.navigation_provider.navigate_to(NavigationOptions::new(
                                    url,
                                    None,
                                    doc.id(),
                                ));
                            }
                        } else {
                            #[cfg(feature = "tracing")]
                            tracing::warn!("{href} is not parseable as a url. : {:?}", *doc.url);
                        }
                        break 'matched;
                    } else {
                        #[cfg(feature = "tracing")]
                        tracing::info!("Clicked link without href: {:?}", el.attrs());
                    }
                }
                local_name!("input") | local_name!("button")
                    if el.is_submit_button() || el.attr(local_name!("type")) == Some("submit") =>
                {
                    if let Some(form_owner) = doc.controls_to_form.get(&node_id).copied() {
                        doc.queue_submit_form(form_owner, Some(node_id), timestamp);
                    }
                }
                #[cfg(feature = "file-input")]
                local_name!("input") if el.attr(local_name!("type")) == Some("file") => {
                    use crate::qual_name;
                    //TODO: Handle accept attribute https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Attributes/accept by passing an appropriate filter
                    let multiple = el.attr(local_name!("multiple")).is_some();
                    let files = doc.shell_provider.open_file_dialog(multiple, None);

                    if let Some(file) = files.first() {
                        el.attrs
                            .set(qual_name!("value", html), &file.to_string_lossy());
                    }
                    let text_content = match files.len() {
                        0 => "No Files Selected".to_string(),
                        1 => files
                            .first()
                            .unwrap()
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string(),
                        x => format!("{x} Files Selected"),
                    };

                    if files.is_empty() {
                        el.special_data = SpecialElementData::None;
                    } else {
                        el.special_data = SpecialElementData::FileInput(files.into())
                    }
                    let child_label_id = doc.nodes[node_id].children[1];
                    let child_text_id = doc.nodes[child_label_id].children[0];
                    let text_data = doc.nodes[child_text_id]
                        .text_data_mut()
                        .expect("Text data not found");
                    text_data.content = text_content;
                }
                _ => {}
            }

            // No match. Recurse up to parent.
            maybe_node_id = doc.nodes[node_id].parent;
        }
    }

    // Dispatch double-click event if this is the second click in quick succession
    // (click_count was already computed in handle_mousedown)
    if doc.click_count == 2 {
        doc.queue_ua_event(
            target,
            DomEventData::DoubleClick(double_click_event),
            timestamp,
        );
    }
}
