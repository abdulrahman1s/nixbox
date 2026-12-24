//! The list next to the rings.

use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::structures::SizePart;
use crate::ui::pages::colors::Slot;
use crate::ui::pages::sizes::share::Share;
use crate::ui::{label, set_spoken};
use crate::utils::{first_chars, human_size};

pub struct Row {
    pub part: Arc<SizePart>,
    /// Of the whole, up to 1.
    pub share: f64,
    pub slot: Slot,
    /// Bytes with what others need too, None for groups.
    pub full: Option<u64>,
    /// The files of the opened package itself.
    pub itself: bool,
}

impl Row {
    pub fn size(&self) -> u64 {
        if self.itself {
            self.part.own
        } else {
            self.part.size
        }
    }
}

/// Also below a megabyte.
pub fn describe_size(size: u64) -> String {
    if size >= 1_000_000 {
        human_size(size)
    } else {
        format!("{:.0} kB", size as f64 / 1000.0)
    }
}

/// What a cell or a row of the model holds.
fn with_row<T>(item: Option<glib::Object>, read: impl FnOnce(&Row) -> T) -> Option<T> {
    let item = item?;
    let item = match item.downcast_ref::<gtk::TreeListRow>() {
        Some(row) => row.item()?,
        None => item,
    };
    let held = item.downcast_ref::<glib::BoxedAnyObject>()?;
    held.try_borrow::<Row>().ok().map(|row| read(&row))
}

fn model(rows: Vec<Row>) -> gio::ListStore {
    let rows: Vec<glib::BoxedAnyObject> =
        rows.into_iter().map(glib::BoxedAnyObject::new).collect();
    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    model.extend_from_slice(&rows);
    model
}

struct Column {
    title: &'static str,
    wide: bool,
    make: fn() -> gtk::Widget,
    fill: fn(&gtk::Widget, &gtk::TreeListRow, &Row),
    compare: fn(&Row, &Row) -> Ordering,
}

fn number_cell() -> gtk::Widget {
    gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["numbers"])
        .margin_end(10)
        .build()
        .upcast()
}

fn fill_number(cell: &gtk::Widget, size: Option<u64>) {
    if let Some(cell) = cell.downcast_ref::<gtk::Label>() {
        cell.set_label(&size.map_or(String::new(), describe_size));
    }
}

fn name_cell() -> gtk::Widget {
    let name = label("", &[]);
    name.set_hexpand(true);
    let cell = gtk::Box::builder().spacing(8).build();
    cell.append(&Share::new());
    cell.append(&name);
    cell.append(&label("", &["dim-label", "numbers"]));
    gtk::TreeExpander::builder().child(&cell).build().upcast()
}

fn fill_name(cell: &gtk::Widget, place: &gtk::TreeListRow, row: &Row) {
    let Some(expander) = cell.downcast_ref::<gtk::TreeExpander>() else {
        return;
    };
    expander.set_list_row(Some(place));
    let share = expander.child().and_then(|cell| cell.first_child());
    let name = share.as_ref().and_then(gtk::Widget::next_sibling);
    let version = name.as_ref().and_then(gtk::Widget::next_sibling);
    if let Some(share) = share.and_downcast_ref::<Share>() {
        share.show(row.share, row.slot);
    }
    let part = &row.part;
    if let Some(name) = name.and_downcast_ref::<gtk::Label>() {
        name.set_label(if row.itself {
            "Its own files"
        } else {
            &part.name
        });
        let tooltip = format!("{} {}", part.name, part.version);
        name.set_tooltip_text(Some(tooltip.trim()));
    }
    if let Some(version) = version.and_downcast_ref::<gtk::Label>() {
        version.set_label(if row.itself {
            ""
        } else {
            first_chars(&part.version, 18)
        });
    }
}

static COLUMNS: [Column; 3] = [
    Column {
        title: "Package",
        wide: true,
        make: name_cell,
        fill: fill_name,
        compare: |one, other| {
            let name = |row: &Row| row.part.name.to_lowercase();
            name(one).cmp(&name(other))
        },
    },
    Column {
        title: "Size",
        wide: false,
        make: number_cell,
        fill: |cell, _, row| fill_number(cell, Some(row.size())),
        compare: |one, other| one.size().cmp(&other.size()),
    },
    Column {
        title: "With shared",
        wide: false,
        make: number_cell,
        fill: |cell, _, row| fill_number(cell, row.full),
        compare: |one, other| one.full.cmp(&other.full),
    },
];

fn view_column(column: &'static Column) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&(column.make)()));
        }
    });
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let place = item.item().and_downcast::<gtk::TreeListRow>();
        if let (Some(cell), Some(place)) = (item.child(), place) {
            with_row(place.item(), |row| (column.fill)(&cell, &place, row));
        }
    });
    let sorter = gtk::CustomSorter::new(move |one, other| {
        let order = with_row(Some(one.clone()), |one| {
            with_row(Some(other.clone()), |other| (column.compare)(one, other))
        });
        order.flatten().unwrap_or(Ordering::Equal).into()
    });
    gtk::ColumnViewColumn::builder()
        .title(column.title)
        .factory(&factory)
        .expand(column.wide)
        .sorter(&sorter)
        .build()
}

pub struct SizeList {
    pub view: gtk::ColumnView,
    rows: gio::ListStore,
}

impl SizeList {
    /// `below`: the rows below a row, none when it needs nothing of its own.
    pub fn new(
        below: impl Fn(&Row) -> Vec<Row> + 'static,
        on_open: impl Fn(&Arc<SizePart>) + 'static,
    ) -> Self {
        let rows = model(Vec::new());
        let tree = gtk::TreeListModel::new(rows.clone(), false, false, move |item| {
            let rows = with_row(Some(item.clone()), &below)?;
            (!rows.is_empty()).then(|| model(rows).upcast())
        });
        let view = gtk::ColumnView::builder()
            .single_click_activate(true)
            .css_classes(["sizes"])
            .build();
        set_spoken(&view, "Packages and their sizes");
        for column in &COLUMNS {
            view.append_column(&view_column(column));
        }
        let sorter = gtk::TreeListRowSorter::new(view.sorter());
        let sorted = Rc::new(gtk::SortListModel::new(Some(tree), Some(sorter)));
        view.set_model(Some(&gtk::NoSelection::new(Some((*sorted).clone()))));
        view.connect_activate(move |_, position| {
            let part = with_row(sorted.item(position), |row| {
                (!row.itself).then(|| row.part.clone())
            });
            if let Some(part) = part.flatten() {
                on_open(&part);
            }
        });
        Self { view, rows }
    }

    pub fn show(&self, rows: Vec<Row>) {
        let rows: Vec<glib::BoxedAnyObject> =
            rows.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.rows.splice(0, self.rows.n_items(), &rows);
        if !rows.is_empty() {
            self.view
                .scroll_to(0, None, gtk::ListScrollFlags::NONE, None);
        }
    }
}
