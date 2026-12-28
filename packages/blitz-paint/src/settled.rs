//! Shapes on a grid that a scroll cannot disturb (polyvox R-PMQ.34).
//!
//! The renderers cut a shape into strips in `f32`, at its place on the
//! surface: the same rounded corner 57 pixels further down has other low bits
//! and now and then another coverage value. A scroll that moves pixels
//! instead of drawing them again would then differ from a whole paint.
//!
//! [`Settled`] sits between the walk and the renderer. It flattens a curve
//! where the shape starts at its own origin and puts every point and every
//! translation on a grid of 1/1024 pixel, which `f32` holds exactly on any
//! surface up to 8192 pixels, so a shape gives the same strips wherever a
//! whole number of pixels puts it. The renderer flattens with the same
//! tolerance and curve algorithm, so the picture is the one it drew before.
//!
//! A gradient's color and a smoothly scaled picture's come from where a pixel
//! lies in them. At another height the renderer gets another last bit of that,
//! so a color may be one digit off, as with a curve's coverage, and no eye sees
//! it. They move (polyvox R-PIW.15): a page of cards is made of little else, and
//! was painted whole for every step of a scroll.
//!
//! What does not come out the same (a filter, a pattern, a picture in hard
//! texels at another size, where a pixel on an edge may take either side) is
//! written down in [`Settled::unsettled`]; a scroll paints those again.

use std::any::Any;
use std::sync::Arc;

use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, GlyphPixelSnap, MaskMode, NonUniformRoundedRect,
    NormalizedCoord, Paint, PaintRef, PaintScene, RegisterResourceError, RenderContext, ResourceId,
};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, StrokeOpts, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, ImageQuality, StyleRef};

/// The flattening tolerance of vello's strip renderers.
const FLATTEN_TOLERANCE: f64 = 0.25;
/// The tolerance the renderer adapters turn shapes into curves with.
const SHAPE_TOLERANCE: f64 = 0.1;
const GRID: f64 = 1024.0;
/// Smaller than any step between two places a line can be at.
const PAST_HALF: f64 = 1.0 / 16_777_216.0;

/// `v` on the grid.
pub(crate) fn settle(v: f64) -> f64 {
    let on_grid = (v * GRID).round() / GRID;
    if on_grid.is_finite() { on_grid } else { v }
}

fn settle_point(p: Point) -> Point {
    Point::new(settle(p.x), settle(p.y))
}

/// `transform` as its linear part and a settled translation.
fn split(transform: Affine) -> (Affine, Affine) {
    let [a, b, c, d, e, f] = transform.as_coeffs();
    (
        Affine::new([a, b, c, d, 0.0, 0.0]),
        Affine::translate((settle(e), settle(f))),
    )
}

/// The translation of a run of glyphs. The renderer rounds a hinted line's row,
/// and a line on half a row goes away from zero: down the surface, but up once
/// it is above the first row. A hair past the half it goes down everywhere.
fn settle_run(translation: Affine) -> Affine {
    translation.then_translate(Vec2::new(0.0, PAST_HALF))
}

fn settle_path(linear: Affine, path: impl IntoIterator<Item = PathEl>) -> BezPath {
    let mut settled = BezPath::new();
    kurbo::flatten(
        path.into_iter().map(|el| linear * el),
        FLATTEN_TOLERANCE,
        |el| {
            settled.push(match el {
                PathEl::MoveTo(p) => PathEl::MoveTo(settle_point(p)),
                PathEl::LineTo(p) => PathEl::LineTo(settle_point(p)),
                other => other,
            });
        },
    );
    settled
}

/// `shape` as a rectangle on the grid, when it is one and stays one.
fn settle_rect(linear: Affine, shape: &impl Shape) -> Option<Rect> {
    let rect = shape.as_rect()?;
    let [a, b, c, d, ..] = linear.as_coeffs();
    if b != 0.0 || c != 0.0 || a <= 0.0 || d <= 0.0 {
        return None;
    }
    Some(Rect::new(
        settle(rect.x0 * a),
        settle(rect.y0 * d),
        settle(rect.x1 * a),
        settle(rect.y1 * d),
    ))
}

pub(crate) struct Settled<'s, S> {
    inner: &'s mut S,
    /// Device rectangles, from the surface's origin, of what may come out
    /// another way at another place.
    pub(crate) unsettled: Vec<Rect>,
    /// What each open layer lets through, innermost last.
    clips: Vec<Rect>,
}

impl<'s, S: PaintScene> Settled<'s, S> {
    pub(crate) fn new(inner: &'s mut S) -> Self {
        Self {
            inner,
            unsettled: Vec::new(),
            clips: Vec::new(),
        }
    }

    fn clipped(&self, bounds: Rect) -> Rect {
        self.clips.last().map_or(bounds, |c| c.intersect(bounds))
    }

    fn open_layer(&mut self, transform: Affine, clip: &impl Shape) {
        let shown = self.clipped(transform.transform_rect_bbox(clip.bounding_box()));
        self.clips.push(shown);
    }

    /// Writes `bounds` down unless `brush` draws the same wherever a whole
    /// number of pixels puts it, but for the last digit of a color.
    fn note_brush(&mut self, brush: &PaintRef<'_>, placed: Affine, bounds: Rect) {
        let texel_for_pixel = || {
            let [a, b, c, d, e, f] = placed.as_coeffs();
            [a, b, c, d] == [1.0, 0.0, 0.0, 1.0] && e.fract() == 0.0 && f.fract() == 0.0
        };
        let settled = match brush {
            Paint::Solid(_) | Paint::Gradient(_) => true,
            Paint::Image(image) => {
                image.sampler.quality != ImageQuality::Low || texel_for_pixel()
            }
            Paint::Resource(_) => texel_for_pixel(),
            _ => false,
        };
        let bounds = self.clipped(bounds);
        if !settled && !bounds.is_zero_area() {
            self.unsettled.push(bounds);
        }
    }

    fn fill_settled(
        &mut self,
        style: Fill,
        (linear, translation): (Affine, Affine),
        brush: PaintRef<'_>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        // The brush follows the whole transform, and the linear part of it is
        // in the shape now.
        let solid = matches!(brush, Paint::Solid(_));
        let brush_transform = if solid || linear == Affine::IDENTITY {
            brush_transform
        } else {
            Some(linear * brush_transform.unwrap_or(Affine::IDENTITY))
        };
        if !solid {
            let placed = translation * brush_transform.unwrap_or(Affine::IDENTITY);
            let bounds = (translation * linear).transform_rect_bbox(shape.bounding_box());
            self.note_brush(&brush, placed, bounds);
        }
        match settle_rect(linear, shape) {
            Some(rect) => self.inner.fill(
                style,
                translation,
                brush,
                brush_transform,
                &rect,
                anti_aliasing,
            ),
            None => {
                let path = settle_path(linear, shape.path_elements(SHAPE_TOLERANCE));
                self.inner.fill(
                    style,
                    translation,
                    brush,
                    brush_transform,
                    &path,
                    anti_aliasing,
                );
            }
        }
    }
}

impl<S: PaintScene> RenderContext for Settled<'_, S> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, RegisterResourceError> {
        self.inner.try_register_custom_resource(resource)
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        self.inner.unregister_resource(resource_id)
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn Any>> {
        self.inner.renderer_specific_context()
    }
}

impl<S: PaintScene> PaintScene for Settled<'_, S> {
    fn reset(&mut self) {
        self.inner.reset()
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.open_layer(transform, clip);
        // A filter is scaled by the transform it is pushed with.
        if filter.is_some() || backdrop_filter.is_some() {
            self.unsettled
                .push(transform.transform_rect_bbox(clip.bounding_box()));
            self.inner
                .push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter);
            return;
        }
        let (linear, translation) = split(transform);
        match settle_rect(linear, clip) {
            Some(rect) => self
                .inner
                .push_layer(fill, blend, alpha, translation, &rect, None, None),
            None => {
                let path = settle_path(linear, clip.path_elements(SHAPE_TOLERANCE));
                self.inner
                    .push_layer(fill, blend, alpha, translation, &path, None, None);
            }
        }
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.open_layer(transform, clip);
        let (linear, translation) = split(transform);
        match settle_rect(linear, clip) {
            Some(rect) => self.inner.push_clip_layer(fill, translation, &rect),
            None => {
                let path = settle_path(linear, clip.path_elements(SHAPE_TOLERANCE));
                self.inner.push_clip_layer(fill, translation, &path);
            }
        }
    }

    fn push_mask_layer(
        &mut self,
        fill: Fill,
        mode: MaskMode,
        transform: Affine,
        clip: &impl Shape,
    ) {
        self.open_layer(transform, clip);
        let (linear, translation) = split(transform);
        match settle_rect(linear, clip) {
            Some(rect) => self.inner.push_mask_layer(fill, mode, translation, &rect),
            None => {
                let path = settle_path(linear, clip.path_elements(SHAPE_TOLERANCE));
                self.inner.push_mask_layer(fill, mode, translation, &path);
            }
        }
    }

    fn pop_layer(&mut self) {
        self.clips.pop();
        self.inner.pop_layer()
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        // The renderers widen a stroke into this same outline before they
        // apply the transform.
        let [a, _, _, d, ..] = transform.as_coeffs();
        let tolerance = FLATTEN_TOLERANCE / a.abs().max(d.abs()).max(1.0);
        let outline = kurbo::stroke(
            shape.path_elements(SHAPE_TOLERANCE),
            style,
            &StrokeOpts::default(),
            tolerance,
        );
        self.fill_settled(
            Fill::NonZero,
            split(transform),
            brush.into(),
            brush_transform,
            &outline,
            anti_aliasing,
        );
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        self.fill_settled(
            style,
            split(transform),
            brush.into(),
            brush_transform,
            shape,
            anti_aliasing,
        );
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        pixel_snap: GlyphPixelSnap,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        anti_aliasing: AntiAliasing,
    ) {
        // Glyphs come out of the renderer's cache at whole rows; only the
        // run's place needs settling.
        let (linear, translation) = split(transform);
        self.inner.draw_glyphs(
            font,
            font_size,
            pixel_snap,
            normalized_coords,
            embolden,
            style,
            brush,
            brush_alpha,
            settle_run(translation) * linear,
            glyph_transform,
            glyphs,
            anti_aliasing,
        )
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        let (linear, translation) = split(transform);
        self.inner.draw_box_shadow(
            translation * linear,
            box_shape,
            offset,
            spread,
            std_dev,
            color,
            kind,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line on half a row lands on the same row of the page whether that row
    /// is on the surface or above it.
    #[test]
    fn a_line_on_half_a_row_moves_with_the_page() {
        for baseline in [73.5, 220.5, 18.375, 40.0, 40.4999, 40.501] {
            let row = |scrolled: f64| {
                let (linear, translation) = split(Affine::translate((17.25, 6.0 - scrolled)));
                let at = settle_run(translation) * linear * Affine::translate((0.0, baseline));
                at.as_coeffs()[5].round() + scrolled
            };
            for scrolled in 1..400 {
                assert_eq!(
                    row(f64::from(scrolled)),
                    row(0.0),
                    "{baseline} by {scrolled}"
                );
            }
        }
    }

    /// Every coordinate handed to the renderer is exact in `f32`, and a whole
    /// number of pixels moves it by exactly that many.
    #[test]
    fn a_settled_shape_moves_by_whole_pixels_exactly() {
        let card = kurbo::RoundedRect::new(0.0, 0.0, 312.75, 88.5, 13.3);
        for scale in [1.0, 3.0, 3.75] {
            let at = |y: f64| {
                let (linear, translation) =
                    split(Affine::translate((17.25, y)) * Affine::scale(scale));
                translation * settle_path(linear, card.path_elements(SHAPE_TOLERANCE))
            };
            let (here, there) = (at(911.3331), at(911.3331 - 57.0));
            for (a, b) in here.elements().iter().zip(there.elements()) {
                let (PathEl::MoveTo(a) | PathEl::LineTo(a), PathEl::MoveTo(b) | PathEl::LineTo(b)) =
                    (*a, *b)
                else {
                    continue;
                };
                assert_eq!(f64::from(a.y as f32), a.y);
                assert_eq!(f64::from(b.y as f32), b.y);
                assert_eq!((a.x, a.y - 57.0), (b.x, b.y));
            }
        }
    }
}
