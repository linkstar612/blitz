//! A measure must not move the inline boxes the last layout placed (polyvox
//! R-PLU.1).
//!
//! A line of ruby columns is an inline root whose children are inline column
//! flex boxes, a reading over its characters. Taffy asks a column flex box for
//! its height alone and gets it back with a zero width, so a height-only
//! measure of the line put every box at x = 0 on one row. When the layout pass
//! after it was answered from the cache, nothing put them back: a list of heard
//! lines drew every word of the older lines on one spot as soon as a newer line
//! joined the list. The same measure said a wrapped line was one row tall, so
//! its second row ran over what followed.
//!
//! The page below is Study's own around its list, and what changes in that list
//! shows the wrong row count. The pile takes a row that grows around a line: the
//! row's new height is a question the cache has no answer to, so the line is
//! measured, while its own size stays, so its layout comes from the cache.

use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};
use std::sync::Arc;

const CSS: &str = "
    html, body { margin: 0; font: 17px/24px sans-serif; }
    .shell { display: flex; flex-direction: column; height: 600px; }
    .scroll { flex: 1; min-height: 0; overflow-x: hidden; overflow-y: auto; box-sizing: border-box; padding: 20px 24px 28px; }
    .today { display: flex; flex-direction: column; box-sizing: border-box; max-width: 860px; margin: 0 auto; }
    .grid { display: flex; flex-wrap: wrap; align-items: flex-start; gap: 16px; }
    .main { flex: 1000 1 380px; min-width: 0; display: flex; flex-direction: column; }
    .side { flex: 1 1 300px; min-width: 0; display: flex; flex-direction: column; gap: 4px; }
    .card { box-sizing: border-box; padding: 20px; margin-bottom: 16px; }
    .list { display: flex; flex-direction: column; gap: 8px; }
    .row { display: flex; align-items: center; gap: 12px; padding: 8px 10px; }
    .text { flex: 1 1 0%; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
    .line { overflow-wrap: anywhere; }
    .beside { flex: 1 1 0%; min-width: 0; display: flex; }
    .beside > .line { flex: 1 1 0%; min-width: 0; }
    .rb { display: inline-flex; flex-direction: column; align-items: center; vertical-align: bottom; }
    .rt { display: block; font-size: 12px; line-height: 1.3; white-space: nowrap; }
    .base { display: block; line-height: 1.15; }
    .en { font-size: 12px; line-height: 17px; }
    .play { width: 44px; height: 40px; flex: none; }";

/// Words of different lengths, a reading over each.
const WORDS: [(&str, &str); 7] = [
    ("jaa", "So then"),
    ("mugi", "Mugi"),
    ("chan", "chan"),
    ("ga", "is"),
    ("yonderu", "calling"),
    ("no wa", "it"),
    ("satou", "sugar"),
];

fn line() -> String {
    WORDS
        .iter()
        .map(|(rt, base)| {
            format!(r#"<span class="rb"><span class="rt">{rt}</span><span class="base">{base}</span></span>"#)
        })
        .collect()
}

fn row(id: &str) -> String {
    format!(
        r#"<div class="row"><div class="text"><div class="line" id="{id}">{}</div><div class="en" id="{id}-en"></div></div><div class="play"></div></div>"#,
        line()
    )
}

/// Study's page around one card: a scrolled body, two columns in a wrapping
/// row, and the card a block at the end of the first.
fn study(width: u32, card: &str) -> String {
    format!(
        r#"<html><head><style>{CSS}</style></head><body><div class="shell" style="width:{width}px"><div class="scroll"><div class="today"><div class="grid"><div class="main"><div class="card">Speak now</div><div class="card">{card}</div></div><div class="side"><div class="card">Words</div></div></div></div></div></div></body></html>"#
    )
}

fn list(width: u32) -> HtmlDocument {
    let card = format!(
        r#"<div class="en" id="above">Heard just now</div><div class="list"><div id="newer"></div>{}{}</div>"#,
        row("a"),
        row("b")
    );
    resolved(&study(width, &card))
}

fn resolved(html: &str) -> HtmlDocument {
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.set_incremental_layout(true);
    doc.resolve_at_frame_time();
    doc
}

fn id(doc: &HtmlDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().unwrap()
}

type Rect = (f32, f32, f32, f32);

/// `(left, top, right, bottom)` of a node, in document coordinates, before they
/// are rounded: a line and a column inside it round one by one, so a list that
/// moves by part of a pixel moves one of them and not the other.
fn rect(doc: &HtmlDocument, node: NodeId) -> Rect {
    let n = doc.get_node(node).unwrap();
    let p = n.absolute_position_unrounded();
    let (x, y) = (p.x as f32, p.y as f32);
    let s = n.unrounded_layout().size;
    (x, y, x + s.width, y + s.height)
}

/// The columns of one line, relative to the line's own box.
fn columns(doc: &HtmlDocument, line: &str) -> Vec<Rect> {
    let (x, y, ..) = rect(doc, id(doc, line));
    doc.query_selector_all(&format!("{line} > .rb"))
        .unwrap()
        .into_iter()
        .map(|c| rect(doc, c))
        .map(|(l, t, r, b)| (l - x, t - y, r - x, b - y))
        .collect()
}

/// Every column starts where the one before it ended, or on a later row, and
/// the line's box holds all of them.
fn assert_apart(doc: &HtmlDocument, line: &str, when: &str) {
    let cols = columns(doc, line);
    assert_eq!(cols.len(), WORDS.len(), "{line} {when}");
    for (n, w) in cols.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        assert!(
            a.2 - a.0 > 1.0,
            "{line} {when}: column {n} has no width: {a:?}"
        );
        assert!(
            b.0 >= a.2 - 0.5 || b.1 >= a.3 - 0.5,
            "{line} {when}: column {} at {b:?} is drawn over column {n} at {a:?}",
            n + 1
        );
    }
    let (_, top, _, bottom) = rect(doc, id(doc, line));
    let lowest = cols.iter().map(|c| c.3).fold(0.0_f32, f32::max);
    assert!(
        bottom - top >= lowest - 0.5,
        "{line} {when}: its box is {}px tall and its columns reach {lowest}px",
        bottom - top
    );
}

/// The columns of `line` are where they were `before`.
fn assert_in_place(doc: &HtmlDocument, line: &str, before: &[Rect], width: u32) {
    let now = columns(doc, line);
    let near = |a: f32, b: f32| (a - b).abs() < 0.05;
    let same = now.len() == before.len()
        && now
            .iter()
            .zip(before)
            .all(|(a, b)| near(a.0, b.0) && near(a.1, b.1) && near(a.2, b.2) && near(a.3, b.3));
    assert!(same, "at {width}px: {now:?}, not {before:?}");
}

/// Wide enough for the line on one row, and too narrow for it.
const WIDTHS: [u32; 2] = [620, 300];

#[test]
fn a_line_of_ruby_columns_is_laid_out_apart_and_as_tall_as_its_rows() {
    for width in WIDTHS {
        let doc = list(width);
        assert_apart(&doc, "#a", "first layout");
        assert_apart(&doc, "#b", "first layout");
    }
    let rows: std::collections::BTreeSet<i32> = columns(&list(300), "#a")
        .iter()
        .map(|c| c.1 as i32)
        .collect();
    assert!(rows.len() > 1, "the narrow line wraps");
}

#[test]
fn a_translation_arriving_under_a_line_leaves_its_columns_in_place() {
    for width in WIDTHS {
        let mut doc = list(width);
        let before = columns(&doc, "#a");
        let en = id(&doc, "#a-en");
        doc.mutate()
            .set_inner_html(en, "So that means she is asking for sugar?");
        doc.resolve_at_frame_time();
        assert_apart(&doc, "#a", "after its translation");
        assert_apart(&doc, "#b", "after the other line's translation");
        assert_in_place(&doc, "#a", &before, width);
    }
}

#[test]
fn a_newer_line_joining_the_list_leaves_the_older_columns_in_place() {
    for width in WIDTHS {
        let mut doc = list(width);
        let before = columns(&doc, "#a");
        for n in 0..3 {
            let slot = id(&doc, "#newer");
            let html = format!("{}{}", row(&format!("n{n}")), row(&format!("m{n}")));
            doc.mutate().set_inner_html(slot, &html);
            doc.resolve_at_frame_time();
            assert_apart(&doc, "#a", "after a newer line");
            assert_apart(&doc, &format!("#n{n}"), "as the newer line");
        }
        assert_in_place(&doc, "#a", &before, width);
    }
}

/// The note over the list growing moves the lines down and nothing else.
#[test]
fn a_note_above_the_list_growing_leaves_the_columns_in_place() {
    for width in WIDTHS {
        let mut doc = list(width);
        let before = columns(&doc, "#a");
        let above = id(&doc, "#above");
        doc.mutate()
            .set_inner_html(above, "Heard just now<br>And another line.");
        doc.resolve_at_frame_time();
        assert_apart(&doc, "#a", "after the note grew");
        assert_apart(&doc, "#b", "after the note grew");
        assert_in_place(&doc, "#a", &before, width);
    }
}

/// A note beside the line grows, and with it the row they share.
#[test]
fn a_row_growing_around_a_line_leaves_its_columns_in_place() {
    for width in WIDTHS {
        let card = format!(
            r#"<div class="list"><div class="row"><div class="beside"><div class="line" id="a">{}</div></div><div class="en" id="aside" style="width:90px; flex:none">Hm.</div></div></div>"#,
            line()
        );
        let mut doc = resolved(&study(width, &card));
        assert_apart(&doc, "#a", "first layout");
        let before = columns(&doc, "#a");
        for n in 1..=3 {
            let aside = id(&doc, "#aside");
            let note = "More.<br>".repeat(16 * n);
            doc.mutate().set_inner_html(aside, &note);
            doc.resolve_at_frame_time();
            assert_apart(&doc, "#a", "after the note beside it grew");
        }
        assert_in_place(&doc, "#a", &before, width);
    }
}

/// The text around the boxes is painted from the line's own items, which the box
/// sizes place. A measure puts those back too.
#[test]
fn the_text_around_the_boxes_stays_where_it_was_painted() {
    let advances = |doc: &HtmlDocument| -> Vec<f32> {
        let node = doc.get_node(id(doc, "#mixed")).unwrap();
        let text = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_ref())
            .expect("an inline root");
        text.layout.lines().map(|l| l.metrics().advance).collect()
    };
    let card = format!(
        r#"<div class="en" id="above"></div><div class="list"><div class="row"><div class="text"><div class="line" id="mixed">before {} after</div></div><div class="play"></div></div></div>"#,
        line()
    );
    let mut doc = resolved(&study(700, &card));
    let before = advances(&doc);
    let boxes: f32 = columns(&doc, "#mixed").iter().map(|c| c.2 - c.0).sum();
    assert!(
        before.iter().sum::<f32>() > boxes,
        "the lines hold the boxes ({boxes}px) and the text around them: {before:?}"
    );
    let above = id(&doc, "#above");
    doc.mutate()
        .set_inner_html(above, "One line.<br>And another.");
    doc.resolve_at_frame_time();
    assert_eq!(advances(&doc), before);
}
