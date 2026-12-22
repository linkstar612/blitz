//! A border that has a width keeps one after rounding.
//!
//! Stylo snaps a border to whole device pixels, so on a screen with a fractional scale a `1px`
//! border is less than one CSS pixel wide: 0.8 at 3.75 (a phone), 0.67 at 1.5 (a laptop). Rounding
//! both edges of it to whole CSS pixels gives a width of zero wherever the two fall on the same
//! pixel, and that side of the box was not drawn.

use taffy::{Rect, Size};

/// `rounded`, the border of a box of the rounded size `size`, with every side that has a width
/// in `unrounded` at least one pixel wide, as long as the box has room for it.
pub(crate) fn whole_border(rounded: Rect<f32>, unrounded: Rect<f32>, size: Size<f32>) -> Rect<f32> {
    let (left, right) = whole_sides(
        (rounded.left, rounded.right),
        (unrounded.left, unrounded.right),
        size.width,
    );
    let (top, bottom) = whole_sides(
        (rounded.top, rounded.bottom),
        (unrounded.top, unrounded.bottom),
        size.height,
    );
    Rect {
        left,
        right,
        top,
        bottom,
    }
}

fn whole_sides((start, end): (f32, f32), unrounded: (f32, f32), size: f32) -> (f32, f32) {
    let whole = |side: f32, unrounded: f32, other: f32| {
        if unrounded > 0.0 && size - other >= 1.0 {
            side.max(1.0)
        } else {
            side
        }
    };
    let start = whole(start, unrounded.0, end);
    (start, whole(end, unrounded.1, start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(v: f32) -> Rect<f32> {
        Rect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        }
    }

    const BOX: Size<f32> = Size {
        width: 87.0,
        height: 40.0,
    };

    /// The chip at x 101.5 on a 3.75 screen: its left edge and the inside of its 0.8 px border
    /// both round to 102.
    #[test]
    fn a_side_rounded_away_comes_back() {
        let rounded = Rect {
            left: 0.0,
            right: 1.0,
            top: 1.0,
            bottom: 0.0,
        };
        assert_eq!(whole_border(rounded, all(0.8), BOX), all(1.0));
    }

    #[test]
    fn a_side_with_no_border_stays_empty() {
        let unrounded = Rect {
            left: 0.8,
            ..all(0.0)
        };
        let kept = whole_border(all(0.0), unrounded, BOX);
        assert_eq!(
            kept,
            Rect {
                left: 1.0,
                ..all(0.0)
            }
        );
    }

    /// Whole scales, and wider borders, are as they were.
    #[test]
    fn a_whole_border_is_not_touched() {
        assert_eq!(whole_border(all(1.0), all(1.0), BOX), all(1.0));
        assert_eq!(whole_border(all(3.0), all(2.67), BOX), all(3.0));
    }

    /// A line made of a border on an empty box never gets wider than the box.
    #[test]
    fn a_box_without_room_is_not_overdrawn() {
        let line = Size {
            width: 1.0,
            height: 0.0,
        };
        let kept = whole_border(all(0.0), all(0.8), line);
        assert!(kept.left + kept.right <= 1.0 && kept.top + kept.bottom == 0.0);
    }
}
