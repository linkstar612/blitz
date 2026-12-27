use std::any::Any;
use std::sync::Arc;

use anyrender::ResourceId;
use blitz_traits::events::UiEvent;
use cursor_icon::CursorIcon;
pub use style::properties::ComputedValues as ComputedStyles;
// use accesskit::Node as AccessKitNode;
// use taffy::{LayoutInput, LayoutOutput};

pub use anyrender::{RenderContext, Scene};

use crate::BaseDocument;
use crate::layout::replaced::IntrinsicSizes;
use crate::widget_scroll::WidgetScroll;

impl BaseDocument {
    pub fn can_create_surfaces(&mut self, render_context: &mut dyn RenderContext) {
        for &node_id in self.custom_widget_nodes.iter() {
            let node = &mut self.nodes[node_id];
            if let Some(widget_data) = node
                .element_data_mut()
                .and_then(|el| el.custom_widget_data_mut())
            {
                let mut render_context = ProxyRenderContext {
                    resource_ids: &mut widget_data.active_resource_ids,
                    inner: render_context,
                };

                widget_data
                    .widget
                    .can_create_surfaces(&mut render_context as _);
            }
        }
    }

    pub fn destroy_surfaces(&mut self) {
        for &node_id in self.custom_widget_nodes.iter() {
            let node = &mut self.nodes[node_id];
            if let Some(widget_data) = node
                .element_data_mut()
                .and_then(|el| el.custom_widget_data_mut())
            {
                widget_data.widget.destroy_surfaces();
            }
        }
    }
}

/// A `RenderContext` that proxies resource registrations through to an inner `RenderContext`
/// and also keeps track of the `ResourceId`s of all sucessfully registered resources so that
/// they can be automatically unregistered if the Widget's node is dropped.
pub struct ProxyRenderContext<'widget, 'rend> {
    pub resource_ids: &'widget mut Vec<ResourceId>,
    pub inner: &'rend mut dyn RenderContext,
}

impl anyrender::RenderContext for ProxyRenderContext<'_, '_> {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn Any>,
    ) -> Result<ResourceId, anyrender::RegisterResourceError> {
        let id = self.inner.try_register_custom_resource(resource)?;
        self.resource_ids.push(id);
        Ok(id)
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        self.resource_ids.retain(|id| *id != resource_id);
        self.inner.unregister_resource(resource_id);
    }

    fn renderer_specific_context(&self) -> Option<Box<dyn std::any::Any>> {
        self.inner.renderer_specific_context()
    }
}

/// Split a widget's device-pixel origin coordinate into the whole pixel its
/// scene is placed at and the remainder the widget folds into its own drawing
/// (polyvox R-OIP.1). `whole + fraction == origin`, `whole` is an integer and
/// `fraction` is in `[-0.5, 0.5]`. A non-finite origin splits to `(origin, 0)`.
pub fn split_device_origin(origin: f64) -> (f64, f64) {
    if !origin.is_finite() {
        return (origin, 0.0);
    }
    let whole = origin.round();
    (whole, origin - whole)
}

/// The device-pixel translation blitz-paint draws a widget's scene at: the
/// whole pixel nearest `actual - fraction`, where `actual` is the element's
/// content-box origin as the paint traversal computed it and `fraction` is the
/// remainder the widget was told before it painted. When the two agree this
/// is exactly the `whole` of [`split_device_origin`]; when they do not (an
/// ancestor CSS transform the prediction could not see) it is still a whole
/// pixel, so the texture is never resampled and only the fold is off.
pub fn snapped_widget_translation(actual: f64, fraction: f64) -> f64 {
    if !actual.is_finite() || !fraction.is_finite() {
        return actual;
    }
    (actual - fraction).round()
}

pub trait Widget {
    // DOM lifecycle

    /// The widget was attached to the DOM
    fn connected(&mut self) {}
    /// The widget was removed from the DOM
    fn disconnected(&mut self) {}
    /// One of the widget's attributes changed
    ///
    /// Existing attributes are replayed on attachment with no old value.
    fn attribute_changed(&mut self, name: &str, old_value: Option<&str>, new_value: Option<&str>) {
        let _ = (name, old_value, new_value);
    }

    // Renderer lifecycle

    /// The renderer is active
    ///
    /// `ctx` parameter can be downcast to get access to renderer-specific contexts (e.g. the WGPU Device and Queue)
    fn can_create_surfaces(&mut self, render_ctx: &mut dyn RenderContext) {
        let _ = render_ctx;
    }
    /// The renderer is no longer active (destroy textures here)
    fn destroy_surfaces(&mut self) {}

    // Other

    /// Whether the widget currently requires redraws (e.g. because it is animating).
    ///
    /// Returning `true` causes the document to continuously schedule redraws
    /// (and hence repaints of the widget). Static widgets should return `false`.
    fn requires_redraw(&self) -> bool {
        false
    }

    /// A number that changes whenever the next [`Self::paint`] would draw
    /// something other than the last one did. `None` (the default): not known,
    /// so a page that shows this widget is painted whole when it scrolls. A
    /// widget that answers can be moved with the page, also while it
    /// [`Self::requires_redraw`] (polyvox R-PMQ.34).
    fn paint_revision(&self) -> Option<u64> {
        None
    }

    /// Whether the last [`Self::paint`] returned an empty scene because it
    /// would have recorded the one before it again. The painter then shows that
    /// one. Only together with an unchanged [`Self::paint_revision`].
    ///
    /// A widget several screens tall in a scroller is asked on every frame of a
    /// scroll, and recording the same commands each time costs more than the
    /// strip they are for (polyvox R-POM.11).
    fn repeats_last_paint(&self) -> bool {
        false
    }

    /// Where the scroller around this widget shows its content (its padding
    /// box), told before each [`Self::paint`]: CSS px from the corner of the
    /// widget's own content, not cut to the widget. `None`: nothing but the
    /// window scrolls it (polyvox R-POM.11).
    fn set_scrollport(&mut self, port: Option<kurbo::Rect>) {
        let _ = port;
    }

    /// What the scroller around this widget does with the layout that is about
    /// to run. Asked once before each, and done in the frame that shows it: a
    /// list whose older lines come in above the reader answers how much taller
    /// it got (polyvox R-POM.11).
    fn scroll_with_layout(&mut self) -> Option<WidgetScroll> {
        None
    }

    /// Whether fingers belong to the page and not to this widget. A drag that
    /// starts on it then pans the scroller around it and a tap is a click on
    /// it, as on any other element, and no touch reaches
    /// [`Self::handle_event`]. Mouse, pen and keys still do (polyvox R-POM.11).
    fn leaves_fingers_to_the_page(&self) -> bool {
        false
    }

    /// Handle input events (mouse, keyboard, etc)
    ///
    /// A drag over the widget is refused unless the widget sets the `dropEffect` of the
    /// data transfer of the [`blitz_traits::events::UiEventData::DragOver`] event to the operation that a drop
    /// would perform.
    fn handle_event(&mut self, event: &UiEvent) {
        let _ = event;
    }

    /// The cursor this widget wants at the pointer position it last saw in
    /// [`Self::handle_event`], or `None` to use the element's own (the CSS
    /// `cursor`, else the arrow). An explicit non-`auto` CSS `cursor` on the
    /// element wins over this, as it does over text in a page. Re-read after
    /// every event the widget handles.
    fn cursor(&self) -> Option<CursorIcon> {
        None
    }

    /// The widget's intrinsic dimensions: an intrinsic width, height and
    /// aspect ratio, each of which may independently be absent.
    ///
    /// An absent dimension is sized as it would be without the widget (for a
    /// replaced element, the element's own intrinsic dimension or the default
    /// object size).
    fn intrinsic_sizes(&self) -> IntrinsicSizes {
        IntrinsicSizes::default()
    }

    /// Callback for the widget to paint it's content.
    ///
    /// Output is recorded to an AnyRender `Scene`.
    /// If the widget wants to render to a WGPU texture or similar then it should:
    ///   - Get a handle to the Device and Queue in `can_create_surfaces`
    ///   - Create it's own texture
    ///   - Pass the `ResourceId` of the paint for an Image in the AnyRender `Scene`
    fn paint(
        &mut self,
        render_ctx: &mut dyn RenderContext,
        styles: &ComputedStyles,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Scene {
        let _ = (render_ctx, styles, width, height, scale);
        Scene::new()
    }

    /// The sub-pixel part of this widget's device-pixel content-box origin,
    /// told to the widget just before each `paint` (polyvox R-OIP.1).
    ///
    /// blitz-paint places the returned scene at a WHOLE device pixel, so a
    /// texture the widget draws at `(0, 0)` lands texel for texel on the
    /// screen and is never resampled. The element's real origin is that pixel
    /// plus `(dx, dy)`, each in `[-0.5, 0.5]`: a widget that wants its content
    /// exactly where layout put it adds this offset to its own drawing. The
    /// default ignores it, which moves the content by at most half a pixel.
    fn set_device_origin_fraction(&mut self, dx: f64, dy: f64) {
        let _ = (dx, dy);
    }

    // TODO: allow for multiple nodes per widget
    // fn accessibility_tree(&mut self) -> AccessKitNode;

    // TODO: simpler layout mode?
    // fn layout(&mut self, inputs: LayoutInput, styles: &ComputedStyles) -> LayoutOutput;
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum CustomWidgetStatus {
    Suspended,
    Active,
    PendingRemoval,
}

/// What a widget recorded, and where each command draws (polyvox R-POM.11).
pub struct WidgetPicture {
    pub scene: Scene,
    /// One per command, in device pixels from the widget's origin. `None` for a
    /// command that is replayed wherever it draws, such as a layer.
    pub bounds: Vec<Option<kurbo::Rect>>,
}

pub struct CustomWidgetData {
    /// The custom widget
    pub widget: Box<dyn Widget>,
    /// The picture of its last paint that recorded one, for a widget that says
    /// when its picture changes.
    pub picture: Option<Arc<WidgetPicture>>,
    /// The custom widget's status
    pub status: CustomWidgetStatus,
    /// The IDs of active resources
    /// (stored so that we can automatically unregister them if/when the widget is destroyed).
    pub active_resource_ids: Vec<ResourceId>,
}

impl CustomWidgetData {
    pub(crate) fn new(widget: Box<dyn Widget>) -> Self {
        Self {
            widget,
            picture: None,
            status: CustomWidgetStatus::Suspended,
            active_resource_ids: Vec::new(),
        }
    }

    pub(crate) fn take_resource_ids(&mut self) -> Vec<ResourceId> {
        core::mem::take(&mut self.active_resource_ids)
    }
}
