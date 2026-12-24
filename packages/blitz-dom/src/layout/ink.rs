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
    /// How far past its border box this box draws its outline, in CSS pixels:
    /// its width and `outline-offset`, which may put it inside. `None` when it
    /// draws none. One that was never set still has a width, `medium`, and only
    /// its style says so.
    pub fn outline_reach(&self) -> Option<f64> {
        let style = self.primary_styles()?;
        let outline = style.get_outline();
        match outline.outline_style {
            OutlineStyle::Auto
            | OutlineStyle::BorderStyle(BorderStyle::None | BorderStyle::Hidden) => None,
            OutlineStyle::BorderStyle(_) => {
                let width = outline.outline_width.0.to_f64_px();
                (width > 0.0).then(|| width + outline.outline_offset.to_f64_px())
            }
        }
    }

    /// How far the shadows of the text laid out in this box reach past its
    /// glyphs, in CSS pixels. An inline child may have a shadow of its own.
    pub fn text_shadow_reach(&self) -> f64 {
        let Some(text) = self
            .element_data()
            .and_then(|el| el.inline_layout_data.as_ref())
        else {
            return 0.0;
        };
        let styles = text.layout.styles().iter();
        styles
            .filter_map(|style| self.tree().get(style.brush.id)?.primary_styles())
            .flat_map(|style| {
                let shadows = style.get_inherited_text().text_shadow.0.iter();
                let reach = shadows.map(|shadow| {
                    // Three standard deviations, and one is half the blur radius.
                    let away = shadow.horizontal.px().abs().max(shadow.vertical.px().abs());
                    f64::from(away + shadow.blur.px() * 1.5)
                });
                reach.reduce(f64::max)
            })
            .fold(0.0, f64::max)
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

        if let Some(reach) = self.outline_reach().filter(|reach| *reach > 0.0) {
            ink = ink.union(border_box.inflate(reach * scale, reach * scale));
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
                    .fold(0.0f32, f32::max) as f64
                    + self.text_shadow_reach() * scale;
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
                // It hangs outside the border box, on the first line of the text.
                let (width, height) = (marker.full_width() as f64, marker.height() as f64);
                let first = element.inline_layout_data.as_ref();
                let first = first.map_or(0.0, |text| text.block_offset as f64 * scale);
                let hang = Rect::new(
                    -(width + 8.0 * scale),
                    origin.y + first - height,
                    origin.x,
                    origin.y + first + height * 2.0,
                );
                ink = ink.union(hang);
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
