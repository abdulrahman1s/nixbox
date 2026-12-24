//! The tabs of the window.

pub mod activity;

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
