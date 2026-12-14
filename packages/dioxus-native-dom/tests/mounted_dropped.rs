//! A `mounted` event queued for an element that the same batch removed and
//! dropped (polyvox R-ORX.1).
//!
//! The writer queues an element id for its `mounted` event and resolves the
//! queue after the batch. Since R-OQP.1 it drops a detached subtree once the
//! subtree root's id is reused, and clears the mapping of every dropped node.
//! A batch that mounted an element, then replaced the subtree holding it, then
//! reused the subtree root's id left the queued id with no mapping, and the
//! flush unwrapped it: the native Speaker Identity page closed the app on its
//! second open ("called `Option::unwrap()` on a `None` value",
//! `mutation_writer.rs:43`).
//!
//! A write made while a scope renders reaches the scheduler as a message, and
//! `render_immediate` drains messages only after it polls a task. A busy app
//! always has a task awake, so one batch can render a scope several times; a
//! task deeper than the stages, waking itself, stands in for that here.

use std::{
    cell::Cell,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus_html::{elements::prelude::*, extensions::*, html};
use dioxus_native_dom::DioxusDocument;
use dioxus_signals::{GlobalSignal, ReadableExt as _, Signal};
use dioxus_vdom::{Element, VirtualDom, spawn, use_hook};
use dioxus_vdom_macro::{component, rsx};

/// Which template [`Stages`] draws. The test moves it to 1; each [`Bump`]
/// moves it on while it renders.
static STAGE: GlobalSignal<u32> = Signal::global(|| 0);

// Times the `mounted` handler ran, on this test's thread.
thread_local! {
    static MOUNTED: Cell<u32> = const { Cell::new(0) };
}

fn app() -> Element {
    rsx! {
        Stages {}
        Holder {}
    }
}

#[component]
fn Stages() -> Element {
    match STAGE() {
        0 => rsx! { main { class: "stage0", "idle" } },
        // The element whose `mounted` event is queued, inside a subtree the
        // next stage replaces.
        1 => rsx! {
            div { class: "stage1",
                Bump {}
                div { onmounted: move |_| MOUNTED.with(|m| m.set(m.get() + 1)), "mounted" }
            }
        },
        // Replaces stage 1's subtree. Dioxus creates the new nodes before it
        // frees the old ids, so nothing is reused yet.
        2 => rsx! {
            p { class: "stage2",
                Bump {}
                "replaced"
            }
        },
        // The first id this claims is stage 1's root, freed last: the writer
        // drops the detached stage 1 subtree, the queued element with it.
        _ => rsx! {
            section { class: "stage3", "reused" }
        },
    }
}

/// Moves the stage on from inside a render.
#[component]
fn Bump() -> Element {
    let once = use_hook(|| Rc::new(Cell::new(false)));
    if !once.replace(true) {
        *STAGE.write() += 1;
    }
    rsx! { i {} }
}

#[component]
fn Holder() -> Element {
    rsx! { Ticker {} }
}

/// A task two scopes below [`Stages`] that wakes itself a few times, so the
/// render loop drains the scheduler between the stages' renders.
#[component]
fn Ticker() -> Element {
    use_hook(|| {
        spawn(async {
            for _ in 0..16 {
                YieldNow(false).await;
            }
        })
    });
    rsx! { span {} }
}

/// Pending once, waking itself: the task is polled again in the same batch.
struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

#[test]
fn a_mounted_element_dropped_in_its_own_batch_does_not_panic() {
    let mut doc = DioxusDocument::new(
        VirtualDom::new(app),
        DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    );
    doc.initial_build();
    doc.inner_mut().resolve_at_frame_time();

    // The ticker spawned at the build is first polled in this batch.
    doc.vdom.in_runtime(|| *STAGE.write() = 1);
    doc.poll(None);
    doc.inner_mut().resolve_at_frame_time();

    let stage = doc.vdom.in_runtime(|| *STAGE.peek());
    assert_eq!(
        stage, 3,
        "the poll did not render all three stages in one batch"
    );
    let inner = doc.inner();
    assert!(
        inner.query_selector(".stage3").ok().flatten().is_some(),
        "the last stage is not drawn"
    );
    assert!(
        inner
            .query_selector(".stage0, .stage1, .stage2")
            .ok()
            .flatten()
            .is_none(),
        "an earlier stage is still in the document"
    );
    drop(inner);
    assert_eq!(
        MOUNTED.with(Cell::get),
        0,
        "a mounted event fired for an element no layout ever saw"
    );
}
