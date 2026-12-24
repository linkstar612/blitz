//! How long ago the input event being handled happened (polyvox R-PMQ.11).
//!
//! A shell hands an event on when it gets to it. After a slow frame a phone hands over every
//! touch of that frame within a millisecond, so the time of handling says nothing about how fast
//! the finger went. A shell that knows when the system took an event sets its age here before it
//! hands the event on. One that does not leaves it at zero.

use std::cell::Cell;
use std::time::Duration;

thread_local! {
    static AGE: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Sets the age of the events handed on next on this thread. It stands until the next call.
pub fn set_age(age: Duration) {
    AGE.set(age);
}

/// The age of the event being handled.
pub fn age() -> Duration {
    AGE.get()
}
