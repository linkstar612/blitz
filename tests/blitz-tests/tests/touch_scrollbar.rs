//! polyvox R-PMQ.10: a finger's scrollbar stands clear of the strip the system
//! keeps for its edge swipe, is grabbed over 40 px, and leaves taps to the
//! content. One test: the setting is the process's.

use std::sync::Arc;

use blitz_dom::node::set_touch_scrollbars;
use blitz_dom::{DocumentConfig, EventDriver, NoopEventHandler, ScrollBehavior};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point, PointerCoords,
    PointerDetails, UiEvent, UiEventData,
};
use blitz_traits::shell::{ColorScheme, Viewport};
use taffy::AbsoluteAxis;

fn finger(doc: &mut HtmlDocument, x: f32, y: f32, phase: u8) {
    let event = BlitzPointerEvent {
        id: BlitzPointerId::finger(1),
        is_primary: true,
        coords: PointerCoords {
            page_x: x,
            page_y: y,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        button: MouseEventButton::Main,
        buttons: if phase == 2 {
            MouseEventButtons::None
        } else {
            MouseEventButtons::Primary
        },
        mods: Default::default(),
        details: PointerDetails::default(),
        element: Point::default(),
        active_pointers: Default::default(),
    };
    EventDriver::new(doc, NoopEventHandler).handle_ui_event(UiEvent::untimed(match phase {
        0 => UiEventData::PointerDown(event),
        1 => UiEventData::PointerMove(event),
        _ => UiEventData::PointerUp(event),
    }));
}

#[test]
fn a_finger_drags_the_thumb_one_to_one_and_taps_pass_through() {
    let mut doc = HtmlDocument::from_html(
        r#"<html><body style="margin:0">
            <div id="scroller" style="width:400px; height:500px; overflow-y:auto;">
                <div style="height:10000px;"><input id="box" type="checkbox"
                    style="display:block; position:absolute; top:0; right:30px; width:40px; height:9000px;"></div>
            </div>
        </body></html>"#,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 500, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_frame_time();
    let scroller = doc.query_selector("#scroller").unwrap().unwrap();
    let thumb = |doc: &HtmlDocument| {
        doc.get_node(scroller)
            .unwrap()
            .scrollbar_thumb(AbsoluteAxis::Vertical)
            .unwrap()
    };
    let pointer = thumb(&doc);
    assert_eq!(
        (pointer.x1, pointer.width()),
        (398.0, 10.0),
        "the pointer scrollbar is as it was"
    );

    set_touch_scrollbars(Some(370.0));
    doc.scroll_by(scroller, 0.0, 950.0, ScrollBehavior::Instant);
    let t = thumb(&doc);
    assert_eq!((t.x1, t.width(), t.height()), (370.0, 4.0, 48.0), "{t:?}");

    // 30 px left of the thin thumb, still on it for a finger.
    let (x, y) = (340.0, t.center().y as f32);
    finger(&mut doc, x, y, 0);
    finger(&mut doc, x, y + 60.0, 1);
    let moved = thumb(&doc);
    assert!(
        (moved.y0 - t.y0 - 60.0).abs() < 1.0,
        "the thumb went {} px for a finger's 60",
        moved.y0 - t.y0
    );
    finger(&mut doc, x, y + 60.0, 2);

    // A tap on the same place scrolls nothing and reaches the box under it.
    let before = doc.get_node(scroller).unwrap().scroll_offset().y;
    let y = thumb(&doc).center().y as f32;
    finger(&mut doc, x, y, 0);
    finger(&mut doc, x, y, 2);
    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, before);
    let checkbox = doc.query_selector("#box").unwrap().unwrap();
    assert_eq!(
        doc.get_focussed_node_id(),
        Some(checkbox),
        "the tap clicked the content"
    );
    set_touch_scrollbars(None);
}
