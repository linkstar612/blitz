//! A frame that only scrolled moves the picture it has and paints the strip
//! that came in. The result is the picture a whole paint gives, byte for byte
//! (polyvox R-PMQ.34).
//!
//! Runs on vello_cpu, off screen: the kept frame, the move and the cleared
//! damage are a buffer here and textures in the window renderer.

use anyrender::{ImageRenderer as _, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::BaseDocument;
use blitz_paint::{KeptFrame, Placement, ScrollCopy, paint_scene};
use blitz_test_harness::scroll_pages::{self, Open, Surface};
use blitz_traits::scroll_copy::{Frame, Move, PxRect, Refusal, Verdict};

/// A window whose last frame is a buffer.
#[derive(Default)]
struct Buffer {
    renderer: Option<(u32, u32, VelloCpuImageRenderer)>,
    kept: Option<(u64, (u32, u32), Vec<u8>)>,
    frames: u64,
}

struct Slot<'a> {
    frame: Frame,
    size: (u32, u32),
    kept: Option<&'a Vec<u8>>,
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

impl Surface for Buffer {
    fn next(
        &mut self,
        copy: &mut ScrollCopy,
        doc: &mut BaseDocument,
        at: Placement,
    ) -> (Option<Verdict>, Vec<u8>) {
        let size = (at.width, at.height);
        self.frames += 1;
        let kept = self.kept.take().filter(|(_, was, _)| *was == size);
        let mut slot = Slot {
            frame: Frame {
                id: self.frames,
                held: kept.as_ref().map(|(id, ..)| *id),
            },
            size,
            kept: kept.as_ref().map(|(.., pixels)| pixels),
            keep: false,
            moved: None,
        };
        if self
            .renderer
            .as_ref()
            .is_none_or(|(w, h, _)| (*w, *h) != size)
        {
            self.renderer = Some((size.0, size.1, VelloCpuImageRenderer::new(size.0, size.1)));
        }
        let (.., renderer) = self.renderer.as_mut().unwrap();
        renderer.reset();
        let mut painted = Vec::new();
        let mut verdict = None;
        renderer.render_to_vec(
            |scene| verdict = copy.paint(scene, doc, at, &mut slot),
            &mut painted,
        );
        let shown = match slot.moved.take() {
            Some((mut next, damage)) => {
                for r in damage.iter().flat_map(|r| rows(*r, size.0)) {
                    next[r.clone()].copy_from_slice(&painted[r]);
                }
                next
            }
            None => painted,
        };
        if slot.keep {
            self.kept = Some((slot.frame.id, size, shown.clone()));
        }
        (verdict, shown)
    }

    fn whole(&mut self, doc: &mut BaseDocument, at: Placement) -> Vec<u8> {
        render_to_buffer::<VelloCpuImageRenderer, _>(
            |scene| paint_scene(scene, doc, at.scale, at.width, at.height, 0, 0),
            at.width,
            at.height,
        )
    }
}

#[test]
fn a_moved_picture_is_the_whole_paint() {
    let wrong = scroll_pages::run_all(&mut Buffer::default());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn each_guard_paints_whole() {
    let wrong = scroll_pages::run_guards(&mut Buffer::default());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The kept frame has to be the last one: a target that lost it (a resize, a
/// resume, a skipped present) gets a whole paint, and the next scroll moves again.
#[test]
fn a_lost_frame_paints_whole_once() {
    let page = &scroll_pages::pages()[0];
    let mut surface = Buffer::default();
    let mut open = Open::new(&page.html, 3.0);
    let mut scroll = |surface: &mut Buffer| {
        open.scroll(open.scroller, 0.0, 9.0);
        let (verdict, shown, whole) = open.frame(surface);
        assert_eq!(Some(shown), whole);
        verdict.unwrap()
    };
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
    assert!(matches!(scroll(&mut surface), Verdict::Copied { .. }));
    surface.kept = None;
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
    assert!(matches!(scroll(&mut surface), Verdict::Copied { .. }));
    // A frame painted by someone else in between is not the last one either.
    if let Some((id, ..)) = &mut surface.kept {
        *id += 1000;
    }
    assert_eq!(scroll(&mut surface), Verdict::Refused(Refusal::NoFrame));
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
        );
        scene
    }
}

/// A widget that says when it changes moves with its page. One that does not,
/// or that changed, is painted again.
#[test]
fn a_widget_moves_only_while_it_says_nothing_changed() {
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
            assert_eq!(Some(shown), whole);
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

/// A finger that moves less than a device pixel at a time still scrolls: the
/// remainder is carried, and the offset is always on a device pixel.
#[test]
fn small_scrolls_add_up_on_whole_pixels() {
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
