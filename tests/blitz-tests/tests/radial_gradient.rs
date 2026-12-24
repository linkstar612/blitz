//! Radial gradients: sized in CSS px, and painted only where they show
//! (polyvox R-POJ.4).

use anyrender::recording::RenderCommand;
use anyrender::{Paint, PaintScene, Scene, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use kurbo::{Affine, Rect, Shape};
use std::sync::Arc;

/// The page is this wide and high, in CSS px.
const SIDE: u32 = 200;

/// Polyvox's Frutiger Aero sky (native.css `#theme-sky`), layer for layer.
const SKY: &str = "
    radial-gradient(circle 7px at 89.6% 14.2%, rgba(255,255,255,0.95) 0%, rgba(255,255,255,0) 100%),
    radial-gradient(circle 27px at 91% 16%, rgba(255,255,255,0.10) 0%, rgba(255,255,255,0.16) 82%, rgba(255,255,255,0.75) 93%, rgba(255,255,255,0.20) 97%, rgba(255,255,255,0) 100%),
    radial-gradient(circle 15px at 84% 31%, rgba(255,255,255,0.08) 0%, rgba(255,255,255,0.14) 78%, rgba(255,255,255,0.70) 92%, rgba(255,255,255,0) 100%),
    radial-gradient(ellipse 13% 5.5% at 21% 13%, rgba(255,255,255,0.95) 0%, rgba(255,255,255,0.65) 55%, rgba(255,255,255,0) 100%),
    radial-gradient(ellipse 38% 7% at 27% 83%, rgba(255,255,255,0.32) 0%, rgba(255,255,255,0) 100%),
    radial-gradient(ellipse 88% 34% at 18% 111%, #8ad957 0%, #63bd36 52%, #4aa52a 76%, rgba(74,165,42,0) 77%),
    radial-gradient(ellipse 82% 30% at 82% 113%, #74cb45 0%, #55b02f 58%, #3f9a22 79%, rgba(63,154,34,0) 80%),
    linear-gradient(180deg, #2a86de 0%, #4aa3ec 14%, #86c9f6 36%, #c4e6fc 58%, #e9f6ff 74%, #f6fbff 84%, #ffffff 100%)";

/// What the page paints, with its side in device px.
fn record(background: &str, scale: f32) -> (Scene, u32) {
    let side = (SIDE as f32 * scale) as u32;
    let html = format!(
        r#"<html><body style="margin:0"><div style="width:{SIDE}px; height:{SIDE}px; background: {background};"></div></body></html>"#
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(side, side, scale, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_time_origin();
    let mut scene = Scene::new();
    paint_scene(&mut scene, doc.as_mut(), scale as f64, side, side, 0, 0);
    (scene, side)
}

fn pixels(scene: &Scene, side: u32) -> Vec<u8> {
    render_to_buffer::<VelloCpuImageRenderer, _>(
        |target| target.append_scene(scene.clone(), Affine::IDENTITY),
        side,
        side,
    )
}

/// The boxes the gradients of `scene` are filled into, on the surface.
fn gradient_boxes(scene: &Scene) -> Vec<Rect> {
    let fills = scene.commands.iter().filter_map(|c| match c {
        RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Gradient(_)) => Some(fill),
        _ => None,
    });
    fills
        .map(|f| f.transform.transform_rect_bbox(f.shape.bounding_box()))
        .collect()
}

#[test]
fn a_radius_in_px_grows_with_the_screen() {
    // A disc with a hard edge, 40 CSS px around the middle.
    let disc = "radial-gradient(circle 40px at 100px 100px, #f00 0%, #f00 100%, rgba(255,0,0,0) 100%) #00f";
    for scale in [1.0_f32, 2.0, 3.0] {
        let (scene, side) = record(disc, scale);
        let buffer = pixels(&scene, side);
        let at = |x: f32, y: f32| {
            let i = ((y * scale) as usize * side as usize + (x * scale) as usize) * 4;
            [buffer[i], buffer[i + 1], buffer[i + 2]]
        };
        for (x, y) in [(136.5, 100.5), (100.5, 63.5), (63.5, 100.5), (100.5, 136.5)] {
            assert_eq!(at(x, y), [255, 0, 0], "inside at {x},{y}, scale {scale}");
        }
        for (x, y) in [(144.5, 100.5), (100.5, 55.5), (55.5, 100.5), (100.5, 144.5)] {
            assert_eq!(at(x, y), [0, 0, 255], "outside at {x},{y}, scale {scale}");
        }
    }
}

#[test]
fn a_sky_of_glows_is_painted_where_they_show_and_looks_the_same() {
    for scale in [1.0_f32, 3.0] {
        let (scene, side) = record(SKY, scale);
        let page = f64::from(side) * f64::from(side);
        let boxes = gradient_boxes(&scene);
        assert_eq!(boxes.len(), 8);
        let painted: f64 = boxes.iter().map(|b| b.area()).sum();
        assert!(
            painted < 2.0 * page,
            "{:.2} pages painted for one sky",
            painted / page
        );

        // The same page with every glow filled into its whole box, as it was.
        let mut whole = scene.clone();
        for command in &mut whole.commands {
            if let RenderCommand::Fill(fill) = command {
                if matches!(fill.brush, Paint::Gradient(_)) {
                    let all = Rect::new(0.0, 0.0, f64::from(side), f64::from(side));
                    fill.shape = fill.transform.inverse() * all.to_path(0.1);
                }
            }
        }
        assert!(gradient_boxes(&whole).iter().map(|b| b.area()).sum::<f64>() > 7.9 * page);
        let (now, was) = (pixels(&scene, side), pixels(&whole, side));
        let wrong = now.iter().zip(&was).filter(|(a, b)| a != b).count();
        assert_eq!(wrong, 0, "bytes that differ at scale {scale}");
    }
}

#[test]
fn a_gradient_that_shows_to_its_edge_fills_its_box() {
    for background in [
        "radial-gradient(circle 20px at 50% 50%, #f00 0%, #00f 100%)",
        "repeating-radial-gradient(circle 20px at 50% 50%, #f00 0%, rgba(0,0,255,0) 100%)",
    ] {
        let (scene, side) = record(background, 1.0);
        let boxes = gradient_boxes(&scene);
        assert_eq!(boxes.len(), 1, "{background}");
        let page = f64::from(side) * f64::from(side);
        assert!((boxes[0].area() - page).abs() < 1.0, "{background}");
    }
}
