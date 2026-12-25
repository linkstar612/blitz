//! polyvox R-OLR.2: a finger that scrolls never selects.
//!
//! Each test drives `EventDriver` the way the shell does (a synthetic move,
//! then the button event) with a handler that cancels `pointerdown`, as every
//! Polyvox kit control does, and records where clicks land.

use std::sync::Arc;
use std::time::Duration;

use atomic_refcell::AtomicRefCell;
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, DomEvent, DomEventData, EventState, MouseEventButton,
    MouseEventButtons, PointerCoords, PointerDetails, UiEvent, UiEventData,
};
use blitz_traits::input_clock;
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use keyboard_types::Modifiers;

use crate::events::DragMode;
use crate::scrolling::{FlingState, ScrollAnimationState};
use crate::{
    Attribute, BaseDocument, Document, DocumentConfig, EventDriver, EventHandler, qual_name,
};

/// Cancels every `pointerdown` and records the target of every `click`.
struct Recorder<'a> {
    clicks: &'a mut Vec<NodeId>,
}

thread_local! {
    /// Targets of every `pointerleave`, in order.
    static LEAVES: std::cell::RefCell<Vec<NodeId>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Targets of every `pointerenter`, in order.
    static ENTERS: std::cell::RefCell<Vec<NodeId>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl EventHandler for Recorder<'_> {
    fn handle_event(
        &mut self,
        _chain: &[NodeId],
        event: &mut DomEvent,
        _doc: &mut dyn Document,
        event_state: &mut EventState,
    ) {
        match event.data {
            DomEventData::PointerDown(_) => event_state.prevent_default(),
            DomEventData::Click(_) => self.clicks.push(event.target),
            DomEventData::PointerLeave(_) => LEAVES.with(|l| l.borrow_mut().push(event.target)),
            DomEventData::PointerEnter(_) => ENTERS.with(|l| l.borrow_mut().push(event.target)),
            _ => {}
        }
    }
}

/// A 100 px tall scroller with ten 40 px rows, each `touch-action: none` when
/// `pinned`, so a drag over them can never become a pan.
fn make_doc(pinned: bool) -> (BaseDocument, Vec<NodeId>) {
    let mut doc = BaseDocument::new(DocumentConfig {
        viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
        ..Default::default()
    });
    // No user agent sheet is loaded here, so every element is inline.
    doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
        "html, body, div { display: block; }",
    ));
    let root_id = doc.root_node().id;
    let style = |value: &str| Attribute {
        name: qual_name!("style"),
        value: value.to_string(),
    };
    let row_style = if pinned {
        "height:40px;touch-action:none"
    } else {
        "height:40px"
    };

    let mut mutator = doc.mutate();
    let html = mutator.create_element(qual_name!("html"), vec![]);
    let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
    let list = mutator.create_element(
        qual_name!("div"),
        vec![style("width:300px;height:100px;overflow-y:auto")],
    );
    let rows: Vec<NodeId> = (0..10)
        .map(|_| mutator.create_element(qual_name!("div"), vec![style(row_style)]))
        .collect();
    mutator.append_children(list, &rows);
    mutator.append_children(body, &[list]);
    mutator.append_children(html, &[body]);
    mutator.append_children(root_id, &[html]);
    drop(mutator);

    doc.resolve_at_frame_time();
    (doc, rows)
}

/// The shell's pointer state: pressed buttons, the active fingers and when the
/// next touch happened.
struct Touch {
    buttons: MouseEventButtons,
    active: Arc<AtomicRefCell<Vec<BlitzPointerEvent>>>,
    at: Timestamp,
}

impl Touch {
    fn new() -> Self {
        Self {
            buttons: MouseEventButtons::None,
            active: Arc::new(AtomicRefCell::new(Vec::new())),
            at: Timestamp::ZERO,
        }
    }

    fn event(&self, id: BlitzPointerId, x: f32, y: f32, scroll_y: f32) -> BlitzPointerEvent {
        BlitzPointerEvent {
            id,
            is_primary: true,
            coords: PointerCoords {
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
                page_x: x,
                page_y: y + scroll_y,
            },
            button: MouseEventButton::Main,
            buttons: self.buttons,
            mods: Modifiers::empty(),
            details: PointerDetails::default(),
            element: Default::default(),
            active_pointers: Arc::clone(&self.active),
        }
    }
}

fn drive(doc: &mut BaseDocument, clicks: &mut Vec<NodeId>, event: UiEvent) {
    let mut driver = EventDriver::new(doc, Recorder { clicks });
    driver.handle_ui_event(event);
}

fn down(
    doc: &mut BaseDocument,
    clicks: &mut Vec<NodeId>,
    t: &mut Touch,
    id: BlitzPointerId,
    x: f32,
    y: f32,
) {
    t.buttons |= MouseEventButtons::Primary;
    let ev = t.event(id, x, y, 0.0);
    if id != BlitzPointerId::MOUSE {
        t.active.borrow_mut().push(ev.clone());
        drive(
            doc,
            clicks,
            UiEvent::new(UiEventData::PointerMove(ev.clone()), t.at),
        );
    }
    drive(
        doc,
        clicks,
        UiEvent::new(UiEventData::PointerDown(ev), t.at),
    );
}

fn move_to(
    doc: &mut BaseDocument,
    clicks: &mut Vec<NodeId>,
    t: &Touch,
    id: BlitzPointerId,
    x: f32,
    y: f32,
    scroll_y: f32,
) {
    drive(
        doc,
        clicks,
        UiEvent::new(UiEventData::PointerMove(t.event(id, x, y, scroll_y)), t.at),
    );
}

fn up(
    doc: &mut BaseDocument,
    clicks: &mut Vec<NodeId>,
    t: &mut Touch,
    id: BlitzPointerId,
    x: f32,
    y: f32,
) {
    // The shell XORs the button out of its mask on every release.
    t.buttons ^= MouseEventButtons::Primary;
    if id != BlitzPointerId::MOUSE {
        drive(
            doc,
            clicks,
            UiEvent::new(UiEventData::PointerMove(t.event(id, x, y, 0.0)), t.at),
        );
        t.active.borrow_mut().retain(|p| p.id != id);
    }
    drive(
        doc,
        clicks,
        UiEvent::new(UiEventData::PointerUp(t.event(id, x, y, 0.0)), t.at),
    );
}

const F1: BlitzPointerId = BlitzPointerId::finger(1);
const F2: BlitzPointerId = BlitzPointerId::finger(2);

#[test]
fn a_finger_tap_clicks_the_pressed_row() {
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    move_to(&mut doc, &mut clicks, &t, F1, 53.0, 14.0, 0.0);
    up(&mut doc, &mut clicks, &mut t, F1, 53.0, 14.0);
    assert_eq!(clicks, vec![rows[0]]);
}

#[test]
fn a_finger_drag_where_panning_is_forbidden_clicks_nothing() {
    // touch-action: none keeps the drag from ever becoming a pan, so before
    // R-OLR.2 the release clicked whatever row was under the finger.
    let (mut doc, _rows) = make_doc(true);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 30.0, 0.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 60.0, 0.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 60.0);
    assert!(clicks.is_empty(), "drag clicked {clicks:?}");
}

#[test]
fn a_drag_measured_on_screen_cancels_even_when_the_page_moves_with_the_finger() {
    // The page scrolls under the finger, so page coordinates stay put while
    // the finger travels 40 px on screen.
    let (mut doc, _rows) = make_doc(true);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 50.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 30.0, 20.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 10.0, 40.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 50.0, 0.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 50.0);
    assert!(clicks.is_empty(), "drag clicked {clicks:?}");
}

#[test]
fn a_press_that_stops_a_fling_clicks_nothing() {
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    let fling = FlingState::new(rows[0], Timestamp::ZERO, 0.0, 2.0).expect("a fast flick");
    doc.scroll_animation = ScrollAnimationState::Fling(fling);
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert_eq!(
        doc.scroll_animation,
        ScrollAnimationState::None,
        "a cancelled pointerdown still stops the fling"
    );
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert!(clicks.is_empty(), "the catch clicked {clicks:?}");

    // The next tap is a plain tap again.
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert_eq!(clicks, vec![rows[0]]);
}

/// When a phone hands over what it kept during a slow frame.
const HANDLED: Duration = Duration::from_millis(1_000);

fn after_ms(ms: u64) -> Timestamp {
    Timestamp::ZERO + Duration::from_millis(ms)
}

/// The next touches happened `ms` in, and the shell hands them on only now. It
/// stamps them with their own time and says how old they are.
fn late(t: &mut Touch, ms: u64) {
    t.at = after_ms(ms);
    input_clock::set_age(HANDLED - Duration::from_millis(ms));
}

/// A finger that goes up by `step` px every 10 ms for 100 ms and leaves after `rest_ms` more,
/// with every touch handed on at once, as a phone does after a slow frame. `aged`: the shell
/// says when each of them happened.
fn flick_after_a_slow_frame(step: f32, rest_ms: u64, aged: bool) -> Option<FlingState> {
    let (mut doc, _rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    // Without ages the touches seem to come a tenth of a millisecond apart.
    let at = |t: &mut Touch, ms: u64| {
        if aged {
            late(t, ms);
        } else {
            t.at = Timestamp::ZERO + HANDLED + Duration::from_micros(ms * 10);
        }
    };
    at(&mut t, 0);
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 90.0);
    let mut y = 80.0;
    for i in 1..=11 {
        at(&mut t, i * 10);
        move_to(&mut doc, &mut clicks, &t, F1, 50.0, y, 80.0 - y);
        y -= step;
    }
    at(&mut t, 110 + rest_ms);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, y + step);
    input_clock::set_age(Duration::ZERO);
    match &doc.scroll_animation {
        ScrollAnimationState::Fling(fling) => Some(fling.clone()),
        _ => None,
    }
}

/// polyvox R-PMQ.11: 2 px every 10 ms is 200 px a second, however late the touches arrive.
#[test]
fn a_fling_goes_at_the_speed_of_the_finger_after_a_slow_frame() {
    let fling = flick_after_a_slow_frame(2.0, 0, true).expect("a flick");
    let want = FlingState::new(fling.target, Timestamp::ZERO, 0.0, -0.2).unwrap();
    let off = (fling.way.y / want.way.y - 1.0).abs();
    assert!(off < 0.1, "{} px for {} px", fling.way.y, want.way.y);
    assert!(
        fling.way.y.abs() < 20.0,
        "a slow lift stays about where it is"
    );
    assert_eq!(
        fling.start_time,
        Timestamp::ZERO + HANDLED,
        "it goes on from what is on screen, not from where it would be by now"
    );
}

/// One touch event that holds a whole flick, the most a slow frame can do: the page goes
/// with it from where the finger left the slop, and on.
#[test]
fn a_flick_that_came_as_one_touch_moves_the_page_and_flings() {
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    late(&mut t, 0);
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 90.0);
    late(&mut t, 50);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 40.0, 0.0);
    let list = doc.nodes[rows[0]].parent.unwrap();
    assert_eq!(doc.nodes[list].scroll_offset().y, 42.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 40.0);
    input_clock::set_age(Duration::ZERO);
    let ScrollAnimationState::Fling(fling) = &doc.scroll_animation else {
        panic!("no fling");
    };
    let want = FlingState::new(fling.target, Timestamp::ZERO, 0.0, -0.84).unwrap();
    let off = (fling.way.y / want.way.y - 1.0).abs();
    assert!(off < 0.1, "{} px for {} px", fling.way.y, want.way.y);
}

#[test]
fn a_finger_that_rested_before_it_left_flings_nothing() {
    assert_eq!(flick_after_a_slow_frame(4.0, 150, true), None);
}

/// A shell that knows no ages still flings no faster than Android's fastest.
#[test]
fn touches_without_an_age_fling_no_faster_than_the_fastest() {
    let fling = flick_after_a_slow_frame(6.0, 0, false).expect("a flick");
    let most = FlingState::new(fling.target, Timestamp::ZERO, 0.0, -8.0).unwrap();
    assert_eq!(fling.way.y, most.way.y);
}

#[test]
fn a_second_finger_cancels_both_clicks() {
    let (mut doc, _rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    down(&mut doc, &mut clicks, &mut t, F2, 50.0, 50.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    up(&mut doc, &mut clicks, &mut t, F2, 50.0, 50.0);
    assert!(clicks.is_empty(), "two fingers clicked {clicks:?}");

    // Lifting in the other order clicks nothing either.
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    down(&mut doc, &mut clicks, &mut t, F2, 50.0, 50.0);
    up(&mut doc, &mut clicks, &mut t, F2, 50.0, 50.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert!(clicks.is_empty(), "two fingers clicked {clicks:?}");
}

#[test]
fn a_finger_click_goes_only_to_the_pressed_row() {
    // A 4 px roll across the row edge stays a tap, and the tap belongs to the
    // row the finger went down on, not the one under the lift.
    let (mut doc, rows) = make_doc(true);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 38.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 42.0, 0.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 42.0);
    assert_eq!(clicks, vec![rows[0]]);
}

#[test]
fn a_finger_lift_clears_hover() {
    let (mut doc, _rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    down(&mut doc, &mut clicks, &mut t, F2, 50.0, 50.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert_eq!(doc.get_hover_node_id(), None);
    // A non-primary lift clears it too.
    let ev = {
        t.buttons ^= MouseEventButtons::Primary;
        let mut ev = t.event(F2, 50.0, 50.0, 0.0);
        ev.is_primary = false;
        ev
    };
    drive(
        &mut doc,
        &mut clicks,
        UiEvent::untimed(UiEventData::PointerMove(ev.clone())),
    );
    assert!(doc.get_hover_node_id().is_some());
    t.active.borrow_mut().clear();
    drive(
        &mut doc,
        &mut clicks,
        UiEvent::untimed(UiEventData::PointerUp(ev)),
    );
    assert_eq!(doc.get_hover_node_id(), None);
}

#[test]
fn the_mouse_still_clicks_the_release_target() {
    // Desktop behavior is unchanged: a mouse press released over another row
    // clicks the release target, and no touch press is recorded.
    let (mut doc, rows) = make_doc(true);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(
        &mut doc,
        &mut clicks,
        &mut t,
        BlitzPointerId::MOUSE,
        50.0,
        10.0,
    );
    assert_eq!(doc.touch_press, None);
    up(
        &mut doc,
        &mut clicks,
        &mut t,
        BlitzPointerId::MOUSE,
        50.0,
        50.0,
    );
    assert_eq!(clicks, vec![rows[1]]);
}

#[test]
fn a_finger_lift_sends_pointerleave_to_the_pressed_row() {
    // The settings rail lights a row on pointerenter and darkens it on
    // pointerleave. A silent hover clear left every row a drag ended on lit.
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 50.0, 0.0);
    LEAVES.with(|l| l.borrow_mut().clear());
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 50.0);
    assert_eq!(doc.get_hover_node_id(), None);
    assert!(
        LEAVES.with(|l| l.borrow().contains(&rows[0])),
        "the lift sent no pointerleave to the row the finger pressed"
    );
}

/// The rows among `ids`, as indexes into `rows`.
fn row_indexes(rows: &[NodeId], ids: &[NodeId]) -> Vec<usize> {
    ids.iter()
        .filter_map(|id| rows.iter().position(|row| row == id))
        .collect()
}

/// Drags F1 from `(50, y0)` to `(50, y1)` in six moves, one layout pass after
/// each (the pass is where hover used to move silently), and returns the rows
/// that got `pointerenter` and `pointerleave` over the whole gesture.
fn drag_rows(
    doc: &mut BaseDocument,
    rows: &[NodeId],
    y0: f32,
    y1: f32,
) -> (Vec<usize>, Vec<usize>) {
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    ENTERS.with(|l| l.borrow_mut().clear());
    LEAVES.with(|l| l.borrow_mut().clear());
    down(doc, &mut clicks, &mut t, F1, 50.0, y0);
    doc.resolve_at_frame_time();
    for i in 1..=6 {
        let y = y0 + (y1 - y0) * i as f32 / 6.0;
        move_to(doc, &mut clicks, &t, F1, 50.0, y, 0.0);
        doc.resolve_at_frame_time();
    }
    up(doc, &mut clicks, &mut t, F1, 50.0, y1);
    doc.resolve_at_frame_time();
    assert!(clicks.is_empty(), "the drag clicked {clicks:?}");
    assert_eq!(doc.get_hover_node_id(), None, "hover outlived the lift");
    (
        ENTERS.with(|l| row_indexes(rows, &l.borrow())),
        LEAVES.with(|l| row_indexes(rows, &l.borrow())),
    )
}

#[test]
fn a_finger_drag_that_cannot_scroll_enters_and_leaves_only_the_pressed_row() {
    // The emulator's drag over the settings rail: the finger crosses three
    // rows and none of them scrolls. Touch has no hover, so only the pressed
    // row is entered, and the lift leaves it.
    let (mut doc, rows) = make_doc(true);
    let (entered, left) = drag_rows(&mut doc, &rows, 90.0, 10.0);
    assert_eq!(entered, vec![2], "rows entered");
    assert_eq!(left, vec![2], "rows left");
}

#[test]
fn a_finger_drag_that_scrolls_enters_and_leaves_only_the_pressed_row() {
    // Rows scroll under the still finger between moves. The layout pass used
    // to re-resolve hover onto them with no boundary events, so the entered
    // row never saw its leave and stayed lit.
    let (mut doc, rows) = make_doc(false);
    let list = doc.nodes[rows[0]].parent.expect("the list");
    let (entered, left) = drag_rows(&mut doc, &rows, 90.0, 10.0);
    assert!(
        doc.nodes[list].scroll_offset().y > 40.0,
        "the drag did not scroll the list: {:?}",
        doc.nodes[list].scroll_offset()
    );
    assert_eq!(entered, vec![2], "rows entered");
    assert_eq!(left, vec![2], "rows left");
}

/// winit on X11 reports the first finger as a mouse move as well, just before
/// the finger's own press or move, with the button the finger holds
/// (`xinput2_touch` in winit-x11, polyvox R-PNJ.1). The lift has none.
fn x11_echo(doc: &mut BaseDocument, clicks: &mut Vec<NodeId>, t: &Touch, x: f32, y: f32) {
    move_to(doc, clicks, t, BlitzPointerId::MOUSE, x, y, 0.0);
}

#[test]
fn an_x11_finger_drag_scrolls_and_selects_nothing() {
    let (mut doc, rows) = make_doc(false);
    let list = doc.nodes[rows[0]].parent.expect("the list");
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    x11_echo(&mut doc, &mut clicks, &t, 50.0, 90.0);
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 90.0);
    for i in 1..=8 {
        let y = 90.0 - 10.0 * i as f32;
        x11_echo(&mut doc, &mut clicks, &t, 50.0, y);
        assert_ne!(doc.drag_mode, DragMode::Selecting, "the finger selects");
        move_to(&mut doc, &mut clicks, &t, F1, 50.0, y, 0.0);
        doc.resolve_at_frame_time();
    }
    assert!(
        doc.nodes[list].scroll_offset().y > 40.0,
        "the drag did not scroll the list: {:?}",
        doc.nodes[list].scroll_offset()
    );
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    assert!(clicks.is_empty(), "the drag clicked {clicks:?}");
    assert_eq!(doc.get_hover_node_id(), None, "hover outlived the lift");
}

#[test]
fn an_x11_finger_tap_that_rolls_a_little_still_clicks() {
    // 4 px is past the mouse's 2 px selection threshold and inside the
    // finger's 8 px slop.
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    x11_echo(&mut doc, &mut clicks, &t, 50.0, 10.0);
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    x11_echo(&mut doc, &mut clicks, &t, 50.0, 14.0);
    move_to(&mut doc, &mut clicks, &t, F1, 50.0, 14.0, 0.0);
    up(&mut doc, &mut clicks, &mut t, F1, 50.0, 14.0);
    assert_eq!(clicks, vec![rows[0]]);
}

#[test]
fn a_mouse_press_ends_a_finger_whose_lift_was_lost() {
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, mut t) = (Vec::new(), Touch::new());
    let mouse = BlitzPointerId::MOUSE;
    down(&mut doc, &mut clicks, &mut t, F1, 50.0, 10.0);
    // The lift never comes. The shell's own button state starts over.
    t = Touch::new();
    down(&mut doc, &mut clicks, &mut t, mouse, 50.0, 50.0);
    assert_eq!(doc.touch_press, None);
    up(&mut doc, &mut clicks, &mut t, mouse, 50.0, 50.0);
    assert_eq!(clicks, vec![rows[1]]);
    move_to(&mut doc, &mut clicks, &t, mouse, 50.0, 90.0, 0.0);
    assert_eq!(doc.get_hover_node_id(), Some(rows[2]));
}

#[test]
fn mouse_hover_still_follows_the_pointer() {
    let (mut doc, rows) = make_doc(false);
    let (mut clicks, t) = (Vec::new(), Touch::new());
    let mouse = BlitzPointerId::MOUSE;
    ENTERS.with(|l| l.borrow_mut().clear());
    LEAVES.with(|l| l.borrow_mut().clear());
    move_to(&mut doc, &mut clicks, &t, mouse, 50.0, 10.0, 0.0);
    move_to(&mut doc, &mut clicks, &t, mouse, 50.0, 50.0, 0.0);
    move_to(&mut doc, &mut clicks, &t, mouse, 50.0, 90.0, 0.0);
    assert_eq!(doc.get_hover_node_id(), Some(rows[2]));
    assert_eq!(
        ENTERS.with(|l| row_indexes(&rows, &l.borrow())),
        vec![0, 1, 2]
    );
    assert_eq!(LEAVES.with(|l| row_indexes(&rows, &l.borrow())), vec![0, 1]);
}
