//! A custom widget and the scroller around it (polyvox R-POM.11).
//!
//! A long list drawn by one widget scrolls as the page does, and lines come
//! and go while it scrolls. The widget knows which line has to stay where it
//! is and the page has the offset, so the widget is asked before each layout,
//! and what it answers holds in the frame that shows the new layout. An answer
//! that came by an event would be a frame late, and that frame jumps.

use blitz_traits::node_id::NodeId;
use kurbo::Rect;

use crate::BaseDocument;
use crate::scrolling::{ScrollAnimationState, ScrollTarget};
use crate::util::Point;

/// What a widget wants of the scroller around it, see
/// [`Widget::scroll_with_layout`](crate::Widget::scroll_with_layout).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidgetScroll {
    /// Go on by this many CSS px, as far as there is something to scroll.
    By(f64),
    /// Stay at the end of the content, for a scroller that is there now: its
    /// content may grow and its box may shrink (a keyboard opens). A reader
    /// who scrolled away stays where they are.
    KeepEnd,
}

/// Closer to the end than this counts as at the end, in CSS px. Layout rounds
/// boxes to whole pixels, and a scroll stops on a device pixel.
const AT_THE_END: f64 = 1.0;

/// Where a scroller goes after the layout.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Goes {
    By(f64),
    /// As far from the end as before it.
    FromEnd(f64),
}

impl BaseDocument {
    /// The element that scrolls `node_id`. The window is none.
    fn scroller_around(&self, node_id: NodeId) -> Option<NodeId> {
        let root = self.try_root_element().map(|root| root.id);
        let mut around = self.nodes.get(node_id)?.containing_block();
        while let Some(id) = around.filter(|id| Some(*id) != root) {
            let node = self.nodes.get(id)?;
            if node.is_scroll_container() {
                return Some(id);
            }
            around = node.containing_block();
        }
        None
    }

    /// The part of the page the scroller around `node_id` shows its content in
    /// (its padding box), in CSS px from the content corner of `node_id`.
    pub fn scrollport_from(&self, node_id: NodeId) -> Option<Rect> {
        let node = self.nodes.get(node_id)?;
        let port = self.nodes.get(self.scroller_around(node_id)?)?;
        // A position counts the node's own offset in, and its box does not move by it.
        let (from, at) = (
            node.absolute_position_unrounded(),
            port.absolute_position_unrounded(),
        );
        let (inner, outer) = (node.unrounded_layout(), port.unrounded_layout());
        let x = at.x + port.scroll_offset().x + f64::from(outer.border.left)
            - from.x
            - f64::from(inner.border.left + inner.padding.left);
        let y = at.y + port.scroll_offset().y + f64::from(outer.border.top)
            - from.y
            - f64::from(inner.border.top + inner.padding.top);
        // The size as laid out, which the scroll range is counted from.
        let shown = port.final_layout();
        let (border, bar) = (shown.border, shown.scrollbar_size);
        let width = shown.size.width - border.left - border.right - bar.width;
        let height = shown.size.height - border.top - border.bottom - bar.height;
        Some(Rect::new(
            x,
            y,
            x + f64::from(width.max(0.0)),
            y + f64::from(height.max(0.0)),
        ))
    }

    /// The last offset the content of `node_id` can have.
    fn scroll_end(&self, node_id: NodeId) -> Option<f64> {
        let data = self.nodes.get(node_id)?.try_layout_data()?;
        Some(f64::from(data.final_layout.scroll_height()).max(0.0))
    }

    /// Ask every widget what the scroller around it does (before layout).
    pub(crate) fn widget_scrolls(&mut self) -> Vec<(NodeId, Goes)> {
        let mut scrolls = Vec::new();
        for id in self.custom_widget_node_ids() {
            // Asking changes nothing it draws, so it is no content write.
            let element = self.nodes.get_mut(id).map(|node| &mut node.data);
            let widget = element
                .and_then(|data| data.downcast_element_painting())
                .and_then(|element| element.custom_widget_data_mut());
            match widget.and_then(|data| data.widget.scroll_with_layout()) {
                Some(WidgetScroll::By(by)) if by.is_finite() => {
                    scrolls.push((id, Goes::By(by)));
                }
                Some(WidgetScroll::KeepEnd) => {
                    // One without a layout yet has all of its content to come.
                    let left = self.scroller_around(id).and_then(|port| {
                        let at = self.nodes.get(port)?.try_layout_data()?.scroll_offset.y;
                        Some(self.scroll_end(port)? - at)
                    });
                    let left = left.unwrap_or(0.0).max(0.0);
                    if left <= AT_THE_END {
                        scrolls.push((id, Goes::FromEnd(left)));
                    }
                }
                _ => {}
            }
        }
        scrolls
    }

    /// Do it (after layout). It is a scroll like any other: a frame that shows
    /// nothing else new can move the picture. Only the scrollbar stays away,
    /// since nobody scrolled.
    pub(crate) fn apply_widget_scrolls(&mut self, scrolls: Vec<(NodeId, Goes)>) {
        for (widget, goes) in scrolls {
            let Some(id) = self.scroller_around(widget) else {
                continue;
            };
            let Some(end) = self.scroll_end(id) else {
                continue;
            };
            let was = *self.nodes[id].scroll_offset();
            let to = match goes {
                Goes::By(by) => {
                    let to = Point {
                        y: was.y + by,
                        ..was
                    };
                    self.snap_to_device_pixels(to).y
                }
                Goes::FromEnd(left) => end - left,
            };
            let to = to.clamp(0.0, end);
            if to == was.y {
                continue;
            }
            // A smooth scroll on its way goes on from the new place.
            if let ScrollAnimationState::ScrollTo(state) = &mut self.scroll_animation
                && state.target == ScrollTarget::Node(id)
            {
                state.start.y += to - was.y;
                state.end.y += to - was.y;
            }
            self.nodes[id].scroll_offset_mut().y = to;
            self.nodes.bump_geometry_generation();
            self.note_scrolled(id, was);
            self.queue_scroll_event(ScrollTarget::Node(id), self.frame_time());
        }
    }
}
