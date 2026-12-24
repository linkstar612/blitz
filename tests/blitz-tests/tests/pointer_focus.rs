//! Pressing the pointer on an element focuses its nearest focusable inclusive
//! ancestor (including `tabindex="-1"` elements), and clears focus when there is
//! none. Mice move focus on pointerdown, fingers on a tap.

use blitz_dom::{Document, EventDriver, EventHandler, NodeId};
use blitz_test_harness::{
    Harness, HarnessOptions, mouse_pointer_event, pointer_event, touch_pointer_event,
};
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, DomEvent, EventState, MouseEventButton, MouseEventButtons,
    UiEvent, UiEventData,
};
use keyboard_types::Modifiers;

fn harness() -> Harness {
    Harness::from_html_with(
        r##"<html><body style="margin:0">
            <input id="text" type="text" style="display:block; width:100px; height:20px;">
            <button id="button" type="button" style="display:block; width:100px; height:20px;"><span id="label">Go</span></button>
            <div id="roving" tabindex="-1" style="width:100px; height:20px;"><span id="item">Item</span></div>
            <div id="plain" style="width:100px; height:20px;">Plain</div>
            <a id="link" href="#plain" style="display:block; width:100px; height:20px;">Link</a>
            <label id="for-text" for="text" style="display:block; width:100px; height:20px;">Text</label>
            <button id="disabled" disabled style="display:block; width:100px; height:20px;">Off</button>
        </body></html>"##,
        HarnessOptions {
            width: 200,
            height: 200,
            ..Default::default()
        },
    )
}

#[test]
fn clicking_a_button_focuses_it() {
    let mut harness = harness();
    harness.click("#text");
    harness.click("#label");
    assert_eq!(harness.focused(), Some(harness.node("#button")));
}

#[test]
fn clicking_an_already_focused_button_keeps_focus_without_blur() {
    let mut harness = harness();
    let button = harness.node("#button");
    assert!(harness.doc.set_focus_to(button));
    assert_eq!(harness.focused(), Some(button));

    let (x, y) = harness.center_of("#button");
    let events = harness.dispatch_recorded([
        UiEvent::untimed(UiEventData::PointerDown(mouse_pointer_event(x, y))),
        UiEvent::untimed(UiEventData::PointerUp(mouse_pointer_event(x, y))),
    ]);

    assert_eq!(harness.focused(), Some(button));
    assert!(events.iter().any(|name| name == "click"));
    assert!(
        !events
            .iter()
            .any(|name| matches!(name.as_str(), "blur" | "focusout" | "focus" | "focusin")),
        "clicking an already-focused button should not emit focus/blur events, got {events:?}"
    );
}

#[test]
fn clicking_inside_a_negative_tabindex_element_focuses_it() {
    let mut harness = harness();
    harness.click("#item");
    assert_eq!(harness.focused(), Some(harness.node("#roving")));
}

#[test]
fn clicking_a_link_focuses_it() {
    let mut harness = harness();
    harness.click("#link");
    assert_eq!(harness.focused(), Some(harness.node("#link")));
}

#[test]
fn focus_moves_on_pointerdown() {
    let mut harness = harness();
    let (x, y) = harness.center_of("#button");
    harness.mouse_down_at(x, y);
    assert_eq!(harness.focused(), Some(harness.node("#button")));
}

#[test]
fn clicking_unfocusable_content_clears_focus() {
    let mut harness = harness();
    harness.click("#button");
    harness.click("#plain");
    // With nothing focused, focus falls back to the root element
    assert_eq!(harness.focused(), Some(harness.node("html")));
}

#[test]
fn clicking_a_disabled_element_leaves_focus_unchanged() {
    let mut harness = harness();
    harness.click("#button");
    harness.click("#disabled");
    assert_eq!(harness.focused(), Some(harness.node("#button")));
}

#[test]
fn fingers_move_focus_on_tap_not_touchstart() {
    let mut harness = harness();
    harness.click("#text");
    let (x, y) = harness.center_of("#button");
    harness.touch_down(1, x, y);
    assert_eq!(harness.focused(), Some(harness.node("#text")));
    harness.touch_up(1, x, y);
    assert_eq!(harness.focused(), Some(harness.node("#button")));
}

/// Prevents the default action of every event of one name.
struct Prevent(&'static str);

impl EventHandler for Prevent {
    fn handle_event(
        &mut self,
        _chain: &[NodeId],
        event: &mut DomEvent,
        _doc: &mut dyn Document,
        event_state: &mut EventState,
    ) {
        if event.name() == self.0 {
            event_state.prevent_default();
        }
    }
}

/// Press and release on `selector` while every event named `prevented` is prevented.
fn press_preventing(
    harness: &mut Harness,
    selector: &str,
    prevented: &'static str,
    pointer: fn(f32, f32) -> BlitzPointerEvent,
) {
    let (x, y) = harness.center_of(selector);
    let mut driver = EventDriver::new(&mut harness.doc, Prevent(prevented));
    driver.handle_ui_event(UiEvent::untimed(UiEventData::PointerDown(pointer(x, y))));
    driver.handle_ui_event(UiEvent::untimed(UiEventData::PointerUp(pointer(x, y))));
}

fn finger(x: f32, y: f32) -> BlitzPointerEvent {
    touch_pointer_event(1, x, y)
}

fn pen(x: f32, y: f32) -> BlitzPointerEvent {
    pointer_event(
        BlitzPointerId::pen(),
        x,
        y,
        MouseEventButton::Main,
        MouseEventButtons::None,
        Modifiers::default(),
    )
}

/// polyvox R-OZO.8: a picker's rows prevent the click so that its search field, and the
/// on-screen keyboard, stay as they are.
#[test]
fn a_finger_whose_click_is_prevented_leaves_focus_alone() {
    let mut harness = harness();
    harness.click("#text");
    for selector in ["#plain", "#button"] {
        press_preventing(&mut harness, selector, "click", finger);
        assert_eq!(
            harness.focused(),
            Some(harness.node("#text")),
            "a tap on {selector} moved the focus"
        );
    }
    harness.tap("#plain");
    assert_eq!(harness.focused(), Some(harness.node("html")));
}

/// polyvox R-OZO.8: a control that prevents its press still takes the focus from a field
/// when a finger taps it, which puts the on-screen keyboard away.
#[test]
fn a_finger_whose_press_is_prevented_still_moves_focus() {
    let mut harness = harness();
    harness.click("#text");
    press_preventing(&mut harness, "#plain", "pointerdown", finger);
    assert_eq!(harness.focused(), Some(harness.node("html")));
}

/// polyvox R-OZO.8: a mouse and a pen move focus on the press, so preventing the press is
/// what keeps it.
#[test]
fn a_mouse_or_pen_whose_press_is_prevented_leaves_focus_alone() {
    let mut harness = harness();
    harness.click("#text");
    for pointer in [mouse_pointer_event, pen] {
        press_preventing(&mut harness, "#plain", "pointerdown", pointer);
        assert_eq!(harness.focused(), Some(harness.node("#text")));
    }
}

#[test]
fn clicking_a_label_focuses_its_control() {
    let mut harness = harness();
    harness.click("#button");
    harness.click("#for-text");
    assert_eq!(harness.focused(), Some(harness.node("#text")));
}
