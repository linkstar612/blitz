//! What a move of the picture asks about an element (polyvox R-PMQ.34).

use blitz_dom::node::{ScrollbarRef, SpecialElementData};
use blitz_dom::{CopyStyleGetters as _, Node, NodeId};
use kurbo::{Affine, BezPath, Point, Rect};
use style::properties::ComputedValues;
use style::properties::generated::longhands::background_clip::single_value::computed_value::T as BackgroundClip;
use style::properties::generated::longhands::mix_blend_mode::computed_value::T as BlendMode;
use style::values::computed::basic_shape::ClipPath;
use style::values::generics::image::GenericImage;

use super::{BlitzDomPainter, create_css_rect};
use crate::color::ToColorColor as _;

fn background_alpha(style: &ComputedValues) -> f32 {
    style
        .get_background_color()
        .resolve_to_absolute(&style.clone_color())
        .as_srgb_color()
        .components[3]
}

fn has_background_image(style: &ComputedValues) -> bool {
    let images = &style.get_background().background_image.0;
    images.iter().any(|i| !matches!(i, GenericImage::None))
}

/// Text, a picture, a control: anything painted that is not the box itself.
fn has_own_content(node: &Node) -> bool {
    node.element_data().is_some_and(|el| {
        !matches!(el.special_data, SpecialElementData::None)
            || el.list_item_data.is_some()
            || el
                .inline_layout_data
                .as_ref()
                .is_some_and(|t| !t.layout.is_empty())
    })
}

impl BlitzDomPainter<'_, '_> {
    /// Whether `node` paints nothing of its own.
    pub(crate) fn is_bare(&self, node: &Node) -> bool {
        let Some(style) = node.primary_styles() else {
            return true;
        };
        let border = node.final_layout().border;
        background_alpha(&style) == 0.0
            && !has_background_image(&style)
            && [border.left, border.right, border.top, border.bottom] == [0.0; 4]
            && style.get_effects().box_shadow.0.is_empty()
            && node.outline_reach().is_none()
            && !has_own_content(node)
    }

    /// Whether all `node` paints inside its padding box is one color.
    pub(crate) fn is_plain(&self, node: &Node) -> bool {
        let Some(style) = node.primary_styles() else {
            return true;
        };
        let clip = &style.get_background().background_clip.0;
        !has_background_image(&style)
            && style.get_effects().box_shadow.0.iter().all(|s| !s.inset)
            && clip
                .iter()
                .all(|c| matches!(c, BackgroundClip::BorderBox | BackgroundClip::PaddingBox))
            && !has_own_content(node)
    }

    /// [`Self::is_plain`] for the scroller, whose own text is its content and
    /// moves with it.
    pub(crate) fn is_plain_backdrop(&self, node: &Node) -> bool {
        let Some(style) = node.primary_styles() else {
            return true;
        };
        !has_background_image(&style) && style.get_effects().box_shadow.0.iter().all(|s| !s.inset)
    }

    /// Whether the background of `node` hides all that lies behind its padding box.
    pub(crate) fn is_opaque(&self, node: &Node) -> bool {
        let Some(style) = node.primary_styles() else {
            return false;
        };
        let clip = &style.get_background().background_clip.0;
        background_alpha(&style) == 1.0
            && clip
                .iter()
                .all(|c| matches!(c, BackgroundClip::BorderBox | BackgroundClip::PaddingBox))
    }

    /// Whether `node` filters what it paints or what is behind it.
    pub(crate) fn has_filter(&self, node: &Node) -> bool {
        node.primary_styles().is_some_and(|style| {
            let effects = style.get_effects();
            !effects.filter.0.is_empty() || !effects.backdrop_filter.0.is_empty()
        })
    }

    /// Whether `node` mixes its colors with what is behind it.
    pub(crate) fn blends(&self, node: &Node) -> bool {
        node.primary_styles()
            .is_some_and(|style| !matches!(style.get_effects().mix_blend_mode, BlendMode::Normal))
    }

    /// [`Self::blends`] for anything inside `node`.
    pub(crate) fn blends_inside(&self, node: &Node) -> bool {
        node.children.iter().any(|id| {
            let child = &self.dom.tree()[*id];
            self.blends(child) || self.blends_inside(child)
        })
    }

    /// Whether `node` changes its whole subtree: a transform, transparency, a
    /// filter, a blend, a mask or a clip that is not its own box.
    pub(crate) fn has_effect(&self, node: &Node) -> bool {
        let Some(style) = node.primary_styles() else {
            return false;
        };
        let svg = style.get_svg();
        node.transform().is_some()
            || style.get_effects().opacity < 1.0
            || self.has_filter(node)
            || self.blends(node)
            || !matches!(svg.clip_path, ClipPath::None)
            || svg
                .mask_image
                .0
                .iter()
                .any(|i| !matches!(i, GenericImage::None))
            || !style.get_effects().clip.is_auto()
    }

    pub(crate) fn padding_box_path(&self, node: &Node) -> BezPath {
        let Some(style) = node.primary_styles() else {
            return BezPath::new();
        };
        let mut path = create_css_rect(&style, node.final_layout(), self.scale).padding_box_path();
        // A fill closes the outline by itself, a point is only inside a closed one.
        path.close_path();
        path
    }

    /// The surface `id`'s overlay scrollbars are drawn on, `None` when none
    /// shows. `transform` is the element's own, unscrolled.
    #[cfg(feature = "scrollbars")]
    pub(crate) fn scrollbar_bounds(&self, id: NodeId, transform: Affine) -> Option<Rect> {
        if self.dom.scrollbar_opacity(id) == 0.0 {
            return None;
        }
        let at = self.dom.get_node(id)?.scroll_offset();
        let at = Point::new(at.x, at.y);
        self.scrollbar_bounds_at(id, transform, at, self.scrollbar_drag_target)
    }

    /// The surface the bars of `id` take up with its content at `offset`, while `dragged` is
    /// under a finger.
    #[cfg(feature = "scrollbars")]
    pub(crate) fn scrollbar_bounds_at(
        &self,
        id: NodeId,
        transform: Affine,
        offset: Point,
        dragged: Option<ScrollbarRef>,
    ) -> Option<Rect> {
        use blitz_dom::node::ScrollbarColor;
        use taffy::AbsoluteAxis;

        let node = self.dom.get_node(id)?;
        let has_track = matches!(node.scrollbar_color(), ScrollbarColor::Colors { .. });
        let box_size = node.final_layout().size;
        let mut bounds: Option<Rect> = None;
        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !node.wants_scrollbar(axis) {
                continue;
            }
            let Some(thumb) = node.scrollbar_thumb_at(axis, offset) else {
                continue;
            };
            let thumb = thumb.scale_from_origin(self.scale);
            let this = ScrollbarRef { node_id: id, axis };
            let mut bar = self.thumb_under_drag(this, dragged, thumb);
            if has_track {
                match axis {
                    AbsoluteAxis::Vertical => {
                        (bar.y0, bar.y1) = (0.0, f64::from(box_size.height) * self.scale)
                    }
                    AbsoluteAxis::Horizontal => {
                        (bar.x0, bar.x1) = (0.0, f64::from(box_size.width) * self.scale)
                    }
                }
            }
            // The contrast stroke runs along the outside of the thumb.
            let bar = bar.inflate(self.scale, self.scale);
            bounds = Some(bounds.map_or(bar, |b| b.union(bar)));
        }
        bounds.map(|b| transform.transform_rect_bbox(b))
    }

    #[cfg(not(feature = "scrollbars"))]
    pub(crate) fn scrollbar_bounds(&self, _: NodeId, _: Affine) -> Option<Rect> {
        None
    }

    #[cfg(not(feature = "scrollbars"))]
    pub(crate) fn scrollbar_bounds_at(
        &self,
        _: NodeId,
        _: Affine,
        _: Point,
        _: Option<ScrollbarRef>,
    ) -> Option<Rect> {
        None
    }

    /// polyvox R-PMQ.10: a thumb is wide under the finger that drags it.
    #[cfg(feature = "scrollbars")]
    pub(super) fn thumb_under_drag(
        &self,
        bar: ScrollbarRef,
        dragged: Option<ScrollbarRef>,
        rect: Rect,
    ) -> Rect {
        if dragged != Some(bar) || !blitz_dom::node::touch_scrollbars() {
            return rect;
        }
        let wide = blitz_dom::node::TOUCH_DRAG_THICKNESS * self.scale;
        Rect::new(rect.x1 - wide.max(rect.width()), rect.y0, rect.x1, rect.y1)
    }
}
