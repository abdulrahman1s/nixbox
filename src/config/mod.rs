#[cfg(feature = "app")]
pub mod choices;
#[cfg(feature = "app")]
pub mod paths;
pub mod registry;
pub mod settings;

pub use settings::*;
