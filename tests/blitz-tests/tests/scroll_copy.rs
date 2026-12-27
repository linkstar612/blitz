//! A frame that only scrolled moves the picture it has and paints the strip
//! that came in. The result is the picture a whole paint gives (polyvox
//! R-PMQ.34), but for the last digit where a color rounds ([`Page::off_by`]).
//!
//! [`Page::off_by`]: scroll_pages::Page
//!
//! Runs on vello_cpu, off screen: the kept frame, the move and the cleared
//! damage are a buffer here and textures in the window renderer.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyrender::recording::RenderCommand;
use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, GlyphPixelSnap, ImageRenderer as _, MaskMode,
    NonUniformRoundedRect, NormalizedCoord, PaintRef, PaintScene, RenderContext, Scene,
};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::BaseDocument;
use blitz_paint::{KeptFrame, Placement, ScrollCopy, paint_scene};
use blitz_test_harness::scroll_pages::{self, Open, Surface};
use blitz_test_harness::{Harness, HarnessOptions};
use blitz_traits::scroll_copy::{Frame, Move, PxRect, Refusal, Verdict};
use kurbo::{Affine, Shape, Stroke, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, StyleRef};

/// What the painter gives: one picture, or two once it asked for the second.
#[derive(Default)]
struct Parts {
    scenes: [Scene; 2],
    split: Rc<Cell<bool>>,
}

impl Parts {
    fn now(&mut self) -> &mut Scene {
        &mut self.scenes[usize::from(self.split.get())]
    }
}

impl RenderContext for Parts {}
impl PaintScene for Parts {
    fn reset(&mut self) {
        self.now().reset()
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.now()
            .push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter)
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.now().push_clip_layer(fill, transform, clip)
    }

    fn push_mask_layer(
        &mut self,
        fill: Fill,
        mode: MaskMode,
        transform: Affine,
        clip: &impl Shape,
    ) {
        self.now().push_mask_layer(fill, mode, transform, clip)
    }

    fn pop_layer(&mut self) {
        self.now().pop_layer()
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        self.now().stroke(
            style,
            transform,
            brush,
            brush_transform,
            shape,
            anti_aliasing,
        )
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        self.now().fill(
            style,
            transform,
            brush,
            brush_transform,
            shape,
            anti_aliasing,
        )
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        pixel_snap: GlyphPixelSnap,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        anti_aliasing: AntiAliasing,
    ) {
        self.now().draw_glyphs(
            font,
            font_size,
            pixel_snap,
            normalized_coords,
            embolden,
            style,
            brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs,
            anti_aliasing,
        )
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        self.now()
            .draw_box_shadow(transform, box_shape, offset, spread, std_dev, color, kind)
    }
}

/// A window whose last frame is a buffer, or two of them.
#[derive(Default)]
struct Buffer {
    renderer: Option<(u32, u32, VelloCpuImageRenderer)>,
    kept: Option<Kept>,
    frames: u64,
    /// Whole frames painted as two pictures.
    splits: usize,
    /// Runs of text in the last frame.
    runs: usize,
}

struct Kept {
    id: u64,
    size: (u32, u32),
    behind: Option<Vec<u8>>,
    /// The picture that moves.
    front: Vec<u8>,
}

struct Slot<'a> {
    frame: Frame,
    size: (u32, u32),
    kept: Option<&'a Vec<u8>>,
    split: Rc<Cell<bool>>,
    keep: bool,
    /// The moved picture and the parts of it to paint.
    moved: Option<(Vec<u8>, Vec<PxRect>)>,
}

fn rows(r: PxRect, width: u32) -> impl Iterator<Item = std::ops::Range<usize>> {
    (r.y0..r.y1).map(move |y| {
        let at = |x: u32| (y as usize * width as usize + x as usize) * 4;
        at(r.x0)..at(r.x1)
    })
}

impl KeptFrame for Slot<'_> {
    fn frame(&self) -> Option<Frame> {
        Some(self.frame)
    }

    fn split(&mut self) -> bool {
        self.split.set(true);
        true
    }

    fn keep(&mut self) {
        self.keep = true;
    }

    fn apply(&mut self, motion: &Move<'_>) -> bool {
        let Some(kept) = self.kept.filter(|_| self.frame.held == Some(motion.base)) else {
            return false;
        };
        let mut next = kept.clone();
        let from = PxRect {
            y0: motion.dest.y0.strict_add_signed(motion.dy),
            y1: motion.dest.y1.strict_add_signed(motion.dy),
            ..motion.dest
        };
        assert!(from.y1 <= self.size.1);
        for (to, from) in rows(motion.dest, self.size.0).zip(rows(from, self.size.0)) {
            next[to].copy_from_slice(&kept[from]);
        }
        self.moved = Some((next, motion.damage.to_vec()));
        true
    }
}

/// `front` over `behind`, colors times alpha in both.
fn over(front: &[u8], behind: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(front.len());
    for (f, b) in front.chunks_exact(4).zip(behind.chunks_exact(4)) {
        let through = 255 - u32::from(f[3]);
        out.extend(
            f.iter()
                .zip(b)
                .map(|(f, b)| f.saturating_add(((u32::from(*b) * through + 127) / 255) as u8)),
        );
    }
    out
}

impl Buffer {
    fn draw(&mut self, scene: Scene, size: (u32, u32)) -> Vec<u8> {
        if self
            .renderer
            .as_ref()
            .is_none_or(|(w, h, _)| (*w, *h) != size)
        {
            self.renderer = Some((size.0, size.1, VelloCpuImageRenderer::new(size.0, size.1)));
        }
        let (.., renderer) = self.renderer.as_mut().unwrap();
        renderer.reset();
        let mut pixels = Vec::new();
        renderer.render_to_vec(
            |target| target.append_scene(scene, Affine::IDENTITY),
            &mut pixels,
        );
        pixels
    }
}

impl Surface for Buffer {
    fn next(
        &mut self,
        copy: &mut ScrollCopy,
        doc: &mut BaseDocument,
        at: Placement,
    ) -> (Option<Verdict>, Vec<u8>) {
        let size = (at.width, at.height);
        self.frames += 1;
        let kept = self.kept.take().filter(|k| k.size == size);
        let mut parts = Parts::default();
        let mut slot = Slot {
            frame: Frame {
                id: self.frames,
                held: kept.as_ref().map(|k| k.id),
            },
            size,
            kept: kept.as_ref().map(|k| &k.front),
            split: parts.split.clone(),
            keep: false,
            moved: None,
        };
        let verdict = copy.paint(&mut parts, doc, at, &mut slot);
        let Slot {
            frame, keep, moved, ..
        } = slot;
        let split = parts.split.get();
        let is_text = |c: &&RenderCommand| matches!(c, RenderCommand::GlyphRun(_));
        let commands = parts.scenes.iter().flat_map(|s| &s.commands);
        self.runs = commands.filter(is_text).count();
        let [first, second] = parts.scenes;
        let first = self.draw(first, size);
        let (behind, front) = match moved {
            Some((mut next, damage)) => {
                for r in damage.iter().flat_map(|r| rows(*r, size.0)) {
                    next[r.clone()].copy_from_slice(&first[r]);
                }
                (kept.and_then(|k| k.behind), next)
            }
            None if split => {
                self.splits += 1;
                (Some(first), self.draw(second, size))
            }
            None => (None, first),
        };
        let shown = match &behind {
            Some(behind) => over(&front, behind),
            None => front.clone(),
        };
        if keep {
            self.kept = Some(Kept {
                id: frame.id,
                size,
                behind,
                front,
            });
        }
        (verdict, shown)
    }

    fn whole(&mut self, doc: &mut BaseDocument, at: Placement) -> Vec<u8> {
        let mut scene = Scene::new();
        paint_scene(&mut scene, doc, at.scale, at.width, at.height, 0, 0);
        self.draw(scene, (at.width, at.height))
    }
}

/// One test at a time: what changes on a page is counted for the process.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// No color of `shown` is further from `whole` than one rounding.
fn assert_same(shown: &[u8], whole: Option<Vec<u8>>, width: u32) {
    let whole = whole.expect("no scrollbar fades here");
    let off = scroll_pages::difference(shown, &whole, width);
    assert!(off.is_none_or(|(_, most, _)| most <= 1), "{off:?}");
}

#[test]
fn a_moved_picture_is_the_whole_paint() {
    let _alone = alone();
    let wrong = scroll_pages::run_all(&mut Buffer::default());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn each_guard_paints_whole() {
    let _alone = alone();
    let wrong = scroll_pages::run_guards(&mut Buffer::default());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A scroller over one color needs no second picture, whatever stands beside
/// or over it.
#[test]
fn one_color_behind_is_one_picture() {
    let _alone = alone();
    let one = [
        "cards",
        "header",
        "bar",
        "floating key",
        "under an empty layer",
        "between bars",
    ];
    for page in scroll_pages::pages() {
        let mut surface = Buffer::default();
        if one.contains(&page.name) {
            let run = scroll_pages::run(&mut surface, &page, 3.75);
            assert!(run.moved > 5, "{}: {run:?}", page.name);
            assert_eq!(surface.splits, 0, "{}", page.name);
        }
    }
}

/// The kept frame has to be the last one: a target that lost it (a resize, a
/// resume, a skipped present) gets a whole paint, and the next scroll moves again.
#[test]
fn a_lost_frame_paints_whole_once() {
    let _alone = alone();
    let page = &scroll_pages::pages()[0];
    let mut surface = Buffer::default();
    let mut open = Open::new(&page.html, 3.0);
    let mut scroll = |surface: &mut Buffer| {
        open.scroll(open.scroller, 0.0, 9.0);
        let (verdict, shown, whole) = open.frame(surface);
        assert_same(&shown, whole, open.at.width);
        verdict.unwrap()
    };
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
    assert!(matches!(scroll(&mut surface), Verdict::Copied { .. }));
    surface.kept = None;
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
    assert!(matches!(scroll(&mut surface), Verdict::Copied { .. }));
    // A frame painted by someone else in between is not the last one either.
    if let Some(kept) = &mut surface.kept {
        kept.id += 1000;
    }
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
}

/// What lies behind a list is painted once for a whole scroll, and again when
/// something on the page changed.
#[test]
fn what_is_behind_is_painted_once() {
    let _alone = alone();
    let pages = scroll_pages::pages();
    let page = pages.iter().find(|p| p.name == "a sky behind glass");
    let mut surface = Buffer::default();
    let mut open = Open::new(&page.expect("the page").html, 3.0);
    let scroll = |surface: &mut Buffer, open: &mut Open| {
        open.scroll(open.scroller, 0.0, 9.0);
        open.frame(surface).0.unwrap()
    };
    assert_eq!(
        scroll(&mut surface, &mut open),
        Verdict::Refused(Refusal::NoFrame)
    );
    for _ in 0..4 {
        let moved = scroll(&mut surface, &mut open);
        assert!(matches!(moved, Verdict::Copied { .. }), "{moved:?}");
    }
    assert_eq!(surface.splits, 1);
    let title = open.harness.base().query_selector("#h").unwrap().unwrap();
    let text = open.harness.base().get_node(title).unwrap().children[0];
    open.harness
        .base_mut()
        .mutate()
        .set_node_text(text, "Another");
    let changed = scroll(&mut surface, &mut open);
    assert!(matches!(changed, Verdict::Refused(_)), "{changed:?}");
    assert!(matches!(
        scroll(&mut surface, &mut open),
        Verdict::Copied { .. }
    ));
    assert_eq!(surface.splits, 2);
}

struct Tile {
    /// What it draws, and whether it says when that changes.
    level: std::rc::Rc<std::cell::Cell<u8>>,
    tells: bool,
}

impl blitz_dom::Widget for Tile {
    fn paint_revision(&self) -> Option<u64> {
        self.tells.then(|| self.level.get().into())
    }

    fn paint(
        &mut self,
        _: &mut dyn anyrender::RenderContext,
        _: &blitz_dom::node::ComputedStyles,
        width: u32,
        height: u32,
        _: f64,
    ) -> anyrender::Scene {
        use anyrender::PaintScene as _;
        let mut scene = anyrender::Scene::new();
        scene.fill(
            peniko::Fill::NonZero,
            kurbo::Affine::IDENTITY,
            peniko::Color::from_rgb8(self.level.get(), 90, 200),
            None,
            &kurbo::Rect::new(0.0, 0.0, width.into(), height.into()),
            AntiAliasing::Enabled,
        );
        scene
    }
}

/// A widget that says when it changes moves with its page. One that does not,
/// or that changed, is painted again.
#[test]
fn a_widget_moves_only_while_it_says_nothing_changed() {
    let _alone = alone();
    let row = "<div class='w'><object id='w' style='display:block; width:120px; height:60px'></object></div>";
    let lines = "<div style='height:30px'>A line</div>".repeat(60);
    let html = format!(
        "<html><body style='margin:0; background:#101418'><div id='s' \
         style='height:320px; overflow-y:auto; scrollbar-width:none'>{row}{lines}</div></body></html>"
    );
    for tells in [true, false] {
        let level = std::rc::Rc::new(std::cell::Cell::new(10));
        let mut surface = Buffer::default();
        let mut open = Open::new(&html, 3.0);
        let widget = open.harness.base().query_selector("#w").unwrap().unwrap();
        let tile = Tile {
            level: level.clone(),
            tells,
        };
        open.harness
            .base_mut()
            .set_custom_widget(widget, Box::new(tile));
        let mut scroll = |by: f64| {
            open.scroll(open.scroller, 0.0, by);
            let (verdict, shown, whole) = open.frame(&mut surface);
            assert_same(&shown, whole, open.at.width);
            verdict.unwrap()
        };
        scroll(2.0);
        let still = scroll(2.0);
        level.set(200);
        let changed = scroll(2.0);
        // Out of view it stops nobody.
        scroll(90.0);
        scroll(2.0);
        let gone = scroll(2.0);
        if tells {
            assert!(matches!(still, Verdict::Copied { .. }), "{still:?}");
        } else {
            assert_eq!(still, Verdict::Refused(Refusal::Widget));
        }
        assert_eq!(changed, Verdict::Refused(Refusal::Widget));
        assert!(matches!(gone, Verdict::Copied { .. }), "{gone:?}");
    }
}

/// A list of lines drawn by one widget, many screens tall. What it draws was
/// recorded from a page of text.
struct Lines {
    picture: Scene,
    recorded: bool,
    repeats: bool,
    /// How often it handed its picture over, and the events that came to it.
    handed: Rc<Cell<u32>>,
    events: Rc<Cell<u32>>,
    /// How far it scrolls its list with the next frame, asking for frames all
    /// the while.
    by: Option<Rc<Cell<f64>>>,
}

impl blitz_dom::Widget for Lines {
    fn requires_redraw(&self) -> bool {
        self.by.is_some()
    }

    fn scroll_with_layout(&mut self) -> Option<blitz_dom::WidgetScroll> {
        self.by
            .as_ref()
            .map(|by| blitz_dom::WidgetScroll::By(by.take()))
    }

    fn paint_revision(&self) -> Option<u64> {
        Some(1)
    }

    fn repeats_last_paint(&self) -> bool {
        self.repeats
    }

    fn leaves_fingers_to_the_page(&self) -> bool {
        true
    }

    fn handle_event(&mut self, _: &blitz_traits::events::UiEvent) {
        self.events.set(self.events.get() + 1);
    }

    fn paint(
        &mut self,
        _: &mut dyn anyrender::RenderContext,
        _: &blitz_dom::node::ComputedStyles,
        _: u32,
        _: u32,
        _: f64,
    ) -> Scene {
        self.repeats = self.recorded;
        if self.repeats {
            return Scene::new();
        }
        self.recorded = true;
        self.handed.set(self.handed.get() + 1);
        self.picture.clone()
    }
}

const LINES: u32 = 100;
const LINE_H: u32 = 30;

/// A log of 100 lines, their words in one widget over their cards, and the
/// picture that widget draws.
fn log_of_lines(behind: &str, scale: f32) -> (String, Scene) {
    let height = LINES * LINE_H;
    let lines: String = (0..LINES)
        .map(|i| format!("<div class='t'>Line {i} of the log</div>"))
        .collect();
    let words = format!(
        "<!doctype html><style>html, body {{ margin: 0; color: #eee }}
         .t {{ height: {LINE_H}px; padding: 6px 12px; box-sizing: border-box; font-size: 14px }}
         </style>{lines}"
    );
    let px = |css: u32| (css as f32 * scale).round() as u32;
    let (w, h) = (px(scroll_pages::WINDOW.0), px(height));
    let options = HarnessOptions {
        width: w,
        height: h,
        scale,
        ..Default::default()
    };
    let mut page = Harness::from_html_with(&words, options);
    page.pump();
    let mut picture = Scene::new();
    paint_scene(&mut picture, &mut page.base_mut(), scale.into(), w, h, 0, 0);

    let cards: String = (0..LINES)
        .map(|i| format!("<div class='c' style='top:{}px'></div>", i * LINE_H + 2))
        .collect();
    let html = format!(
        "<!doctype html><style>
         html, body {{ margin: 0; height: 100% }}
         body {{ background: {behind} }}
         #s {{ height: 320px; overflow-y: auto }}
         #all {{ position: relative; z-index: 0; height: {height}px }}
         .c {{ position: absolute; left: 6px; right: 6px; height: 26px; border-radius: 6px;
               background: #1c2433 }}
         #w {{ position: absolute; top: 0; left: 0; width: 240px; height: {height}px }}
         </style>
         <div id='s'><div id='all'>{cards}<object id='w'></object></div></div>"
    );
    (html, picture)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Wheel,
    Finger,
    Widget,
}

/// polyvox R-POM.11: the widget hands its picture over once, and a frame that
/// scrolled replays only the lines that came in, whoever scrolled: a finger on
/// the widget, or the widget itself on the way to its newest line.
#[test]
fn a_tall_widget_paints_only_the_lines_that_came_in() {
    let _alone = alone();
    for (behind, splits) in [("#101418", 0), ("linear-gradient(#20406a, #0a1420)", 1)] {
        for way in [By::Wheel, By::Finger, By::Widget] {
            let told = format!("{behind}, {way:?}");
            let (html, picture) = log_of_lines(behind, 3.0);
            let mut surface = Buffer::default();
            let mut open = Open::new(&html, 3.0);
            let widget = open.harness.base().query_selector("#w").unwrap().unwrap();
            let (handed, events) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
            let by = Rc::new(Cell::new(0.0));
            open.harness.base_mut().set_custom_widget(
                widget,
                Box::new(Lines {
                    picture,
                    recorded: false,
                    repeats: false,
                    handed: handed.clone(),
                    events: events.clone(),
                    by: (way == By::Widget).then(|| by.clone()),
                }),
            );
            if way == By::Finger {
                open.harness.touch_down(1, 120.0, 300.0);
            }
            open.frame(&mut surface);
            assert!(surface.runs >= 10, "{told}: the lines on screen are drawn");
            assert!(surface.runs <= 20, "{told}: {} runs", surface.runs);
            let mut moved = 0;
            for step in 1..=12 {
                match way {
                    By::Wheel => open.scroll(open.scroller, 0.0, 20.0),
                    By::Finger => {
                        let y = 300.0 - 20.0 * step as f32;
                        open.harness.touch_move(1, 120.0, y);
                    }
                    By::Widget => by.set(20.0),
                }
                let (verdict, shown, whole) = open.frame(&mut surface);
                let whole = whole.expect("no scrollbar fades here");
                let off = scroll_pages::difference(&shown, &whole, open.at.width);
                // A page painted as two pictures rounds each soft edge once more.
                let allowed = 1 + splits as u8;
                let near = off.is_none_or(|(_, most, _)| most <= allowed);
                assert!(near, "{told}, step {step}: {off:?}");
                if matches!(verdict, Some(Verdict::Copied { .. })) {
                    moved += 1;
                    // The strip is 20 px high, and a font's box is a line or two.
                    assert!(surface.runs <= 7, "{told}: {} runs", surface.runs);
                }
            }
            let scroller = open.scroller;
            let at = open
                .harness
                .base()
                .get_node(scroller)
                .unwrap()
                .scroll_offset()
                .y;
            // A finger moves 8 px before it is a drag.
            let to = if way == By::Finger { 232.0 } else { 240.0 };
            assert!((at - to).abs() < 1.0, "{told}: at {at}");
            assert!(moved >= 10, "{told}: {moved} of 12 moved");
            assert_eq!(handed.get(), 1, "{told}: the picture is handed over once");
            assert_eq!(events.get(), 0, "{told}: no finger reaches the widget");
            assert_eq!(surface.splits, splits, "{told}");
            open.harness.move_mouse_to(60.0, 60.0);
            let mouse = way != By::Finger;
            assert_eq!(events.get() > 0, mouse, "{told}: a mouse still does");
        }
    }
}

/// The scroll arrives as an event, and an event that changes the offset alone
/// writes nothing: a wheel over the page and a finger on it move the picture.
#[test]
fn a_wheel_and_a_finger_move_the_picture() {
    let _alone = alone();
    let page = &scroll_pages::pages()[0];
    for finger in [false, true] {
        let mut surface = Buffer::default();
        let mut open = Open::new(&page.html, 1.0);
        // The left margin: no card comes under the pointer.
        let at = |step: u32| (4.0, 260.0 - 20.0 * step as f32);
        if finger {
            open.harness.touch_down(1, 4.0, 260.0);
        }
        open.frame(&mut surface);
        let mut verdicts = Vec::new();
        for step in 1..=8 {
            let (x, y) = at(step);
            if finger {
                open.harness.touch_move(1, x, y);
            } else {
                open.harness.wheel_at(4.0, 260.0, 0.0, -20.0);
            }
            let (verdict, shown, whole) = open.frame(&mut surface);
            if whole.is_some() {
                assert_same(&shown, whole, open.at.width);
            }
            verdicts.push(verdict);
        }
        // The first one or two find no kept picture, or are the finger's slop.
        let moved = |v: &&Option<Verdict>| matches!(v, Some(Verdict::Copied { .. }));
        let n = verdicts.iter().filter(moved).count();
        assert!(n >= 6, "finger: {finger}, {n} of 8 moved: {verdicts:?}");
    }
}

/// A pointer that rests on the page has another row under it after every notch.
/// That stops no picture from moving, unless a rule paints the row it is on.
#[test]
fn a_row_under_the_pointer_paints_whole_only_when_a_rule_lights_it() {
    let _alone = alone();
    let page = &scroll_pages::pages()[0];
    let lit = page
        .html
        .replace("</style>", ".card:hover { background: #7aa2f7 }</style>");
    for (html, rule) in [(&page.html, false), (&lit, true)] {
        let mut surface = Buffer::default();
        let mut open = Open::new(html, 1.0);
        open.harness.move_mouse_to(120.0, 160.0);
        open.frame(&mut surface);
        let (mut moved, mut restyled) = (0, 0);
        for _ in 0..12 {
            open.harness.wheel_at(120.0, 160.0, 0.0, -37.0);
            let (verdict, shown, whole) = open.frame(&mut surface);
            if whole.is_some() {
                assert_same(&shown, whole, open.at.width);
            }
            match verdict {
                Some(Verdict::Copied { .. }) => moved += 1,
                Some(Verdict::Refused(Refusal::Restyle)) => restyled += 1,
                _ => {}
            }
        }
        if rule {
            assert!(restyled > 2, "{moved} moved, {restyled} restyled");
        } else {
            assert!(moved >= 10, "{moved} moved, {restyled} restyled");
        }
    }
}

/// A list with a background of its own in a page that scrolls too, once by itself and
/// once right under a line of text, whose ink may hang into its first row. They take
/// turns: both move their picture, and neither leaves its scrollbar where it was.
#[test]
fn a_list_and_its_page_take_turns() {
    let _alone = alone();
    let rows = "<div class='row'></div>".repeat(40);
    let blocks = "<div class='block'></div>".repeat(6);
    let mut wrong = Vec::new();
    for above in ["", "<p>A line of text</p>"] {
        let html = format!(
            "<!doctype html><style>
               html, body {{ margin: 0; background: #0d0d0d; color: #ddd }}
               #s {{ height: 320px; overflow-y: auto; background: #0d0d0d }}
               #list {{ height: 150px; overflow-y: auto; background: #1a1a19; margin: 0 30px 0 8px }}
               .row {{ height: 22px; margin: 4px; background: #5e3a23 }}
               .block {{ height: 130px; margin: 0 30px 10px 8px; background: #234a5e }}
               p {{ margin: 0 8px 2px; font-size: 14px }}
             </style>
             <div id='s'><div class='block'></div>{above}<div id='list'>{rows}</div>{blocks}</div>"
        );
        let mut surface = Buffer::default();
        let mut open = Open::new(&html, 1.0);
        let list = open.harness.base().query_selector("#list");
        let list = list.unwrap().unwrap();
        open.frame(&mut surface);
        for frame in 0..18 {
            // Three frames each. The first of all has no picture to move yet.
            let node = [open.scroller, list][frame / 3 % 2];
            open.scroll(node, 0.0, 7.0);
            let (verdict, shown, whole) = open.frame(&mut surface);
            if frame > 0 && !matches!(verdict, Some(Verdict::Copied { .. })) {
                wrong.push(format!("{above:?}, frame {frame}: {verdict:?}"));
            }
            // Rounding is a few steps at most, a scrollbar left behind is a hundred.
            let off = whole.and_then(|w| scroll_pages::difference(&shown, &w, open.at.width));
            if off.is_some_and(|(_, most, _)| most > 4) {
                wrong.push(format!("{above:?}, frame {frame} is off: {off:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A finger that moves less than a device pixel at a time still scrolls: the
/// remainder is carried, and the offset is always on a device pixel.
#[test]
fn small_scrolls_add_up_on_whole_pixels() {
    let _alone = alone();
    let page = &scroll_pages::pages()[0];
    for scale in scroll_pages::SCALES {
        let mut open = Open::new(&page.html, scale);
        for _ in 0..100 {
            open.scroll(open.scroller, 0.0, 0.07);
            let doc = open.harness.base();
            let px = doc.get_node(open.scroller).unwrap().scroll_offset().y * f64::from(scale);
            assert!((px - px.round()).abs() < 1e-6, "{px} at x{scale}");
        }
        let y = open
            .harness
            .base()
            .get_node(open.scroller)
            .unwrap()
            .scroll_offset()
            .y;
        assert!(
            (y - 7.0).abs() <= 0.5 / f64::from(scale) + 1e-6,
            "{y} at x{scale}"
        );
    }
}
