//! Overlay scrollbar geometry and css-scrollbars-1 style accessors for
//! [`Node`]. Geometry is shared between painting (blitz-paint) and thumb
//! hit-testing so the two cannot drift.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use blitz_traits::{node_id::NodeId, time::Timestamp};
use kurbo::Rect as KurboRect;
use stylo_taffy::CopyStyleGetters;
use taffy::AbsoluteAxis;

use super::Node;

/// How long overlay scrollbars stay fully opaque after their last activity
/// (a scroll, or the pointer leaving the thumb), and how long the fade-out
/// takes. Chromium's overlay values.
pub(crate) const FADE_DELAY: Duration = Duration::from_millis(500);
pub(crate) const FADE_DURATION: Duration = Duration::from_millis(200);

/// Overlay scrollbar opacity as a function of time since the scroll
/// container's last scrollbar activity: fully opaque through the fade
/// delay, then fading linearly to hidden.
pub(crate) fn opacity_at(elapsed: Duration) -> f32 {
    match elapsed.checked_sub(FADE_DELAY) {
        None => 1.0,
        Some(fading) => 1.0 - (fading.as_secs_f32() / FADE_DURATION.as_secs_f32()).min(1.0),
    }
}

/// What a hit test found of the innermost overlay scrollbar under the point:
/// its thumb, or its track with the page direction (polyvox R-OMS.40). At
/// most one is set; a descendant scroll container's part replaces an
/// ancestor's.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ScrollbarProbe {
    pub thumb: Option<ScrollbarRef>,
    pub track: Option<(ScrollbarRef, f64)>,
}

/// The fade-out state of one scroll container's overlay scrollbars.
///
/// Time enters only through [`advance`](Self::advance), called with each frame's time;
/// the [`opacity`](Self::opacity) it resolves is what gets painted. Activity starts
/// pending and anchors the fade-out delay on the next resolved frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollbarFade {
    shown_at: Option<Timestamp>,
    opacity: f32,
}

impl ScrollbarFade {
    /// Scrollbars shown at full opacity, with their fade-out timed from the next frame.
    pub(crate) fn shown() -> Self {
        Self {
            shown_at: None,
            opacity: 1.0,
        }
    }

    /// The opacity resolved by the most recent frame.
    pub(crate) fn opacity(&self) -> f32 {
        self.opacity
    }

    /// The frame time the fade-out delay is timed from, or `None` while the
    /// activity still waits for its anchor frame (polyvox R-OWI.4).
    pub(crate) fn shown_at(&self) -> Option<Timestamp> {
        self.shown_at
    }

    /// Resolve the opacity for the frame at `now`. Returns `false` once the fade has
    /// completed (the scrollbars are hidden, and the entry can be dropped).
    pub(crate) fn advance(&mut self, now: Timestamp) -> bool {
        let shown_at = *self.shown_at.get_or_insert(now);
        let elapsed = now - shown_at;
        self.opacity = opacity_at(elapsed);
        elapsed < FADE_DELAY + FADE_DURATION
    }
}

/// A specific scrollbar: one axis of one scroll container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarRef {
    pub node_id: NodeId,
    pub axis: AbsoluteAxis,
}

/// Where a touch screen's vertical thumbs end, in page px from the left, or NaN
/// for the pointer scrollbar at the pane's edge (polyvox R-PMQ.10).
static TOUCH_LANE: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());

/// A thumb's width while a finger drags it, in CSS px.
pub const TOUCH_DRAG_THICKNESS: f64 = 12.0;

/// Draws vertical scrollbars for fingers: a thin thumb that ends at `x` at the
/// latest, clear of the strip the system keeps for its own edge swipe, at
/// least 48 px long, grabbed anywhere in the 40 px up to its right edge. A tap
/// there still reaches the content; only a vertical drag takes the thumb.
/// `None` is the pointer scrollbar (polyvox R-PMQ.10).
pub fn set_touch_scrollbars(x: Option<f32>) {
    TOUCH_LANE.store(x.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
}

/// Whether [`set_touch_scrollbars`] is on.
pub fn touch_scrollbars() -> bool {
    touch_lane().is_some()
}

pub(crate) fn touch_lane() -> Option<f32> {
    let x = f32::from_bits(TOUCH_LANE.load(Ordering::Relaxed));
    (!x.is_nan()).then_some(x)
}

/// The computed value of `scrollbar-width` (css-scrollbars-1).
pub use style::properties::generated::longhands::scrollbar_width::computed_value::T as ScrollbarWidth;

/// The computed value of `scrollbar-color` (css-scrollbars-1), with colors
/// fully resolved (no `currentColor`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ScrollbarColor {
    #[default]
    Auto,
    Colors {
        thumb: style::color::AbsoluteColor,
        track: style::color::AbsoluteColor,
    },
}

impl Node {
    /// The node's computed `scrollbar-width`.
    pub fn scrollbar_width(&self) -> ScrollbarWidth {
        self.primary_styles()
            .map(|style| style.clone_scrollbar_width())
            .unwrap_or(ScrollbarWidth::Auto)
    }

    /// The node's computed `scrollbar-color`, with colors resolved against
    /// the element's computed `color`.
    pub fn scrollbar_color(&self) -> ScrollbarColor {
        let Some(style) = self.primary_styles() else {
            return ScrollbarColor::Auto;
        };
        let current_color = style.clone_color();
        match style.get_scrollbar_color() {
            style::values::computed::ScrollbarColor::Auto => ScrollbarColor::Auto,
            style::values::computed::ScrollbarColor::Colors { thumb, track } => {
                ScrollbarColor::Colors {
                    thumb: thumb.resolve_to_absolute(&current_color),
                    track: track.resolve_to_absolute(&current_color),
                }
            }
        }
    }

    /// Whether the node shows an overlay scrollbar in the given axis:
    /// always for `overflow: scroll`, only when the content overflows for
    /// `overflow: auto`, never otherwise — and never when
    /// `scrollbar-width: none`.
    pub fn wants_scrollbar(&self, axis: AbsoluteAxis) -> bool {
        use style::values::computed::Overflow;
        let Some(style) = self.primary_styles() else {
            return false;
        };
        if self.scrollbar_width() == ScrollbarWidth::None {
            return false;
        }
        let (overflow, scroll_extent) = match axis {
            AbsoluteAxis::Horizontal => (
                style.clone_overflow_x(),
                (self.scroll_width() - self.client_width()) as f64,
            ),
            AbsoluteAxis::Vertical => (
                style.clone_overflow_y(),
                (self.scroll_height() - self.client_height()) as f64,
            ),
        };
        match overflow {
            Overflow::Scroll => true,
            Overflow::Auto => scroll_extent > 0.5,
            _ => false,
        }
    }

    /// The scrollport (padding box) in (unscaled) CSS px relative to the
    /// node's border-box origin. Taffy has content-box helpers but none for
    /// the padding box.
    fn scrollport(&self) -> KurboRect {
        let layout = self.final_layout();
        KurboRect::new(
            layout.border.left as f64,
            layout.border.top as f64,
            layout.size.width as f64 - layout.border.right as f64,
            layout.size.height as f64 - layout.border.bottom as f64,
        )
    }

    /// Geometry of the overlay scrollbar thumb for the given axis, in
    /// (unscaled) CSS px relative to the node's border-box origin. `None`
    /// if there is no scrollable overflow in that axis.
    pub fn scrollbar_thumb(&self, axis: AbsoluteAxis) -> Option<KurboRect> {
        let at = self.scroll_offset();
        self.scrollbar_thumb_at(axis, kurbo::Point::new(at.x, at.y))
    }

    /// [`Self::scrollbar_thumb`] with the content scrolled to `offset`.
    pub fn scrollbar_thumb_at(
        &self,
        axis: AbsoluteAxis,
        offset: kurbo::Point,
    ) -> Option<KurboRect> {
        // Matches Chromium's overlay thumb in its interactive state.
        const THUMB_THICKNESS: f64 = 10.0;
        const THIN_THUMB_THICKNESS: f64 = 6.0;
        const THUMB_MARGIN: f64 = 2.0;
        const MIN_THUMB_LENGTH: f64 = 32.0;
        const TOUCH_THICKNESS: f64 = 4.0;
        const MIN_TOUCH_LENGTH: f64 = 48.0;

        let lane = touch_lane().filter(|_| axis == AbsoluteAxis::Vertical);

        let (min, max) = self.scroll_range();
        let (scroll_extent, scroll_min) = match axis {
            AbsoluteAxis::Horizontal => (max.x - min.x, min.x),
            AbsoluteAxis::Vertical => (max.y - min.y, min.y),
        };
        if scroll_extent <= 0.5 {
            return None;
        }

        let thickness = match self.scrollbar_width() {
            _ if lane.is_some() => TOUCH_THICKNESS,
            ScrollbarWidth::Thin => THIN_THUMB_THICKNESS,
            _ => THUMB_THICKNESS,
        };

        let port = self.scrollport();
        let (viewport_len, scroll_offset) = match axis {
            AbsoluteAxis::Horizontal => (port.width(), offset.x),
            AbsoluteAxis::Vertical => (port.height(), offset.y),
        };
        let thumb_len = (viewport_len * viewport_len / (viewport_len + scroll_extent))
            .max(if lane.is_some() {
                MIN_TOUCH_LENGTH
            } else {
                MIN_THUMB_LENGTH
            })
            .min(viewport_len);
        let progress = ((scroll_offset - scroll_min) / scroll_extent).clamp(0.0, 1.0);
        // Round a sub-pixel displacement up to a whole pixel so any nonzero
        // scroll visibly moves the thumb off the origin.
        let thumb_start = match progress * (viewport_len - thumb_len) {
            start if start > 0.0 && start < 1.0 => 1.0,
            start => start,
        };

        let right = port.x1 - THUMB_MARGIN;
        let right = match lane {
            Some(x) => right.min(x as f64 - self.own_origin().x),
            None => right,
        };
        Some(match axis {
            AbsoluteAxis::Horizontal => KurboRect::new(
                port.x0 + thumb_start,
                port.y1 - THUMB_MARGIN - thickness,
                port.x0 + thumb_start + thumb_len,
                port.y1 - THUMB_MARGIN,
            ),
            AbsoluteAxis::Vertical => KurboRect::new(
                right - thickness,
                port.y0 + thumb_start,
                right,
                port.y0 + thumb_start + thumb_len,
            ),
        })
    }

    /// The border box's corner in the page. `absolute_position` takes the
    /// node's own scroll off too, which moves its content and not its box.
    pub(crate) fn own_origin(&self) -> kurbo::Point {
        let at = self.absolute_position(0.0, 0.0);
        let scroll = self.scroll_offset();
        kurbo::Point::new(at.x as f64 + scroll.x, at.y as f64 + scroll.y)
    }

    /// Whether a finger that went down at this point (in the node's border-box
    /// coordinates) is on the vertical thumb (polyvox R-PMQ.10).
    pub(crate) fn touch_thumb_at_local(&self, x: f64, y: f64) -> bool {
        const GRAB: f64 = 40.0;
        cfg!(feature = "scrollbars")
            && touch_lane().is_some()
            && self.wants_scrollbar(AbsoluteAxis::Vertical)
            && self
                .scrollbar_thumb(AbsoluteAxis::Vertical)
                .is_some_and(|t| {
                    KurboRect::new(t.x1 - GRAB, t.y0, t.x1, t.y1).contains(kurbo::Point::new(x, y))
                })
    }

    /// Content px scrolled per thumb px dragged, for the given axis.
    pub fn scrollbar_drag_ratio(&self, axis: AbsoluteAxis) -> f64 {
        let Some(thumb) = self.scrollbar_thumb(axis) else {
            return 0.0;
        };
        let port = self.scrollport();
        let (scroll_extent, viewport_len, thumb_len) = match axis {
            AbsoluteAxis::Horizontal => (
                (self.scroll_width() - self.client_width()) as f64,
                port.width(),
                thumb.width(),
            ),
            AbsoluteAxis::Vertical => (
                (self.scroll_height() - self.client_height()) as f64,
                port.height(),
                thumb.height(),
            ),
        };
        let track_play = viewport_len - thumb_len;
        if track_play <= 0.0 {
            return 0.0;
        }
        scroll_extent / track_play
    }

    /// The scrollbar thumb containing the given point (in this node's
    /// border-box coordinates), if any. The `scrollbars` feature's single
    /// behavioral gate: returning `None` keeps unpainted thumbs from ever
    /// claiming pointer events.
    pub(crate) fn scrollbar_at_local(&self, x: f64, y: f64) -> Option<ScrollbarRef> {
        if !cfg!(feature = "scrollbars") {
            return None;
        }
        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.wants_scrollbar(axis) {
                continue;
            }
            if let Some(thumb) = self.scrollbar_thumb(axis)
                && thumb.contains(kurbo::Point::new(x, y))
            {
                return Some(ScrollbarRef {
                    node_id: self.id,
                    axis,
                });
            }
        }
        None
    }

    /// The scrollbar track (the thumb's lane along the whole scrollport,
    /// thumb excluded) containing the given point, in the same coordinates
    /// as [`scrollbar_at_local`](Self::scrollbar_at_local), with the page
    /// direction: `-1.0` before the thumb, `1.0` after it. A press there
    /// pages the scroller, as Chromium's overlay scrollbar does (polyvox
    /// R-OMS.40).
    pub(crate) fn scrollbar_track_at_local(&self, x: f64, y: f64) -> Option<(ScrollbarRef, f64)> {
        if !cfg!(feature = "scrollbars") {
            return None;
        }
        let port = self.scrollport();
        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.wants_scrollbar(axis) {
                continue;
            }
            let Some(thumb) = self.scrollbar_thumb(axis) else {
                continue;
            };
            let (track, before) = match axis {
                AbsoluteAxis::Horizontal => (
                    KurboRect::new(port.x0, thumb.y0, port.x1, thumb.y1),
                    x < thumb.x0,
                ),
                AbsoluteAxis::Vertical => (
                    KurboRect::new(thumb.x0, port.y0, thumb.x1, port.y1),
                    y < thumb.y0,
                ),
            };
            let point = kurbo::Point::new(x, y);
            if track.contains(point) && !thumb.contains(point) {
                let scrollbar = ScrollbarRef {
                    node_id: self.id,
                    axis,
                };
                return Some((scrollbar, if before { -1.0 } else { 1.0 }));
            }
        }
        None
    }

    /// How far one track press pages the scroller along `axis`, in CSS px:
    /// 87.5% of the scrollport, Chromium's `kMinFractionToStepWhenPaging`
    /// (polyvox R-OMS.40).
    pub fn scrollbar_page_step(&self, axis: AbsoluteAxis) -> f64 {
        const FRACTION_TO_STEP_WHEN_PAGING: f64 = 0.875;
        let port = self.scrollport();
        let len = match axis {
            AbsoluteAxis::Horizontal => port.width(),
            AbsoluteAxis::Vertical => port.height(),
        };
        (len * FRACTION_TO_STEP_WHEN_PAGING).max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_holds_through_the_fade_delay_then_fades_out() {
        assert_eq!(opacity_at(Duration::ZERO), 1.0);
        assert_eq!(opacity_at(FADE_DELAY), 1.0);
        let mid_fade = opacity_at(FADE_DELAY + FADE_DURATION / 2);
        assert!((mid_fade - 0.5).abs() < 0.01, "got {mid_fade}");
        assert_eq!(opacity_at(FADE_DELAY + FADE_DURATION), 0.0);
        assert_eq!(opacity_at(Duration::from_secs(3600)), 0.0);
    }
}
