//! The tabs of the window.

use std::any::Any;

mod clean;
mod cleaning;
mod colors;
mod discover;
mod generations;
mod open;
mod parts;
mod permissions;
mod security;
mod sizes;
mod system;

pub use clean::CleanPage;
pub use discover::DiscoverPage;
pub use generations::GenerationsPage;
pub use permissions::PermissionsPage;
pub use security::SecurityPage;
pub use sizes::SizesPage;
pub use system::SystemPage;

/// What the window asks of every tab. `Window::page` finds one by its type.
pub trait Page: Any {
    fn widget(&self) -> gtk::Widget;

    /// Whether it has something to show. Those of the maintenance tab that have
    /// not are opened soon after the start.
    fn loaded(&self) -> bool {
        true
    }

    /// Read everything again; what is there stays visible meanwhile.
    fn refresh(&self);

    /// It was chosen, or gets ready before that.
    fn open(&self) {
        self.refresh();
    }

    /// Something else runs, so nothing can be started here.
    fn set_busy(&self, _busy: bool) {}

    /// There is little room.
    fn set_narrow(&self, _narrow: bool) {}

    /// Several times a second while an `Updater` runs, also one of others.
    fn pulse(&self) {}

    /// What runs was told to stop.
    fn cancelling(&self) {}

    /// An app was added, changed or removed; `shown`: this is the visible page.
    fn apps_changed(&self, _shown: bool) {}

    /// Which updates there are, of apps or of the system, was read again.
    fn updates_changed(&self) {}

    /// Something here should not wait: its tab gets a dot.
    fn needs_attention(&self) -> bool {
        false
    }
}
