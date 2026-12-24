use std::rc::Rc;

use adw::prelude::*;

use crate::ai::choice;
use crate::changes::apps::install::Installer;
use crate::structures::{CatalogPackage, ChangeResult};
use crate::ui::dialogs::{
    ChangeDialog, ChangeStep, Plan, StepTitles, describe_start, load_choice, new_fact, new_heading,
    new_link, new_list, weakly,
};
use crate::ui::{Window, paragraph, text_button};
use crate::utils::process::which;

const FINDING: (ChangeStep, &str) = (ChangeStep::Finding, "Find the package");
const INSPECTING: (ChangeStep, &str) = (ChangeStep::Inspecting, "Download it and look inside");
const TRYING: (ChangeStep, &str) = (ChangeStep::Trying, "Start it once in its sandbox");
const BUILDING: (ChangeStep, &str) = (ChangeStep::Building, "Check the whole system");
const INSTALLING: (ChangeStep, &str) = (ChangeStep::Installing, "Install");

const FREE: StepTitles = &[FINDING, INSPECTING, BUILDING, INSTALLING];
const SANDBOXED: StepTitles = &[FINDING, INSPECTING, TRYING, BUILDING, INSTALLING];
const ADVISED: StepTitles = &[
    FINDING,
    INSPECTING,
    (ChangeStep::Thinking, "Choose its permissions"),
    TRYING,
    BUILDING,
    INSTALLING,
];

/// The page of a package that is not installed yet.
pub struct PackageDialog {
    base: Rc<ChangeDialog>,
    package: CatalogPackage,
    form: Vec<gtk::Widget>,
    sandbox: adw::SwitchRow,
    advised: adw::SwitchRow,
    install: gtk::Button,
}

impl PackageDialog {
    pub fn new(window: &Window, package: CatalogPackage) -> Rc<Self> {
        let sandbox = adw::SwitchRow::builder()
            .title("Sandbox")
            .subtitle("If it has a window, it gets only the permissions you see before you agree. Terminal programs run without one")
            .active(true)
            .build();
        let advised = adw::SwitchRow::builder()
            .title("Suggest permissions")
            .subtitle("Claude or Codex chooses what this app needs. Otherwise it gets the usual ones; you can change them later")
            .active(true)
            .visible(!choice::find_installed().is_empty())
            .build();
        sandbox
            .bind_property("active", &advised, "sensitive")
            .sync_create()
            .build();

        let or = |text: &str, otherwise: &str| -> String {
            if text.is_empty() { otherwise } else { text }.into()
        };
        let heading = new_heading(
            &package.name,
            &package.name,
            &or(&package.summary, "No description"),
            true,
        );
        let page = &package.homepage;
        let is_web = page.starts_with("https://") || page.starts_with("http://");
        let facts = new_list();
        facts.append(&new_fact(
            &format!("Version {}", or(&package.version, "unknown")),
            "Your configuration can have a slightly older or newer one",
        ));
        let address = if is_web { page } else { "" };
        facts.append(&new_link("Website", &or(page, "none"), address, window));
        let license = if package.free {
            "Free software"
        } else {
            "Not free software"
        };
        facts.append(&new_fact("License", license));
        facts.append(&sandbox);
        facts.append(&advised);
        let mut form: Vec<gtk::Widget> = vec![heading.upcast(), facts.upcast()];
        if !package.command.is_empty() && which(&package.command).is_some() {
            let known = format!(
                "You already have a command called {}, perhaps from another part of your configuration.",
                package.command
            );
            form.push(paragraph(&known, &["dim-label", "caption"]).upcast());
        }

        let this = Rc::new_cyclic(|this| Self {
            base: ChangeDialog::new(window, &package.name, 620),
            package,
            form,
            sandbox,
            advised,
            install: text_button(
                "Install",
                &["pill", "suggested-action"],
                weakly(this, Self::install),
            ),
        });
        this.show_form();
        this
    }

    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
    }

    fn show_form(self: &Rc<Self>) {
        self.base.set_body(&self.form);
        self.install.set_sensitive(!self.base.window.busy());
        self.base.set_buttons(&[&self.install]);
    }

    fn install(self: &Rc<Self>) {
        let sandbox = self.sandbox.is_active();
        let wanted = sandbox && self.advised.is_active();
        let assistant = wanted.then(load_choice).flatten();
        let plan = Plan {
            steps: match (sandbox, &assistant) {
                (false, _) => FREE,
                (true, None) => SANDBOXED,
                (true, Some(_)) => ADVISED,
            },
            assistant: assistant.as_ref().map(|chosen| chosen.assistant),
            only_asks: false,
            back: Some(text_button(
                "Back",
                &["pill"],
                weakly(&Rc::downgrade(self), Self::show_form),
            )),
        };
        let installer = Installer {
            attribute: self.package.attribute.clone(),
            sandbox,
            assistant,
        };
        let this = self.clone();
        self.base
            .run_change(plan, Box::new(installer), move |result| {
                if let ChangeResult::Added {
                    name,
                    command,
                    next_boot,
                } = result
                {
                    this.base.show_result(
                        &format!("{name} is installed."),
                        &describe_start(&command, next_boot),
                    );
                }
            });
    }
}
