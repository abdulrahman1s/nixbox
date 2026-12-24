//! The window (GTK 4, libadwaita).

#![allow(dead_code, reason = "until the window is complete")]

pub mod app_row;
pub mod application;
mod chart;
pub mod dialogs;
pub mod highlight;
pub mod limits;
pub mod pages;
pub mod release_notes;
pub mod tasks;
pub mod usage_bar;
pub mod widgets;
pub mod window;

pub use app_row::*;
pub use application::*;
pub use highlight::*;
pub use limits::*;
pub use release_notes::*;
pub use tasks::*;
pub use usage_bar::*;
pub use widgets::*;
pub use window::*;
