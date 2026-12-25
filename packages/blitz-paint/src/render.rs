mod background;
mod border;
mod box_shadow;
mod clip_path;
mod form_controls;
mod mask;
mod scroll_facts;

use blitz_dom::CopyStyleGetters;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::kurbo_css::CssBox;
use crate::blend::convert_blend_mode;
use crate::color::{Color, ToColorColor, is_invisible};
use crate::debug_overlay::render_debug_overlay;
use crate::filters::convert_filters;
use crate::kurbo_css::NonUniformRoundedRectRadii;
use crate::layers::LayerManager;
use crate::sizing::compute_object_fit;
use crate::text::{DrawTextContext, TextPaintOptions};
use crate::{CustomWidgetPaint, CustomWidgetSceneMap, SELECTION_COLOR};
use anyrender::{AntiAliasing, PaintScene};
use blitz_dom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, NodeData, RasterImageData, TextInputData,
    TextNodeData,
};
use blitz_dom::{BaseDocument, ElementData, Node, NodeId, local_name};
use blitz_traits::devtools::DevtoolSettings;
use blitz_traits::events::Point as BlitzPoint;

use style::values::computed::{BorderCornerRadius, ColorOrAuto};
use style::{
    properties::{
        ComputedValues, generated::longhands::visibility::computed_value::T as StyloVisibility,
        style_structs::Font,
    },
    values::{
        computed::{CSSPixelLength, Contain, Overflow},
        specified::box_::{DisplayInside, DisplayOutside},
        specified::image::ImageRendering,
    },
};

use kurbo::{self, Affine, Insets, Point, Rect, Shape, Size, Stroke, Vec2};
use peniko::{self, BlendMode, Fill, ImageData, ImageSampler};
use style::computed_values::isolation::T as Isolation;
use style::computed_values::position::T as Position;
use style::values::generics::color::GenericColor;
use taffy::Layout;

/// An opacity just below 1.0, used to force the renderer to allocate an isolated
/// buffer for mask and text-clip isolation layers. Renderers (e.g. vello_cpu) may optimize
/// layers with `Mix::Normal`/`Compose::SrcOver` and an opacity of exactly 1.0 into
/// plain non-isolated clip layers, in which case the mask layer (or `Compose::DestIn`
/// text-clip layer) would erase the backdrop behind the element rather than just the
/// element's own content.
pub(super) const ALMOST_OPAQUE: f32 = 1.0 - f32::EPSILON;

/// A view of the track positions reported by taffy in physical (left-to-right /
/// top-to-bottom) order. Taffy reports tracks in logical order, which for RTL grid
/// containers is physically reversed.
#[derive(Clone, Copy)]
pub(crate) struct PhysicalTracks<'a> {
    positions: &'a [taffy::Line<f32>],
    reversed: bool,
}

impl<'a> PhysicalTracks<'a> {
    pub(crate) fn from_tracks<S: taffy::CheapCloneStr>(
        tracks: &'a taffy::DetailedGridTracksInfo<S>,
    ) -> Self {
        let positions = tracks.positions.as_slice();
        let reversed = positions
            .first()
            .zip(positions.last())
            .is_some_and(|(first, last)| first.start > last.start);
        Self {
            positions,
            reversed,
        }
    }

    fn get(self, index: usize) -> taffy::Line<f32> {
        if self.reversed {
            self.positions[self.positions.len() - 1 - index]
        } else {
            self.positions[index]
        }
    }

    /// Iterate track positions in physical order
    pub(crate) fn iter(self) -> impl ExactSizeIterator<Item = taffy::Line<f32>> + 'a {
        (0..self.positions.len()).map(move |index| self.get(index))
    }

    /// The physical start position of the first track
    pub(crate) fn origin(self) -> f32 {
        if self.positions.is_empty() {
            0.0
        } else {
            self.get(0).start
        }
    }

    /// Total distance from the start of the first track to the end of the last track
    pub(crate) fn span(self) -> f32 {
        if self.positions.is_empty() {
            0.0
        } else {
            self.get(self.positions.len() - 1).end - self.get(0).start
        }
    }
}

/// An element where the walk found it, see [`BlitzDomPainter::place`].
pub(crate) struct Placed<'dom> {
    pub(crate) node: &'dom Node,
    /// From the element's border box to the surface.
    pub(crate) transform: Affine,
    /// The axes in which it clips its content to its own box.
    pub(crate) clipped_axes: BlitzPoint<bool>,
    /// The part of the surface its content can reach.
    pub(crate) child_clip: Rect,
}

/// One side of the page, cut at a scroller (polyvox R-POJ.7). The two sides,
/// one painted after the other, are the whole page.
#[derive(Clone, Debug)]
pub(crate) struct Slice {
    pub(crate) side: Side,
    /// The scroller and all it is painted inside of, the root element first.
    pub(crate) path: Arc<[NodeId]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    /// All that is painted before the scroller's content, its own box included.
    Behind,
    /// The scroller's content and all that is painted after it.
    Front,
}

/// What of an element is on the side being painted.
#[derive(Clone, Copy)]
struct Part {
    /// Its outline, shadows, background and borders.
    own_box: bool,
    /// Whether anything inside its box is.
    inside: bool,
    /// Its text, image, input or widget, painted before its children.
    own_content: bool,
    /// Its scrollbars, painted after its children.
    bars: bool,
    /// The child that holds the scroller: the children up to it, or from it on.
    toward: Option<(Side, NodeId)>,
}

/// `v`, or the whole number it is a rounding error away from.
pub(crate) fn on_whole_pixel(v: f64) -> f64 {
    let whole = v.round();
    if (v - whole).abs() < 1e-6 { whole } else { v }
}

fn is_text_input(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|el| el.text_input_data().is_some())
}

/// A short-lived struct which holds a bunch of parameters for rendering a scene so
/// that we don't have to pass them down as parameters
pub struct BlitzDomPainter<'dom, 'a> {
    /// Input parameters (read only) for generating the Scene
    pub(crate) dom: &'dom BaseDocument,
    pub(crate) scale: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_x: f64,
    pub(crate) initial_y: f64,
    /// The id of the document's root element (cached to avoid re-resolving it for every element)
    pub(crate) root_element_id: Option<NodeId>,
    pub(crate) canvas_background_node_id: Option<NodeId>,
    /// Scrollbar hover/drag state, resolved once per scene like the root element
    #[cfg(feature = "scrollbars")]
    pub(crate) hovered_scrollbar: Option<blitz_dom::node::ScrollbarRef>,
    #[cfg(feature = "scrollbars")]
    pub(crate) scrollbar_drag_target: Option<blitz_dom::node::ScrollbarRef>,
    pub(crate) layer_manager: LayerManager,
    /// Reusable scratch allocations shared by all text layouts painted for this document.
    pub(crate) draw_text_context: RefCell<DrawTextContext>,
    /// Cached selection ranges for O(1) lookup: node_id -> (start_offset, end_offset)
    pub(crate) selection_ranges: HashMap<NodeId, (usize, usize)>,
    /// Where backgrounds were painted that do not scroll with their element
    /// (polyvox R-PMQ.34).
    pub(crate) fixed_layers: RefCell<Vec<Rect>>,
    /// The part of the page this walk paints, all of it when `None`.
    pub(crate) slice: RefCell<Option<Slice>>,

    // Pre-computed `Scene`s for each CustomWidget
    pub(crate) custom_widget_scenes: &'a CustomWidgetSceneMap,
}

impl<'dom, 'a> BlitzDomPainter<'dom, 'a> {
    /// Create a new BlitzDomPainter for the given document
    pub fn new(
        dom: &'dom BaseDocument,
        scale: f64,
        width: u32,
        height: u32,
        initial_x: f64,
        initial_y: f64,
        custom_widget_scenes: &'a CustomWidgetSceneMap,
    ) -> Self {
        let selection_ranges: HashMap<NodeId, (usize, usize)> = dom
            .get_text_selection_ranges()
            .into_iter()
            .map(|(node_id, start, end)| (node_id, (start, end)))
            .collect();

        let layer_manager = LayerManager::default();
        let root_element_id = dom.try_root_element().map(|el| el.id);
        let canvas_background_node_id = dom.try_root_element().and_then(|root| {
            let styles = root.primary_styles();
            let color = styles
                .as_ref()
                .map_or(&GenericColor::TRANSPARENT_BLACK, |s| {
                    s.get_background_color()
                });
            if *color == GenericColor::TRANSPARENT_BLACK {
                root.children.iter().find_map(|id| {
                    dom.get_node(*id)
                        .filter(|node| node.data.is_element_with_tag_name(&local_name!("body")))
                        .map(|body| body.id)
                })
            } else {
                Some(root.id)
            }
        });

        Self {
            dom,
            scale,
            width,
            height,
            initial_x,
            initial_y,
            root_element_id,
            canvas_background_node_id,
            #[cfg(feature = "scrollbars")]
            hovered_scrollbar: dom.hovered_scrollbar(),
            #[cfg(feature = "scrollbars")]
            scrollbar_drag_target: dom.scrollbar_drag_target(),
            layer_manager,
            draw_text_context: RefCell::new(DrawTextContext::default()),
            selection_ranges,
            fixed_layers: RefCell::default(),
            slice: RefCell::default(),
            custom_widget_scenes,
        }
    }

    /// Draw the current tree to current render surface
    /// Eventually we'll want the surface itself to be passed into the render function, along with things like the viewport
    ///
    /// This assumes styles are resolved and layout is complete.
    /// Make sure you do those before trying to render
    pub fn paint_scene(&self, scene: &mut impl PaintScene) {
        self.paint_page(scene, self.viewport_rect());
    }

    /// Where the page sits on the surface.
    pub(crate) fn viewport_rect(&self) -> Rect {
        Rect::from_origin_size(
            (self.initial_x, self.initial_y),
            (self.width as f64, self.height as f64),
        )
    }

    /// What the root element is painted with: the surface's offset, less the
    /// viewport's scroll.
    pub(crate) fn root_transform(&self) -> Affine {
        let scroll = self.dom.as_ref().viewport_scroll();
        Affine::translate(Vec2 {
            x: self.initial_x - on_whole_pixel(scroll.x * self.scale),
            y: self.initial_y - on_whole_pixel(scroll.y * self.scale),
        })
    }

    /// Paint everything that reaches into `clip`, a rectangle of the surface.
    /// The caller clips the scene when `clip` is not all of it.
    pub(crate) fn paint_page(&self, scene: &mut impl PaintScene, clip: Rect) {
        if self.dom.has_pending_critical_resources() {
            return;
        }

        // Simply render the document (the root element (note that this is not the same as the root node)))
        // scene.reset();

        // A document without a root element (e.g. an empty iframe sub-document) has
        // nothing to paint.
        let Some(root_element) = self.dom.as_ref().try_root_element() else {
            return;
        };
        let root_id = root_element.id;
        let bg_width = (self.width as f32).max(root_element.final_layout().size.width);
        let bg_height = (self.height as f32).max(root_element.final_layout().size.height);

        let background_color = self
            .canvas_background_node_id
            .and_then(|id| self.dom.get_node(id))
            .and_then(|node| node.primary_styles())
            .map(|style| {
                let current_color = style.clone_color();
                style
                    .get_background_color()
                    .resolve_to_absolute(&current_color)
            });

        let side = self.slice.borrow().as_ref().map(|slice| slice.side);
        if let Some(bg_color) = background_color.filter(|_| side != Some(Side::Front)) {
            let bg_color = bg_color.as_srgb_color();
            let rect = Rect::from_origin_size(
                (self.initial_x, self.initial_y),
                (bg_width as f64, bg_height as f64),
            );
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                bg_color,
                None,
                &rect,
                AntiAliasing::Enabled,
            );
        }

        // The root clip rectangle is the viewport, or the part of it being painted (in
        // surface coordinates). Elements outside of this are culled, and scrollports
        // narrow this rectangle further for their descendants.
        self.render_element(
            scene,
            root_id,
            self.root_transform(),
            clip.intersect(self.viewport_rect()),
        );

        // Everything after this is painted over the page.
        if side == Some(Side::Behind) {
            return;
        }

        // Render debug overlay
        if self.dom.devtools().highlight_hover {
            if let Some(node_id) = self.dom.as_ref().get_hover_node_id() {
                render_debug_overlay(
                    scene,
                    self.dom,
                    node_id,
                    self.scale,
                    self.initial_x,
                    self.initial_y,
                );
            }
        }
        if let Some(node_id) = self.dom.devtools().highlight_node {
            // Only nodes with element data have a layout to visualise
            if self
                .dom
                .as_ref()
                .get_node(node_id)
                .is_some_and(|node| node.element_data().is_some())
            {
                render_debug_overlay(
                    scene,
                    self.dom,
                    node_id,
                    self.scale,
                    self.initial_x,
                    self.initial_y,
                );
            }
        }
    }

    fn node_transform(&self, node: &Node, parent: Affine) -> Affine {
        let location = node.final_layout().location;
        parent
            * Affine::translate(Vec2::new(location.x as f64, location.y as f64) * self.scale)
            * node.transform().as_deref().copied().unwrap_or_default()
    }

    /// polyvox R-OWE.1: scroll in the box's local space, inside its own
    /// transform and every one above it, where the hit test applies it.
    /// `then_translate` shifted the content in screen pixels, so under a scaled
    /// ancestor the rows moved `scroll` px while their hit boxes moved
    /// `scale * scroll`, and the last rows of a list never showed.
    fn scrolled_transform(&self, node: &Node, transform: Affine) -> Affine {
        transform.pre_translate(self.scroll_translation(node))
    }

    /// Paint an SVG image as its own isolated group, so blend modes inside the image
    /// composite with the image's own content rather than the page behind it.
    #[cfg(feature = "svg")]
    pub(crate) fn draw_svg_image(
        &self,
        scene: &mut impl PaintScene,
        tree: &anyrender_svg::usvg::Tree,
        transform: Affine,
    ) {
        // `1.0 - EPSILON` stops the layer from being demoted to a non-isolating clip layer.
        self.layer_manager.maybe_with_layer(
            scene,
            true,
            BlendMode::default(),
            1.0 - f32::EPSILON,
            Affine::IDENTITY,
            &Rect::new(
                self.initial_x,
                self.initial_y,
                self.initial_x + self.width as f64,
                self.initial_y + self.height as f64,
            ),
            None,
            None,
            |scene| anyrender_svg::render_svg_tree(scene, tree, transform),
        );
    }

    /// The axes in which a node clips its overflow.
    fn clipped_axes(&self, node: &Node, styles: &ComputedValues) -> BlitzPoint<bool> {
        if self.root_element_id == Some(node.id) {
            return BlitzPoint { x: false, y: false };
        }
        let box_style = styles.get_box();
        let contain_paint = box_style.slow_clone_contain().contains(Contain::PAINT) && {
            let display = styles.clone_display();
            let is_internal_table_box_other_than_cell = display.outside()
                == DisplayOutside::InternalTable
                && display.inside() != DisplayInside::TableCell;
            !display.is_inline_flow() && !is_internal_table_box_other_than_cell
        };
        let element = node.element_data();
        let clips_both_axes = element.and_then(|e| e.raster_image_data()).is_some()
            || element.and_then(|e| e.sub_doc_data()).is_some()
            || element.and_then(|e| e.text_input_data()).is_some()
            || contain_paint;
        if clips_both_axes {
            return BlitzPoint { x: true, y: true };
        }
        // Any axis whose overflow is not `visible` clips, which covers scroll containers
        // (hidden, scroll, auto) as well as `clip`. Scroll containers always clip both axes,
        // because those values force a `visible` partner axis to compute to `auto`. So only
        // `overflow: clip` can leave one axis clipped and the other visible.
        BlitzPoint {
            x: !matches!(box_style.overflow_x, Overflow::Visible),
            y: !matches!(box_style.overflow_y, Overflow::Visible),
        }
    }

    fn draw_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        transform: Affine,
        root: bool,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        let Some(styles) = node.primary_styles() else {
            return;
        };
        if styles.clone_display().outside() == DisplayOutside::None
            || (!root && node.is_out_of_flow())
            || styles.get_inherited_box().visibility != StyloVisibility::Visible
            || node.element_data().is_none()
        {
            return;
        }
        let cx = self.element_cx(node, *node.final_layout(), transform, None);
        let clipped_axes = self.clipped_axes(node, &styles);
        let clip = if cx.text_input.is_some() {
            cx.frame.text_input_clip_shape()
        } else {
            overflow_clip_shape(&cx.frame, clipped_axes)
        };
        let pushed = self.layer_manager.maybe_push_layer(
            scene,
            clipped_axes.x || clipped_axes.y,
            BlendMode::default(),
            1.0,
            transform,
            &clip,
            None,
            None,
        );
        let transform = self.scrolled_transform(node, transform);
        if node.flags.is_inline_root() {
            if let Some(layout) = &cx.element.inline_layout_data {
                let layout_box = node.final_layout();
                let x = (layout_box.padding.left + layout_box.border.left) as f64;
                let y = (layout_box.padding.top + layout_box.border.top) as f64
                    + layout.block_offset as f64;
                let text_transform =
                    transform * Affine::translate((x * self.scale, y * self.scale));
                crate::text::stroke_text(
                    scene,
                    layout.layout.lines(),
                    self.dom,
                    text_transform,
                    TextPaintOptions {
                        scale: self.scale,
                        brush_override: Some(Color::BLACK),
                    },
                    node.id,
                    &mut self.draw_text_context.borrow_mut(),
                );
            }
        }
        if let Some(children) = &*node.layout_children.borrow() {
            for &child_id in children {
                let child = &self.dom.as_ref().tree()[child_id];
                self.draw_text_mask(
                    scene,
                    child_id,
                    self.node_transform(child, transform),
                    false,
                );
            }
        }
        self.layer_manager.maybe_pop_layer(scene, pushed);
    }

    /// Where `node_id` is painted under `parent_style_transform`, or `None`
    /// when it is hidden or paints nothing inside `clip_rect`.
    pub(crate) fn place(
        &self,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) -> Option<Placed<'dom>> {
        let node = &self.dom.tree()[node_id];

        // Only draw elements with a style
        let styles = node.primary_styles()?;

        // Neither display: none nor display: contents paints a box.
        if styles.clone_display().outside() == DisplayOutside::None {
            return None;
        }

        // Hide inputs with type=hidden
        // Implemented here rather than using the style engine for performance reasons
        if node.data.is_element_with_tag_name(&local_name!("input"))
            && node.attr(local_name!("type")) == Some("hidden")
        {
            return None;
        }

        // Hide elements with a visibility style other than visible
        if styles.get_inherited_box().visibility != StyloVisibility::Visible {
            return None;
        }
        if styles.get_effects().opacity == 0.0 {
            return None;
        }

        let size = node.final_layout().size;
        let box_size = Size::new(
            size.width as f64 * self.scale,
            size.height as f64 * self.scale,
        );
        let border_box = Rect::from_origin_size(Point::ORIGIN, box_size);

        // Don't render things that are out of view. The ink reaches past the
        // boxes: a shadow still shows once its box has left the view.
        let overflow = node.scrollable_overflow().union(*node.ink_overflow());
        let transform = self.node_transform(node, parent_style_transform);
        let screen_bbox = transform.transform_rect_bbox(overflow.union(border_box));

        // Cull elements that fall entirely outside the current clip rectangle. In addition to
        // the viewport, `clip_rect` is narrowed by any ancestor scrollport (see below), so this
        // also culls elements scrolled out of view inside a clipping/scrolling container.
        if screen_bbox.x1 < clip_rect.x0
            || screen_bbox.x0 > clip_rect.x1
            || screen_bbox.y1 < clip_rect.y0
            || screen_bbox.y0 > clip_rect.y1
        {
            return None;
        }

        // Cull elements whose transformed geometry is not representable in f32 (e.g.
        // `transform: scale(99e99)`): the renderer works in f32 and flattening such paths
        // can attempt to allocate an unbounded number of line segments.
        let f32_max = f64::from(f32::MAX);
        if !screen_bbox.is_finite()
            || [
                screen_bbox.x0,
                screen_bbox.y0,
                screen_bbox.x1,
                screen_bbox.y1,
            ]
            .iter()
            .any(|c| c.abs() > f32_max)
        {
            return None;
        }

        // If this element clips its overflow it establishes a scrollport: narrow the clip
        // rectangle passed to descendants to the visible (clipped) region so that content
        // scrolled out of view is culled rather than drawn and clipped away. The box used
        // here matches the clip applied to the content.
        let clipped_axes = self.clipped_axes(node, &styles);
        let child_clip = if clipped_axes.x || clipped_axes.y {
            let frame = create_css_rect(&styles, node.final_layout(), self.scale);
            let clip_box = if is_text_input(node) {
                frame.text_input_clip_shape()
            } else {
                overflow_clip_shape(&frame, clipped_axes)
            };
            clip_rect.intersect(transform.transform_rect_bbox(clip_box.bounding_box()))
        } else {
            clip_rect
        };

        Some(Placed {
            node,
            transform,
            clipped_axes,
            child_clip,
        })
    }

    /// What of the element `id` the walk paints.
    fn part(&self, id: NodeId) -> Part {
        let whole = Part {
            own_box: true,
            inside: true,
            own_content: true,
            bars: true,
            toward: None,
        };
        let slice = self.slice.borrow();
        let Some(slice) = slice.as_ref() else {
            return whole;
        };
        let Some(at) = slice.path.iter().position(|on_path| *on_path == id) else {
            return whole;
        };
        let behind = slice.side == Side::Behind;
        match slice.path.get(at + 1) {
            Some(next) => Part {
                own_box: behind,
                own_content: behind,
                bars: !behind,
                toward: Some((slice.side, *next)),
                ..whole
            },
            // The scroller itself.
            None => Part {
                own_box: behind,
                inside: !behind,
                ..whole
            },
        }
    }

    /// Whether `node` clips its content to its own box.
    pub(crate) fn clips_content(&self, node: &Node) -> bool {
        node.primary_styles().is_some_and(|styles| {
            let axes = self.clipped_axes(node, &styles);
            axes.x || axes.y
        })
    }

    /// `node`'s children in the order they are painted, each with the
    /// transform it is painted under and whether it was hoisted here by its
    /// `z-index`. `transform` is the one its content is painted with, scrolled.
    pub(crate) fn painted_children(
        &self,
        node: &Node,
        transform: Affine,
    ) -> smallvec::SmallVec<[(NodeId, Affine, bool); 8]> {
        let hoisted = |child: &blitz_dom::HoistedPaintChild| {
            let position = child.position(node.tree(), node.id);
            let at = self.settled_position(position.x, position.y);
            (child.node_id, transform.pre_translate(at), true)
        };
        let mut painted = smallvec::SmallVec::new();
        if let Some(context) = &node.stacking_context {
            painted.extend(context.neg_z_hoisted_children().map(hoisted));
        }
        if let Some(children) = &*node.paint_children.borrow() {
            for child_id in children {
                // Fixed-position children of the root element are positioned against
                // the viewport and do not scroll with it, so cancel out the viewport
                // scroll (applied in `paint_scene`). A fixed box contained by a
                // transformed ancestor scrolls with it like any out-of-flow box.
                let child = &self.dom.tree()[*child_id];
                let child_transform = if child.position() == Position::Fixed
                    && Some(node.id) == self.root_element_id
                {
                    let scroll = self.dom.viewport_scroll();
                    transform.pre_translate(Vec2 {
                        x: on_whole_pixel(scroll.x * self.scale),
                        y: on_whole_pixel(scroll.y * self.scale),
                    })
                } else if let Some(offset) = child.lifted_paint_offset(node.id) {
                    transform.pre_translate(self.settled_position(offset.x, offset.y))
                } else {
                    transform
                };
                painted.push((*child_id, child_transform, false));
            }
        }
        if let Some(context) = &node.stacking_context {
            painted.extend(context.pos_z_hoisted_children().map(hoisted));
        }
        painted
    }

    /// Renders a node, but is guaranteed that the node is an element
    /// This is because the font_size is calculated from layout resolution and all text is rendered directly here, instead
    /// of a separate text stroking phase.
    ///
    /// In Blitz, text styling gets its attributes from its container element/resolved styles
    /// In other libraries, text gets its attributes from a `text` element - this is not how HTML works.
    ///
    /// Approaching rendering this way guarantees we have all the styles we need when rendering text with not having
    /// to traverse back to the parent for its styles, or needing to pass down styles
    fn render_element(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let Some(Placed {
            node,
            transform,
            clipped_axes,
            child_clip: child_clip_rect,
        }) = self.place(node_id, parent_style_transform, clip_rect)
        else {
            return;
        };
        let Some(styles) = node.primary_styles() else {
            return;
        };
        let effects = styles.get_effects();
        let opacity = effects.opacity;
        let has_opacity = opacity < 1.0;
        let should_clip = clipped_axes.x || clipped_axes.y;
        let is_text_input = is_text_input(node);

        // Apply padding/border offset to inline root
        let taffy::Layout {
            size,
            border,
            padding,
            ..
        } = *node.final_layout();
        let scaled_pb = (padding + border).map(f64::from);
        let content_position = kurbo::Point {
            x: scaled_pb.left,
            y: scaled_pb.top,
        };
        let content_box_size = kurbo::Size {
            width: (size.width as f64 - scaled_pb.left - scaled_pb.right) * self.scale,
            height: (size.height as f64 - scaled_pb.top - scaled_pb.bottom) * self.scale,
        };

        // Optimise zero-area (/very small area) clips by not rendering at all
        let clip_area = content_box_size.width * content_box_size.height;
        let overflow_area =
            node.scrollable_overflow().width() * node.scrollable_overflow().height();
        if should_clip && clip_area < 0.01 && overflow_area < 0.01 {
            return;
        }

        #[cfg(feature = "custom-widget")]
        let custom_widget_scene = self.custom_widget_scenes.get(&(self.dom.id(), node_id));
        #[cfg(not(feature = "custom-widget"))]
        let custom_widget_scene = None;

        // Apply CSS transform property (where transforms are 2d)

        let mut cx = self.element_cx(node, *node.final_layout(), transform, custom_widget_scene);
        cx.clip = child_clip_rect;

        // Compute clip-path (if any) and wrap all rendering in a clip layer
        let clip_path_shape = cx.clip_path_shape();
        let has_clip_path = clip_path_shape.is_some();
        let default_clip = cx.frame.border_box_path();
        let mut clip_path_for_layer = clip_path_shape.unwrap_or(default_clip);
        clip_path_for_layer.apply_affine(Affine::scale(self.scale));

        // CSS 2 `clip` property (absolutely positioned elements only). Applies to the whole of
        // the element's rendering (including outlines and shadows), so it is the outermost layer.
        let css_clip_rect = cx.css_clip_rect();
        if css_clip_rect.is_some_and(|rect| rect.is_zero_area()) {
            return;
        }
        let css_clip_layer_pushed = self.layer_manager.maybe_push_layer(
            scene,
            css_clip_rect.is_some(),
            BlendMode::default(),
            1.0,
            cx.transform,
            &css_clip_rect.unwrap_or(Rect::ZERO),
            None,
            None,
        );

        // Use the viewport in scene coordinates so outlines, shadows and overflowing
        // descendants are not clipped to the element's border box.
        let blend = convert_blend_mode(effects.mix_blend_mode);
        let isolate = styles.get_box().isolation == Isolation::Isolate;
        let blend_layer_pushed = self.layer_manager.maybe_push_layer(
            scene,
            isolate || blend != BlendMode::default(),
            blend,
            if isolate { 1.0 - f32::EPSILON } else { 1.0 },
            Affine::IDENTITY,
            &Rect::new(
                self.initial_x,
                self.initial_y,
                self.initial_x + self.width as f64,
                self.initial_y + self.height as f64,
            ),
            None,
            None,
        );

        let part = self.part(node_id);
        let paints_own_box = part.own_box && !node.is_inline_with_only_block_children();

        if part.own_box {
            cx.draw_outline(scene);
        }
        if paints_own_box {
            cx.draw_outset_box_shadow(scene);
        }

        // clip-path clip ayer
        self.layer_manager.maybe_with_layer(
            scene,
            has_clip_path,
            BlendMode::default(),
            1.0,
            cx.transform,
            &clip_path_for_layer,
            None,
            None,
            |scene| {
                // If the element has a CSS `mask`, then push an isolation layer for the
                // masked content. The mask is applied when the layer is popped below.
                let mask_layer_pushed = cx.maybe_push_css_mask_layer(scene);
                // `cx.transform` is mutated to apply scroll offsets while drawing content.
                // Save it so that the mask can be drawn untransformed by scroll offsets.
                let unscrolled_transform = cx.transform;

                let border_box = cx.frame.border_box_path().bounding_box();
                let filter = convert_filters(&effects.filter.0, border_box).map(Arc::new);
                let backdrop_filter =
                    convert_filters(&effects.backdrop_filter.0, border_box).map(Arc::new);

                // Adjust effect layer clip by filter expansion area
                //
                // Returns a rectangle centered at the origin representing how much the filter
                // expands the processing region in each direction. The rect coordinates are:
                // - x0: negative left expansion
                // - y0: negative top expansion
                // - x1: positive right expansion
                // - y1: positive bottom expansion
                let filter_expansion_area = filter
                    .as_ref()
                    .map(|f| f.expansion_rect())
                    .unwrap_or(Rect::ZERO);

                let mut effect_layer_clip = border_box;
                effect_layer_clip.x0 += filter_expansion_area.x0;
                effect_layer_clip.y0 += filter_expansion_area.y0;
                effect_layer_clip.x1 += filter_expansion_area.x1;
                effect_layer_clip.y1 += filter_expansion_area.y1;

                // Opacity/Filter layer if box has opacity or a filter.
                // Clipped to border-box as it needs to include the background and borders.
                self.layer_manager.maybe_with_layer(
                    scene,
                    has_opacity || filter.is_some() || backdrop_filter.is_some(),
                    BlendMode::default(),
                    opacity,
                    cx.transform,
                    &effect_layer_clip,
                    filter,
                    backdrop_filter,
                    |scene| {
                        if paints_own_box {
                            cx.draw_background(scene);
                            cx.draw_inset_box_shadow(scene);
                        }
                        if part.own_box {
                            cx.draw_table_row_backgrounds(scene);
                            cx.draw_table_borders(scene);
                        }
                        if paints_own_box {
                            cx.draw_border(scene);
                        }
                        if part.own_box {
                            cx.stroke_devtools(scene);
                        }
                        if !part.inside {
                            return;
                        }

                        // TODO: allow layers with opacity to be unclipped (overflow: visible)
                        let clip = if is_text_input {
                            &cx.frame.text_input_clip_shape()
                        } else {
                            &overflow_clip_shape(&cx.frame, clipped_axes)
                        };

                        // Clip layer if box requires clipping. Opacity set to 1.0
                        self.layer_manager.maybe_with_layer(
                            scene,
                            should_clip,
                            BlendMode::default(),
                            1.0, // opacity
                            cx.transform,
                            clip,
                            None,
                            None,
                            |scene| {
                                // Now that background has been drawn, offset pos and cx in order to draw our contents scrolled
                                cx.transform = self.scrolled_transform(node, cx.transform);
                                if part.own_content {
                                    cx.draw_image(scene);
                                    #[cfg(feature = "svg")]
                                    cx.draw_svg(scene);
                                    #[cfg(feature = "custom-widget")]
                                    cx.draw_custom_widget(scene);
                                    cx.draw_sub_document(scene);
                                    cx.draw_input(scene);
                                    cx.draw_text_input_text(scene, content_position);
                                    cx.draw_inline_layout(scene, content_position);
                                    cx.draw_marker(scene, content_position);
                                }
                                cx.draw_children(scene, cx.transform, child_clip_rect, part.toward);
                            },
                        );

                        // Overlay scrollbars, drawn unscrolled above the
                        // clipped content.
                        #[cfg(feature = "scrollbars")]
                        if part.bars {
                            cx.transform = unscrolled_transform;
                            cx.draw_scrollbars(scene);
                        }
                    },
                );

                // Apply the CSS `mask` (if any) to the content drawn above
                cx.transform = unscrolled_transform;
                cx.maybe_pop_css_mask_layer(scene, mask_layer_pushed);
            },
        );

        self.layer_manager
            .maybe_pop_layer(scene, blend_layer_pushed);
        self.layer_manager
            .maybe_pop_layer(scene, css_clip_layer_pushed);
    }

    fn render_node(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                self.render_element(scene, node_id, parent_style_transform, clip_rect)
            }
            NodeData::Text(TextNodeData { .. }) => {
                // Text nodes should never be rendered directly
                // (they should always be rendered as part of an inline layout)
                // unreachable!()
            }
            NodeData::Document(_) => {}
            // NodeData::Doctype => {}
            NodeData::Comment { .. } => {} // NodeData::ProcessingInstruction { .. } => {}
        }
    }

    fn element_cx(
        &'dom self,
        node: &'dom Node,
        layout: Layout,
        transform: Affine,
        custom_widget_scene: Option<&'a CustomWidgetPaint>,
    ) -> ElementCx<'dom, 'a> {
        let style = node
            .stylo_element_data()
            .primary_styles()
            .as_ref()
            .map(|styles| (*styles).clone())
            .unwrap_or_else(|| {
                ComputedValues::initial_values_with_font_override(Font::initial_values()).to_arc()
            });

        let scale = self.scale;

        // todo: maybe cache this so we don't need to constantly be figuring it out
        // It is quite a bit of math to calculate during render/traverse
        // Also! we can cache the bezpaths themselves, saving us a bunch of work
        let frame = create_css_rect(&style, &layout, scale);

        let element = node.element_data().unwrap();

        ElementCx {
            context: self,
            frame,
            scale,
            style,
            node,
            element,
            transform,
            #[cfg(feature = "svg")]
            svg: match element.image_data() {
                Some(blitz_dom::node::ImageData::Svg(svg)) => Some(svg),
                _ => None,
            },
            text_input: element.text_input_data(),
            list_item: element.list_item_data.as_deref(),
            devtools: self.dom.devtools(),
            custom_widget_scene,
            clip: Rect::ZERO,
        }
    }
}

fn to_image_quality(image_rendering: ImageRendering) -> peniko::ImageQuality {
    match image_rendering {
        ImageRendering::Auto => peniko::ImageQuality::Medium,
        ImageRendering::CrispEdges => peniko::ImageQuality::Low,
        ImageRendering::Pixelated => peniko::ImageQuality::Low,
    }
}

/// The transform from an SVG's rendered tree to a viewport of the given size.
#[cfg(feature = "svg")]
fn svg_viewport_affine(svg: &blitz_dom::node::SvgImageData, width: f32, height: f32) -> Affine {
    let t = svg.viewport_transform(width, height);
    Affine::new([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from))
}

/// Ensure that the `resized_image` field has a correctly sized image
fn to_peniko_image(image: &RasterImageData, quality: peniko::ImageQuality) -> peniko::ImageBrush {
    peniko::ImageBrush {
        image: ImageData {
            data: image.data.clone(),
            format: peniko::ImageFormat::Rgba8,
            width: image.width,
            height: image.height,
            alpha_type: peniko::ImageAlphaType::Alpha,
        },
        sampler: ImageSampler {
            x_extend: peniko::Extend::Repeat,
            y_extend: peniko::Extend::Repeat,
            quality,
            alpha: 1.0,
        },
    }
}

/// A context of loaded and hot data to draw the element from
struct ElementCx<'dom, 'a> {
    context: &'dom BlitzDomPainter<'dom, 'a>,
    frame: CssBox,
    style: style::servo_arc::Arc<ComputedValues>,
    scale: f64,
    node: &'dom Node,
    element: &'dom ElementData,
    transform: Affine,
    #[cfg(feature = "svg")]
    svg: Option<&'dom blitz_dom::node::SvgImageData>,
    text_input: Option<&'dom TextInputData>,
    list_item: Option<&'dom ListItemLayout>,
    devtools: &'dom DevtoolSettings,
    #[cfg_attr(not(feature = "custom-widget"), expect(unused))]
    custom_widget_scene: Option<&'a CustomWidgetPaint>,
    /// The part of the surface the element's content can reach.
    clip: Rect,
}

/// Converts parley BoundingBox into peniko Rect
fn convert_rect(rect: &parley::BoundingBox) -> kurbo::Rect {
    peniko::kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1)
}

impl ElementCx<'_, '_> {
    /// Paint overlay scrollbar thumbs for scroll containers: `overflow:
    /// scroll`, or `auto` when the content overflows (never `hidden`/`clip`,
    /// which scroll only programmatically). Thumbs appear on scroll and fade
    /// out after a delay ([`BaseDocument::scrollbar_opacity`]); never-scrolled
    /// containers paint nothing, keeping thumbs out of static reftest
    /// screenshots.
    ///
    /// Geometry comes from [`Node::scrollbar_thumb`], shared with the
    /// thumb-drag hit testing in blitz-dom.
    #[cfg(feature = "scrollbars")]
    fn draw_scrollbars(&self, scene: &mut impl PaintScene) {
        // css-scrollbars-1 scrollbar-color: author thumb/track colors
        use blitz_dom::node::{ScrollbarColor, ScrollbarRef};
        use taffy::AbsoluteAxis;
        let (custom_thumb, custom_track) = match self.node.scrollbar_color() {
            ScrollbarColor::Auto => (None, None),
            ScrollbarColor::Colors { thumb, track } => {
                (Some(thumb.as_srgb_color()), Some(track.as_srgb_color()))
            }
        };

        let drag_target = self.context.scrollbar_drag_target;
        let hovered_thumb = self.context.hovered_scrollbar;

        // scrollbar-color doesn't affect overlay visibility: persistence is
        // UA policy, not author styling.
        let node_id = self.node.id;
        let opacity = self.context.dom.scrollbar_opacity(node_id);
        if opacity == 0.0 {
            return;
        }

        // Default thumb palette for the used color scheme; thumbs paint as
        // fill plus a thin contrast stroke so they read over same-colored
        // content.
        let dark_scheme =
            self.context.dom.viewport().color_scheme == blitz_traits::shell::ColorScheme::Dark;
        let (thumb_rest, thumb_hover, thumb_active, stroke_color) = if dark_scheme {
            (
                Color::from_rgba8(214, 214, 214, 178),
                Color::from_rgba8(190, 190, 190, 222),
                Color::from_rgba8(172, 172, 172, 255),
                Color::from_rgba8(0, 0, 0, 102),
            )
        } else {
            (
                Color::from_rgba8(128, 128, 128, 178),
                Color::from_rgba8(152, 152, 152, 222),
                Color::from_rgba8(170, 170, 170, 255),
                Color::from_rgba8(255, 255, 255, 102),
            )
        };

        // Chromium's hovered/pressed scrollbar contrast ratios.
        const HOVER_CONTRAST: f32 = 1.8;
        const ACTIVE_CONTRAST: f32 = 1.3;

        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.node.wants_scrollbar(axis) {
                continue;
            }
            let Some(thumb) = self.node.scrollbar_thumb(axis) else {
                continue;
            };

            let rect = thumb.scale_from_origin(self.scale);

            // Track (only when the author specified a track color)
            if let Some(track_color) = custom_track {
                let padding_box = self.frame.padding_box();
                let track_rect = match axis {
                    AbsoluteAxis::Horizontal => {
                        Rect::new(padding_box.x0, rect.y0, padding_box.x1, rect.y1)
                    }
                    AbsoluteAxis::Vertical => {
                        Rect::new(rect.x0, padding_box.y0, rect.x1, padding_box.y1)
                    }
                };
                let track_color = track_color.multiply_alpha(opacity);
                if !is_invisible(track_color) {
                    scene.fill(
                        Fill::NonZero,
                        self.transform,
                        track_color,
                        None,
                        &track_rect,
                        AntiAliasing::Enabled,
                    );
                }
            }

            let this = ScrollbarRef { node_id, axis };
            let is_active = drag_target == Some(this);
            let rect = self.context.thumb_under_drag(this, drag_target, rect);
            let is_hovered = hovered_thumb == Some(this);
            let color = match custom_thumb {
                Some(base) if is_active => crate::color::blend_for_contrast(base, ACTIVE_CONTRAST),
                Some(base) if is_hovered => crate::color::blend_for_contrast(base, HOVER_CONTRAST),
                Some(base) => base,
                None if is_active => thumb_active,
                None if is_hovered => thumb_hover,
                None => thumb_rest,
            };
            let radius = match axis {
                AbsoluteAxis::Horizontal => rect.height() / 2.0,
                AbsoluteAxis::Vertical => rect.width() / 2.0,
            };
            // The fade is continuous, so its final frames land on colours too
            // faint to put a unit of alpha on screen — which the hybrid renderer
            // reserves for clip strips. `opacity == 0.0` above catches only the
            // resting state, not the tail.
            let thumb_color = color.multiply_alpha(opacity);
            if !is_invisible(thumb_color) {
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    thumb_color,
                    None,
                    &rect.to_rounded_rect(radius),
                    AntiAliasing::Enabled,
                );
            }
            // Contrast stroke, default thumbs only: an author-specified
            // scrollbar-color is rendered exactly as given.
            if custom_thumb.is_none() {
                let stroke_color = stroke_color.multiply_alpha(opacity);
                if !is_invisible(stroke_color) {
                    let stroke_width = self.scale;
                    let stroke_rect = rect.inset(-stroke_width / 2.0);
                    scene.stroke(
                        &Stroke::new(stroke_width),
                        self.transform,
                        stroke_color,
                        None,
                        &stroke_rect.to_rounded_rect(radius - stroke_width / 2.0),
                        AntiAliasing::Enabled,
                    );
                }
            }
        }
    }

    fn draw_inline_layout(&self, scene: &mut impl PaintScene, pos: Point) {
        if self.node.flags.is_inline_root() {
            let text_layout = self.element
                .inline_layout_data
                .as_ref()
                .unwrap_or_else(|| {
                    panic!("Tried to render node marked as inline root that does not have an inline layout: {:?}", self.node);
                });

            // Text keeps its unrounded position; only box edges are snapped to whole pixels.
            let subpixel_offset = text_layout.content_box_subpixel_offset;
            let pos = Point {
                x: pos.x + subpixel_offset.x as f64,
                y: pos.y + subpixel_offset.y as f64 + text_layout.block_offset as f64,
            };
            let transform =
                self.transform * Affine::translate((pos.x * self.scale, pos.y * self.scale));

            // Render inline element backgrounds (e.g. `<span style="background: ...">`)
            // behind the text and selection highlight.
            crate::text::draw_inline_backgrounds(
                scene,
                text_layout.layout.lines(),
                self.context.dom,
                transform,
                self.node.id,
            );

            // Render text selection highlight (if any) using cached selection ranges
            if let Some(&(sel_start, sel_end)) = self.context.selection_ranges.get(&self.node.id) {
                crate::text::draw_text_selection(
                    scene,
                    &text_layout.layout,
                    transform,
                    sel_start,
                    sel_end,
                );
            }

            // Render text, leaving out the lines that cannot reach the clip: a
            // long paragraph is one element (polyvox R-PMQ.34).
            let [_, b, c, d, _, y] = transform.as_coeffs();
            let upright = b == 0.0 && c == 0.0 && d > 0.0;
            let (top, bottom) = ((self.clip.y0 - y) / d, (self.clip.y1 - y) / d);
            let shadow = (self.node.text_shadow_reach() * self.scale) as f32;
            let lines = text_layout.layout.lines().filter(|line| {
                let m = line.metrics();
                let (over, under) = (m.content_block_min_coord, m.content_block_max_coord);
                let lean = (under - over).max(m.line_height) + shadow;
                !upright || ((under + lean) as f64 >= top && (over - lean) as f64 <= bottom)
            });
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                lines,
                self.context.dom,
                transform,
                TextPaintOptions {
                    scale: self.scale,
                    brush_override: None,
                },
                self.node.id,
                &mut draw_text_context,
            );
        }
    }

    fn draw_text_input_text(&self, scene: &mut impl PaintScene, pos: Point) {
        // Render the text in text inputs
        if let Some(input_data) = self.text_input {
            // For single-line inputs, add an offset to vertically center the text input layout
            // within the content box of it's node.
            let y_offset = self.node.text_input_v_centering_offset();
            let subpixel_offset = input_data.content_box_subpixel_offset;
            let pos = Point {
                x: pos.x + subpixel_offset.x as f64,
                y: pos.y + subpixel_offset.y as f64 + y_offset,
            };

            // Apply the scroll offset (stored in CSS pixels, scaled here to device pixels) so
            // that the caret stays visible. Single-line inputs scroll horizontally; multi-line
            // inputs scroll vertically.
            let scroll_offset = input_data.scroll_offset as f64 * self.scale;
            let (scroll_x, scroll_y) = if input_data.is_multiline {
                (0.0, scroll_offset)
            } else {
                (scroll_offset, 0.0)
            };

            let transform = self.transform
                * Affine::translate((pos.x * self.scale - scroll_x, pos.y * self.scale - scroll_y));

            if self.node.is_focussed() {
                // Render selection/caret, moved onto the snapped glyph runs
                // (R-OIP.3) so the caret sits where the text is drawn.
                let snaps = input_data.editor.try_layout().map(|layout| {
                    crate::text::RunSnaps::new(layout, transform, &crate::text::dom_text_raster())
                });
                for (rect, line_idx) in input_data.editor.selection_geometry().iter() {
                    let rect = convert_rect(rect);
                    let rect = snaps
                        .as_ref()
                        .map_or(rect, |s| s.snap_rect(*line_idx, rect));
                    scene.fill(
                        Fill::NonZero,
                        transform,
                        SELECTION_COLOR,
                        None,
                        &rect,
                        AntiAliasing::Enabled,
                    );
                }
                if let Some(cursor) = input_data.editor.cursor_geometry(1.5) {
                    let cursor = snaps.as_ref().map_or(cursor, |s| {
                        let line = s.line_at((cursor.y0 + cursor.y1) / 2.0);
                        let dx = s.dx_at(line, cursor.x0, false);
                        parley::BoundingBox::new(
                            cursor.x0 + dx,
                            cursor.y0,
                            cursor.x1 + dx,
                            cursor.y1,
                        )
                    });
                    let color = self.style.get_inherited_text().color;
                    let caret_color = match &self.style.get_inherited_ui().caret_color.0 {
                        ColorOrAuto::Auto => color,
                        ColorOrAuto::Color(caret_color) => caret_color.resolve_to_absolute(&color),
                    };

                    scene.fill(
                        Fill::NonZero,
                        transform,
                        caret_color.as_srgb_color(),
                        None,
                        &convert_rect(&cursor),
                        AntiAliasing::Enabled,
                    );
                };
            }

            // Render text
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                input_data.editor.try_layout().unwrap().lines(),
                self.context.dom,
                transform,
                TextPaintOptions {
                    scale: self.scale,
                    brush_override: None,
                },
                self.node.id,
                &mut draw_text_context,
            );
        }
    }

    fn draw_marker(&self, scene: &mut impl PaintScene, pos: Point) {
        if let Some(ListItemLayout {
            marker,
            position: ListItemLayoutPosition::Outside(layout),
            content_box_subpixel_offset,
        }) = self.list_item
        {
            // Right align and pad the bullet when rendering outside
            let x_padding = match marker {
                Marker::Char(_) => 8.0,
                Marker::String(_) => 0.0,
            };
            // Outside markers are placed outside the list item's border box
            // (`pos` is the origin of its content box)
            let item_layout = self.node.final_layout();
            let x_offset = -(layout.full_width() / layout.scale()
                + x_padding
                + item_layout.padding.left
                + item_layout.border.left);

            // Align the marker with the baseline of the first line of text in the list item
            let y_offset = if let Some((text_layout, first_text_line)) = &self
                .element
                .inline_layout_data
                .as_ref()
                .and_then(|text_layout| Some((text_layout, text_layout.layout.lines().next()?)))
            {
                (first_text_line.metrics().baseline
                    - layout.lines().next().unwrap().metrics().baseline)
                    / layout.scale()
                    + text_layout.block_offset
            } else {
                0.0
            };

            let pos = Point {
                x: pos.x + (content_box_subpixel_offset.x + x_offset) as f64,
                y: pos.y + (content_box_subpixel_offset.y + y_offset) as f64,
            };

            let transform =
                self.transform * Affine::translate((pos.x * self.scale, pos.y * self.scale));

            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                TextPaintOptions {
                    scale: self.scale,
                    brush_override: None,
                },
                self.node.id,
                &mut draw_text_context,
            );
        }
    }

    /// `toward`: only the children up to this one, or from it on.
    fn draw_children(
        &self,
        scene: &mut impl PaintScene,
        parent_style_transform: Affine,
        clip_rect: Rect,
        toward: Option<(Side, NodeId)>,
    ) {
        let children = self
            .context
            .painted_children(self.node, parent_style_transform);
        let shown = match toward {
            None => &children[..],
            Some((side, next)) => {
                let at = children.iter().position(|(id, ..)| *id == next);
                match (side, at) {
                    (Side::Behind, Some(at)) => &children[..=at],
                    (Side::Behind, None) => &children[..],
                    (Side::Front, Some(at)) => &children[at..],
                    (Side::Front, None) => &[],
                }
            }
        };
        for &(child_id, transform, _) in shown {
            self.render_node(scene, child_id, transform, clip_rect);
        }
    }

    #[cfg(feature = "svg")]
    fn draw_svg(&self, scene: &mut impl PaintScene) {
        use style::properties::generated::longhands::object_fit::computed_value::T as ObjectFit;

        let Some(svg) = self.svg else {
            return;
        };

        let content_box = self.frame.content_box();
        let width = content_box.width() as f32;
        let height = content_box.height() as f32;
        let svg_size = svg.tree.size();

        let x = content_box.origin().x;
        let y = content_box.origin().y;

        // An SVG with an aspect ratio but no natural size is sized by the default sizing
        // algorithm, which for `none` and `scale-down` contains it within the content box.
        let object_fit = match self.style.clone_object_fit() {
            ObjectFit::None | ObjectFit::ScaleDown
                if svg.intrinsic_width().is_none()
                    && svg.intrinsic_height().is_none()
                    && svg.viewbox_aspect_ratio().is_some() =>
            {
                ObjectFit::Contain
            }
            object_fit => object_fit,
        };
        let object_position = self.style.get_object_position();

        // Apply object-fit algorithm
        let container_size = taffy::Size { width, height };
        let object_size = taffy::Size {
            width: svg_size.width(),
            height: svg_size.height(),
        };
        let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

        // Compute object-position
        let x_offset = object_position.horizontal.resolve(
            CSSPixelLength::new(container_size.width - paint_size.width) / self.scale as f32,
        ) * self.scale as f32;
        let y_offset = object_position.vertical.resolve(
            CSSPixelLength::new(container_size.height - paint_size.height) / self.scale as f32,
        ) * self.scale as f32;
        let x = x + x_offset.px() as f64;
        let y = y + y_offset.px() as f64;

        let viewport = svg_viewport_affine(svg, paint_size.width, paint_size.height);
        let transform = (self.transform * viewport).then_translate(Vec2 { x, y });

        // An inline `<svg>`'s `transform` attribute is applied inside the tree, so its
        // viewport clip is left to `overflow`.
        if self.node.data.is_element_with_tag_name(&local_name!("svg")) {
            self.with_replaced_content_clip(
                scene,
                container_size,
                paint_size,
                x_offset.px(),
                y_offset.px(),
                |scene| {
                    self.draw_svg_image(scene, &svg.tree, transform);
                },
            );
            return;
        }

        // An SVG image's root viewport clips its content, as does the content box when
        // the object-fit rect overflows it. The viewport is rounded out to whole pixels
        // so its clip doesn't anti-alias the content's own edges a second time.
        let viewport_rect = Rect::new(
            x,
            y,
            x + paint_size.width as f64,
            y + paint_size.height as f64,
        )
        .expand();
        self.context.layer_manager.maybe_with_layer(
            scene,
            true,
            BlendMode::default(),
            1.0,
            self.transform,
            &viewport_rect.intersect(content_box),
            None,
            None,
            |scene| {
                self.draw_svg_image(scene, &svg.tree, transform);
            },
        );
    }

    /// Clip replaced content to the content box when its object-fit/object-position
    /// rect overflows it.
    fn with_replaced_content_clip<S: PaintScene>(
        &self,
        scene: &mut S,
        container_size: taffy::Size<f32>,
        paint_size: taffy::Size<f32>,
        x_offset: f32,
        y_offset: f32,
        paint: impl FnOnce(&mut S),
    ) {
        let overflows = x_offset < 0.0
            || y_offset < 0.0
            || x_offset + paint_size.width > container_size.width
            || y_offset + paint_size.height > container_size.height;
        self.context.layer_manager.maybe_with_layer(
            scene,
            overflows,
            BlendMode::default(),
            1.0,
            self.transform,
            &self.frame.content_box_path(),
            None,
            None,
            paint,
        );
    }

    fn draw_image(&self, scene: &mut impl PaintScene) {
        if let Some(image) = self.element.raster_image_data() {
            let content_box = self.frame.content_box();
            let width = content_box.width() as u32;
            let height = content_box.height() as u32;
            let x = content_box.origin().x;
            let y = content_box.origin().y;

            let object_fit = self.style.clone_object_fit();
            let object_position = self.style.get_object_position();
            let image_rendering = self.style.clone_image_rendering();
            let quality = to_image_quality(image_rendering);

            // Apply object-fit algorithm
            let container_size = taffy::Size {
                width: width as f32,
                height: height as f32,
            };
            let object_size = taffy::Size {
                width: image.width as f32,
                height: image.height as f32,
            };
            let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

            // Compute object-position
            let x_offset = object_position.horizontal.resolve(
                CSSPixelLength::new(container_size.width - paint_size.width) / self.scale as f32,
            ) * self.scale as f32;
            let y_offset = object_position.vertical.resolve(
                CSSPixelLength::new(container_size.height - paint_size.height) / self.scale as f32,
            ) * self.scale as f32;
            let x = x + x_offset.px() as f64;
            let y = y + y_offset.px() as f64;

            let x_scale = paint_size.width as f64 / object_size.width as f64;
            let y_scale = paint_size.height as f64 / object_size.height as f64;
            let transform = self
                .transform
                .pre_translate(Vec2 { x, y })
                .pre_scale_non_uniform(x_scale, y_scale);

            self.with_replaced_content_clip(
                scene,
                container_size,
                paint_size,
                x_offset.px(),
                y_offset.px(),
                |scene| {
                    scene.draw_image(to_peniko_image(image, quality).as_ref(), transform);
                },
            );
        }
    }

    #[cfg(feature = "custom-widget")]
    fn draw_custom_widget(&self, scene: &mut impl PaintScene) {
        if let Some(widget) = self.custom_widget_scene {
            let Point { x, y } = self.frame.content_box().origin();
            let mut transform = self.transform.then_translate(Vec2 { x, y });

            // polyvox R-OIP.1: a translate-only placement lands on a whole
            // device pixel. The content-box origin is a CSS offset times the
            // window scale and so is routinely fractional, and a texture drawn
            // at a fractional offset is resampled: bilinear smears every
            // glyph, and nearest picks its column from a float that sits on
            // the pixel boundary, so a column is dropped or doubled. The
            // widget was told the remainder before it painted and has already
            // drawn its content that far over, so nothing it draws moves.
            let [a, b, c, d, tx, ty] = transform.as_coeffs();
            if a == 1.0 && b == 0.0 && c == 0.0 && d == 1.0 {
                use blitz_dom::node::snapped_widget_translation;
                transform = Affine::translate(Vec2 {
                    x: snapped_widget_translation(tx, widget.fraction.0),
                    y: snapped_widget_translation(ty, widget.fraction.1),
                });
            }

            // TODO: eliminate clone
            scene.append_scene(widget.scene.clone(), transform);
        }
    }

    fn draw_sub_document(&self, scene: &mut impl PaintScene) {
        if let Some(sub_doc) = self.element.sub_doc_data().map(|doc| doc.inner()) {
            let scale = self.scale;
            let content_box = self.frame.content_box();
            let width = content_box.width() as u32;
            let height = content_box.height() as u32;

            // TODO: Support arbitrary transforms of subdocuments
            let translation = self.transform.translation();
            let initial_x = translation.x + content_box.origin().x;
            let initial_y = translation.y + content_box.origin().y;
            // let transform = self.transform.then_translate(Vec2 { x, y });

            let painter = BlitzDomPainter::new(
                &sub_doc,
                scale,
                width,
                height,
                initial_x,
                initial_y,
                self.custom_widget_scenes,
            );
            painter.paint_scene(scene);
        }
    }

    fn stroke_devtools(&self, scene: &mut impl PaintScene) {
        if self.devtools.show_layout {
            let shape = &self.frame.border_box;
            let stroke = Stroke::new(self.scale);

            let display_inside = self
                .node
                .display_style()
                .map_or(DisplayInside::Flow, |display| display.inside());
            let stroke_color = match display_inside {
                DisplayInside::Flow | DisplayInside::FlowRoot | DisplayInside::TableCell => {
                    Color::new([1.0, 0.0, 0.0, 1.0])
                }
                DisplayInside::Grid
                | DisplayInside::Table
                | DisplayInside::None
                | DisplayInside::Contents => Color::new([0.0, 0.0, 1.0, 1.0]),
                // Unmapped display types fall back to flex layout.
                _ => Color::new([0.0, 1.0, 0.0, 1.0]),
            };

            scene.stroke(
                &stroke,
                self.transform,
                stroke_color,
                None,
                &shape,
                AntiAliasing::Enabled,
            );
        }
    }
}
impl<'dom, 'a> std::ops::Deref for ElementCx<'dom, 'a> {
    type Target = BlitzDomPainter<'dom, 'a>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}

fn insets_from_taffy_rect(input: taffy::Rect<f64>) -> Insets {
    Insets {
        x0: input.left,
        y0: input.top,
        x1: input.right,
        y1: input.bottom,
    }
}

/// Convert Stylo and Taffy types into Kurbo types
fn create_css_rect(style: &ComputedValues, layout: &Layout, scale: f64) -> CssBox {
    // Resolve and rescale
    // We have to scale since document pixels are not same same as rendered pixels
    let width: f64 = layout.size.width as f64;
    let height: f64 = layout.size.height as f64;
    let border_box = Rect::new(0.0, 0.0, width * scale, height * scale);
    let border = insets_from_taffy_rect(layout.border.map(|p| p as f64 * scale));
    let padding = insets_from_taffy_rect(layout.padding.map(|p| p as f64 * scale));

    // Resolve the radii to a length. need to downscale since the radii are in document pixels
    let resolve_w = CSSPixelLength::new(width as _);
    let resolve_h = CSSPixelLength::new(height as _);
    let resolve_radii = |radius: &BorderCornerRadius| -> Vec2 {
        Vec2 {
            x: scale * radius.0.width.0.resolve(resolve_w).px() as f64,
            y: scale * radius.0.height.0.resolve(resolve_h).px() as f64,
        }
    };
    let s_border = style.get_border();
    let border_radii = NonUniformRoundedRectRadii {
        top_left: resolve_radii(&s_border.border_top_left_radius),
        top_right: resolve_radii(&s_border.border_top_right_radius),
        bottom_right: resolve_radii(&s_border.border_bottom_right_radius),
        bottom_left: resolve_radii(&s_border.border_bottom_left_radius),
    };

    CssBox::new(border_box, border, padding, border_radii)
}

/// Far enough past any viewport that an unclipped axis never clips, and small enough
/// that f32 path coordinates keep the clipped edges exact.
const UNCLIPPED_REACH: f64 = 1.0e6;

/// The overflow clip shape of a frame: its padding box, opened out along any axis
/// that does not clip.
fn overflow_clip_shape(
    frame: &CssBox,
    clipped_axes: BlitzPoint<bool>,
) -> anyrender::NonUniformRoundedRect {
    match clipped_axes {
        BlitzPoint { x: true, y: false } => {
            let rect = frame.padding_box();
            Rect::new(
                rect.x0,
                rect.y0 - UNCLIPPED_REACH,
                rect.x1,
                rect.y1 + UNCLIPPED_REACH,
            )
            .into()
        }
        BlitzPoint { x: false, y: true } => {
            let rect = frame.padding_box();
            Rect::new(
                rect.x0 - UNCLIPPED_REACH,
                rect.y0,
                rect.x1 + UNCLIPPED_REACH,
                rect.y1,
            )
            .into()
        }
        _ => frame.padding_box_shape(),
    }
}
