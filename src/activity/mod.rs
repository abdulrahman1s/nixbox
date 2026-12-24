//! A history of what apps use, for the user alone.
//!
//! `store` keeps it. `recorder` is the background service that writes it, with
//! one file for each thing it looks at.

mod devices;
pub mod figures;
pub mod names;
mod presence;
pub mod recorder;
pub mod report;
mod space;
pub mod store;
mod units;
mod windows;

/// How to turn it on.
pub const HINT: &str = "nothing is recorded; set programs.nixbox.activity.enable = true in your NixOS configuration";
