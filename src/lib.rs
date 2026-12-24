//! An app store for a NixOS configuration.

#![cfg_attr(not(feature = "app"), allow(dead_code, reason = "the window and the command line use the rest"))]

mod apps;
mod config;
mod util;

pub use apps::pin;

#[cfg(feature = "app")]
mod ai;
#[cfg(feature = "app")]
mod changes;
#[cfg(feature = "app")]
mod nix;
