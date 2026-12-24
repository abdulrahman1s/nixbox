//! Work that must not hold up the window.

use std::panic::{AssertUnwindSafe, catch_unwind};

use gtk::glib;

use crate::structures::{Emit, Event};
use crate::utils::{Error, Result};

/// Run `work` on a thread, then `then` with its result on the main thread.
pub fn run_in_background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
    then: impl FnOnce(Result<T>) + 'static,
) {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(Error::new("Something went wrong inside Nixbox")));
        let _ = sender.send_blocking(result);
    });
    glib::spawn_future_local(async move {
        if let Ok(result) = receiver.recv().await {
            then(result);
        }
    });
}

/// An `Emit` for a worker thread whose events reach `show` on the main thread.
pub fn events_to(show: impl Fn(Event) + 'static) -> Emit {
    let (sender, receiver) = async_channel::unbounded();
    glib::spawn_future_local(async move {
        while let Ok(event) = receiver.recv().await {
            show(event);
        }
    });
    std::sync::Arc::new(move |event| {
        let _ = sender.send_blocking(event);
    })
}
