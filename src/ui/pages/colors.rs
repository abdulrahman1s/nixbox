//! Colours of what is drawn here instead of by the theme.

use gtk::gdk;

/// One fixed order that neighbours stay distinguishable in, also for
/// colour-blind readers. Everything after the eighth is grey.
const LIGHT: [&str; 8] = [
    "#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac", "#008a17", "#6a4ce2", "#ec4647",
];
const DARK: [&str; 8] = [
    "#338ced", "#e76624", "#00a888", "#d28e05", "#e24d8b", "#0aac23", "#9887ef", "#eb6263",
];
const GREY: &str = "#8a8a8a";

/// A place in that order, None for grey.
pub type Slot = Option<usize>;

pub const SLOTS: usize = DARK.len();

pub fn is_dark() -> bool {
    adw::StyleManager::default().is_dark()
}

pub fn color(text: &str) -> gdk::RGBA {
    gdk::RGBA::parse(text).unwrap_or(gdk::RGBA::BLACK)
}

/// The colour, faded towards the background for the outer rings.
pub fn slot_color(slot: Slot, fade: f32) -> gdk::RGBA {
    let (names, back) = if is_dark() { (DARK, 0.1) } else { (LIGHT, 1.0) };
    let color = color(
        slot.and_then(|slot| names.get(slot).copied())
            .unwrap_or(GREY),
    );
    let mix = |part: f32| part * (1.0 - fade) + back * fade;
    gdk::RGBA::new(
        mix(color.red()),
        mix(color.green()),
        mix(color.blue()),
        color.alpha(),
    )
}
