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
mod ai;
#[cfg(feature = "app")]
mod cache;
#[cfg(feature = "app")]
mod change;
#[cfg(feature = "app")]
mod cleanup;
#[cfg(feature = "app")]
mod download;
#[cfg(feature = "app")]
mod engine;
#[cfg(feature = "app")]
mod generations;
#[cfg(feature = "app")]
mod github;
#[cfg(feature = "app")]
mod history;
#[cfg(feature = "app")]
mod nixcache;
#[cfg(feature = "app")]
mod origins;
#[cfg(feature = "app")]
mod planning;
#[cfg(feature = "app")]
mod remove;
#[cfg(feature = "app")]
mod sizes;
#[cfg(feature = "app")]
mod system;
#[cfg(feature = "app")]
mod undo;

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
