//! A widget and the scroller around it (polyvox R-POM.11): a list drawn by one
//! widget stays at its end, or at the line being read, in the frame that shows
//! its new lines.

use std::cell::Cell;
use std::rc::Rc;

use anyrender::Scene;
use blitz_dom::{NodeId, Widget, WidgetScroll, qual_name};
use blitz_paint::paint_scene;
use blitz_test_harness::Harness;
use kurbo::Rect;

#[derive(Clone, Default)]
struct Lines {
    scroll: Rc<Cell<Option<WidgetScroll>>>,
    port: Rc<Cell<Option<Rect>>>,
}

impl Widget for Lines {
    fn set_scrollport(&mut self, port: Option<Rect>) {
        self.port.set(port);
    }

    fn scroll_with_layout(&mut self) -> Option<WidgetScroll> {
        match self.scroll.get() {
            Some(WidgetScroll::By(_)) => self.scroll.take(),
            other => other,
        }
    }
}

/// A scroller 100 px high around `height` px of lines.
struct List {
    page: Harness,
    lines: Lines,
    scroller: NodeId,
}

impl List {
    fn new(height: u32) -> Self {
        let mut page = Harness::from_html(&format!(
            "<!doctype html><style>
             html, body {{ margin: 0 }}
             #s {{ width: 300px; height: 100px; overflow-y: auto; border: 3px solid black }}
             #all {{ position: relative; height: {height}px }}
             #w {{ position: absolute; top: 40px; left: 10px; width: 200px; height: 30px;
                   padding: 5px }}
             </style>
             <div id='s'><div id='all'><object id='w'></object></div></div>"
        ));
        let lines = Lines::default();
        let widget = page.node("#w");
        let shown = Box::new(lines.clone());
        page.base_mut().set_custom_widget(widget, shown);
        page.pump();
        let scroller = page.node("#s");
        Self {
            page,
            lines,
            scroller,
        }
    }

    fn style(&mut self, selector: &str, css: &str) {
        let node = self.page.node(selector);
        let mut doc = self.page.base_mut();
        doc.mutate().set_attribute(node, qual_name!("style"), css);
    }

    /// The next frame, with another style on one element.
    fn frame(&mut self, selector: &str, css: &str) {
        self.style(selector, css);
        self.page.pump();
    }

    fn scroll(&mut self, by: f64) {
        let scroller = self.scroller;
        self.page.base_mut().scroll_node_by(scroller, 0.0, -by);
    }

    fn at(&self) -> f64 {
        let doc = self.page.base();
        doc.get_node(self.scroller).unwrap().scroll_offset().y
    }

    fn end(&self) -> f64 {
        let doc = self.page.base();
        let node = doc.get_node(self.scroller).unwrap();
        f64::from(node.final_layout().scroll_height())
    }
}

#[test]
fn a_list_stays_at_its_end_in_the_same_frame() {
    let mut list = List::new(400);
    list.lines.scroll.set(Some(WidgetScroll::KeepEnd));
    // At its top it is not at its end, and nobody pulls it there.
    list.frame("#all", "height: 500px");
    assert_eq!(list.at(), 0.0);
    list.scroll(10_000.0);
    assert_eq!(list.at(), 400.0);

    // A new line, a box that a keyboard makes smaller, and lines that go.
    list.frame("#all", "height: 590px");
    assert_eq!(list.at(), 490.0);
    list.frame("#s", "height: 60px");
    assert_eq!((list.at(), list.end()), (530.0, 530.0));
    list.frame("#all", "height: 300px");
    assert_eq!((list.at(), list.end()), (240.0, 240.0));

    // A finger that starts slowly gets away, also while lines come in.
    for step in 1..=3 {
        list.scroll(-0.7);
        list.frame("#all", &format!("height: {}px", 300 + step));
    }
    let left = list.end() - list.at();
    assert!((2.0..4.0).contains(&left), "{left} px from the end");
    let reads = list.at();
    list.frame("#all", "height: 420px");
    assert_eq!(list.at(), reads);

    // Back at the end it is held again, until the widget lets go.
    list.scroll(10_000.0);
    list.frame("#all", "height: 500px");
    assert_eq!(list.at(), 440.0);
    list.lines.scroll.set(None);
    list.frame("#all", "height: 560px");
    assert_eq!(list.at(), 440.0);
}

#[test]
fn a_list_starts_at_its_end() {
    let mut list = List::new(80);
    list.lines.scroll.set(Some(WidgetScroll::KeepEnd));
    list.frame("#all", "height: 400px");
    assert_eq!(list.at(), 300.0);
}

#[test]
fn lines_that_come_in_above_leave_the_reader_at_their_line() {
    let mut list = List::new(1000);
    list.scroll(300.0);
    list.lines.scroll.set(Some(WidgetScroll::By(250.0)));
    list.frame("#all", "height: 1250px");
    assert_eq!(list.at(), 550.0);
    list.page.pump();
    assert_eq!(list.at(), 550.0);

    list.lines.scroll.set(Some(WidgetScroll::By(5_000.0)));
    list.page.pump();
    assert_eq!((list.at(), list.end()), (1150.0, 1150.0));
    list.lines.scroll.set(Some(WidgetScroll::By(f64::NAN)));
    list.page.pump();
    assert_eq!(list.at(), 1150.0);
}

/// A flick through lines that come in above goes as far as without them.
#[test]
fn a_fling_goes_on_over_lines_that_come_in_above() {
    let rests_at = |more: f64| {
        let mut list = List::new(20_000);
        list.scroll(10_000.0);
        let mut y = 5.0;
        list.page.touch_down(1, 100.0, y);
        for _ in 0..5 {
            list.page.tick(0.016);
            y += 24.0;
            list.page.touch_move(1, 100.0, y);
        }
        list.page.touch_up(1, 100.0, y);
        for frame in 0..200 {
            if frame == 5 {
                list.lines.scroll.set(Some(WidgetScroll::By(more)));
                list.style("#all", &format!("height: {}px", 20_000.0 + more));
            }
            list.page.tick(0.016);
        }
        list.at()
    };
    let alone = rests_at(0.0);
    assert!((9_000.0..9_700.0).contains(&alone), "it went to {alone}");
    let with_lines = rests_at(700.0);
    assert!((with_lines - alone - 700.0).abs() < 1.0, "{with_lines}");
}

#[test]
fn a_widget_is_told_where_its_scroller_shows() {
    let told = |list: &mut List| {
        let mut doc = list.page.base_mut();
        paint_scene(&mut Scene::new(), &mut doc, 1.0, 400, 300, 0, 0);
        drop(doc);
        list.lines.port.get()
    };
    // The corner of what it draws is 15 px from the left of the lines and 45
    // px from their top.
    let mut list = List::new(1000);
    let port = told(&mut list);
    assert_eq!(port, Some(Rect::new(-15.0, -45.0, 285.0, 55.0)));
    list.scroll(100.0);
    list.page.pump();
    let port = told(&mut list);
    assert_eq!(port, Some(Rect::new(-15.0, 55.0, 285.0, 155.0)));

    // The window is no scroller of it.
    list.frame("#s", "overflow-y: visible");
    assert_eq!(told(&mut list), None);
}
