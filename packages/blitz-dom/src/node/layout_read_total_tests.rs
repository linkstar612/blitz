//! polyvox R-OSU.2: a node with no layout of its own reads a zero layout and
//! takes no hit, instead of aborting the process.
//!
//! Dioxus renders every `if` that renders nothing as a comment node, and loose
//! rsx text is a text node, so a walk of an element's DOM `children` meets
//! both. Since layout state moved onto elements (upstream 0b637cfb, c11ad784)
//! asking either for its layout panicked with "`layout_data` is not available
//! on this node kind", which closed the Polyvox native shell twice (R-ONJ.1,
//! R-OSU.1). Each read below is one an app makes through the public API.

use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};

use crate::{Attribute, BaseDocument, DocumentConfig, qual_name};

/// `<div style="height:40px">` holding a comment placeholder, a text node and
/// a 20 px tall child element, in that order.
fn make_doc() -> (BaseDocument, NodeId, NodeId, NodeId, NodeId) {
    let mut doc = BaseDocument::new(DocumentConfig {
        viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
        ..Default::default()
    });
    doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
        "html, body, div { display: block; }",
    ));
    let root_id = doc.root_node().id;
    let style = |value: &str| Attribute {
        name: qual_name!("style"),
        value: value.to_string(),
    };
    let mut mutator = doc.mutate();
    let html = mutator.create_element(qual_name!("html"), vec![]);
    let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
    let list = mutator.create_element(qual_name!("div"), vec![style("width:300px")]);
    let comment = mutator.create_comment_node("placeholder");
    let text = mutator.create_text_node("hello");
    let row = mutator.create_element(qual_name!("div"), vec![style("height:20px")]);
    mutator.append_children(list, &[comment, text, row]);
    mutator.append_children(body, &[list]);
    mutator.append_children(html, &[body]);
    mutator.append_children(root_id, &[html]);
    drop(mutator);
    doc.resolve_at_frame_time();
    (doc, list, comment, text, row)
}

#[test]
fn a_comment_and_a_text_node_read_a_zero_layout() {
    let (doc, list, comment, text, row) = make_doc();
    for (id, kind) in [(comment, "comment"), (text, "text")] {
        let node = doc.get_node(id).expect("node");
        assert!(!node.has_layout_data(), "a {kind} node has no layout state");
        let l = node.final_layout();
        assert_eq!(
            (l.size.width, l.size.height),
            (0.0, 0.0),
            "{kind}: final_layout"
        );
        assert_eq!(
            (l.location.x, l.location.y),
            (0.0, 0.0),
            "{kind}: final_layout"
        );
        assert_eq!(l.scroll_height(), 0.0, "{kind}: scroll_height");
        let u = node.unrounded_layout();
        assert_eq!(
            (u.size.width, u.size.height),
            (0.0, 0.0),
            "{kind}: unrounded_layout"
        );
        let s = node.scroll_offset();
        assert_eq!((s.x, s.y), (0.0, 0.0), "{kind}: scroll_offset");
        let _ = node.absolute_position(0.0, 0.0);
        let _ = node.absolute_position_unrounded();
        let _ = doc.get_client_bounding_rect(id);
    }
    // The elements around them keep their real boxes.
    let list = doc.get_node(list).expect("list");
    assert!(list.has_layout_data());
    assert!(
        list.final_layout().size.height >= 20.0,
        "the list holds its 20 px row"
    );
    let row = doc.get_node(row).expect("row");
    assert_eq!(row.final_layout().size.height, 20.0);
}

/// The children walk the Polyvox overlay ran on every wheel (R-OSU.1): the
/// bottom of the in-flow children, read off every DOM child.
#[test]
fn a_walk_of_every_dom_child_reading_layout_returns() {
    let (doc, list, _, _, _) = make_doc();
    let list = doc.get_node(list).expect("list");
    let bottom = list
        .children
        .iter()
        .map(|&id| {
            let l = doc.get_node(id).expect("child").final_layout();
            l.location.y + l.size.height
        })
        .fold(0.0_f32, f32::max);
    assert!(bottom >= 20.0, "the row's box still counts: {bottom}");
}

#[test]
fn a_hit_test_on_a_comment_or_text_node_misses() {
    let (doc, _, comment, text, _) = make_doc();
    for id in [comment, text] {
        let node = doc.get_node(id).expect("node");
        assert!(
            node.hit(1.0, 1.0, 1.0).is_none(),
            "a node with no box takes no hit"
        );
    }
}
