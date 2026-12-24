//! Scrolling by moving the picture (polyvox R-PMQ.34): the seam between the
//! painter and a window renderer that keeps its last frame.
//!
//! A frame that differs from the last one by a scroller's offset alone can
//! move the pixels it has and paint only what came in. The painter
//! (`blitz_paint::ScrollCopy`) decides whether that holds; the renderer owns
//! the kept frame. Neither can name the other's types and anyrender's traits
//! carry no such call, so an embedder whose renderer can do it fills in
//! [`Hooks`] once at startup. Without hooks every frame is painted whole.
//!
//! A page that shows a picture or a gradient behind its scroller cannot move
//! one picture: what is behind stays. There the painter splits the frame
//! ([`Hooks::split`]): what lies behind the content is one picture and stands
//! still, the content and what lies over it is a second one, on clear, and
//! that one moves (polyvox R-POJ.7).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// A rectangle in whole device pixels of the window surface, `x1`/`y1` excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl PxRect {
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn area(&self) -> u64 {
        if self.is_empty() {
            0
        } else {
            u64::from(self.x1 - self.x0) * u64::from(self.y1 - self.y0)
        }
    }

    pub fn intersect(&self, o: &Self) -> Self {
        Self {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }

    pub fn union(&self, o: &Self) -> Self {
        Self {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
}

/// The frame being painted, as the renderer numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// This frame's id. Ids never repeat within the process.
    pub id: u64,
    /// The id of the finished frame whose pixels the renderer still has at
    /// this size, if any.
    pub held: Option<u64>,
}

/// Build this frame from frame `base`: every pixel is that frame's, except
/// that `dest` takes the pixels `dy` rows further down (up when negative),
/// and `damage` is cleared for the scene to paint. Of a split frame the second
/// picture moves and is painted, the first one stays as it is.
#[derive(Clone, Copy, Debug)]
pub struct Move<'a> {
    pub base: u64,
    pub dest: PxRect,
    pub dy: i32,
    pub damage: &'a [PxRect],
}

/// The renderer's side. Each is called only inside `WindowRenderer::render`'s
/// draw closure, on its thread.
#[derive(Clone, Copy)]
pub struct Hooks {
    /// The frame being painted, `None` when this window's target cannot be kept.
    pub frame: fn() -> Option<Frame>,
    /// What the scene is given from here on is a second picture, over the one
    /// of what it was given so far. `false`: this target takes one picture, and
    /// both end up in it.
    pub split: fn() -> bool,
    /// Keep this frame's pixels once it is painted.
    pub keep: fn(),
    /// Move the kept frame. `false`: paint whole, nothing was moved.
    pub apply: fn(&Move<'_>) -> bool,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Install the renderer's side. First call wins.
pub fn set_hooks(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

pub fn hooks() -> Option<Hooks> {
    HOOKS.get().copied()
}

/// `POLYVOX_SCROLL_COPY=0` paints every frame whole.
pub const SWITCH_ENV: &str = "POLYVOX_SCROLL_COPY";

/// Whether scroll copies are on. [`SWITCH_ENV`] is read once.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var(SWITCH_ENV).as_deref() != Ok("0"))
}

macro_rules! refusals {
    ($($(#[$doc:meta])* $variant:ident => $name:literal,)*) => {
        /// Why a frame that scrolled was painted whole: the first guard that refused.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum Refusal { $($(#[$doc])* $variant,)* }

        impl Refusal {
            pub const ALL: &'static [Refusal] = &[$(Refusal::$variant,)*];

            pub fn name(self) -> &'static str {
                match self { $(Refusal::$variant => $name,)* }
            }
        }
    };
}

refusals! {
    /// The renderer holds no picture of the last frame: the first frame of a
    /// scroll, or the one after a resize, a resume or a skipped present.
    NoFrame => "first",
    /// The size, scale, theme or safe area changed.
    Viewport => "viewport",
    /// An element was restyled or laid out.
    Restyle => "restyle",
    /// An element's attributes, text or content changed.
    Content => "content",
    /// The focus, the selection or a debug overlay changed.
    Focus => "focus",
    /// Another scroller's bar is fading, or a bar is hovered or dragged anew.
    Bars => "bars",
    /// An animation, a canvas or a sub-document is on the page.
    Animation => "animation",
    /// A custom widget in view may draw something new.
    Widget => "widget",
    /// More than one scroller moved, or the page itself did.
    Scrollers => "scrollers",
    /// Not a whole number of pixels along the vertical axis.
    Axis => "axis",
    /// The scroller, or something above it, is transformed, faded, filtered,
    /// masked or clipped to a shape that cuts its content.
    Effect => "effect",
    /// Content of the scroller is painted behind other things, or out of its box.
    Backdrop => "backdrop",
    /// The strip, or what lies over the scroller, is as large as painting whole.
    TooLarge => "large",
}

/// What became of a frame that scrolled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Moved, with this many device pixels painted.
    Copied {
        painted: u64,
    },
    Refused(Refusal),
}

static COPIED: AtomicU64 = AtomicU64::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);
static REFUSED: [AtomicU64; Refusal::ALL.len()] = [ZERO; Refusal::ALL.len()];

/// Count a frame that scrolled.
pub fn note(verdict: Verdict) {
    match verdict {
        Verdict::Copied { .. } => &COPIED,
        Verdict::Refused(r) => &REFUSED[r as usize],
    }
    .fetch_add(1, Ordering::Relaxed);
}

/// Frames that scrolled since launch, every window's: moved, then painted
/// whole by the guard that refused first ([`Refusal::ALL`]'s order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub copied: u64,
    pub refused: [u64; Refusal::ALL.len()],
}

pub fn totals() -> Totals {
    let mut t = Totals {
        copied: COPIED.load(Ordering::Relaxed),
        ..Totals::default()
    };
    for (n, c) in t.refused.iter_mut().zip(&REFUSED) {
        *n = c.load(Ordering::Relaxed);
    }
    t
}

impl Totals {
    /// The frames counted since `earlier`, as one line for a trace:
    /// `scroll moved 118 whole 2 (first 1, restyle 1)`. `None` when nothing scrolled.
    pub fn line_since(&self, earlier: &Totals) -> Option<String> {
        let moved = self.copied - earlier.copied;
        let whole: Vec<(u64, Refusal)> = Refusal::ALL
            .iter()
            .map(|&r| (self.refused[r as usize] - earlier.refused[r as usize], r))
            .filter(|(n, _)| *n > 0)
            .collect();
        let total: u64 = whole.iter().map(|(n, _)| n).sum();
        if moved + total == 0 {
            return None;
        }
        let mut line = format!("scroll moved {moved} whole {total}");
        if total > 0 {
            let why: Vec<String> = whole
                .iter()
                .map(|(n, r)| format!("{} {n}", r.name()))
                .collect();
            line.push_str(&format!(" ({})", why.join(", ")));
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_line_names_each_guard_that_refused() {
        let mut now = Totals::default();
        assert_eq!(now.line_since(&Totals::default()), None);
        now.copied = 118;
        now.refused[Refusal::NoFrame as usize] = 1;
        now.refused[Refusal::Restyle as usize] = 2;
        assert_eq!(
            now.line_since(&Totals::default()).as_deref(),
            Some("scroll moved 118 whole 3 (first 1, restyle 2)")
        );
    }
}
