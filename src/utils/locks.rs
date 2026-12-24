//! Locks and waiting.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Lock. A thread that panicked while it held the lock has been reported
/// already, and the plain data behind our locks stays usable.
pub fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|broken| broken.into_inner())
}

pub fn wait_while<'a, T>(
    changed: &Condvar,
    held: MutexGuard<'a, T>,
    condition: impl FnMut(&mut T) -> bool,
) -> MutexGuard<'a, T> {
    changed
        .wait_while(held, condition)
        .unwrap_or_else(|broken| broken.into_inner())
}

/// The same, but not for longer than `time`.
pub fn wait_timeout<'a, T>(
    changed: &Condvar,
    held: MutexGuard<'a, T>,
    time: Duration,
    condition: impl FnMut(&mut T) -> bool,
) -> MutexGuard<'a, T> {
    changed
        .wait_timeout_while(held, time, condition)
        .unwrap_or_else(|broken| broken.into_inner())
        .0
}
