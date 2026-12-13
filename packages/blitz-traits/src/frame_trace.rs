//! Per-frame phase trace (polyvox R-OZL.6).
//!
//! An embedder that wants to know where a frame's time goes calls
//! [`set_sink`]. From then on the shell, the DOM, the paint walk and the
//! window renderer add the microseconds they spend on the UI thread to
//! process-wide accumulators, and the shell hands one [`FrameRecord`] per
//! frame to the sink. Without a sink every hook is one relaxed atomic load
//! and no clock read.
//!
//! The accumulators are process-wide rather than per document because the
//! work they time can run on worker threads (parallel box construction, the
//! style traversal) while the UI thread waits. The shell drains them after
//! each poll, event dispatch and frame into the window that caused the work.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

static ENABLED: AtomicBool = AtomicBool::new(false);
static SINK: OnceLock<fn(&FrameRecord)> = OnceLock::new();

/// A phase of a frame. Each is self time: no phase includes another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Phase {
    /// Input dispatch into the document since the last frame.
    Events,
    /// Framework render and diff (dioxus `render_immediate` minus [`Phase::Apply`]).
    Vdom,
    /// Mutations written into the document.
    Apply,
    /// The style traversal.
    Style,
    /// Box construction, deferred construction tasks and inline layout.
    Construct,
    /// Taffy layout.
    Layout,
    /// The paint walk, minus [`Phase::Widget`] and [`Phase::Raster`].
    Paint,
    /// Custom widget `paint` calls (a widget's own GPU render included).
    Widget,
    /// The window renderer's CPU rasterization of the painted scene.
    Raster,
    /// Upload, encode and submit (and the renderer's own prep).
    Gpu,
    /// Surface acquire and present, any wait on the GPU or swapchain included.
    Present,
}

pub const PHASES: usize = 11;
pub const PHASE_NAMES: [&str; PHASES] = [
    "events",
    "vdom",
    "apply",
    "style",
    "construct",
    "layout",
    "paint",
    "widget",
    "raster",
    "gpu",
    "present",
];

/// A per-frame counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Count {
    /// Elements the style traversal visited.
    Restyled,
    /// Inline layouts (parley) built.
    InlineLayouts,
    /// Layout computations that missed the layout cache.
    LaidOut,
    /// Painted surface area in device pixels.
    PaintedArea,
}

pub const COUNTS: usize = 4;
pub const COUNT_NAMES: [&str; COUNTS] = ["restyled", "inline", "laid_out", "area"];

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);
static PHASE_US: [AtomicU64; PHASES] = [ZERO; PHASES];
static COUNT_N: [AtomicU64; COUNTS] = [ZERO; COUNTS];

/// Install the per-frame sink and turn the trace on. First call wins.
pub fn set_sink(sink: fn(&FrameRecord)) {
    if SINK.set(sink).is_ok() {
        ENABLED.store(true, Ordering::Relaxed);
    }
}

/// Whether a sink is installed. One relaxed load.
#[inline(always)]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// A clock for one span: `None` (no clock read) while the trace is off.
#[inline(always)]
pub fn start() -> Option<Instant> {
    if enabled() {
        Some(Instant::now())
    } else {
        None
    }
}

/// Close a span opened with [`start`]; its time goes to `phase`.
#[inline]
pub fn end(phase: Phase, started: Option<Instant>) {
    if let Some(t) = started {
        add_us(phase, t.elapsed().as_micros() as u64);
    }
}

/// Add `us` to `phase` (for times measured elsewhere, the renderer's).
#[inline]
pub fn add_us(phase: Phase, us: u64) {
    PHASE_US[phase as usize].fetch_add(us, Ordering::Relaxed);
}

/// Take `us` back out of `phase`, for a span nested in a timed parent that
/// belongs to another phase.
#[inline]
pub fn sub_us(phase: Phase, us: u64) {
    PHASE_US[phase as usize].fetch_sub(us, Ordering::Relaxed);
}

/// Add `n` to `counter` when the trace is on.
#[inline(always)]
pub fn count(counter: Count, n: u64) {
    if enabled() {
        COUNT_N[counter as usize].fetch_add(n, Ordering::Relaxed);
    }
}

/// Phase times and counts gathered for one window since its last frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameSample {
    pub phase_us: [u64; PHASES],
    pub counts: [u64; COUNTS],
}

impl FrameSample {
    /// Move everything the accumulators hold into `self`.
    pub fn drain(&mut self) {
        for (acc, v) in PHASE_US.iter().zip(self.phase_us.iter_mut()) {
            *v = v.wrapping_add(acc.swap(0, Ordering::Relaxed));
        }
        for (acc, v) in COUNT_N.iter().zip(self.counts.iter_mut()) {
            *v = v.wrapping_add(acc.swap(0, Ordering::Relaxed));
        }
    }

    pub fn phase(&self, phase: Phase) -> u64 {
        self.phase_us[phase as usize]
    }

    pub fn total_us(&self) -> u64 {
        self.phase_us.iter().sum()
    }
}

/// One frame of one window, handed to the sink.
#[derive(Debug)]
pub struct FrameRecord {
    /// The windowing system's id for the window.
    pub window: u64,
    /// The window's frame number, from 1.
    pub frame: u64,
    /// When the frame finished.
    pub at: Instant,
    /// Whether the frame reached the screen (false: blocked, hidden or
    /// skipped by the renderer).
    pub painted: bool,
    pub sample: FrameSample,
}

/// Hand a finished frame to the sink.
pub fn emit(record: &FrameRecord) {
    if let Some(sink) = SINK.get() {
        sink(record);
    }
}
