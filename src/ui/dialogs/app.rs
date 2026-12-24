use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::gio;

use crate::ai::choice;
use crate::changes::permissions::edit::PermissionEditor;
use crate::changes::permissions::suggest;
use crate::config::paths::state_path;
use crate::config::{SETTINGS, registry};
use crate::database::ActivityDatabase;
use crate::structures::{App, AppStatus, ChangeResult, Grants, Suggestion};
use crate::ui::dialogs::activity::show_app;
use crate::ui::dialogs::{
    AccessRows, ChangeDialog, ChangeStep, FixDialog, LastUsed, Plan, Reasons, RemoveDialog,
    StepTitles, load_choice, new_fact, new_heading, new_link, new_list, weakly,
};
use crate::ui::{ReleaseNotesDialog, Window, label, paragraph, text_button};
use crate::utils::http;
use crate::utils::process::which;

const ASKING: StepTitles = &[(ChangeStep::Thinking, "Look at what it needs")];

const SAVING: StepTitles = &[
    (ChangeStep::Trying, "Try it with these permissions"),
    (ChangeStep::Building, "Check the whole system"),
    (ChangeStep::Installing, "Install"),
];

/// The page of one app: its version, what it may use, and what to do with it.
pub struct AppDialog {
    base: Rc<ChangeDialog>,
    status: AppStatus,
    app: Arc<App>,
    /// The switches as they were before something ran.
    chosen: RefCell<Option<Grants>>,
    advice: RefCell<Option<Suggestion>>,
    rows: RefCell<Option<AccessRows>>,
    save: gtk::Button,
}

impl AppDialog {
    pub fn new(window: &Window, status: AppStatus) -> Rc<Self> {
        let this = Rc::new_cyclic(|this| Self {
            base: ChangeDialog::new(window, &status.app.name, 700),
            app: status.app.clone(),
            status,
            chosen: RefCell::new(None),
            advice: RefCell::new(None),
            rows: RefCell::new(None),
            save: text_button(
                "Save Permissions",
                &["pill", "suggested-action"],
                weakly(this, Self::save),
            ),
        });
        this.show_form();
        this
    }

    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
    }

    fn window(&self) -> &Window {
        &self.base.window
    }

    fn button(
        self: &Rc<Self>,
        text: &str,
        classes: &[&str],
        act: fn(&Rc<Self>),
        sensitive: bool,
    ) -> gtk::Button {
        let button = text_button(text, classes, weakly(&Rc::downgrade(self), act));
        button.set_sensitive(sensitive);
        button
    }

    // ── The form ─────────────────────────────────────────────

    fn show_form(self: &Rc<Self>) {
        let app = &self.app;
        let icon = app.icon.as_deref().unwrap_or_default();
        let mut groups: Vec<gtk::Widget> = vec![
            new_heading(&app.name, icon, &app.summary, !app.gui).upcast(),
            self.build_facts().upcast(),
        ];
        if app.sandboxed {
            groups.extend(self.build_switches());
        } else if app.added && !app.indirect {
            groups.push(self.build_warning().upcast());
        }
        groups.extend(self.build_deeds().map(Cast::upcast));
        self.base.set_body(&groups);

        let open = (app.gui && !app.indirect && which(&app.id).is_some())
            .then(|| self.button("Open", &["pill"], Self::open, true));
        let save = app.sandboxed.then_some(&self.save);
        let buttons: Vec<&gtk::Button> = save.into_iter().chain(&open).collect();
        self.base.set_buttons(&buttons);
        self.check_switches();
    }

    fn build_facts(self: &Rc<Self>) -> gtk::ListBox {
        let (app, facts) = (&self.app, new_list());
        for row in if app.unpinned() {
            self.build_system_version()
        } else {
            self.build_own_version()
        } {
            facts.append(&row);
        }
        facts.append(&new_fact("Category", &app.category));
        if SETTINGS.activity.is_some() {
            let activity = new_fact("Activity", "Screen time, resources and used permissions");
            activity.add_suffix(&self.button("Show", &["flat"], Self::show_activity, true));
            facts.append(&activity);
        }
        facts
    }

    /// Version and source of a package that comes with the system.
    fn build_system_version(&self) -> [adw::ActionRow; 2] {
        let name = &self.app.attribute;
        let address =
            format!("https://search.nixos.org/packages?channel=unstable&show={name}&query={name}");
        [
            new_fact(
                &format!("Version {}", self.status.installed),
                "New versions come with system updates",
            ),
            new_link(
                "Source",
                &format!("nixpkgs, as {name}"),
                &address,
                self.window(),
            ),
        ]
    }

    /// The same for an app that is updated by itself.
    fn build_own_version(self: &Rc<Self>) -> [adw::ActionRow; 2] {
        let (app, status, window) = (&self.app, &self.status, self.window());
        let state = match (&status.latest, &status.error) {
            (Some(latest), _) if status.outdated() => format!("{latest} is available"),
            (_, Some(error)) => error.clone(),
            _ => "Up to date".into(),
        };
        let version = new_fact(&format!("Version {}", status.installed), &state);
        version.add_suffix(&self.button("What's New", &["flat"], Self::show_notes, true));
        if status.outdated() {
            let possible = !window.busy() || window.updating_apps();
            version.add_suffix(&self.button(
                "Update",
                &["suggested-action"],
                Self::update,
                possible,
            ));
        }
        let source = if app.repo.is_empty() {
            let address = app.notes_url(&status.installed);
            new_link("Source", http::host(&address), &address, window)
        } else {
            let place = format!("github.com/{}", app.repo);
            new_link("Source", &place, &format!("https://{place}"), window)
        };
        [version, source]
    }

    /// Nothing when the history is off or cannot be read.
    fn fetch_last_used(&self) -> LastUsed {
        let found = ActivityDatabase::connect_readonly(&state_path()).and_then(|history| {
            history
                .map(|history| history.fetch_last_used(&self.app.id))
                .transpose()
        });
        found
            .unwrap_or_else(|error| {
                log::warn!("The activity history cannot be read: {error}");
                None
            })
            .unwrap_or_default()
    }

    fn build_switches(self: &Rc<Self>) -> Vec<gtk::Widget> {
        let mut groups: Vec<gtk::Widget> = Vec::new();
        let mut hint = |text: &str, classes: &[&str]| {
            let text = paragraph(text, classes);
            text.set_margin_start(4);
            groups.push(text.upcast());
        };
        let advice = self.advice.borrow().clone();
        if let Some(advice) = &advice {
            let next = if advice.reasons.is_empty() {
                "No changes are suggested."
            } else {
                "Look through the switches marked “Suggested”. Nothing changes until you save."
            };
            hint(&format!("{} {next}", advice.summary), &["dim-label"]);
        }

        let suggest = (!choice::find_installed().is_empty()).then(|| {
            let free = !self.window().busy();
            let button = self.button("Suggest…", &["flat"], Self::suggest, free);
            button.set_tooltip_text(Some("Claude or Codex says what to allow and what to deny"));
            button
        });
        let rows = AccessRows::new(
            Grants::from(&self.app.info),
            &advice.map_or_else(Reasons::new, |advice| advice.reasons),
            &self.fetch_last_used(),
            suggest.as_ref(),
            weakly(&Rc::downgrade(self), Self::check_switches),
        );
        if let Some(chosen) = &*self.chosen.borrow() {
            rows.apply(chosen);
        }
        groups.push(rows.root.clone().upcast());
        self.rows.replace(Some(rows));

        let folder = self.window().repo().join(registry::added_folder());
        if folder.join(&self.app.id).join("sandbox.nix").exists() {
            let more = paragraph(
                "Its sandbox.nix can allow more than these switches show.",
                &["dim-label", "caption"],
            );
            more.set_margin_start(4);
            groups.push(more.upcast());
        }
        groups
    }

    /// Instead of the switches.
    fn build_warning(&self) -> gtk::Box {
        let heading = label("Permissions", &["heading"]);
        heading.set_margin_start(4);
        let terminal = if self.app.gui {
            ""
        } else {
            " Terminal programs work this way."
        };
        let row = new_fact(
            "Runs without a sandbox",
            &format!("It can use everything you can, your files included.{terminal}"),
        );
        row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        let list = new_list();
        list.append(&row);
        let group = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .build();
        group.append(&heading);
        group.append(&list);
        group
    }

    /// What can be done with an app that was added here.
    fn build_deeds(self: &Rc<Self>) -> Option<gtk::ListBox> {
        let (app, free) = (&self.app, !self.window().busy());
        let deeds = new_list();
        let add = |title: &str, text: &str, button: gtk::Button| {
            let row = new_fact(title, text);
            row.add_suffix(&button);
            deeds.append(&row);
        };
        if app.added && app.fixable {
            add(
                "Something does not work",
                "Claude or Codex corrects its package",
                self.button("Fix…", &["flat"], Self::fix, free),
            );
        }
        if app.added && !app.indirect {
            add(
                "Remove",
                "Takes it out of your configuration; you decide about its settings",
                self.button("Remove…", &["destructive-action"], Self::remove, free),
            );
        }
        deeds.first_child().is_some().then_some(deeds)
    }

    fn check_switches(self: &Rc<Self>) {
        let rows = self.rows.borrow();
        let changed = rows.as_ref().is_some_and(AccessRows::is_changed);
        self.save.set_sensitive(changed && !self.window().busy());
    }

    // ── What the buttons do ──────────────────────────────────

    fn show_notes(self: &Rc<Self>) {
        self.base.dialog.force_close();
        ReleaseNotesDialog::new(self.window(), &self.status).present();
    }

    fn show_activity(self: &Rc<Self>) {
        show_app(self.window().widget(), &self.app.id);
    }

    fn update(self: &Rc<Self>) {
        self.base.dialog.force_close();
        self.window().show_page("apps");
        self.window().start(vec![self.app.clone()]);
    }

    fn fix(self: &Rc<Self>) {
        self.base.dialog.force_close();
        FixDialog::new(self.window(), self.app.clone()).present();
    }

    fn remove(self: &Rc<Self>) {
        self.base.dialog.force_close();
        RemoveDialog::new(self.window(), &self.app.id, "").present();
    }

    fn open(self: &Rc<Self>) {
        let started = which(&self.app.id).map(|program| {
            gio::AppInfo::create_from_commandline(
                program,
                Some(&self.app.name),
                gio::AppInfoCreateFlags::NONE,
            )?
            .launch(&[], gio::AppLaunchContext::NONE)
        });
        if let Some(Err(error)) = started {
            let name = &self.app.name;
            self.window()
                .toast(&format!("{name} did not start: {}", error.message()));
        }
        self.base.close();
    }

    /// Keep the switches for when the form is shown again.
    fn keep_switches(&self) -> Grants {
        let rows = self.rows.borrow();
        let chosen = rows
            .as_ref()
            .map_or_else(|| Grants::from(&self.app.info), AccessRows::chosen);
        self.chosen.replace(Some(chosen.clone()));
        chosen
    }

    fn back(self: &Rc<Self>) -> Option<gtk::Button> {
        Some(self.button("Back", &["pill"], Self::show_form, true))
    }

    fn suggest(self: &Rc<Self>) {
        let (grants, app, assistant) = (self.keep_switches(), self.app.clone(), load_choice());
        let plan = Plan {
            steps: ASKING,
            assistant: assistant.as_ref().map(|chosen| chosen.assistant),
            only_asks: true,
            back: self.back(),
        };
        let this = self.clone();
        self.base.run(
            plan,
            move |updater, _| suggest(updater, &app, &grants, assistant),
            move |advice: Suggestion| {
                this.chosen.replace(Some(advice.grants.clone()));
                this.advice.replace(Some(advice));
                this.show_form();
            },
        );
    }

    fn save(self: &Rc<Self>) {
        let plan = Plan {
            steps: SAVING,
            assistant: None,
            only_asks: false,
            back: self.back(),
        };
        let editor = PermissionEditor {
            id: self.app.id.clone(),
            grants: self.keep_switches(),
        };
        let this = self.clone();
        self.base.run_change(plan, Box::new(editor), move |result| {
            if let ChangeResult::Changed { name, next_boot } = result {
                this.base.show_result(
                    &format!("The permissions of {name} are changed."),
                    if next_boot {
                        "Restart the computer to apply them."
                    } else {
                        "Close and open it to apply them."
                    },
                );
            }
        });
    }
}
