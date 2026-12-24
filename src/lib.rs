//! An app store for a NixOS configuration.

pub mod http;
pub mod json;
pub mod pin;
pub mod process;
pub mod settings;
pub mod sources;
#[cfg_attr(not(feature = "app"), allow(dead_code, reason = "the window and the command line use the rest"))]
mod text;

#[cfg(feature = "app")]
pub mod commands;
#[cfg(feature = "app")]
pub mod database;
#[cfg(feature = "app")]
mod download;
#[cfg(feature = "app")]
mod history;
#[cfg(feature = "app")]
mod nixcache;

#[cfg(feature = "app")]
pub mod recorder;
#[cfg(feature = "app")]
pub mod structures;
#[cfg(feature = "app")]
pub mod ui;
#[cfg(feature = "app")]
pub mod utils;

#[cfg(feature = "app")]
mod waiting {
    use std::sync::{Condvar, Mutex, MutexGuard};
    use std::time::Duration;

    /// Lock. A thread that panicked while it held the lock has been reported
    /// already, and the plain data behind our locks stays usable.
    pub fn hold<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
        what.lock().unwrap_or_else(|broken| broken.into_inner())
    }

    pub fn hold_while<'a, T>(changed: &Condvar, held: MutexGuard<'a, T>, condition: impl FnMut(&mut T) -> bool) -> MutexGuard<'a, T> {
        changed.wait_while(held, condition).unwrap_or_else(|broken| broken.into_inner())
    }

    /// The same, but not for longer than `time`.
    pub fn hold_until<'a, T>(changed: &Condvar, held: MutexGuard<'a, T>, time: Duration, condition: impl FnMut(&mut T) -> bool) -> MutexGuard<'a, T> {
        changed.wait_timeout_while(held, time, condition).unwrap_or_else(|broken| broken.into_inner()).0
    }
}
#[cfg(feature = "app")]
use waiting::{hold, hold_until, hold_while};
