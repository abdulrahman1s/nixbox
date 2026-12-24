//! The apps: where they come from, and what is known about them.

pub mod app;
pub mod pin;
pub mod registry;
pub mod release;
pub mod version;

#[cfg(feature = "app")]
pub mod origins;
#[cfg(feature = "app")]
pub mod sizes;
