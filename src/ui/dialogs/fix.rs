use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::changes::apps::fix::Fixer;
use crate::structures::{App, ChangeResult};
use crate::ui::dialogs::{
    ChangeDialog, ChangeStep, PictureStrip, Plan, StepTitles, WriterRows, weakly,
};
use crate::ui::{Window, label, paragraph, set_spoken, text_button};

const FIXING: StepTitles = &[
    (ChangeStep::Finding, "Read its package"),
    (ChangeStep::Inspecting, "Look inside the app"),
    (ChangeStep::Thinking, "Correct the package"),
    (ChangeStep::Trying, "Build it and start it once"),
    (ChangeStep::Building, "Check the whole system"),
    (ChangeStep::Installing, "Install"),
];

/// Repairs an app that was added from GitHub.
pub struct FixDialog {
    base: Rc<ChangeDialog>,
    app: Arc<App>,
    /// It stays as it was filled in, for another try.
    form: Vec<gtk::Widget>,
    text: gtk::TextView,
    pictures: Rc<PictureStrip>,
    writer: Option<Rc<WriterRows>>,
    fix: gtk::Button,
}

impl FixDialog {
    pub fn new(window: &Window, app: Arc<App>) -> Rc<Self> {
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(10)
            .right_margin(10)
            .build();
        set_spoken(&text, "What goes wrong");
        let port = gtk::ScrolledWindow::builder()
            .child(&text)
            .min_content_height(90)
            .css_classes(["card"])
            .build();
        let writer = WriterRows::new("Fixed by");

        let this = Rc::new_cyclic(|this| {
            let pictures = PictureStrip::new(weakly(this, Self::check_form));
            let hint = "Say what you did and what happened, for example: the window opens, but there is no sound. You can paste screenshots here too. The app is started once in the background, and its messages are sent along.";
            let mut form: Vec<gtk::Widget> = vec![
                label("What goes wrong?", &["heading"]).upcast(),
                port.upcast(),
                pictures.root.clone().upcast(),
                paragraph(hint, &["dim-label", "caption"]).upcast(),
            ];
            form.extend(writer.iter().map(|writer| writer.root.clone().upcast()));
            Self {
                base: ChangeDialog::new(window, &format!("Fix {}", app.name), 680),
                app,
                form,
                text,
                pictures,
                writer,
                fix: text_button(
                    "Fix",
                    &["pill", "suggested-action"],
                    weakly(this, Self::start),
                ),
            }
        });
        let check = weakly(&Rc::downgrade(&this), Self::check_form);
        this.text.buffer().connect_changed(move |_| check());
        if let Some(writer) = &this.writer {
            writer.connect_changed(weakly(&Rc::downgrade(&this), Self::name_button));
        }
        this.accept_pictures();
        this.name_button();
        this.show_form();
        this
    }

    pub fn present(self: &Rc<Self>) {
        self.base.present(self);
    }

    fn show_form(self: &Rc<Self>) {
        self.base.set_body(&self.form);
        self.base.set_buttons(&[&self.fix]);
        self.check_form();
        self.base.dialog.set_focus(Some(&self.text));
    }

    fn name_button(self: &Rc<Self>) {
        if let Some(writer) = &self.writer {
            let name = writer.assistant().name();
            self.fix.set_label(&format!("Fix with {name}"));
        }
    }

    // ── Pictures ─────────────────────────────────────────────

    fn accept_pictures(self: &Rc<Self>) {
        let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        drop.set_types(&[gdk::FileList::static_type(), gdk::Texture::static_type()]);
        let pictures = Rc::downgrade(&self.pictures);
        drop.connect_drop(move |_, value, _, _| {
            pictures
                .upgrade()
                .is_some_and(|pictures| pictures.take(value))
        });
        self.text.add_controller(drop);
        let this = Rc::downgrade(self);
        self.text.connect_paste_clipboard(move |_| {
            if let Some(this) = this.upgrade() {
                this.paste();
            }
        });
    }

    /// Take a picture out of the clipboard; text is pasted as always.
    fn paste(self: &Rc<Self>) {
        let clipboard = self.text.clipboard();
        let formats = clipboard.formats();
        // Text comes first: spreadsheets and the like add a picture of it.
        let has_text = ["text/plain;charset=utf-8", "text/plain"]
            .iter()
            .any(|kind| formats.contain_mime_type(kind));
        let wanted = if formats.contains_type(gdk::FileList::static_type()) {
            gdk::FileList::static_type()
        } else if formats.contains_type(gdk::Texture::static_type()) && !has_text {
            gdk::Texture::static_type()
        } else {
            return;
        };
        self.text.stop_signal_emission_by_name("paste-clipboard");
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let value = clipboard
                .read_value_future(wanted, glib::Priority::DEFAULT)
                .await;
            let Some(this) = this.upgrade() else { return };
            match value {
                Err(_) => this.pictures.complain("The clipboard could not be read"),
                Ok(value) if this.pictures.take(&value) => (),
                // Other files: their names, as always.
                Ok(_) => this.text.buffer().paste_clipboard(&clipboard, None, true),
            }
        });
    }

    // ── The fix ──────────────────────────────────────────────

    fn complaint(&self) -> String {
        let buffer = self.text.buffer();
        let (start, end) = buffer.bounds();
        buffer.text(&start, &end, false).trim().into()
    }

    fn check_form(self: &Rc<Self>) {
        let said = !self.complaint().is_empty() || !self.pictures.is_empty();
        self.fix.set_sensitive(self.writer.is_some() && said);
    }

    fn start(self: &Rc<Self>) {
        let Some(writer) = &self.writer else { return };
        let assistant = writer.choose();
        let plan = Plan {
            steps: FIXING,
            assistant: Some(assistant.assistant),
            only_asks: false,
            back: Some(text_button(
                "Back",
                &["pill"],
                weakly(&Rc::downgrade(self), Self::show_form),
            )),
        };
        let fixer = Fixer {
            id: self.app.id.clone(),
            complaint: self.complaint(),
            grants: None,
            pictures: self.pictures.pictures(),
            assistant: Some(assistant),
        };
        let this = self.clone();
        self.base.run_change(plan, Box::new(fixer), move |result| {
            if let ChangeResult::Changed { name, next_boot } = result {
                this.base.show_result(
                    &format!("{name} is changed."),
                    if next_boot {
                        "Restart the computer to use it."
                    } else {
                        "Close and open it again to use the new version. If it is worse than before, undo it in the History."
                    },
                );
            }
        });
    }
}
