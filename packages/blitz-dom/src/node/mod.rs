#![allow(clippy::module_inception)]

mod attributes;
#[cfg(feature = "custom-widget")]
mod custom_widget;
mod element;
#[cfg(test)]
mod layout_read_total_tests;
mod node;
pub(crate) mod scrollbar;
mod serialize;
mod stylo_data;
#[cfg(feature = "svg")]
mod svg;
mod text;

pub use crate::text::parley::{INLINE_BOX_CHAR, TextBrush, TextLayout, TextOffsetMap};
pub(crate) use crate::text::parley::{InlineLayoutBox, InlineLayoutBoxKind};
pub use attributes::{Attribute, Attributes};
#[cfg(feature = "custom-widget")]
pub use custom_widget::{
    ComputedStyles, CustomWidgetData, CustomWidgetStatus, ProxyRenderContext, Widget,
    WidgetPicture, snapped_widget_translation, split_device_origin,
};
pub(crate) use element::parse_classes;
pub use element::{
    CanvasData, DocumentData, ElementData, ImageData, ImageResourceData, LayoutData,
    ListItemLayout, ListItemLayoutPosition, Marker, RasterImageData, SpecialElementData,
    SpecialElementType, Status,
};
pub use node::*;
pub use parley_web::Affinity;
pub use scrollbar::{
    ScrollbarColor, ScrollbarRef, ScrollbarWidth, TOUCH_DRAG_THICKNESS, set_touch_scrollbars,
    touch_scrollbars,
};
pub use stylo_data::ComputedStyleRef;
#[cfg(feature = "svg")]
pub use svg::{SvgImageData, SvgIntrinsicDimensions};
pub(crate) use text::single_line_paste;
pub use text::{GeneratedTextInputEvent, TextInputData};
