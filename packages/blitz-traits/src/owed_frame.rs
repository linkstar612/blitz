//! A frame the window renderer gave up (polyvox R-POJ.6).
//!
//! `WindowRenderer::render` may skip a frame, because the GPU is still busy
//! with the last one or the surface is changing size, and it has no way to say
//! so. The shell then takes the change for painted, and it stays unseen until
//! something else asks for a frame: a tap that shows its result at the next
//! tap. An embedder whose renderer can tell connects that to [`note`]; the
//! shell looks with [`take`] once `render` is back, and asks again.
//!
//! Both run on the thread that paints, one window at a time.

use std::sync::atomic::{AtomicBool, Ordering};

static OWED: AtomicBool = AtomicBool::new(false);

/// The frame being rendered will not show.
pub fn note() {
    OWED.store(true, Ordering::Relaxed);
}

/// Whether the frame just rendered was given up. Clears it.
pub fn take() -> bool {
    OWED.swap(false, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_frame_given_up_is_owed_once() {
        assert!(!super::take());
        super::note();
        super::note();
        assert!(super::take());
        assert!(!super::take());
    }
}
