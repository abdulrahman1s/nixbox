//! The window (GTK 4, libadwaita).

#![allow(dead_code, reason = "until the window is complete")]

mod chart;
pub mod dialogs;
pub mod pages;
pub mod tasks;
pub mod widgets;
pub mod window;

pub use tasks::*;
pub use widgets::*;
pub use window::*;
