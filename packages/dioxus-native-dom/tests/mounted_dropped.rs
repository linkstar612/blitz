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

use std::{cell::Cell, rc::Rc};

use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::shell::{ColorScheme, Viewport};
use dioxus::prelude::*;
use dioxus_native_dom::DioxusDocument;

/// Which template the app draws. The test moves it to 1; each `Bump` moves it
/// on while it renders, so one poll renders the app three times.
static STAGE: GlobalSignal<u32> = Signal::global(|| 0);

/// Times the `mounted` handler ran, on this test's thread.
thread_local! {
    static MOUNTED: Cell<u32> = const { Cell::new(0) };
}

fn app() -> Element {
    match STAGE() {
        0 => rsx! { main { "idle" } },
        // The element whose `mounted` event is queued, inside a subtree the
        // next stage replaces.
        1 => rsx! {
            div {
                Bump {}
                div { onmounted: move |_| MOUNTED.with(|m| m.set(m.get() + 1)), "mounted" }
            }
        },
        // Replaces stage 1's subtree. Dioxus creates the new nodes before it
        // frees the old ids, so nothing is reused yet.
        2 => rsx! {
            p {
                Bump {}
                "replaced"
            }
        },
        // The first id this claims is stage 1's root, freed last: the writer
        // drops the detached stage 1 subtree, the queued element with it.
        _ => rsx! {
            section { "reused" }
        },
    }
}

/// Moves the stage on from inside a render, so the app is dirty again within
/// the same batch.
#[component]
fn Bump() -> Element {
    let once = use_hook(|| Rc::new(Cell::new(false)));
    if !once.replace(true) {
        *STAGE.write() += 1;
    }
    rsx! { i {} }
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
    doc.inner_mut().resolve(0.0);

    doc.vdom.in_runtime(|| *STAGE.write() = 1);
    doc.poll(None);
    doc.inner_mut().resolve(0.0);

    let stage = doc.vdom.in_runtime(|| *STAGE.peek());
    assert_eq!(stage, 3, "the poll did not render all three stages in one batch");
    let inner = doc.inner();
    assert!(
        inner.query_selector("section").ok().flatten().is_some(),
        "the last stage is not drawn"
    );
    assert!(
        inner.query_selector("div").ok().flatten().is_none(),
        "stage 1's subtree is still in the document"
    );
    drop(inner);
    assert_eq!(
        MOUNTED.with(Cell::get),
        0,
        "a mounted event fired for an element that was never on screen"
    );
}
