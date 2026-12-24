//! Small helpers that know nothing about apps.

pub mod http;
pub mod json;
pub mod process;
pub mod text;

#[cfg(feature = "app")]
pub mod cache;
#[cfg(feature = "app")]
pub mod files;
#[cfg(feature = "app")]
pub mod locks;
#[cfg(feature = "app")]
pub mod running;
