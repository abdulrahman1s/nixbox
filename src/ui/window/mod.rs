//! The window: its tabs, the updates of apps, and the one task at a time.

mod background;
mod checking;
mod frame;
mod list;
mod questions;
mod running;
mod tabs;
mod updating;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::changes::updater::Updater;
use crate::config::{choices, paths};
use crate::structures::{AppStatus, SystemStatus};
use crate::ui::pages::SystemPage;
use crate::ui::{Program, UsageBar};
use crate::utils::Control;

use background::Background;
use frame::Frame;
use list::AppList;
use questions::Question;
use tabs::Tabs;
use updating::Batch;

pub use questions::details;

/// The window. Clones are the same window, which lives as long as the program.
#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {
    widget: adw::ApplicationWindow,
    application: adw::Application,
    program: Rc<Program>,
    repo: PathBuf,
    state: PathBuf,
    control: RefCell<Control>,
    frame: Frame,
    tabs: Tabs,
    usage: UsageBar,

    statuses: RefCell<Vec<AppStatus>>,
    /// When they were read, and whether that happens now.
    checked: Cell<f64>,
    checking: Cell<bool>,
    list: AppList,
    narrow: Cell<bool>,

    updater: RefCell<Option<Arc<Updater>>>,
    cleaning: Cell<bool>,
    /// Waits until the user is done with changing the core limit.
    cores_timer: RefCell<Option<glib::SourceId>>,
    batch: RefCell<Batch>,
    question: RefCell<Option<Question>>,
    background: Background,
}

impl Window {
    pub fn new(application: &adw::Application, program: Rc<Program>) -> Self {
        let state = paths::state_path();
        let (limit, cores) = choices::load_limits(&state);
        let widget = adw::ApplicationWindow::builder()
            .application(application)
            .title("Nixbox")
            .default_width(940)
            .default_height(760)
            .width_request(380)
            .height_request(420)
            .build();
        let window = Self(Rc::new(Inner {
            widget,
            application: application.clone(),
            program,
            repo: paths::repo_path(),
            state,
            control: Control::new(limit, cores).into(),
            frame: Frame::new(limit, cores),
            tabs: Tabs::new(),
            usage: UsageBar::new(),
            statuses: RefCell::default(),
            checked: Cell::default(),
            checking: Cell::default(),
            list: AppList::new(),
            narrow: Cell::default(),
            updater: RefCell::default(),
            cleaning: Cell::default(),
            cores_timer: RefCell::default(),
            batch: RefCell::default(),
            question: RefCell::default(),
            background: Background::default(),
        }));
        window.follow_close();
        window.fill_tabs();
        window.fill_frame();
        window.fill_list();

        let refresh = gio::SimpleAction::new("refresh", None);
        let to = window.clone();
        refresh.connect_activate(move |_, _| to.refresh());
        window.0.widget.add_action(&refresh);

        window.recall();
        window.check();
        window.open_first_page();
        // The other pages get ready while this one is read.
        let to = window.clone();
        glib::timeout_add_local_once(Duration::from_millis(1200), move || to.prepare_pages());
        window
    }

    /// To present dialogs on.
    pub fn widget(&self) -> &adw::ApplicationWindow {
        &self.0.widget
    }

    pub fn repo(&self) -> &Path {
        &self.0.repo
    }

    /// Partial downloads, settings and history.
    pub fn state(&self) -> &Path {
        &self.0.state
    }

    /// The apps as they were at the last check.
    pub fn statuses(&self) -> Vec<AppStatus> {
        self.0.statuses.borrow().clone()
    }

    /// The system as the system page last saw it.
    pub fn system_status(&self) -> Option<SystemStatus> {
        self.page::<SystemPage>()?.status()
    }

    pub fn toast(&self, text: &str) {
        if self.away() {
            self.announce("Nixbox", text, gio::NotificationPriority::Normal);
        }
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(text))
            .timeout(5)
            .build();
        self.0.frame.toasts.add_toast(toast);
    }
}
