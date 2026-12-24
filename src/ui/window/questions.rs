//! Questions, errors and other things the window says.

use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Window;
use crate::structures::{Confirm, Proposal};
use crate::ui::highlight::{self, Painter};
use crate::utils::Error;

/// One that a worker thread waits for.
pub(super) struct Question {
    dialog: adw::AlertDialog,
    answer: async_channel::Sender<bool>,
}

impl Window {
    /// What a worker thread calls to ask the user; it waits for the answer.
    pub fn confirm(&self) -> Confirm {
        let (ask, asked) = async_channel::unbounded::<(Proposal, async_channel::Sender<bool>)>();
        let to = self.clone();
        glib::spawn_future_local(async move {
            while let Ok((question, answer)) = asked.recv().await {
                to.show_question(&question, answer);
            }
        });
        Arc::new(move |question| {
            let (answer, answered) = async_channel::bounded(1);
            let sent = ask.send_blocking((question.clone(), answer));
            // Nobody left to answer means no.
            sent.is_ok() && answered.recv_blocking().unwrap_or(false)
        })
    }

    fn show_question(&self, question: &Proposal, answer: async_channel::Sender<bool>) {
        // Cancelled between asking and showing it.
        let running = self.updater();
        if self.closed() || running.is_none_or(|updater| updater.control.stopped()) {
            return;
        }
        self.drop_question();
        let (to, reply) = (self.clone(), answer.clone());
        let dialog = self.dialog(question, false, move |yes| {
            to.0.question.take();
            let _ = reply.try_send(yes);
        });
        self.0.question.replace(Some(Question { dialog, answer }));
        if self.away() {
            self.announce(
                &question.heading,
                "Open Nixbox to answer.",
                gio::NotificationPriority::High,
            );
        }
    }

    /// Answer an open question with no, so that a cancelled task ends.
    pub fn drop_question(&self) {
        let open = self.0.question.take();
        if let Some(Question { dialog, answer }) = open {
            let _ = answer.try_send(false);
            dialog.force_close();
        }
    }

    /// Ask from the main thread.
    pub fn dialog(
        &self,
        question: &Proposal,
        destructive: bool,
        on_answer: impl Fn(bool) + 'static,
    ) -> adw::AlertDialog {
        let dialog = adw::AlertDialog::new(Some(&question.heading), Some(&question.text));
        let (title, content) = &question.details;
        if !content.is_empty() {
            dialog.set_extra_child(Some(&details(title, content)));
        }
        dialog.add_responses(&[("cancel", "Cancel"), ("yes", &question.action)]);
        let (look, usual) = if destructive {
            (adw::ResponseAppearance::Destructive, "cancel")
        } else {
            (adw::ResponseAppearance::Suggested, "yes")
        };
        dialog.set_response_appearance("yes", look);
        dialog.set_default_response(Some(usual));
        dialog.set_close_response("cancel");
        dialog.connect_response(None, move |_, response| on_answer(response == "yes"));
        dialog.present(Some(&self.0.widget));
        dialog
    }

    pub fn show_error(&self, error: &Error, heading: &str) {
        let heading = match error {
            Error::Unclean { .. } => "Restart needed",
            _ => heading,
        };
        let text = error.to_string();
        if self.away() {
            self.announce(heading, &text, gio::NotificationPriority::Normal);
            self.0.background.unseen.set(true);
        }
        let dialog = adw::AlertDialog::new(Some(heading), Some(&text));
        if !error.details().is_empty() {
            dialog.set_extra_child(Some(&details("Details", error.details())));
        }
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.0.widget));
    }
}

/// Text that can be unfolded, such as a log.
pub fn details(title: &str, content: &str) -> gtk::Expander {
    let text = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(10)
        .right_margin(10)
        .build();
    let buffer = text.buffer();
    buffer.set_text(content);
    if let Some(language) = highlight::guess(content) {
        let dark = adw::StyleManager::default().is_dark();
        Painter::new(&buffer, dark).paint(0, content, language);
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&text)
        .min_content_height(220)
        .css_classes(["card"])
        .margin_top(8)
        .build();
    gtk::Expander::builder()
        .label(title)
        .child(&scrolled)
        .build()
}
