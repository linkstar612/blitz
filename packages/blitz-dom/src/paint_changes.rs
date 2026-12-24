//! What a painter needs to know whether the picture it drew last still stands
//! (polyvox R-PMQ.34): everything a paint reads that is not a scroll offset,
//! as a value to compare, and the scrollers that moved since the last paint.

use std::sync::atomic::{AtomicU64, Ordering};

use blitz_traits::node_id::NodeId;
use blitz_traits::shell::Viewport;

use crate::node::ScrollbarRef;
use crate::util::Point;
use crate::{BaseDocument, scrolling::ScrollAnimationState};

/// Mutable handles handed out for node content (attributes, text, inputs,
/// images), and elements the style traversal visited. Process-wide, because
/// the accessors have no document: a write in one document costs another's
/// next scroll frame its shortcut, never its correctness.
static CONTENT_WRITES: AtomicU64 = AtomicU64::new(0);
static RESTYLES: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn note_content_write() {
    CONTENT_WRITES.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(crate) fn note_restyle() {
    RESTYLES.fetch_add(1, Ordering::Relaxed);
}

/// A document's own record, see [`BaseDocument::paint_state`].
#[derive(Default)]
pub(crate) struct PaintLog {
    /// Resolves that found damage in the tree.
    pub(crate) damaged_resolves: u64,
    /// Nodes scrolled since the last paint, with the offset they were painted at.
    pub(crate) scrolled: Vec<(NodeId, Point<f64>)>,
}

/// Everything a paint reads apart from node scroll offsets. Two equal values
/// mean the two paints differ by those offsets alone.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintState {
    pub viewport: Viewport,
    /// Restyled elements and damaged resolves so far.
    pub restyles: (u64, u64),
    pub content_writes: u64,
    pub focus: Option<NodeId>,
    pub selection: Vec<(NodeId, usize, usize)>,
    /// `show_layout`, the highlighted hover node, the highlighted node.
    pub debug: (bool, Option<NodeId>, Option<NodeId>),
    pub bars: Bars,
    pub viewport_scroll: (f64, f64),
}

/// The overlay scrollbars on screen: each scroller's opacity, sorted by node,
/// and the ones under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Bars {
    pub shown: Vec<(NodeId, f32)>,
    pub hovered: Option<ScrollbarRef>,
    pub dragged: Option<ScrollbarRef>,
}

impl BaseDocument {
    pub fn paint_state(&self) -> PaintState {
        let mut shown: Vec<(NodeId, f32)> = self
            .scrollbar_activity
            .keys()
            .copied()
            .chain(self.hovered_scrollbar.map(|bar| bar.node_id))
            .chain(self.scrollbar_drag_target().map(|bar| bar.node_id))
            .map(|id| (id, self.scrollbar_opacity(id)))
            .filter(|(_, opacity)| *opacity > 0.0)
            .collect();
        shown.sort_unstable_by_key(|(id, _)| id.as_u64());
        shown.dedup_by_key(|(id, _)| *id);
        let scroll = self.viewport_scroll();
        PaintState {
            viewport: self.viewport.clone(),
            restyles: (
                RESTYLES.load(Ordering::Relaxed),
                self.paint_log.damaged_resolves,
            ),
            content_writes: CONTENT_WRITES.load(Ordering::Relaxed),
            focus: self.focus_node_id,
            selection: self.get_text_selection_ranges(),
            debug: (
                self.devtool_settings.show_layout,
                self.devtool_settings
                    .highlight_hover
                    .then_some(self.hover_node_id)
                    .flatten(),
                self.devtool_settings.highlight_node,
            ),
            bars: Bars {
                shown,
                hovered: self.hovered_scrollbar,
                dragged: self.scrollbar_drag_target(),
            },
            viewport_scroll: (scroll.x, scroll.y),
        }
    }

    /// The nodes scrolled since this was last called, each with the offset it
    /// had then. Called by a paint, so that is the offset last painted.
    pub fn take_scrolled(&mut self) -> Vec<(NodeId, Point<f64>)> {
        std::mem::take(&mut self.paint_log.scrolled)
    }

    /// Whether something on the page may draw a new picture every frame:
    /// [`Self::is_animating`] without the scroll itself, the scrollbars and
    /// custom widgets, which a painter looks at one by one.
    pub fn paints_every_frame(&self) -> bool {
        self.has_canvas | self.has_active_animations | self.subdoc_is_animating
    }

    /// Whether the page is still moving by itself (a fling or a smooth scroll).
    pub fn is_scroll_animating(&self) -> bool {
        self.scroll_animation != ScrollAnimationState::None
    }

    pub(crate) fn note_scrolled(&mut self, node_id: NodeId, painted_at: Point<f64>) {
        let log = &mut self.paint_log.scrolled;
        if !log.iter().any(|(id, _)| *id == node_id) {
            log.push((node_id, painted_at));
        }
    }

    /// `offset` on a whole device pixel, so the pixels a scroll moves land on
    /// pixels and glyphs keep the rows they were drawn on.
    pub(crate) fn snap_to_device_pixels(&self, offset: Point<f64>) -> Point<f64> {
        let scale = self.viewport.scale_f64();
        if !(scale.is_finite() && scale > 0.0) {
            return offset;
        }
        Point {
            x: (offset.x * scale).round() / scale,
            y: (offset.y * scale).round() / scale,
        }
    }
}
