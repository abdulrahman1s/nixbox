use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::changes::apps::add::Adder;
use crate::structures::ChangeResult;
use crate::ui::dialogs::{
    ChangeDialog, ChangeStep, Plan, StepTitles, WriterRows, describe_start, new_list, weakly,
};
use crate::ui::{Window, paragraph, text_button};
use crate::utils::{is_match, regex};

const ADDING: StepTitles = &[
    (ChangeStep::Finding, "Find the release"),
    (ChangeStep::Downloading, "Download it"),
    (ChangeStep::Inspecting, "Look inside"),
    (ChangeStep::Thinking, "Write the package"),
    (ChangeStep::Trying, "Build it and start it once"),
    (ChangeStep::Building, "Check the whole system"),
    (ChangeStep::Installing, "Install"),
];

/// Adds an app from its GitHub page.
pub struct AddDialog {
    base: Rc<ChangeDialog>,
    /// It stays as it was filled in, for another try.
    form: Vec<gtk::Widget>,
    link: adw::EntryRow,
    sandbox: adw::SwitchRow,
    writer: Option<Rc<WriterRows>>,
    add: gtk::Button,
}

impl AddDialog {
    pub fn new(window: &Window, link: &str) -> Rc<Self> {
        let about = "Paste the link of a GitHub project. Its newest Linux release is downloaded, packaged and tried out before anything is installed.";
        let entry = adw::EntryRow::builder()
            .title("GitHub link")
            .text(link)
            .build();
        let sandbox = adw::SwitchRow::builder()
            .title("Sandbox")
            .subtitle("Without it, an app with a window can read all your files")
            .active(true)
            .build();
        let rows = new_list();
        rows.append(&entry);
        rows.append(&sandbox);
        let mut form: Vec<gtk::Widget> = vec![paragraph(about, &[]).upcast(), rows.upcast()];
        let writer = WriterRows::new("Written by");
        form.extend(writer.iter().map(|writer| writer.root.clone().upcast()));
        let hint = if writer.is_some() {
            "In the sandbox, you see what they may use before you agree. Terminal programs are not sandboxed. Only add projects you trust."
        } else {
            "This needs Claude Code or Codex to write the package, and neither is installed."
        };
        form.push(paragraph(hint, &["dim-label", "caption"]).upcast());

        let this = Rc::new_cyclic(|this| Self {
            base: ChangeDialog::new(window, "Add an App", 680),
            form,
            link: entry,
            sandbox,
            writer,
            add: text_button(
                "Add",
                &["pill", "suggested-action"],
                weakly(this, Self::start),
            ),
        });
        let (check, start) = (
            weakly(&Rc::downgrade(&this), Self::check_link),
            weakly(&Rc::downgrade(&this), Self::start),
        );
        this.link.connect_changed(move |_| check());
        this.link.connect_entry_activated(move |_| start());
        this.show_form();
        if link.is_empty() {
            this.paste_link();
        }
        this
    }

    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
    }

    fn show_form(self: &Rc<Self>) {
        self.base.set_body(&self.form);
        self.base.set_buttons(&[&self.add]);
        self.check_link();
        self.base.dialog.set_focus(Some(&self.link));
    }

    /// Fill in a GitHub link that was just copied.
    fn paste_link(self: &Rc<Self>) {
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(Some(text)) = display.clipboard().read_text_future().await else {
                return;
            };
            let link = regex!(r"\Ahttps://github\.com/[\w.-]+/[\w.-]+(/\S*)?\z");
            if let Some(this) = this.upgrade()
                && this.link.text().is_empty()
                && is_match(link, text.trim())
            {
                this.link.set_text(text.trim());
            }
        });
    }

    fn check_link(self: &Rc<Self>) {
        let named = is_match(regex!(r"[\w.-]+/[\w.-]+"), &self.link.text());
        self.add.set_sensitive(self.writer.is_some() && named);
    }

    fn start(self: &Rc<Self>) {
        let Some(writer) = self.writer.as_ref().filter(|_| self.add.is_sensitive()) else {
            return;
        };
        let assistant = writer.choose();
        let plan = Plan {
            steps: ADDING,
            assistant: Some(assistant.assistant),
            only_asks: false,
            back: Some(text_button(
                "Try Again",
                &["pill", "suggested-action"],
                weakly(&Rc::downgrade(self), Self::show_form),
            )),
        };
        let adder = Adder {
            link: self.link.text().trim().into(),
            sandbox: self.sandbox.is_active(),
            assistant: Some(assistant),
        };
        let this = self.clone();
        self.base.run_change(plan, Box::new(adder), move |result| {
            if let ChangeResult::Added {
                name,
                command,
                next_boot,
            } = result
            {
                let how = describe_start(&command, next_boot);
                this.base.show_result(
                    &format!("{name} is installed."),
                    &format!("{how} Updates for it appear on the Apps page."),
                );
            }
        });
    }
}
