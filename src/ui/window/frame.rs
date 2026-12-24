//! What is around the tabs: buttons, banner, tabs at the bottom, usage.

use adw::prelude::*;

use super::Window;
use crate::ui::dialogs::HistoryDialog;
use crate::ui::{Limits, icon_button};

pub(super) struct Frame {
    pub(super) toasts: adw::ToastOverlay,
    pub(super) header: adw::HeaderBar,
    /// An update keeps this program running, also after a rebuild replaced it.
    pub(super) newer: adw::Banner,
    pub(super) limits: Limits,
}

impl Frame {
    pub(super) fn new(limit: u64, cores: u64) -> Self {
        Self {
            toasts: adw::ToastOverlay::new(),
            header: adw::HeaderBar::new(),
            newer: adw::Banner::builder().button_label("Restart").build(),
            limits: Limits::new(limit, cores),
        }
    }
}

/// A header button is flat, but not round.
fn header_button(icon: &str, tooltip: &str, on_click: impl Fn() + 'static) -> gtk::Button {
    let button = icon_button(icon, tooltip, on_click);
    button.remove_css_class("circular");
    button
}

impl Window {
    pub(super) fn fill_frame(&self) {
        let (frame, views) = (&self.0.frame, &self.0.tabs.views);
        frame.toasts.set_child(Some(views));
        let switcher = adw::ViewSwitcher::builder()
            .stack(views)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build();
        let header = &frame.header;
        header.set_title_widget(Some(&switcher));
        let to = self.clone();
        let refresh = header_button("view-refresh-symbolic", "Check again", move || to.refresh());
        header.pack_start(&refresh);
        self.0.list.set_refresh_button(refresh);
        let to = self.clone();
        let add = header_button("list-add-symbolic", "Add an app", move || {
            to.show_page("discover");
        });
        header.pack_start(&add);
        self.0.list.set_add_button(add);
        header.pack_end(&frame.limits.button);
        let to = self.clone();
        let history = header_button(
            "document-open-recent-symbolic",
            "History and undo",
            move || HistoryDialog::new(&to).present(),
        );
        header.pack_end(&history);

        let view = adw::ToolbarView::builder().content(&frame.toasts).build();
        view.add_top_bar(header);
        view.add_top_bar(&frame.newer);
        // On a narrow tile the page tabs move to the bottom.
        let tabs = adw::ViewSwitcherBar::builder().stack(views).build();
        view.add_bottom_bar(&tabs);
        view.add_bottom_bar(&self.0.usage.root);
        self.0.widget.set_content(Some(&view));
        self.add_breakpoints(&tabs);

        let to = self.clone();
        frame.newer.connect_button_clicked(move |_| to.restart());
        let to = self.clone();
        self.0
            .widget
            .connect_is_active_notify(move |_| to.look_for_newer());
        let to = self.clone();
        frame.limits.connect_changed(move || to.limits_changed());
    }

    fn add_breakpoints(&self, tabs: &adw::ViewSwitcherBar) {
        let below = |width: f64| {
            let condition = adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                adw::LengthUnit::Sp,
            );
            let point = adw::Breakpoint::new(condition);
            point.add_setter(tabs, "reveal", Some(&true.to_value()));
            point
        };
        let header = &self.0.frame.header;
        let narrow = below(1030.0);
        let name = adw::WindowTitle::new("Nixbox", "");
        narrow.add_setter(header, "title-widget", Some(&name.to_value()));

        let narrowest = below(640.0);
        // No room for a title next to the buttons.
        let nothing = gtk::Box::default();
        narrowest.add_setter(header, "title-widget", Some(&nothing.to_value()));
        let to = self.clone();
        narrowest.connect_apply(move |_| to.set_narrow(true));
        let to = self.clone();
        narrowest.connect_unapply(move |_| to.set_narrow(false));
        // Where both fit, the later one counts.
        self.0.widget.add_breakpoint(narrow);
        self.0.widget.add_breakpoint(narrowest);
    }
}
