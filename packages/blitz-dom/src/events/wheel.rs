use blitz_traits::{
    events::{BlitzWheelDelta, BlitzWheelEvent, BlitzWheelPhase, BlitzWheelSource},
    node_id::NodeId,
    time::Timestamp,
};
use std::time::Duration;

use crate::BaseDocument;

/// The axes a wheel event's default scroll moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WheelAxes {
    #[default]
    Both,
    Horizontal,
    Vertical,
}

/// Locks a trackpad scroll gesture to its main axis, as browsers do. Swipes are rarely
/// straight, so without a lock a vertical swipe also nudges horizontal scrollers sideways.
///
/// Each event is locked by the gesture's recent movement, as in Chromium: to an axis while
/// the movement mostly follows it, and to neither while it is diagonal. So a gesture that
/// turns unlocks and can lock again. Momentum scrolling carries on from the gesture it
/// follows. Events from devices that report no gestures scroll as they come.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum WheelGesture {
    /// No gesture is under way: events scroll both axes.
    #[default]
    Idle,
    /// A gesture is under way. `recent` is how far it has moved along each axis, counting
    /// each event's movement for less as newer events arrive.
    Active { recent: (f64, f64) },
    /// The fingers have lifted from a gesture. Momentum scrolling that follows directly
    /// carries on from its recent movement.
    /// Unless momentum starts, the gesture ends at `ends_at`.
    Lifted {
        recent: (f64, f64),
        ends_at: Timestamp,
    },
    /// A wheel which reports no gesture start or end has scrolled, and may scroll again
    /// until `ends_at`, [`UNPHASED_WHEEL_END_DELAY`] after its last event.
    Unphased { ends_at: Timestamp },
}

impl WheelGesture {
    /// End the gesture once the frame time `now` reaches its `ends_at`.
    pub(crate) fn resolve_end(&mut self, now: Timestamp) {
        if self.ends_at().is_some_and(|ends_at| now >= ends_at) {
            *self = Self::Idle;
        }
    }

    /// When the gesture is taken to have ended, when no event will report its end.
    pub(crate) fn ends_at(&self) -> Option<Timestamp> {
        match *self {
            Self::Lifted { ends_at, .. } | Self::Unphased { ends_at } => Some(ends_at),
            Self::Idle | Self::Active { .. } => None,
        }
    }

    /// An event locks to an axis when the recent movement along that axis is at least this
    /// many times the movement along the other.
    const LOCK_RATIO: f64 = 2.0;
    /// How much of the recent movement is kept each time an event arrives.
    const DECAY: f64 = 0.8;

    /// Place a wheel event in the gesture, returning the axes its default scroll moves.
    ///
    /// Every wheel event must pass through here exactly once, including those whose default
    /// scroll is prevented, or the gesture loses track of where it starts and ends.
    pub(crate) fn track(&mut self, event: &BlitzWheelEvent, timestamp: Timestamp) -> WheelAxes {
        let unphased = Self::Unphased {
            ends_at: timestamp + UNPHASED_WHEEL_END_DELAY,
        };
        if event.source == BlitzWheelSource::Wheel {
            *self = match event.phase {
                BlitzWheelPhase::Moved => unphased,
                _ => Self::Idle,
            };
            return WheelAxes::Both;
        }

        let started = event.phase == BlitzWheelPhase::Started;
        let recent = match *self {
            Self::Lifted { recent, .. }
                if started && event.source == BlitzWheelSource::Momentum =>
            {
                recent
            }
            _ if started => (0.0, 0.0),
            Self::Active { recent } => recent,
            Self::Idle | Self::Lifted { .. } | Self::Unphased { .. } => {
                *self = match event.phase {
                    BlitzWheelPhase::Moved => unphased,
                    _ => Self::Idle,
                };
                return WheelAxes::Both;
            }
        };

        let (x, y) = event.delta.to_pixels(WHEEL_LINE_PX);
        let x = recent.0 * Self::DECAY + x.abs();
        let y = recent.1 * Self::DECAY + y.abs();
        let axes = if y >= x * Self::LOCK_RATIO {
            WheelAxes::Vertical
        } else if x >= y * Self::LOCK_RATIO {
            WheelAxes::Horizontal
        } else {
            WheelAxes::Both
        };

        *self = match event.phase {
            BlitzWheelPhase::Ended if event.source == BlitzWheelSource::Finger => Self::Lifted {
                recent: (x, y),
                ends_at: timestamp + MOMENTUM_START_DELAY,
            },
            BlitzWheelPhase::Ended | BlitzWheelPhase::Cancelled => Self::Idle,
            BlitzWheelPhase::Started | BlitzWheelPhase::Moved => Self::Active { recent: (x, y) },
        };
        axes
    }
}

/// How long after fingers lift from a trackpad momentum scrolling may still start
const MOMENTUM_START_DELAY: Duration = Duration::from_millis(100);
/// How long after the last event a wheel gesture without phases is taken to have ended
const UNPHASED_WHEEL_END_DELAY: Duration = Duration::from_millis(500);

/// Pixels one wheel line delta scrolls.
///
/// Chromium's `kScrollbarPixelsPerLine`, 100/3. winit 0.31 already scales a
/// Windows notch by the system's lines-per-notch setting (3 by default), so a
/// notch arrives as three lines and scrolls 100 px, what the same page does in
/// WebView2, and a changed system setting scales both alike. The old 20 px per
/// line made a notch 60 px (polyvox R-OIP.4, measured against WebView2).
pub const WHEEL_LINE_PX: f64 = 100.0 / 3.0;

/// Pixel scroll deltas for one wheel event, with the Shift rule applied.
///
/// Holding Shift turns a vertical wheel into a horizontal one. Every browser
/// does it and nothing here did: `handle_wheel` read `event.delta` and never
/// looked at `event.mods`, so a horizontal scroller could only be reached with
/// a tilt wheel or a touchpad, neither of which most desktop mice have.
///
/// The swap only fires when the device sent no horizontal delta of its own. A
/// tilt wheel and a precision touchpad both report a real `x`, and rotating
/// that into itself while Shift happens to be down would double the movement
/// and lose the vertical component.
pub(crate) fn wheel_deltas(delta: BlitzWheelDelta, mods: keyboard_types::Modifiers) -> (f64, f64) {
    let (x, y) = delta.to_pixels(WHEEL_LINE_PX);
    if mods.contains(keyboard_types::Modifiers::SHIFT) && x == 0.0 {
        (y, 0.0)
    } else {
        (x, y)
    }
}

pub(crate) fn handle_wheel(
    doc: &mut BaseDocument,
    _: NodeId,
    event: BlitzWheelEvent,
    timestamp: Timestamp,
) {
    // polyvox R-UIP.29 gap #19: the Shift rule applies before the gesture's
    // axis lock, so a Shift-turned wheel locks to the axis it scrolls.
    let (scroll_x, scroll_y) = wheel_deltas(event.delta, event.mods);
    let event = BlitzWheelEvent {
        delta: BlitzWheelDelta::Pixels(scroll_x, scroll_y),
        ..event
    };
    let (scroll_x, scroll_y) = match doc.wheel_gesture.track(&event, timestamp) {
        WheelAxes::Both => (scroll_x, scroll_y),
        WheelAxes::Horizontal => (scroll_x, 0.0),
        WheelAxes::Vertical => (0.0, scroll_y),
    };

    let has_changed = doc.scroll_chain_by(doc.get_hover_node_id(), scroll_x, scroll_y, timestamp);
    if has_changed {
        doc.shell_provider.request_redraw();
    }
}

#[cfg(test)]
mod polyvox_wheel_tests {
    use super::wheel_deltas;
    use blitz_traits::events::BlitzWheelDelta;
    use keyboard_types::Modifiers;

    #[test]
    fn shift_turns_a_vertical_wheel_horizontal() {
        assert_eq!(
            wheel_deltas(BlitzWheelDelta::Pixels(0.0, 40.0), Modifiers::SHIFT),
            (40.0, 0.0)
        );
    }

    #[test]
    fn without_shift_the_axes_are_untouched() {
        assert_eq!(
            wheel_deltas(BlitzWheelDelta::Pixels(0.0, 40.0), Modifiers::empty()),
            (0.0, 40.0)
        );
    }

    #[test]
    fn a_tilt_wheel_is_not_rotated_into_itself() {
        assert_eq!(
            wheel_deltas(BlitzWheelDelta::Pixels(-12.0, 40.0), Modifiers::SHIFT),
            (-12.0, 40.0)
        );
    }

    #[test]
    fn line_deltas_scale_before_the_swap() {
        // One default notch (three lines) is Chromium's 100 px.
        let (x, y) = wheel_deltas(BlitzWheelDelta::Lines(0.0, 3.0), Modifiers::SHIFT);
        assert!((x - 100.0).abs() < 1e-9, "x = {x}");
        assert_eq!(y, 0.0);
    }
}
