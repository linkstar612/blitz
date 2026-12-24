//! How far a box paints past its border box (polyvox R-PMQ.34).
//!
//! `scrollable_overflow` holds boxes, not what they draw: a shadow, an
//! outline, a blur or a glyph that leans out of its line is outside it. A
//! paint that culls by boxes drops an element's shadow the moment its box
//! leaves the view, and one that repaints a rectangle would leave part of a
//! neighbor's shadow out of it.

use kurbo::Rect;
use style::values::computed::{BorderStyle, OutlineStyle};
use style::values::generics::effects::Filter;

use crate::Node;

impl Node {
    /// The width of the outline this box draws, in CSS pixels. One that was
    /// never set still has a width, `medium`, and only its style says so.
    pub fn drawn_outline(&self) -> f64 {
        let Some(style) = self.primary_styles() else {
            return 0.0;
        };
        let outline = style.get_outline();
        match outline.outline_style {
            OutlineStyle::Auto
            | OutlineStyle::BorderStyle(BorderStyle::None | BorderStyle::Hidden) => 0.0,
            OutlineStyle::BorderStyle(_) => outline.outline_width.0.to_f64_px(),
        }
    }

    /// Everything this box paints itself, without its children, in device
    /// pixels from its border box origin and before its own transform. Never
    /// too small; it may be a little large.
    pub fn own_ink(&self, scale: f64) -> Rect {
        let layout = self.final_layout();
        let border_box = Rect::new(
            0.0,
            0.0,
            layout.size.width as f64 * scale,
            layout.size.height as f64 * scale,
        );
        let Some(style) = self.primary_styles() else {
            return border_box;
        };

        let mut ink = border_box;
        let effects = style.get_effects();
        for shadow in effects.box_shadow.0.iter().filter(|s| !s.inset) {
            // A blur reaches 2.5 standard deviations, which is at most the radius.
            let reach = (shadow.spread.px() + shadow.base.blur.px() * 2.5) as f64 * scale;
            let cast = border_box.inflate(reach.max(0.0), reach.max(0.0))
                + kurbo::Vec2::new(
                    shadow.base.horizontal.px() as f64 * scale,
                    shadow.base.vertical.px() as f64 * scale,
                );
            ink = ink.union(cast);
        }

        let outline = self.drawn_outline() * scale;
        if outline > 0.0 {
            ink = ink.union(border_box.inflate(outline, outline));
        }

        if let Some(element) = self.element_data() {
            let origin = kurbo::Vec2::new(
                (layout.border.left + layout.padding.left) as f64 * scale,
                (layout.border.top + layout.padding.top) as f64 * scale,
            );
            if let Some(text) = element.inline_layout_data.as_ref() {
                let layout = &text.layout;
                // Ascenders, accents and slanted strokes leave their line by
                // less than the tallest line's height.
                let lean = layout
                    .lines()
                    .map(|line| {
                        let m = line.metrics();
                        (m.content_block_max_coord - m.content_block_min_coord).max(m.line_height)
                    })
                    .fold(0.0f32, f32::max) as f64;
                let lines = Rect::new(
                    0.0,
                    text.block_offset as f64 * scale,
                    layout.full_width() as f64,
                    text.block_offset as f64 * scale + layout.height() as f64,
                );
                ink = ink.union(lines.inflate(lean, lean) + origin);
            }
            if let Some(item) = element.list_item_data.as_deref()
                && let crate::node::ListItemLayoutPosition::Outside(marker) = &item.position
            {
                let (width, height) = (marker.full_width() as f64, marker.height() as f64);
                let hang = Rect::new(-(width + 8.0 * scale), -height, 0.0, height * 2.0);
                ink = ink.union(hang + origin);
            }
        }

        let reach: f64 = effects
            .filter
            .0
            .iter()
            .map(|filter| match filter {
                Filter::Blur(radius) => radius.px() as f64 * 3.0,
                Filter::DropShadow(shadow) => {
                    shadow.blur.px() as f64 * 3.0
                        + (shadow.horizontal.px().abs()).max(shadow.vertical.px().abs()) as f64
                }
                _ => 0.0,
            })
            .sum();
        // The layout debug outline is a stroke centered on the border box.
        ink.inflate(reach * scale + 1.0, reach * scale + 1.0)
    }
}
