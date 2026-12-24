pub mod pin;
#[cfg(feature = "app")]
pub mod record;

#[cfg(feature = "app")]
mod activity;
#[cfg(feature = "app")]
mod apps;
#[cfg(feature = "app")]
mod args;
#[cfg(feature = "app")]
mod permissions;
#[cfg(feature = "app")]
mod run;
#[cfg(feature = "app")]
mod system;
#[cfg(feature = "app")]
mod terminal;

#[cfg(feature = "app")]
pub use run::run;
