//! Pages and scrolls that a moved picture must reproduce (polyvox R-PMQ.34),
//! run against any renderer that can keep a frame. Run one page at a time in a
//! process: a page that changes beside it makes a frame paint whole.
//!
//! The fork's own test runs them on vello_cpu; the embedder's window renderer
//! runs the same ones on its GPU path.

use std::sync::Arc;

use blitz_dom::node::{ImageData, RasterImageData, SpecialElementData};
use blitz_dom::{BaseDocument, Document as _, NodeId};
use blitz_paint::{Placement, ScrollCopy};
use blitz_traits::scroll_copy::{Refusal, Verdict};

use crate::{Harness, HarnessOptions};

/// One window's worth of pixels.
pub trait Surface {
    /// Paint the next frame through `copy` and return the pixels it shows.
    fn next(
        &mut self,
        copy: &mut ScrollCopy,
        doc: &mut BaseDocument,
        at: Placement,
    ) -> (Option<Verdict>, Vec<u8>);
    /// Paint `doc` whole, on nothing kept.
    fn whole(&mut self, doc: &mut BaseDocument, at: Placement) -> Vec<u8>;
}

/// The scales the app runs at: a desktop, and a phone's two.
pub const SCALES: [f32; 3] = [1.0, 3.0, 3.75];
/// The window in CSS pixels.
pub const WINDOW: (u32, u32) = (240, 320);

/// A page with a scroller `#s` and the wheel deltas it is scrolled by, in CSS
/// pixels, down being positive.
pub struct Page {
    pub name: &'static str,
    pub html: String,
    pub scrolls: &'static [f64],
    /// How far a color may be from a whole paint's.
    pub off_by: u8,
}

/// One picture: a curve cut at another height now and then rounds the other way.
const ONE_PICTURE: u8 = 1;
/// Two pictures: every color laid over clear, and then over what is behind it,
/// rounds once more.
const TWO_PICTURES: u8 = 4;

const DOWN_AND_UP: &[f64] = &[
    7.0, 31.4, 3.0, 0.3, 0.3, 80.0, 1.0, -12.0, -45.3, -1.0, 60.0, 5.6, -90.0,
];

fn doc(css: &str, body: &str) -> String {
    format!(
        "<html><head><style>
         * {{ box-sizing: border-box }}
         html, body {{ margin: 0; height: 100%; background: #101418; color: #e8eaed;
                       font: 14px 'Segoe UI', 'Yu Gothic', Tahoma, sans-serif }}
         #s {{ position: absolute; left: 0; top: 0; width: 240px; height: 320px;
               overflow-y: auto; scrollbar-width: none }}
         .card {{ margin: 8px 11px; padding: 9px 12px; background: #1c2229;
                  border: 1px solid #39424e; border-radius: 13px;
                  box-shadow: 0 2px 6px rgba(0,0,0,.55) }}
         {css}
         </style></head><body>{body}</body></html>"
    )
}

fn cards(n: usize) -> String {
    (0..n)
        .map(|i| {
            format!(
                "<div class='card'><b>Row {i}</b><div>Kind {} of thing, gjpqy</div></div>",
                i * 7
            )
        })
        .collect()
}

/// What every `<img>` shows, as no page here loads anything: ramps with hard
/// bars across them.
fn picture() -> RasterImageData {
    let (width, height) = (96, 60);
    let rgba = (0..width * height).flat_map(|i| {
        let (x, y) = (i % width, i / width);
        let bar = if (x + y) % 13 < 3 { 60 } else { 0 };
        [x * 2 + bar, y * 4, 200 - x, 255].map(|c| c as u8)
    });
    RasterImageData::new(width, height, Arc::new(rgba.collect()))
}

/// Pages where every frame after the first of a scroll is moved.
pub fn pages() -> Vec<Page> {
    let page = |name, css: &str, body: String| Page {
        name,
        html: doc(css, &body),
        scrolls: DOWN_AND_UP,
        off_by: ONE_PICTURE,
    };
    let see_through = |name, css: &str, body: String| Page {
        off_by: TWO_PICTURES,
        ..page(name, css, body)
    };
    vec![
        page("cards", "", format!("<div id='s'>{}</div>", cards(40))),
        page(
            "scripts",
            "p { margin: 6px 10px; line-height: 1.35 } .big { font-size: 27px; font-style: italic }",
            format!(
                "<div id='s'>{}</div>",
                "<p>Quick brown foxes jump over lazy dogs, fjord gypsum.</p>\
                 <p>音声認識の設定を変更すると、次の発話から反映されます。</p>\
                 <p dir='rtl'>يمكنك تغيير إعدادات التعرف على الكلام في أي وقت.</p>\
                 <p class='big'>Jäger 漢字 لغة</p><p><u>Underlined g</u> <s>struck</s> plain</p>"
                    .repeat(9)
            ),
        ),
        page(
            "header",
            "#h { position: absolute; left: 0; top: 0; width: 240px; height: 41px; z-index: 5;
                  background: rgba(28,34,41,.93); border-bottom: 1px solid #5a6675; padding: 9px }",
            format!("<div id='s'>{}</div><div id='h'>Sticky header</div>", cards(40)),
        ),
        page(
            "bar",
            "#s { scrollbar-width: auto }",
            format!("<div id='s'>{}</div>", cards(40)),
        ),
        page(
            "floating key",
            "#k { position: absolute; right: 17px; bottom: 19px; width: 48px; height: 48px;
                  border-radius: 24px; background: #7aa2f7; box-shadow: 0 3px 9px #000; z-index: 3 }",
            format!("<div id='s'>{}</div><div id='k'></div>", cards(40)),
        ),
        page(
            "under an empty layer",
            "#l { position: absolute; left: 0; top: 0; width: 240px; height: 320px; z-index: 9 }
             #l div { height: 100% }",
            format!("<div id='s'>{}</div><div id='l'><div></div></div>", cards(40)),
        ),
        page(
            "nested",
            "#in { height: 130px; overflow-y: auto; scrollbar-width: none; margin: 10px;
                   border: 2px solid #7aa2f7; background: #0b0e12 }",
            format!(
                "<div id='s'>{}<div id='in'>{}</div>{}</div>",
                cards(3),
                cards(12),
                cards(30)
            ),
        ),
        see_through(
            "inner",
            "#o { position: absolute; left: 0; top: 0; width: 240px; height: 320px;
                  overflow-y: auto; scrollbar-width: none }
             #s { position: static; width: auto; height: 170px; margin: 13px 9px; background: #0b0e12;
                  border: 1px solid #39424e }",
            format!("<div id='o'>{}<div id='s'>{}</div>{}</div>", cards(1), cards(20), cards(9)),
        ),
        page(
            "text in the scroller",
            "#s { padding: 10px; white-space: pre-wrap; line-height: 1.4 }",
            format!("<div id='s'>{}</div>", "One line of plain text, gjpqy.\n".repeat(60)),
        ),
        page(
            "between bars",
            "#t, #b { position: absolute; left: 0; width: 240px; background: #232b34 }
             #t { top: 0; height: 57px; border-bottom: 1px solid #5a6675 } #b { bottom: 0; height: 49px }
             #s { top: 57px; height: 214px }",
            format!("<div id='t'>Title</div><div id='s'>{}</div><div id='b'>Tabs</div>", cards(40)),
        ),
        page(
            "gradients and icons",
            ".g { margin: 7px 15px; height: 37px; border-radius: 9px;
                  background: linear-gradient(170deg, #7aa2f7, #bb9af7 60%, #1c2229) }
             svg { margin-left: 21px }",
            format!(
                "<div id='s'>{}</div>",
                "<div class='g'></div><div class='card'>Between</div><div class='card'>two</div>\
                 <div class='card'>gradients</div><div class='card'>are</div><div class='card'>cards</div>\
                 <svg width='23' height='23' viewBox='0 0 24 24'><path fill='none' stroke='#e8eaed' \
                 stroke-width='1.7' stroke-linecap='round' d='M4 12a8 8 0 1 1 5 7.4M9 9l6 6'/></svg>"
                    .repeat(9)
            ),
        ),
        // Hardly anything but gradients, as a wall of supporters' cards.
        page(
            "cards of metal",
            ".m { position: relative; margin: 9px 11px; height: 97px; border-radius: 11px; overflow: hidden;
                  background: conic-gradient(from 20deg, #f6d365, #b8862d, #fff1c1, #fda085, #f6d365) }
             .m i { position: absolute; left: -40px; top: -90px; width: 290px; height: 290px; transform: rotate(31deg);
                  background: radial-gradient(circle at 40% 45%, rgba(255,255,255,.7), rgba(120,80,20,.1) 60%) }
             .m div { position: absolute; left: 6px; right: 6px; top: 6px; bottom: 6px; border-radius: 7px;
                  background: linear-gradient(160deg, #1b2a4a, #3d6ea8 45%, #0a0814) }",
            format!("<div id='s'>{}</div>", "<div class='m'><i></i><div>Card</div></div>".repeat(14)),
        ),
        // Pictures at another size, upright, turned, and in hard texels, which
        // are painted again.
        page(
            "scaled pictures",
            "img { display: block; margin: 9px 13px; width: 181px; height: 113px; border-radius: 9px }
             .t { transform: rotate(-7deg) } .p { width: 61px; height: 39px; image-rendering: pixelated }",
            format!("<div id='s'>{}</div>", "<img><img class='t'><img class='p'>".repeat(9)),
        ),
        page(
            "fixed backgrounds",
            ".f { margin: 7px 15px; height: 29px; background: linear-gradient(#7aa2f7, #1c2229) fixed }",
            format!("<div id='s'>{}</div>", format!("<div class='f'></div>{}", cards(4)).repeat(8)),
        ),
        page(
            "layered rows",
            ".r { position: relative; z-index: 1; margin: 9px 14px; height: 34px;
                  border-radius: 17px; border: 2px dashed #7aa2f7; opacity: .8 }
             #s { z-index: 0 }",
            format!("<div id='s'>{}</div>", "<div class='r'></div><div class='card'>Row</div>".repeat(24)),
        ),
        page(
            "outlined rows",
            ".r { margin: 17px 21px; height: 31px; border-radius: 9px; background: #232b34;
                  outline: 2px solid #7aa2f7; outline-offset: 6px }
             .r + .r { outline-offset: -5px }",
            format!(
                "<div id='s'>{}</div>",
                "<div class='r'></div><div class='r'></div><div class='card'>Row</div>".repeat(17)
            ),
        ),
        page(
            "shadowed text",
            "p { margin: 9px 14px; font-size: 19px; text-shadow: 5px 33px #7aa2f7, -3px -21px #bb9af7 }
             .soft { text-shadow: 0 2px 5px #7aa2f7 }",
            format!(
                "<div id='s'>{}</div>",
                "<p>Quick gjpqy</p><p>brown</p><p class='soft'>fox</p><p>jumps</p><p>over</p><p>it</p>"
                    .repeat(9)
            ),
        ),
        page(
            "marked list",
            "ol { margin: 0; padding-left: 41px } li { font-size: 23px; line-height: 1 }",
            format!("<div id='s'><ol>{}</ol></div>", "<li>Entry</li>".repeat(60)),
        ),
        page(
            "rows that blend",
            ".b { margin: 6px 12px; height: 29px; background: #7aa2f7; mix-blend-mode: multiply }
             #s { background: #394250 }",
            format!("<div id='s'>{}</div>", format!("<div class='b'></div>{}", cards(2)).repeat(14)),
        ),
        see_through(
            "a gradient behind it",
            "#s { background: linear-gradient(#101418, #394250) }",
            format!("<div id='s'>{}</div>", cards(40)),
        ),
        see_through(
            "a picture behind it",
            "#p { position: absolute; top: 90px; left: 30px; width: 90px; height: 90px; background: #7aa2f7 }",
            format!("<div id='p'></div><div id='s'>{}</div>", cards(40)),
        ),
        see_through(
            "a sky behind glass",
            "#sky { position: absolute; left: 0; top: 0; width: 240px; height: 320px; background:
                    radial-gradient(circle 27px at 91% 16%, rgba(255,255,255,.1) 0%, rgba(255,255,255,.75) 93%, rgba(255,255,255,0) 100%),
                    radial-gradient(ellipse 88% 34% at 18% 111%, #8ad957 0%, #4aa52a 76%, rgba(74,165,42,0) 77%),
                    linear-gradient(180deg, #2a86de 0%, #c4e6fc 58%, #ffffff 100%) }
             .card { background: rgba(255,255,255,.55); border-color: rgba(120,180,230,.6); color: #12304a;
                     box-shadow: 0 2px 6px rgba(20,60,110,.25) }
             #h { position: absolute; left: 0; top: 0; width: 240px; height: 41px; background: rgba(255,255,255,.6) }
             #s { scrollbar-width: auto }",
            format!("<div id='sky'></div><div id='s'>{}</div><div id='h'>Title</div>", cards(40)),
        ),
        see_through(
            "a glass panel on a sky",
            "#sky { position: absolute; left: 0; top: 0; width: 240px; height: 320px;
                    background: linear-gradient(170deg, #2a86de, #86c9f6 40%, #63bd36) }
             #w { position: absolute; left: 9px; top: 11px; width: 222px; height: 287px; padding: 13px 7px;
                  background: rgba(255,255,255,.4); border: 1px solid rgba(255,255,255,.8); border-radius: 14px }
             #s { position: static; width: auto; height: 240px; color: #12304a }
             #k { position: absolute; right: 21px; bottom: 25px; width: 44px; height: 44px; border-radius: 22px;
                  background: rgba(42,134,222,.8); z-index: 3 }",
            format!(
                "<div id='sky'></div><div id='w'><b>Panel</b><div id='s'>{}</div>After</div><div id='k'></div>",
                "<p>A line on glass, gjpqy.</p><div class='card'>A card</div>".repeat(24)
            ),
        ),
    ]
}

/// What a run of one page at one scale showed.
#[derive(Debug, Default)]
pub struct Report {
    pub frames: usize,
    pub compared: usize,
    pub moved: usize,
    pub refused: Vec<Refusal>,
    /// Device pixels painted by the moved frames, and what whole frames would
    /// have painted.
    pub painted: u64,
    pub whole: u64,
    /// Frames that differ from a whole paint: frame, pixels, largest channel
    /// difference, first pixel.
    pub wrong: Vec<(usize, usize, u8, (usize, usize))>,
    /// How much brighter all channels of the compared frames are than a whole
    /// paint's, on average: what the eye would see when a scroll starts.
    pub brighter: f64,
}

/// A page open in a window.
pub struct Open {
    pub harness: Harness,
    pub copy: ScrollCopy,
    pub at: Placement,
    pub scroller: NodeId,
}

impl Open {
    pub fn new(html: &str, scale: f32) -> Self {
        let device = |css: u32| (css as f32 * scale).round() as u32;
        let (width, height) = (device(WINDOW.0), device(WINDOW.1));
        let mut harness = Harness::from_html_with(
            html,
            HarnessOptions {
                width,
                height,
                scale,
                ..Default::default()
            },
        );
        let pictures = harness.base().query_selector_all("img");
        for id in pictures.ok().unwrap_or_default() {
            let mut doc = harness.base_mut();
            if let Some(img) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                let shown = ImageData::Raster(picture());
                img.special_data = SpecialElementData::Image(Box::new(shown));
            }
        }
        let scroller = harness
            .base()
            .query_selector("#s")
            .ok()
            .flatten()
            .expect("the page has a scroller #s");
        Self {
            harness,
            copy: ScrollCopy::default(),
            at: Placement {
                scale: f64::from(scale),
                width,
                height,
                x_offset: 0,
                y_offset: 0,
            },
            scroller,
        }
    }

    /// Scroll `node` as a wheel or a finger does.
    pub fn scroll(&mut self, node: NodeId, x: f64, y: f64) {
        self.harness.base_mut().scroll_node_by(node, -x, -y);
    }

    /// The next frame through the scroll path, and the same page painted
    /// whole. `None` for the picture when a fading scrollbar changed between.
    pub fn frame(
        &mut self,
        surface: &mut impl Surface,
    ) -> (Option<Verdict>, Vec<u8>, Option<Vec<u8>>) {
        self.harness.pump();
        let mut doc = self.harness.doc.inner_mut();
        let (verdict, shown) = surface.next(&mut self.copy, &mut doc, self.at);
        let bars = doc.paint_state().bars;
        let whole = surface.whole(&mut doc, self.at);
        let steady = bars == doc.paint_state().bars && bars.shown.iter().all(|(_, o)| *o == 1.0);
        (verdict, shown, steady.then_some(whole))
    }
}

/// How `shown` differs from `whole`: pixels, largest channel difference, the
/// first pixel. `None` when they are the same bytes.
pub fn difference(shown: &[u8], whole: &[u8], width: u32) -> Option<(usize, u8, (usize, usize))> {
    assert_eq!(shown.len(), whole.len());
    if shown == whole {
        return None;
    }
    let mut out: Option<(usize, u8, (usize, usize))> = None;
    for (i, (a, b)) in shown.chunks_exact(4).zip(whole.chunks_exact(4)).enumerate() {
        let most = a
            .iter()
            .zip(b)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        if most > 0 {
            let first = (i % width as usize, i / width as usize);
            let (n, max, first) = out.unwrap_or((0, 0, first));
            out = Some((n + 1, max.max(most), first));
        }
    }
    out
}

/// Scroll `page` through its deltas and compare every frame.
pub fn run(surface: &mut impl Surface, page: &Page, scale: f32) -> Report {
    let mut open = Open::new(&page.html, scale);
    let mut report = Report::default();
    let width = open.at.width;
    open.frame(surface);
    for &by in page.scrolls {
        open.scroll(open.scroller, 0.0, by);
        let (verdict, shown, whole) = open.frame(surface);
        report.frames += 1;
        match verdict {
            Some(Verdict::Copied { painted }) => {
                report.moved += 1;
                report.painted += painted;
                report.whole += u64::from(open.at.width) * u64::from(open.at.height);
            }
            Some(Verdict::Refused(why)) => report.refused.push(why),
            None => {}
        }
        let Some(whole) = whole else { continue };
        report.compared += 1;
        report.brighter += brighter(&shown, &whole);
        if let Some((n, most, first)) = difference(&shown, &whole, width)
            && most > page.off_by
        {
            report.wrong.push((report.frames, n, most, first));
        }
    }
    report.brighter /= report.compared.max(1) as f64;
    report
}

/// The mean of `shown` minus `whole` over all channels.
fn brighter(shown: &[u8], whole: &[u8]) -> f64 {
    let sum: i64 = shown
        .iter()
        .zip(whole)
        .map(|(a, b)| i64::from(*a) - i64::from(*b))
        .sum();
    sum as f64 / shown.len().max(1) as f64
}

/// Run every page at every scale and print one line per run. Returns what is wrong.
pub fn run_all(surface: &mut impl Surface) -> Vec<String> {
    let mut wrong = Vec::new();
    let (mut frames, mut moved) = (0, 0);
    for page in pages() {
        for scale in SCALES {
            let r = run(surface, &page, scale);
            eprintln!(
                "[scroll-copy] {} x{scale}: {} of {} frames moved, {} compared, {:.1}% painted, {:+.3} brighter, refused {:?}, wrong {:?}",
                page.name,
                r.moved,
                r.frames,
                r.compared,
                100.0 * r.painted as f64 / r.whole.max(1) as f64,
                r.brighter,
                r.refused,
                r.wrong,
            );
            frames += r.compared;
            moved += r.moved;
            if !r.wrong.is_empty() {
                wrong.push(format!("{} x{scale} differs: {:?}", page.name, r.wrong));
            }
            if r.moved < 5 {
                wrong.push(format!(
                    "{} x{scale} moved {} frames, refused {:?}",
                    page.name, r.moved, r.refused
                ));
            }
        }
    }
    eprintln!(
        "[scroll-copy] equality: {frames} frames compared with a whole paint, {moved} of them moved, {} runs wrong",
        wrong.len()
    );
    wrong
}

/// A page, what is done to it between two frames that also scroll, and the
/// guard that must refuse.
pub struct Guard {
    pub name: &'static str,
    pub html: String,
    pub act: fn(&mut Open),
    pub refusal: Refusal,
}

fn node(open: &Open, selector: &str) -> NodeId {
    let found = open.harness.base().query_selector(selector).ok().flatten();
    found.unwrap_or_else(|| panic!("no {selector}"))
}

pub fn guards() -> Vec<Guard> {
    let list = |css: &str| doc(css, &format!("<div id='s'>{}</div>", cards(40)));
    let around = |css: &str, open: &str, close: &str| {
        doc(
            css,
            &format!("{open}<div id='s'>{}</div>{close}", cards(40)),
        )
    };
    let guard = |name, html, refusal, act| Guard {
        name,
        html,
        act,
        refusal,
    };
    const NOTHING: fn(&mut Open) = |_| {};
    vec![
        guard(
            "a row changes color",
            list(".card.on { background: #7aa2f7 }"),
            Refusal::Restyle,
            |open| {
                let card = node(open, ".card");
                let mut doc = open.harness.base_mut();
                doc.mutate().set_attribute(card, class_name(), "card on");
            },
        ),
        guard("text changes", list(""), Refusal::Restyle, |open| {
            let card = node(open, ".card div");
            let text = open.harness.base().get_node(card).unwrap().children[0];
            let mut doc = open.harness.base_mut();
            doc.mutate().set_node_text(text, "Something else");
        }),
        guard(
            "an input takes the focus",
            around(
                "#i { position: absolute; top: 0; left: 0; width: 100px; height: 30px }",
                "",
                "<input id='i' value='abc'>",
            ),
            Refusal::Restyle,
            |open| {
                let input = node(open, "#i");
                open.harness.base_mut().set_focus_to(input);
            },
        ),
        guard("text is selected", list(""), Refusal::Focus, |open| {
            let line = node(open, ".card div");
            open.harness.base_mut().set_text_selection(line, 0, line, 4);
        }),
        guard(
            "an animation runs",
            list(
                "@keyframes k { from { opacity: 1 } to { opacity: .2 } } .card { animation: k 1s infinite }",
            ),
            Refusal::Animation,
            NOTHING,
        ),
        guard(
            "two scrollers move",
            around(
                "#s { width: 120px } #s2 { position: absolute; left: 120px; top: 0; width: 120px; height: 320px; overflow-y: auto; scrollbar-width: none }",
                "",
                &format!("<div id='s2'>{}</div>", cards(20)),
            ),
            Refusal::Scrollers,
            |open| {
                let other = node(open, "#s2");
                open.scroll(other, 0.0, 11.0);
            },
        ),
        guard(
            "it scrolls sideways too",
            list("#s { overflow-x: auto } .card { width: 500px }"),
            Refusal::Axis,
            |open| {
                let s = open.scroller;
                open.scroll(s, 9.0, 0.0);
            },
        ),
        guard(
            "rounded corners cut the content",
            list("#s { border-radius: 20px }"),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "the page is faded",
            around(
                "#w { position: relative; height: 320px; opacity: .7 }",
                "<div id='w'>",
                "</div>",
            ),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "the page is transformed",
            around("#w { transform: scale(.9) }", "<div id='w'>", "</div>"),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "glass lies over it",
            around(
                "#g { position: absolute; top: 0; left: 0; width: 240px; height: 40px; backdrop-filter: blur(6px) }",
                "",
                "<div id='g'></div>",
            ),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "the page blends with what is behind it",
            around(
                "#w { position: relative; height: 320px; mix-blend-mode: screen }",
                "<div id='w'>",
                "</div>",
            ),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "a row blends with a gradient",
            doc(
                "#s { background: linear-gradient(#101418, #394250) }
                 .b { height: 29px; background: #7aa2f7; mix-blend-mode: multiply }",
                &format!(
                    "<div id='s'><div><div class='b'></div></div>{}</div>",
                    cards(40)
                ),
            ),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "a title blends with rows on a gradient",
            around(
                "#s { background: linear-gradient(#101418, #394250) }
                 #g { position: absolute; top: 0; left: 0; width: 240px; height: 40px;
                      background: #7aa2f7; mix-blend-mode: multiply }",
                "",
                "<div id='g'></div>",
            ),
            Refusal::Effect,
            NOTHING,
        ),
        guard(
            "a row is painted behind the page",
            doc(
                ".under { position: relative; z-index: -1; height: 30px; background: #7aa2f7 }",
                &format!("<div id='s'><div class='under'></div>{}</div>", cards(40)),
            ),
            Refusal::Backdrop,
            NOTHING,
        ),
        guard(
            "a sheet covers more than half",
            around(
                "#p { position: absolute; bottom: 0; left: 0; width: 240px; height: 190px; background: #232b34 }",
                "",
                "<div id='p'></div>",
            ),
            Refusal::TooLarge,
            NOTHING,
        ),
        guard(
            "a jump of most of the page",
            list(""),
            Refusal::TooLarge,
            |open| {
                let s = open.scroller;
                open.scroll(s, 0.0, 250.0);
            },
        ),
    ]
}

fn class_name() -> blitz_dom::QualName {
    blitz_dom::qual_name!("class")
}

/// Run every guard at every scale. Returns what is wrong: a frame that should
/// have been painted whole and was not, another guard's name, or a picture
/// that differs.
pub fn run_guards(surface: &mut impl Surface) -> Vec<String> {
    let mut wrong = Vec::new();
    for guard in guards() {
        for scale in SCALES {
            let mut open = Open::new(&guard.html, scale);
            open.frame(surface);
            // Two frames that scroll, so one is kept where it can be.
            for _ in 0..2 {
                open.scroll(open.scroller, 0.0, 9.0);
                open.frame(surface);
            }
            (guard.act)(&mut open);
            open.scroll(open.scroller, 0.0, 9.0);
            let (verdict, shown, whole) = open.frame(surface);
            if verdict != Some(Verdict::Refused(guard.refusal)) {
                wrong.push(format!(
                    "{} x{scale}: {verdict:?}, not {:?}",
                    guard.name, guard.refusal
                ));
            }
            if let Some(whole) = whole
                && let Some(diff) = difference(&shown, &whole, open.at.width)
                && diff.1 > TWO_PICTURES
            {
                wrong.push(format!(
                    "{} x{scale}: the picture differs {diff:?}",
                    guard.name
                ));
            }
        }
    }
    wrong
}
