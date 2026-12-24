use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::ai::{choice, models};
use crate::config::{choices, paths};
use crate::structures::{Assistant, AssistantChoice, AssistantModel, AssistantRequest, EFFORTS};

const AUTOMATIC: &str = "Automatic";

/// Which assistant writes, with which model and effort. The choice is kept for
/// the next time.
pub struct WriterRows {
    pub root: gtk::ListBox,
    assistant: adw::ComboRow,
    model: adw::ComboRow,
    effort: adw::ComboRow,
    installed: Vec<Assistant>,
    /// What the rows offer, after "Automatic".
    models: RefCell<Vec<AssistantModel>>,
    efforts: RefCell<Vec<&'static str>>,
    /// The rows change one after another.
    filling: Cell<bool>,
}

/// The saved choice, None when no assistant is installed.
pub fn load_choice() -> Option<AssistantChoice> {
    choices::load_choice(&paths::state_path(), &AssistantRequest::default())
}

fn set_options<'a>(row: &adw::ComboRow, titles: impl Iterator<Item = &'a str>, selected: usize) {
    let titles: Vec<&str> = std::iter::once(AUTOMATIC).chain(titles).collect();
    row.set_model(Some(&gtk::StringList::new(&titles)));
    row.set_selected(selected as u32);
}

impl WriterRows {
    /// None when no assistant is installed.
    pub fn new(title: &str) -> Option<Rc<Self>> {
        let (installed, saved) = (choice::find_installed(), load_choice()?);
        let names: Vec<&str> = installed.iter().map(|one| one.name()).collect();
        let assistant = adw::ComboRow::builder()
            .title(title)
            .subtitle("Uses your own account and its limits")
            .model(&gtk::StringList::new(&names))
            .build();
        let place = installed.iter().position(|one| *one == saved.assistant);
        assistant.set_selected(place.unwrap_or(0) as u32);
        let model = adw::ComboRow::builder().title("Model").build();
        let effort = adw::ComboRow::builder().title("Effort").build();
        let root = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for row in [&assistant, &model, &effort] {
            root.append(row);
        }

        let this = Rc::new(Self {
            root,
            assistant,
            model,
            effort,
            installed,
            models: RefCell::new(Vec::new()),
            efforts: RefCell::new(Vec::new()),
            filling: Cell::new(false),
        });
        this.show_models(&saved);
        this.assistant.connect_selected_notify(glib::clone!(
            #[weak]
            this,
            move |_| {
                let asked = AssistantRequest {
                    assistant: Some(this.assistant()),
                    ..AssistantRequest::default()
                };
                if let Some(saved) = choices::load_choice(&paths::state_path(), &asked) {
                    this.show_models(&saved);
                }
            }
        ));
        this.model.connect_selected_notify(glib::clone!(
            #[weak]
            this,
            move |_| {
                if !this.filling.get() {
                    this.show_efforts(&this.effort());
                }
            }
        ));
        this.effort.connect_selected_notify(glib::clone!(
            #[weak]
            this,
            move |_| {
                if !this.filling.get() {
                    this.explain();
                }
            }
        ));
        Some(this)
    }

    /// Call `act` when another assistant is picked.
    pub fn connect_changed(&self, act: impl Fn() + 'static) {
        self.assistant.connect_selected_notify(move |_| act());
    }

    pub fn assistant(&self) -> Assistant {
        let place = self.assistant.selected() as usize;
        self.installed
            .get(place)
            .copied()
            .unwrap_or(Assistant::Claude)
    }

    /// "" when it is picked automatically.
    fn model(&self) -> String {
        let place = (self.model.selected() as usize).checked_sub(1);
        let models = self.models.borrow();
        place
            .and_then(|place| models.get(place))
            .map_or(String::new(), |model| model.id.clone())
    }

    fn effort(&self) -> String {
        let place = (self.effort.selected() as usize).checked_sub(1);
        let efforts = self.efforts.borrow();
        place
            .and_then(|place| efforts.get(place))
            .map_or(String::new(), |effort| (*effort).into())
    }

    fn show_models(&self, chosen: &AssistantChoice) {
        let known = models::fetch(chosen.assistant);
        let place = known.iter().position(|model| model.id == chosen.model);
        self.models.replace(known.clone());
        self.filling.set(true);
        set_options(
            &self.model,
            known.iter().map(|model| model.title.as_str()),
            place.map_or(0, |place| place + 1),
        );
        self.filling.set(false);
        self.show_efforts(&chosen.effort);
    }

    fn show_efforts(&self, chosen: &str) {
        let efforts = models::find_efforts(&self.models.borrow(), &self.model());
        let place = efforts.iter().position(|effort| *effort == chosen);
        let title = |effort: &&'static str| {
            let known = EFFORTS.iter().find(|(id, _)| id == effort);
            known.map_or(*effort, |(_, title)| title)
        };
        self.efforts.replace(efforts.clone());
        self.filling.set(true);
        set_options(
            &self.effort,
            efforts.iter().map(title),
            place.map_or(0, |place| place + 1),
        );
        self.filling.set(false);
        self.explain();
    }

    /// Say what "Automatic" means.
    fn explain(&self) {
        let claude = self.assistant() == Assistant::Claude;
        let models = self.models.borrow().clone();
        let title = |id: &str| {
            let known = models.iter().find(|model| model.id == id);
            known.map_or(String::new(), |model| model.title.clone())
        };
        let about = if !self.model().is_empty() {
            String::new()
        } else if claude {
            format!(
                "{}, then {} if that does not work",
                title("sonnet"),
                title("opus")
            )
        } else {
            let first = models.first().map(|model| format!(", {}", model.title));
            format!("The one Codex recommends{}", first.unwrap_or_default())
        };
        self.model.set_subtitle(&about);
        self.effort.set_subtitle(if !self.effort().is_empty() {
            "More effort is slower and uses more of your limit"
        } else if claude {
            "The usual one of the model"
        } else {
            "High, then extra high if that does not work"
        });
    }

    /// The choice, which is also the one for the next time.
    pub fn choose(&self) -> AssistantChoice {
        let chosen = AssistantChoice {
            assistant: self.assistant(),
            model: self.model(),
            effort: self.effort(),
        };
        choices::save_choice(&paths::state_path(), &chosen);
        chosen
    }
}
