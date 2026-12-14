//! A scroll container's content scrolls inside every transform above it, its
//! own included, so the row painted under a point is the row the hit test
//! finds there (polyvox R-OWE.1).
//!
//! The owner's transcript zooms its chrome layer with `transform: scale(1.15)`
//! (the text size setting), and a speaker's player list is a scroll container
//! inside that layer. Paint shifted the list's rows by the scroll offset in
//! screen pixels while the hit test shifted them in the layer's scaled pixels,
//! so once the list scrolled, the hovered row sat `(scale - 1) * scroll` px
//! away from the pointer, and at the end of a long list the last rows were
//! never painted at all.
//!
//! Each row is its own color. A point is checked three ways: the row the CSS
//! geometry puts there, the row painted there, and the row `hit` returns.

use std::sync::Arc;

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{DocumentConfig, NodeId, ScrollBehavior};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};

const ROWS: usize = 40;
const ROW_H: f64 = 20.0;
/// The list's border box inside the layer, in the layer's own px.
const LIST_LEFT: f64 = 20.0;
const LIST_TOP: f64 = 30.0;
const LIST_W: f64 = 120.0;
const LIST_H: f64 = 160.0;
/// CSS viewport size; the buffer is this times the display scale.
const VIEW_W: f64 = 320.0;
const VIEW_H: f64 = 480.0;

fn row_color(i: usize) -> [u8; 3] {
    [10 + 6 * i as u8, 200, 100]
}

/// The row a pixel's color names, when the pixel is a row's exact color.
fn row_of_color(px: [u8; 3]) -> Option<usize> {
    if px[1].abs_diff(200) > 2 || px[2].abs_diff(100) > 2 || px[0] < 8 {
        return None;
    }
    let i = (f64::from(px[0]) - 10.0) / 6.0;
    let r = i.round();
    ((i - r).abs() < 0.2 && (0.0..ROWS as f64).contains(&r)).then_some(r as usize)
}

struct Case {
    /// The layer's scale, the transcript's text size.
    ancestor: f64,
    /// The list's own scale.
    own: f64,
    /// Device pixels per CSS px.
    display: f64,
    /// Requested scroll offset, clamped by the document.
    scroll: f64,
}

struct Built {
    doc: HtmlDocument,
    list: NodeId,
    rows: Vec<NodeId>,
}

fn build(case: &Case) -> Built {
    let rows: String = (0..ROWS)
        .map(|i| {
            let [r, g, b] = row_color(i);
            format!("<div id='r{i}' style='height:{ROW_H}px; background:rgb({r},{g},{b})'></div>")
        })
        .collect();
    let scale = |s: f64| {
        if s == 1.0 {
            String::new()
        } else {
            format!("transform:scale({s});")
        }
    };
    // The transcript's shape: an absolutely placed, z-indexed, overflow
    // clipping layer that zooms from its top-left, and inside it an absolute,
    // z-indexed scroll container (hoisted to the layer's stacking context).
    let html = format!(
        "<html><body style='margin:0; background:#000'>\
         <div id='layer' style='position:absolute; left:0; top:0; width:{VIEW_W}px; height:{VIEW_H}px; \
         overflow:hidden; z-index:2; transform-origin:0 0; {layer}'>\
         <div id='list' style='position:absolute; left:{LIST_LEFT}px; top:{LIST_TOP}px; width:{LIST_W}px; \
         height:{LIST_H}px; overflow-y:auto; z-index:10000; transform-origin:0 0; {own}'>{rows}</div>\
         </div></body></html>",
        layer = scale(case.ancestor),
        own = scale(case.own),
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(
                (VIEW_W * case.display) as u32,
                (VIEW_H * case.display) as u32,
                case.display as f32,
                ColorScheme::Dark,
            )),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_frame_time();
    let list = doc.query_selector("#list").unwrap().expect("list");
    let rows = (0..ROWS)
        .map(|i| doc.query_selector(&format!("#r{i}")).unwrap().expect("row"))
        .collect();
    doc.scroll_to(list, 0.0, case.scroll, ScrollBehavior::Instant);
    doc.resolve_at_frame_time();
    Built { doc, list, rows }
}

fn render(doc: &mut HtmlDocument, display: f64) -> (Vec<u8>, usize) {
    let (w, h) = ((VIEW_W * display) as u32, (VIEW_H * display) as u32);
    let buffer = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, doc, display, w, h, 0, 0),
        w,
        h,
    );
    (buffer, w as usize)
}

/// One point's three readings.
#[derive(Debug, PartialEq)]
struct Reading {
    y: f64,
    expected: usize,
    painted: Option<usize>,
    hit: Option<usize>,
}

/// Samples a column through the list's middle, at points well inside a row
/// (no anti-aliased edges), and returns every reading plus the scroll the
/// document settled on.
fn readings(case: &Case) -> (Vec<Reading>, f64) {
    let Built {
        mut doc,
        list,
        rows,
    } = build(case);
    let scroll = doc.get_node(list).unwrap().scroll_offset().y;
    let (buffer, stride) = render(&mut doc, case.display);
    let total = case.ancestor * case.own;
    // Screen = ancestor * (LIST + own * (content - scroll)), from top-left origins.
    let x = case.ancestor * (LIST_LEFT + case.own * LIST_W * 0.3);
    let top = case.ancestor * LIST_TOP;
    let bottom = top + total * LIST_H;
    let mut out = Vec::new();
    let mut y = top + 1.0;
    while y < bottom - 1.0 {
        let content = (y - top) / total + scroll;
        let frac = (content / ROW_H).fract();
        if (0.2..0.8).contains(&frac) {
            let expected = (content / ROW_H).floor() as usize;
            let (px, py) = ((x * case.display) as usize, (y * case.display) as usize);
            let i = (py * stride + px) * 4;
            let painted = row_of_color([buffer[i], buffer[i + 1], buffer[i + 2]]);
            let hit = doc
                .hit(x as f32, y as f32)
                .and_then(|h| rows.iter().position(|&r| r == h.node_id));
            out.push(Reading {
                y,
                expected,
                painted,
                hit,
            });
        }
        y += 2.0;
    }
    (out, scroll)
}

/// Every sampled point paints and hits the row the geometry puts there.
fn assert_rows_line_up(name: &str, case: Case) {
    let (readings, scroll) = readings(&case);
    assert!(
        readings.len() > 20,
        "{name}: too few samples ({})",
        readings.len()
    );
    let wrong: Vec<&Reading> = readings
        .iter()
        .filter(|r| r.painted != Some(r.expected) || r.hit != Some(r.expected))
        .collect();
    assert!(
        wrong.is_empty(),
        "{name} (scroll {scroll}): {} of {} points disagree, first {:?}",
        wrong.len(),
        readings.len(),
        &wrong[..wrong.len().min(4)]
    );
}

#[test]
fn a_list_scrolled_inside_a_scaled_layer_paints_rows_where_they_hit() {
    assert_rows_line_up(
        "scaled layer, scrolled",
        Case {
            ancestor: 1.15,
            own: 1.0,
            display: 1.0,
            scroll: 300.0,
        },
    );
}

#[test]
fn a_list_scrolled_inside_a_scaled_layer_lines_up_at_display_scale() {
    assert_rows_line_up(
        "scaled layer, 150% display",
        Case {
            ancestor: 1.15,
            own: 1.0,
            display: 1.5,
            scroll: 300.0,
        },
    );
}

#[test]
fn a_scaled_list_scrolls_its_content_inside_its_own_transform() {
    assert_rows_line_up(
        "scaled list, scrolled",
        Case {
            ancestor: 1.0,
            own: 1.5,
            display: 1.0,
            scroll: 300.0,
        },
    );
}

#[test]
fn an_unscrolled_list_and_an_unscaled_list_already_line_up() {
    assert_rows_line_up(
        "scaled layer, unscrolled",
        Case {
            ancestor: 1.15,
            own: 1.0,
            display: 1.0,
            scroll: 0.0,
        },
    );
    assert_rows_line_up(
        "plain layer, scrolled",
        Case {
            ancestor: 1.0,
            own: 1.0,
            display: 1.0,
            scroll: 300.0,
        },
    );
    assert_rows_line_up(
        "plain layer, 150% display",
        Case {
            ancestor: 1.0,
            own: 1.0,
            display: 1.5,
            scroll: 300.0,
        },
    );
}

#[test]
fn the_last_row_shows_at_the_end_of_a_list_inside_a_scaled_layer() {
    let case = Case {
        ancestor: 1.15,
        own: 1.0,
        display: 1.0,
        scroll: 1.0e6,
    };
    let (readings, scroll) = readings(&case);
    assert_eq!(scroll, ROWS as f64 * ROW_H - LIST_H, "scrolled to the end");
    let last = readings.last().expect("samples");
    assert_eq!(
        (last.painted, last.hit),
        (Some(ROWS - 1), Some(ROWS - 1)),
        "the bottom of the list shows and hits the last row: {last:?}"
    );
}
