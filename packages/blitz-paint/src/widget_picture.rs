//! A widget's recorded picture, replayed strip by strip (polyvox R-POM.11).
//!
//! A frame that only scrolled paints the strip that came in. Elements outside
//! of it are skipped by their ink, but a widget is one element, and all of its
//! commands used to be replayed for each strip. A list of lines drawn by one
//! widget, several screens tall, paid for every line it holds that way.

use std::sync::Arc;

use anyrender::recording::{GlyphRunCommand, RenderCommand};
use anyrender::{PaintScene, Scene};
use blitz_dom::node::WidgetPicture;
use kurbo::{Affine, Rect, Shape as _};
use skrifa::raw::{FontRef, TableProvider as _};

/// More than antialiasing and hinting move an edge by, in device pixels.
const EDGE: f64 = 2.0;
/// What a glyph may reach past its font's own box, in ems: bold instances of a
/// variable font, emoji pictures.
const PAST_THE_BOX: f64 = 0.25;

/// `scene` with the place of each of its commands.
pub(crate) fn record(scene: Scene) -> Arc<WidgetPicture> {
    let mut boxes = FontBoxes::default();
    // A filter draws next to what it is given: a blur outside of the strip
    // shows inside of it.
    let filters = scene.commands.iter().any(|c| {
        matches!(c, RenderCommand::PushLayer(l) if l.filter.is_some() || l.backdrop_filter.is_some())
    });
    let place = |c: &RenderCommand| {
        if filters { None } else { ink(c, &mut boxes) }
    };
    let bounds = scene.commands.iter().map(place).collect();
    Arc::new(WidgetPicture { scene, bounds })
}

/// Paints the commands of `picture` that touch `shown`, device pixels of the
/// surface, with the widget's origin at `at`.
pub(crate) fn replay(
    picture: &WidgetPicture,
    scene: &mut impl PaintScene,
    at: Affine,
    shown: Rect,
) {
    let touches = |bounds: &Option<Rect>| {
        bounds.is_none_or(|b| {
            let b = at.transform_rect_bbox(b).inflate(EDGE, EDGE);
            b.x0 < shown.x1 && b.x1 > shown.x0 && b.y0 < shown.y1 && b.y1 > shown.y0
        })
    };
    let commands = picture.scene.commands.iter().zip(&picture.bounds);
    let commands = commands
        .filter(|(_, bounds)| touches(bounds))
        .map(|(command, _)| command.clone())
        .collect();
    scene.append_scene(
        Scene {
            tolerance: picture.scene.tolerance,
            commands,
        },
        at,
    );
}

/// Where `command` draws. `None`: replay it always. A layer decides how the
/// commands after it are drawn, and a shadow is rare enough not to measure.
fn ink(command: &RenderCommand, boxes: &mut FontBoxes) -> Option<Rect> {
    let ink = match command {
        RenderCommand::Fill(c) => c.transform.transform_rect_bbox(c.shape.bounding_box()),
        RenderCommand::Stroke(c) => {
            let out = c.style.width * c.style.miter_limit.max(1.5);
            let shape = c.shape.bounding_box().inflate(out, out);
            c.transform.transform_rect_bbox(shape)
        }
        RenderCommand::GlyphRun(run) => return run_ink(run, boxes),
        _ => return None,
    };
    ink.is_finite().then_some(ink)
}

/// The box around a run: every glyph's origin, and around it the box that holds
/// any glyph of the font.
fn run_ink(run: &GlyphRunCommand, boxes: &mut FontBoxes) -> Option<Rect> {
    let mut at = run.glyphs.iter().map(|g| (f64::from(g.x), f64::from(g.y)));
    let (x, y) = at.next()?;
    let origins = at.fold(Rect::new(x, y, x, y), |r, (x, y)| {
        Rect::new(r.x0.min(x), r.y0.min(y), r.x1.max(x), r.y1.max(y))
    });
    let em = f64::from(run.font_size);
    let glyph = Affine::scale(em).transform_rect_bbox(boxes.of(run)?);
    let glyph = run
        .glyph_transform
        .map_or(glyph, |t| t.transform_rect_bbox(glyph));
    let (bold_x, bold_y) = (run.embolden.x.abs(), run.embolden.y.abs());
    let ink = Rect::new(
        origins.x0 + glyph.x0 - bold_x,
        origins.y0 + glyph.y0 - bold_y,
        origins.x1 + glyph.x1 + bold_x,
        origins.y1 + glyph.y1 + bold_y,
    );
    let ink = run.transform.transform_rect_bbox(ink);
    ink.is_finite().then_some(ink)
}

/// The fonts of one picture. A list has hundreds of runs in a handful of them.
#[derive(Default)]
struct FontBoxes(Vec<((u64, u32), Option<Rect>)>);

impl FontBoxes {
    /// The box around any glyph of the run's font at one pixel per em, y down.
    fn of(&mut self, run: &GlyphRunCommand) -> Option<Rect> {
        let font = &run.font_data;
        let key = (font.data.id(), font.index);
        if let Some((_, known)) = self.0.iter().find(|(k, _)| *k == key) {
            return *known;
        }
        let found = font_box(font.data.as_ref(), font.index);
        self.0.push((key, found));
        found
    }
}

fn font_box(data: &[u8], index: u32) -> Option<Rect> {
    let font = FontRef::from_index(data, index).ok()?;
    let head = font.head().ok()?;
    let em = f64::from(head.units_per_em());
    if em <= 0.0 {
        return None;
    }
    let at = |units: i16| f64::from(units) / em;
    let own = Rect::new(
        at(head.x_min()),
        -at(head.y_max()),
        at(head.x_max()),
        -at(head.y_min()),
    );
    // Some fonts leave the box empty or too small for their pictures.
    let any = Rect::new(0.0, -1.0, 1.0, 0.25);
    Some(own.union(any).inflate(PAST_THE_BOX, PAST_THE_BOX))
}
