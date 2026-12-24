//! Starting the window, and starting it again.

use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::ui::Window;
use crate::utils::{Error, Result};

const APP_ID: &str = "io.github.abdulrahman1s.Nixbox";

/// What outlives a window.
#[derive(Default)]
pub struct Program {
    /// What was installed when this program started.
    pub started: Option<PathBuf>,
    /// What to start at the end.
    pub next: RefCell<Option<PathBuf>>,
    window: RefCell<Option<Window>>,
}

/// The program that opening the app would start.
pub fn installed_program() -> Option<PathBuf> {
    let own = Path::new("/etc/profiles/per-user")
        .join(glib::user_name())
        .join("bin");
    [own, "/run/current-system/sw/bin".into()]
        .iter()
        .find_map(|folder| folder.join("nixbox").canonicalize().ok())
}

fn show_window(application: &adw::Application, program: &Rc<Program>) {
    // A hidden window is not the active one, but still there.
    let open = program.window.borrow().clone();
    let window = open.filter(|window| !window.closed()).unwrap_or_else(|| {
        let window = Window::new(application, program.clone());
        program.window.replace(Some(window.clone()));
        window
    });
    window.come_back();
}

fn add_style() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("../../assets/style.css"));
    // Above the user's stylesheet, which carries the whole desktop theme.
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );
}

fn add_actions(application: &adw::Application) {
    let quit = gio::ActionEntry::builder("quit")
        .activate(|application: &adw::Application, _, _| {
            if let Some(window) = application.active_window() {
                window.close();
            }
        })
        .build();
    let show = gio::ActionEntry::builder("show")
        .activate(|application: &adw::Application, _, _| application.activate())
        .build();
    application.add_action_entries([quit, show]);
    application.set_accels_for_action("app.quit", &["<Control>q", "<Control>w"]);
    application.set_accels_for_action("win.refresh", &["<Control>r", "F5"]);
}

/// The session ends, or Ctrl+C in a terminal.
fn follow_signals(program: Rc<Program>) {
    let (sender, receiver) = async_channel::unbounded();
    let listening = ctrlc::set_handler(move || {
        let _ = sender.send_blocking(());
    });
    if let Err(error) = listening {
        log::warn!("Signals end Nixbox at once: {error}");
        return;
    }
    glib::spawn_future_local(async move {
        while receiver.recv().await.is_ok() {
            let window = program.window.borrow().clone();
            if let Some(window) = window {
                window.end();
            }
        }
    });
}

/// Show the window until it is closed.
pub fn run() -> Result<()> {
    let program = Rc::new(Program {
        started: installed_program(),
        ..Default::default()
    });
    let application = adw::Application::builder().application_id(APP_ID).build();
    let shared = program.clone();
    application.connect_startup(move |application| {
        add_style();
        add_actions(application);
        follow_signals(shared.clone());
    });
    let shared = program.clone();
    application.connect_activate(move |application| show_window(application, &shared));
    application.run_with_args::<&str>(&[]);

    match program.next.take() {
        // Only returns when it does not work.
        Some(next) => Err(Error::from(Command::new(next).exec())),
        None => Ok(()),
    }
}
