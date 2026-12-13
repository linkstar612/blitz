//! polyvox R-OIP.3: the run-origin snap helpers DOM text paint shares with
//! the selection and caret geometry. Carried from the pre-split `text.rs`;
//! their use inside `stroke_text` and `draw_inline_backgrounds` is still to be
//! ported onto upstream's `text/parley.rs` (f2edbda17).

use blitz_dom::node::TextBrush;
use blitz_traits::text_raster::{STEM_DARKEN_ENABLED, TextRaster};
use kurbo::Affine;
use parley::{Layout, PositionedLayoutItem};

use crate::FONT_EMBOLDEN_ENABLED;

/// The raster settings DOM text uses (polyvox R-OIP.3): the one shared
/// definition in `blitz_traits::text_raster`, which embedders read for their own
/// glyph renderers too, with one carve-out. The macOS embolden feature trades
/// hinting for a size-scaled embolden, and an unhinted run has no reason to be
/// snapped to the pixel grid, so that path turns both off. Same precedence the
/// hint flag always had here: `!FONT_EMBOLDEN_ENABLED || STEM_DARKEN_ENABLED`.
pub(crate) fn dom_text_raster() -> TextRaster {
    let shared = TextRaster::get();
    if FONT_EMBOLDEN_ENABLED && !STEM_DARKEN_ENABLED {
        TextRaster {
            hint: false,
            snap_run_origin: false,
            ..shared
        }
    } else {
        shared
    }
}

/// Device-space x shift that puts a glyph run's origin on the device grid.
///
/// polyvox R-OIP.3: parley leaves a run at whatever fraction layout produced
/// (a centered label, a fractional flex share, a 0.5 px border), and nothing
/// downstream rounds it: glifo snaps the baseline row when it hints but keeps
/// the run's x as it arrives, so every vertical stem in the run straddled two
/// device columns. One function computes the shift so the glyphs, their
/// decoration lines, the inline backgrounds behind them, the selection
/// highlight and the caret all move by the same amount.
pub(crate) fn run_snap_dx(
    raster: &TextRaster,
    transform: Affine,
    run_x: f64,
    baseline: f64,
) -> f64 {
    let c = transform.as_coeffs();
    let origin = transform * kurbo::Point::new(run_x, baseline);
    raster.run_origin_dx([c[0], c[1], c[2], c[3]], origin.x)
}

/// The run-origin shifts of one laid-out paragraph, in layout units, per line,
/// so geometry parley computes from the unsnapped layout (selection rects, the
/// caret) can be moved onto the snapped glyphs.
pub(crate) struct RunSnaps {
    lines: Vec<LineSnaps>,
}

struct LineSnaps {
    y0: f64,
    y1: f64,
    /// `(x0, x1, dx)`: a run's extent and its shift, layout units, in order.
    runs: Vec<(f64, f64, f64)>,
}

impl RunSnaps {
    pub(crate) fn new(layout: &Layout<TextBrush>, transform: Affine, raster: &TextRaster) -> Self {
        // Device px to layout units. `run_origin_dx` is zero unless the linear
        // part is an upright axis-aligned scale, so `a` is positive whenever
        // a shift is non-zero.
        let a = transform.as_coeffs()[0];
        let lines = layout
            .lines()
            .map(|line| {
                let m = line.metrics();
                let runs = line
                    .items()
                    .filter_map(|item| match item {
                        PositionedLayoutItem::GlyphRun(run) => {
                            let x0 = run.offset() as f64;
                            let dx = run_snap_dx(raster, transform, x0, run.baseline() as f64);
                            let dx = if dx == 0.0 { 0.0 } else { dx / a };
                            Some((x0, x0 + run.advance() as f64, dx))
                        }
                        _ => None,
                    })
                    .collect();
                LineSnaps {
                    y0: m.block_min_coord as f64,
                    y1: m.block_max_coord as f64,
                    runs,
                }
            })
            .collect();
        RunSnaps { lines }
    }

    /// The shift for an x on `line`, layout units. `right_edge` picks the run
    /// that ENDS at a boundary rather than the one that starts there, so a
    /// selection rect's two edges each follow the glyphs they touch. An x past
    /// either end of the line takes the nearest run's shift.
    pub(crate) fn dx_at(&self, line: usize, x: f64, right_edge: bool) -> f64 {
        let Some(l) = self.lines.get(line) else {
            return 0.0;
        };
        let (Some(first), Some(last)) = (l.runs.first(), l.runs.last()) else {
            return 0.0;
        };
        if x <= first.0 {
            return first.2;
        }
        if x >= last.1 {
            return last.2;
        }
        l.runs
            .iter()
            .find(|&&(x0, x1, _)| {
                if right_edge {
                    x > x0 && x <= x1
                } else {
                    x >= x0 && x < x1
                }
            })
            .map_or(0.0, |r| r.2)
    }

    /// The line a y falls on, or the last line for a y past the end.
    pub(crate) fn line_at(&self, y: f64) -> usize {
        self.lines
            .iter()
            .position(|l| y >= l.y0 && y < l.y1)
            .unwrap_or_else(|| self.lines.len().saturating_sub(1))
    }

    /// Move a rect on `line` onto the snapped glyphs: each edge by the shift of
    /// the run it touches.
    pub(crate) fn snap_rect(&self, line: usize, rect: kurbo::Rect) -> kurbo::Rect {
        kurbo::Rect::new(
            rect.x0 + self.dx_at(line, rect.x0, false),
            rect.y0,
            rect.x1 + self.dx_at(line, rect.x1, true),
            rect.y1,
        )
    }
}

