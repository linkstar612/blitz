//! A scroller whose content shrinks under a scroll offset pulls the offset back
//! inside its new range on the next resolve, the way a browser clamps
//! `scrollTop` when scrollable overflow shrinks (polyvox R-OIP.6). Before this,
//! only a later wheel event clamped it, so the box painted nothing until then.

use std::sync::Arc;

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};

const BLUE: [u8; 3] = [0, 0, 255];

/// A 100 px scroller holding `content` px of blue and then `extra` px of
/// filler, so dropping the filler shrinks the overflow to `content`.
fn doc(content: u32, extra: u32) -> HtmlDocument {
    let mut doc = HtmlDocument::from_html(
        &format!(
            r#"<html><body style="margin:0">
            <div id="scroller" style="width:100px; height:100px; overflow-y:auto; background:#ffffff">
                <div style="height:{content}px; background:#0000ff;"></div>
                <div id="extra" style="height:{extra}px; background:#ffffff;"></div>
            </div>
        </body></html>"#
        ),
        DocumentConfig {
            viewport: Some(Viewport::new(100, 100, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

fn pixel(doc: &mut HtmlDocument, x: usize, y: usize) -> [u8; 3] {
    let buffer = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, doc, 1.0, 100, 100, 0, 0),
        100,
        100,
    );
    let idx = (y * 100 + x) * 4;
    [buffer[idx], buffer[idx + 1], buffer[idx + 2]]
}

#[test]
fn shrinking_content_clamps_the_scroll_offset_and_stays_painted() {
    let mut doc = doc(300, 700);
    let scroller = doc.query_selector("#scroller").unwrap().unwrap();
    let extra = doc.query_selector("#extra").unwrap().unwrap();

    // To the end: 1000 of content in a 100 box.
    doc.scroll_node_by(scroller, 0.0, -10_000.0, |_| {});
    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 900.0);

    // The filler goes: 300 of content is left, so the new end is 200.
    doc.mutate().remove_and_drop_node(extra);
    doc.resolve(0.0);

    assert_eq!(
        doc.get_node(scroller).unwrap().scroll_offset().y,
        200.0,
        "the offset was left past the new end of the content"
    );
    assert_eq!(pixel(&mut doc, 40, 50), BLUE, "the content is out of view");
}

#[test]
fn content_that_no_longer_overflows_scrolls_back_to_the_top() {
    let mut doc = doc(50, 950);
    let scroller = doc.query_selector("#scroller").unwrap().unwrap();
    let extra = doc.query_selector("#extra").unwrap().unwrap();
    doc.scroll_node_by(scroller, 0.0, -400.0, |_| {});
    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 400.0);

    doc.mutate().remove_and_drop_node(extra);
    doc.resolve(0.0);

    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 0.0);
    assert_eq!(pixel(&mut doc, 40, 20), BLUE);
}

#[test]
fn an_offset_still_in_range_is_left_alone() {
    let mut doc = doc(300, 700);
    let scroller = doc.query_selector("#scroller").unwrap().unwrap();
    doc.scroll_node_by(scroller, 0.0, -350.0, |_| {});
    doc.resolve(0.0);
    assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 350.0);
}
//! Clamping a scroller's offset during layout (e.g. when its content shrinks past the current
//! scroll offset) emits a `scroll` event with the clamped offset, and emits nothing when the
//! offset did not change.

use blitz_dom::{Document, EventDriver, EventHandler, NodeId, ScrollBehavior};
use blitz_test_harness::Harness;
use blitz_traits::events::{BlitzScrollEvent, DomEvent, DomEventData, EventState};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Default)]
struct RecordingHandler(Rc<RefCell<Vec<(NodeId, &'static str, Option<BlitzScrollEvent>)>>>);

impl EventHandler for RecordingHandler {
    fn handle_event(
        &mut self,
        _chain: &[NodeId],
        event: &mut DomEvent,
        _doc: &mut dyn Document,
        _event_state: &mut EventState,
    ) {
        let scroll = match &event.data {
            DomEventData::Scroll(data) | DomEventData::ScrollEnd(data) => Some(data.clone()),
            _ => None,
        };
        self.0
            .borrow_mut()
            .push((event.target, event.name(), scroll));
    }
}

fn style_attr() -> markup5ever::QualName {
    markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style"))
}

fn resolve_and_drain(
    harness: &mut Harness<blitz_html::HtmlDocument>,
) -> Vec<(NodeId, &'static str, Option<BlitzScrollEvent>)> {
    let mut doc = harness.base_mut();
    doc.resolve_at_time_origin();
    let handler = RecordingHandler::default();
    EventDriver::new(&mut *doc, handler.clone()).flush_pending_events();
    handler.0.take()
}

#[test]
fn clamping_element_scroll_offset_emits_scroll_event() {
    let mut harness = Harness::from_html(
        r#"<html><body style="margin:0">
            <div id="scroller" style="width:100px; height:100px; overflow:scroll">
                <div id="content" style="height:1000px"></div>
            </div>
        </body></html>"#,
    );
    let scroller = harness.node("#scroller");
    let content = harness.node("#content");

    {
        let mut doc = harness.base_mut();
        doc.scroll_to(scroller, 0.0, 500.0, ScrollBehavior::Instant);
    }
    let _ = resolve_and_drain(&mut harness);
    assert_eq!(
        harness.base().get_node(scroller).unwrap().scroll_offset().y,
        500.0
    );

    // Shrink content so max scroll_top becomes 200px (300 - 100)
    harness
        .base_mut()
        .mutate()
        .set_attribute(content, style_attr(), "height:300px");
    let events = resolve_and_drain(&mut harness);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, scroller);
    assert_eq!(events[0].1, "scroll");
    let scroll = events[0].2.as_ref().unwrap();
    assert_eq!(scroll.scroll_top, 200.0);
    assert_eq!(scroll.scroll_height, 300);

    // Shrink content below the scrollport height so scroll_top clamps to 0
    harness
        .base_mut()
        .mutate()
        .set_attribute(content, style_attr(), "height:50px");
    let events = resolve_and_drain(&mut harness);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, scroller);
    assert_eq!(events[0].1, "scroll");
    assert_eq!(events[0].2.as_ref().unwrap().scroll_top, 0.0);
}

#[test]
fn unchanged_element_scroll_offset_emits_no_scroll_event() {
    let mut harness = Harness::from_html(
        r#"<html><body style="margin:0">
            <div id="scroller" style="width:100px; height:100px; overflow:scroll">
                <div id="content" style="height:1000px"></div>
            </div>
        </body></html>"#,
    );
    let scroller = harness.node("#scroller");
    let content = harness.node("#content");

    {
        let mut doc = harness.base_mut();
        doc.scroll_to(scroller, 0.0, 100.0, ScrollBehavior::Instant);
    }
    let _ = resolve_and_drain(&mut harness);

    // Shrink content, but max scroll_top (400px) is still above the current offset (100px)
    harness
        .base_mut()
        .mutate()
        .set_attribute(content, style_attr(), "height:500px");
    assert!(resolve_and_drain(&mut harness).is_empty());
    assert_eq!(
        harness.base().get_node(scroller).unwrap().scroll_offset().y,
        100.0
    );
}

#[test]
fn clamping_viewport_scroll_offset_emits_scroll_event() {
    let mut harness = Harness::from_html(
        r#"<html><body style="margin:0">
            <div id="content" style="height:3000px"></div>
        </body></html>"#,
    );
    let root = harness.node("html");
    let content = harness.node("#content");

    {
        let mut doc = harness.base_mut();
        doc.scroll_to(root, 0.0, 500.0, ScrollBehavior::Instant);
    }
    let _ = resolve_and_drain(&mut harness);
    assert_eq!(harness.base().viewport_scroll().y, 500.0);

    // Shrink content without clamping the current offset: no scroll event
    harness
        .base_mut()
        .mutate()
        .set_attribute(content, style_attr(), "height:2000px");
    assert!(resolve_and_drain(&mut harness).is_empty());

    // Shrink content below the viewport height so viewport scroll clamps to 0
    harness
        .base_mut()
        .mutate()
        .set_attribute(content, style_attr(), "height:100px");
    let events = resolve_and_drain(&mut harness);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, root);
    assert_eq!(events[0].1, "scroll");
    assert_eq!(events[0].2.as_ref().unwrap().scroll_top, 0.0);
}
