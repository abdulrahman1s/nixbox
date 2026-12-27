//! An app store for a NixOS configuration.

#![cfg_attr(
    not(feature = "app"),
    allow(dead_code, reason = "the window and the command line use the rest")
)]

pub mod commands;
mod config;
pub mod handoff;
mod nix;
mod sources;
mod structures;
mod utils;

#[cfg(feature = "app")]
mod ai;
#[cfg(feature = "app")]
mod changes;
#[cfg(feature = "app")]
pub mod database;
#[cfg(feature = "app")]
pub mod recorder;
#[cfg(feature = "app")]
pub mod tools;
#[cfg(feature = "app")]
mod ui;
