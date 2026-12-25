//! Scrolling by moving the picture (polyvox R-PMQ.34).
//!
//! [`ScrollCopy`] paints a document's frames for one window. A frame that
//! differs from the last one by one scroller's offset alone moves the pixels
//! the renderer kept and paints the strip that came in, plus what lies over
//! the scroller. Every other frame is painted whole, as [`crate::paint_scene`]
//! does. Both go through the same walk, so a pixel painted in a strip is the
//! pixel a whole paint gives.
//!
//! What shows through the content does not move with it. A scroller over more
//! than one color is painted as two pictures while it scrolls ([`Side`]): what
//! lies behind its content once, and the rest on clear, moved as above. The
//! renderer lays one over the other (polyvox R-POJ.7).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyrender::PaintScene;
use blitz_dom::paint_changes::PaintState;
use blitz_dom::{BaseDocument, NodeId};
use blitz_traits::scroll_copy::{self as seam, Frame, Move, PxRect, Refusal, Verdict};
use kurbo::{Affine, Point, Rect, Shape, Vec2};
use peniko::Fill;
use smallvec::SmallVec;

use crate::render::{BlitzDomPainter, Side, Slice, on_whole_pixel};
use crate::settled::{Settled, settle};
use crate::{CustomWidgetSceneMap, paint_custom_widgets};

/// The last scroll is this recent: keep the frame, the next one likely scrolls.
const KEEP_FOR: Duration = Duration::from_secs(2);

/// The renderer that may hold the last frame's pixels.
pub trait KeptFrame {
    /// The frame being painted, `None` when this target cannot be kept.
    fn frame(&self) -> Option<Frame>;
    /// What is painted from here on is a second picture, over what was painted
    /// so far. `false`: there is one picture, and both end up in it.
    fn split(&mut self) -> bool {
        false
    }
    /// Keep this frame once it is painted.
    fn keep(&mut self);
    /// Start this frame from the kept one. `false`: nothing moved, paint whole.
    fn apply(&mut self, motion: &Move<'_>) -> bool;
}

/// The renderer behind [`blitz_traits::scroll_copy::set_hooks`], if any.
pub struct HookedFrame;

impl KeptFrame for HookedFrame {
    fn frame(&self) -> Option<Frame> {
        seam::hooks().and_then(|h| (h.frame)())
    }

    fn split(&mut self) -> bool {
        seam::hooks().is_some_and(|h| (h.split)())
    }

    fn keep(&mut self) {
        if let Some(h) = seam::hooks() {
            (h.keep)();
        }
    }

    fn apply(&mut self, motion: &Move<'_>) -> bool {
        seam::hooks().is_some_and(|h| (h.apply)(motion))
    }
}

/// Where and how large the document is painted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub scale: f64,
    pub width: u32,
    pub height: u32,
    pub x_offset: u32,
    pub y_offset: u32,
}

/// What the kept frame shows.
struct Painted {
    frame: u64,
    placement: Placement,
    state: PaintState,
    widgets: Vec<(NodeId, Option<u64>)>,
    /// The scroller whose content is a picture of its own, over the rest.
    split: Option<NodeId>,
}

/// One window's scroll copies. Keep it as long as the window.
#[derive(Default)]
pub struct ScrollCopy {
    last: Option<Painted>,
    last_scroll: Option<Instant>,
    port: Option<KnownPort>,
    /// What is on the surface that a move would not reproduce
    /// ([`Settled::unsettled`]), where it is now.
    unsettled: Vec<PxRect>,
}

struct KnownPort {
    target: NodeId,
    placement: Placement,
    state: PaintState,
    found: Result<Port, Refusal>,
}

/// A scroller as it sits on the screen, while nothing but its offset changes.
#[derive(Clone, Debug)]
struct Port {
    /// The part of its content that shows, in device pixels from the surface's
    /// origin.
    content: Rect,
    /// Its own transform, unscrolled.
    transform: Affine,
    /// What is painted over the content and stays where it is.
    over: Vec<PxRect>,
    /// Content of the scroller that is painted outside of it: right for this
    /// offset only.
    hoists: bool,
    /// More than one color shows behind the content: its picture is apart.
    see_through: bool,
    /// What the scroller is painted inside of, and the scroller.
    path: Arc<[NodeId]>,
}

struct Plan {
    dest: PxRect,
    dy: i32,
    damage: Vec<PxRect>,
    /// The content's own picture moves; the scroller's path.
    apart: Option<Arc<[NodeId]>>,
}

fn outward(r: Rect) -> PxRect {
    let px = |v: f64| v.clamp(0.0, f64::from(u16::MAX)) as u32;
    PxRect {
        x0: px(on_whole_pixel(r.x0).floor()),
        y0: px(on_whole_pixel(r.y0).floor()),
        x1: px(on_whole_pixel(r.x1).ceil()),
        y1: px(on_whole_pixel(r.y1).ceil()),
    }
}

/// The rows `content` covers from edge to edge.
fn whole_rows(content: Rect) -> PxRect {
    PxRect {
        y0: on_whole_pixel(content.y0).ceil() as u32,
        y1: on_whole_pixel(content.y1).floor() as u32,
        ..outward(content)
    }
}

/// `r` with its rows moved by `dy`, cut at the top of the surface.
fn shifted(r: PxRect, dy: i32) -> PxRect {
    let row = |v: u32| (i64::from(v) + i64::from(dy)).clamp(0, i64::from(u32::MAX)) as u32;
    PxRect {
        y0: row(r.y0),
        y1: row(r.y1),
        ..r
    }
}

/// Adds the part of `new` that no rectangle in `rects` covers yet, so none of
/// them overlap and nothing is painted twice.
fn add_disjoint(rects: &mut Vec<PxRect>, new: PxRect) {
    let mut pieces: SmallVec<[PxRect; 8]> = smallvec::smallvec![new];
    for &had in rects.iter() {
        let mut rest: SmallVec<[PxRect; 8]> = SmallVec::new();
        for p in pieces {
            let cut = p.intersect(&had);
            if cut.is_empty() {
                rest.push(p);
                continue;
            }
            rest.push(PxRect { y1: cut.y0, ..p });
            rest.push(PxRect { y0: cut.y1, ..p });
            rest.push(PxRect {
                x1: cut.x0,
                ..cut_rows(p, cut)
            });
            rest.push(PxRect {
                x0: cut.x1,
                ..cut_rows(p, cut)
            });
        }
        rest.retain(|p| !p.is_empty());
        pieces = rest;
    }
    rects.extend(pieces.into_iter().filter(|p| !p.is_empty()));
}

/// What the frame just painted has that a move would get wrong.
fn repaint<S: PaintScene>(scene: &Settled<'_, S>, painter: &BlitzDomPainter<'_, '_>) -> Vec<Rect> {
    let mut rects = scene.unsettled.clone();
    rects.append(&mut painter.fixed_layers.borrow_mut());
    rects
}

fn cut_rows(p: PxRect, cut: PxRect) -> PxRect {
    PxRect {
        y0: cut.y0,
        y1: cut.y1,
        ..p
    }
}

impl ScrollCopy {
    /// Paint `doc`'s next frame, moving the kept one when only a scroller
    /// moved. Returns what became of a frame that scrolled, `None` for one
    /// that did not or a target that cannot be kept.
    pub fn paint(
        &mut self,
        scene: &mut impl PaintScene,
        doc: &mut BaseDocument,
        placement: Placement,
        kept: &mut impl KeptFrame,
    ) -> Option<Verdict> {
        let frame = if seam::enabled() { kept.frame() } else { None };
        let state = doc.paint_state();
        let scrolled = doc.take_scrolled();
        let Placement {
            scale,
            width,
            height,
            x_offset,
            y_offset,
        } = placement;
        let offset = (x_offset as f64, y_offset as f64);
        let widget_scenes = paint_custom_widgets(doc, scene, scale, offset);
        let painter = BlitzDomPainter::new(
            doc,
            scale,
            width,
            height,
            offset.0,
            offset.1,
            &widget_scenes,
        );
        let mut scene = Settled::new(scene);

        let Some(frame) = frame else {
            *self = Self::default();
            painter.paint_scene(&mut scene);
            return None;
        };

        let widgets = widgets_in_view(doc, placement);
        let moved: SmallVec<[(NodeId, Vec2); 2]> = scrolled
            .iter()
            .filter_map(|(id, was)| {
                let now = doc.get_node(*id)?.scroll_offset();
                let by = Vec2::new(now.x - was.x, now.y - was.y);
                (by != Vec2::ZERO).then_some((*id, by))
            })
            .collect();
        let mut now = Painted {
            frame: frame.id,
            placement,
            state,
            widgets,
            split: None,
        };
        let plan = (!moved.is_empty()).then(|| self.plan(&painter, frame, &now, &moved));
        if plan.is_some() {
            self.last_scroll = Some(Instant::now());
        }

        let verdict = match plan {
            Some(Ok(plan))
                if kept.apply(&Move {
                    base: frame.held.unwrap_or_default(),
                    dest: plan.dest,
                    dy: plan.dy,
                    damage: &plan.damage,
                }) =>
            {
                now.split = plan.apart.as_ref().and(moved.first()).map(|(id, _)| *id);
                painter.paint_only(Side::Front, plan.apart.as_ref());
                for rect in &plan.damage {
                    painter.paint_rect(
                        &mut scene,
                        Rect::new(
                            rect.x0 as f64,
                            rect.y0 as f64,
                            rect.x1 as f64,
                            rect.y1 as f64,
                        ),
                    );
                }
                self.unsettled
                    .extend(repaint(&scene, &painter).iter().map(|r| outward(*r)));
                Some(Verdict::Copied {
                    painted: plan.damage.iter().map(PxRect::area).sum(),
                })
            }
            plan => {
                match self.apart(&painter, &now) {
                    Some((target, path)) => {
                        painter.paint_only(Side::Behind, Some(&path));
                        painter.paint_scene(&mut scene);
                        now.split = kept.split().then_some(target);
                        // What stands still needs no painting again.
                        scene.unsettled.clear();
                        painter.fixed_layers.borrow_mut().clear();
                        painter.paint_only(Side::Front, Some(&path));
                        painter.paint_scene(&mut scene);
                    }
                    None => painter.paint_scene(&mut scene),
                }
                self.unsettled = repaint(&scene, &painter)
                    .iter()
                    .map(|r| outward(*r))
                    .collect();
                plan.map(|p| Verdict::Refused(p.err().unwrap_or(Refusal::NoFrame)))
            }
        };

        // A frame kept for a page whose scroller can never be moved would only
        // cost the copy.
        let movable = self.port.as_ref().is_some_and(|p| p.found.is_ok());
        if movable && self.last_scroll.is_some_and(|t| t.elapsed() < KEEP_FOR) {
            kept.keep();
        }
        self.last = Some(now);
        if let Some(verdict) = verdict {
            seam::note(verdict);
        }
        verdict
    }

    /// The scroller whose content this whole frame keeps as a picture of its
    /// own, because the next frames likely move it.
    fn apart(
        &mut self,
        painter: &BlitzDomPainter<'_, '_>,
        now: &Painted,
    ) -> Option<(NodeId, Arc<[NodeId]>)> {
        self.last_scroll.filter(|t| t.elapsed() < KEEP_FOR)?;
        let target = self.port.as_ref()?.target;
        let port = self.port(painter, now, target).ok()?;
        port.see_through.then(|| (target, port.path))
    }

    fn plan(
        &mut self,
        painter: &BlitzDomPainter<'_, '_>,
        frame: Frame,
        now: &Painted,
        moved: &[(NodeId, Vec2)],
    ) -> Result<Plan, Refusal> {
        // First what the page is, which decides whether its frames are worth keeping.
        let &[(target, by)] = moved else {
            self.port = None;
            return Err(Refusal::Scrollers);
        };
        if painter.dom.paints_every_frame() || !painter.dom.sub_document_node_ids().is_empty() {
            self.port = None;
            return Err(Refusal::Animation);
        }
        let port = self.port(painter, now, target)?;

        // Then whether the last picture still stands.
        let last = self
            .last
            .as_ref()
            .filter(|last| frame.held == Some(last.frame))
            .filter(|last| last.split == port.see_through.then_some(target))
            .ok_or(Refusal::NoFrame)?;
        same_but_scrolled(last, now, target)?;

        // Its bar, where it is now and where the last frame has it. Told from that frame
        // and not from the last scroll, which may have been another scroller's.
        let bar = painter.scrollbar_bounds(target, port.transform);
        let bars = &last.state.bars;
        let bar_was = bars.shown.iter().find(|(id, _)| *id == target);
        let bar_was = bar_was.and_then(|_| {
            let at = painter.dom.get_node(target)?.scroll_offset();
            let was = Point::new(at.x - by.x, at.y - by.y);
            painter.scrollbar_bounds_at(target, port.transform, was, bars.dragged)
        });

        let by = by * painter.scale;
        let dy = on_whole_pixel(by.y);
        if by.x != 0.0 || dy.fract() != 0.0 || dy.abs() > f64::from(u16::MAX) {
            return Err(Refusal::Axis);
        }
        let dy = dy as i32;

        // Whole rows of content can move. A row the clip cuts through is part
        // backdrop, so it is painted again.
        let shown = outward(port.content);
        let whole = whole_rows(port.content);
        let rows = whole.y1.saturating_sub(whole.y0);
        let step = dy.unsigned_abs();
        if step * 2 >= rows {
            return Err(Refusal::TooLarge);
        }
        let dest = if dy > 0 {
            PxRect {
                y1: whole.y1 - step,
                ..whole
            }
        } else {
            PxRect {
                y0: whole.y0 + step,
                ..whole
            }
        };

        let mut damage = Vec::new();
        add_disjoint(
            &mut damage,
            PxRect {
                y1: dest.y0,
                ..shown
            },
        );
        add_disjoint(
            &mut damage,
            PxRect {
                y0: dest.y1,
                ..shown
            },
        );
        damage.retain(|r| !r.is_empty());
        let mut again = |r: PxRect| add_disjoint(&mut damage, r.intersect(&shown));
        for &over in &port.over {
            again(over);
            again(shifted(over, -dy));
        }
        if let Some(was) = bar_was {
            again(shifted(outward(was), -dy));
        }
        if let Some(bar) = bar {
            again(outward(bar));
        }
        // What a move does not reproduce sits where the move put it.
        for r in &mut self.unsettled {
            if !r.intersect(&shown).is_empty() {
                *r = shifted(*r, -dy);
            }
        }
        self.unsettled.retain(|r| !r.intersect(&shown).is_empty());
        let mut again_unsettled = std::mem::take(&mut self.unsettled);
        for r in &again_unsettled {
            again(*r);
        }
        let painted: u64 = damage.iter().map(PxRect::area).sum();
        if painted * 2 > shown.area() {
            self.unsettled = again_unsettled;
            return Err(Refusal::TooLarge);
        }
        // The damage walk writes the ones it paints down again.
        again_unsettled.clear();
        self.unsettled = again_unsettled;
        Ok(Plan {
            dest,
            dy,
            damage,
            apart: port.see_through.then_some(port.path),
        })
    }

    fn port(
        &mut self,
        painter: &BlitzDomPainter<'_, '_>,
        now: &Painted,
        target: NodeId,
    ) -> Result<Port, Refusal> {
        let known = self.port.as_ref().filter(|p| {
            p.target == target
                && p.placement == now.placement
                && same_page(&p.state, &now.state)
                && !matches!(&p.found, Ok(port) if port.hoists)
        });
        if let Some(known) = known {
            return known.found.clone();
        }
        let found = Survey::run(painter, target);
        self.port = Some(KnownPort {
            target,
            placement: now.placement,
            state: now.state.clone(),
            found: found.clone(),
        });
        found
    }
}

fn same_page(a: &PaintState, b: &PaintState) -> bool {
    a.viewport == b.viewport
        && a.restyles == b.restyles
        && a.content_writes == b.content_writes
        && a.viewport_scroll == b.viewport_scroll
        && a.bars.hovered == b.bars.hovered
        && a.bars.dragged == b.bars.dragged
        && a.bars.shown.len() == b.bars.shown.len()
}

/// Whether `now` differs from `last` by `target`'s offset and its bar alone.
fn same_but_scrolled(last: &Painted, now: &Painted, target: NodeId) -> Result<(), Refusal> {
    let (a, b) = (&last.state, &now.state);
    if last.placement != now.placement || a.viewport != b.viewport {
        return Err(Refusal::Viewport);
    }
    if a.viewport_scroll != b.viewport_scroll {
        return Err(Refusal::Scrollers);
    }
    if a.restyles != b.restyles {
        return Err(Refusal::Restyle);
    }
    if a.content_writes != b.content_writes {
        return Err(Refusal::Content);
    }
    if a.focus != b.focus || a.selection != b.selection || a.debug != b.debug {
        return Err(Refusal::Focus);
    }
    let others = |s: &PaintState| {
        let shown = s.bars.shown.iter().filter(|(id, _)| *id != target);
        shown.copied().collect::<SmallVec<[(NodeId, f32); 4]>>()
    };
    if others(a) != others(b) {
        return Err(Refusal::Bars);
    }
    if last.widgets != now.widgets || now.widgets.iter().any(|(_, revision)| revision.is_none()) {
        return Err(Refusal::Widget);
    }
    Ok(())
}

/// The custom widgets whose boxes are on the surface, each with the number
/// that says whether its next paint draws something new.
#[cfg(feature = "custom-widget")]
fn widgets_in_view(doc: &BaseDocument, placement: Placement) -> Vec<(NodeId, Option<u64>)> {
    let (width, height) = (
        placement.width as f64 / placement.scale,
        placement.height as f64 / placement.scale,
    );
    let mut seen: Vec<_> = doc
        .custom_widget_node_ids()
        .into_iter()
        .filter(|id| {
            doc.get_client_bounding_rect(*id).is_none_or(|r| {
                r.x < width && r.y < height && r.x + r.width > 0.0 && r.y + r.height > 0.0
            })
        })
        .map(|id| {
            let revision = doc
                .get_node(id)
                .and_then(|node| node.element_data())
                .and_then(|el| el.custom_widget_data())
                .filter(|data| !data.widget.requires_redraw())
                .and_then(|data| data.widget.paint_revision());
            (id, revision)
        })
        .collect();
    seen.sort_unstable_by_key(|(id, _)| id.as_u64());
    seen
}

#[cfg(not(feature = "custom-widget"))]
fn widgets_in_view(_: &BaseDocument, _: Placement) -> Vec<(NodeId, Option<u64>)> {
    Vec::new()
}

/// One walk over what is painted before and after the scroller's content,
/// placed as [`BlitzDomPainter::render_element`] places it and drawing nothing.
struct Survey<'p, 'dom, 'a> {
    painter: &'p BlitzDomPainter<'dom, 'a>,
    target: NodeId,
    /// The elements the walk is inside of, outermost first.
    path: Vec<(NodeId, Affine)>,
    /// Painted so far, before the scroller is found.
    behind: Vec<(NodeId, Affine, Rect)>,
    found: Option<Port>,
}

impl<'p, 'dom, 'a> Survey<'p, 'dom, 'a> {
    fn run(painter: &'p BlitzDomPainter<'dom, 'a>, target: NodeId) -> Result<Port, Refusal> {
        let mut survey = Self {
            painter,
            target,
            path: Vec::new(),
            behind: Vec::new(),
            found: None,
        };
        if let Some(root) = painter.root_element_id {
            survey.visit(root, painter.root_transform(), painter.viewport_rect())?;
        }
        let mut port = survey.found.ok_or(Refusal::Effect)?;
        port.over.retain(|r| !r.is_empty());
        Ok(port)
    }

    fn visit(&mut self, id: NodeId, parent: Affine, clip: Rect) -> Result<(), Refusal> {
        let Some(placed) = self.painter.place(id, parent, clip) else {
            return Ok(());
        };
        let node = placed.node;
        let ink = placed
            .transform
            .transform_rect_bbox(node.own_ink(self.painter.scale))
            .intersect(clip);
        if id == self.target {
            self.path.push((id, placed.transform));
            let port = self.reach(placed.transform, placed.child_clip)?;
            self.path.pop();
            self.found = Some(port);
            return Ok(());
        }

        let before = self.found.is_none();
        if before {
            self.behind.push((id, placed.transform, ink));
        } else if let Some(port) = &mut self.found {
            let shown = outward(port.content);
            // Over a picture of its own there is nothing behind it to mix with.
            if port.see_through && self.painter.blends(node) {
                return Err(Refusal::Effect);
            }
            if self.painter.has_filter(node) {
                let all = placed.transform.transform_rect_bbox(*node.ink_overflow());
                if !outward(all.intersect(clip)).intersect(&shown).is_empty() {
                    return Err(Refusal::Effect);
                }
            }
            if !self.painter.is_bare(node) {
                port.over.push(outward(ink).intersect(&shown));
            }
        }

        self.path.push((id, placed.transform));
        let scroll = self.painter.scroll_translation(node);
        let inside = placed.transform.pre_translate(scroll);
        for (child, child_transform, hoisted) in self.painter.painted_children(node, inside) {
            if hoisted && self.moves_with_target(child) {
                self.check_hoisted(child, child_transform, placed.child_clip)?;
                continue;
            }
            self.visit(child, child_transform, placed.child_clip)?;
        }
        self.path.pop();

        // Its bars are painted after its children.
        if let (true, Some(port)) = (before, &mut self.found)
            && let Some(bar) = self.painter.scrollbar_bounds(id, placed.transform)
        {
            port.over
                .push(outward(bar).intersect(&outward(port.content)));
        }
        Ok(())
    }

    /// Whether `id`, painted by a stacking context outside the scroller, is
    /// the scroller's content.
    fn moves_with_target(&self, id: NodeId) -> bool {
        let tree = self.painter.dom.tree();
        let mut above = tree.get(id).and_then(|n| n.containing_block());
        while let Some(at) = above {
            if at == self.target {
                return true;
            }
            above = tree.get(at).and_then(|n| n.containing_block());
        }
        false
    }

    /// Hoisted content moves with the rest as long as it is painted after it
    /// and stays inside the part that moves.
    fn check_hoisted(&mut self, id: NodeId, at: Affine, clip: Rect) -> Result<(), Refusal> {
        let Some(placed) = self.painter.place(id, at, clip) else {
            return Ok(());
        };
        let ink = placed
            .transform
            .transform_rect_bbox(*placed.node.ink_overflow())
            .intersect(clip);
        let Some(port) = &mut self.found else {
            return Err(Refusal::Backdrop);
        };
        let (ink, shown) = (outward(ink), outward(port.content));
        port.hoists = true;
        if ink.is_empty() || ink.intersect(&shown) == ink {
            Ok(())
        } else {
            Err(Refusal::Backdrop)
        }
    }

    /// The walk is at the scroller: check everything it is inside of and
    /// everything behind it.
    fn reach(&mut self, transform: Affine, content: Rect) -> Result<Port, Refusal> {
        if content.width() < 1.0 || content.height() < 1.0 {
            return Err(Refusal::TooLarge);
        }
        // A hair inside, so a corner on the edge of a shape counts as in it.
        let probe = content.inset(-0.01);
        let corners = [
            Point::new(probe.x0, probe.y0),
            Point::new(probe.x1, probe.y0),
            Point::new(probe.x0, probe.y1),
            Point::new(probe.x1, probe.y1),
        ];
        let holds = |shape: &kurbo::BezPath, at: Affine| {
            let inverse = at.inverse();
            corners.iter().all(|c| shape.contains(inverse * *c))
        };
        for (id, at) in &self.path {
            let node = &self.painter.dom.tree()[*id];
            if self.painter.has_effect(node) {
                return Err(Refusal::Effect);
            }
            if self.painter.clips_content(node) && !holds(&self.painter.padding_box_path(node), *at)
            {
                return Err(Refusal::Effect);
            }
        }
        // A row the content only partly covers is painted again, never moved,
        // and `own_ink` holds a pixel more than the box paints.
        let moves = whole_rows(content);
        let shows = |(id, at, ink): &(NodeId, Affine, Rect)| {
            let node = &self.painter.dom.tree()[*id];
            let ink = outward(ink.inflate(-1.0, -1.0));
            !ink.intersect(&moves).is_empty()
                && !self.painter.is_bare(node)
                && !(self.painter.is_plain(node)
                    && holds(&self.painter.padding_box_path(node), *at))
        };
        // The scroller's own background lies under its content too. An opaque one
        // hides the rest: a list right under a line of text, whose ink may hang
        // into the first row, is no list over two colors.
        let node = &self.painter.dom.tree()[self.target];
        let see_through = !self.painter.is_plain_backdrop(node)
            || (!self.painter.is_opaque(node) && self.behind.iter().any(shows));
        if see_through && self.painter.blends_inside(node) {
            return Err(Refusal::Effect);
        }
        Ok(Port {
            content,
            transform,
            over: Vec::new(),
            hoists: false,
            see_through,
            path: self.path.iter().map(|(id, _)| *id).collect(),
        })
    }
}

/// Paint one frame of `doc` whole, for a caller that keeps no frames.
pub(crate) fn paint_whole(
    scene: &mut impl PaintScene,
    doc: &BaseDocument,
    placement: Placement,
    widget_scenes: &CustomWidgetSceneMap,
) {
    BlitzDomPainter::new(
        doc,
        placement.scale,
        placement.width,
        placement.height,
        placement.x_offset as f64,
        placement.y_offset as f64,
        widget_scenes,
    )
    .paint_scene(&mut Settled::new(scene));
}

impl BlitzDomPainter<'_, '_> {
    /// From here on paint one side of the page cut at the scroller `path` ends
    /// with, or all of it.
    fn paint_only(&self, side: Side, path: Option<&Arc<[NodeId]>>) {
        *self.slice.borrow_mut() = path.map(|path| Slice {
            side,
            path: path.clone(),
        });
    }

    /// Paint the part of the page inside `rect`, whole device pixels of the
    /// surface that hold nothing yet.
    fn paint_rect(&self, scene: &mut impl PaintScene, rect: Rect) {
        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rect);
        self.paint_page(scene, rect);
        scene.pop_layer();
    }

    /// How far the content of `node` is scrolled, on whole device pixels when
    /// the offset is on them: `scroll * scale` comes out a hair off.
    pub(crate) fn scroll_translation(&self, node: &blitz_dom::Node) -> Vec2 {
        let by = node.scroll_offset();
        Vec2::new(
            on_whole_pixel(-by.x * self.scale),
            on_whole_pixel(-by.y * self.scale),
        )
    }

    /// `position` times the scale, on the settled grid: a hoisted child's
    /// position is a sum of `f32` offsets.
    pub(crate) fn settled_position(&self, x: f32, y: f32) -> Vec2 {
        Vec2::new(settle(x as f64 * self.scale), settle(y as f64 * self.scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(x0: u32, y0: u32, x1: u32, y1: u32) -> PxRect {
        PxRect { x0, y0, x1, y1 }
    }

    #[test]
    fn damage_never_overlaps_and_covers_what_was_added() {
        let mut damage = Vec::new();
        let added = [
            px(0, 90, 100, 100),
            px(92, 10, 98, 95),
            px(40, 80, 60, 97),
            px(0, 90, 100, 100),
        ];
        for r in added {
            add_disjoint(&mut damage, r);
        }
        for y in 0..110 {
            for x in 0..110 {
                let hit = |r: &PxRect| (r.x0..r.x1).contains(&x) && (r.y0..r.y1).contains(&y);
                let times = damage.iter().filter(|r| hit(r)).count();
                assert_eq!(times, usize::from(added.iter().any(hit)), "at {x},{y}");
            }
        }
    }
}
