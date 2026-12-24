//! The tabs of the window.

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

pub use clean::CleanPage;
pub use discover::DiscoverPage;
pub use generations::GenerationsPage;
pub use permissions::PermissionsPage;
pub use security::SecurityPage;
pub use sizes::SizesPage;

/// What the window asks of every tab.
pub trait Page {
    fn widget(&self) -> gtk::Widget;

    /// Whether it has something to show.
    fn loaded(&self) -> bool {
        true
    }

    /// Read everything again; what is there stays visible meanwhile.
    fn refresh(&self);

    /// Something else runs, so nothing can be started here.
    fn set_busy(&self, _busy: bool) {}

    /// There is little room.
    fn set_narrow(&self, _narrow: bool) {}
}
