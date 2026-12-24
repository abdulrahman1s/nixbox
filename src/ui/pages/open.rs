//! The dialogs that pages open.

use crate::structures::{App, AppStatus, CatalogPackage};
use crate::ui::Window;
use crate::ui::dialogs::{AddDialog, AppDialog, PackageDialog};

/// The app as the last check found it.
pub fn find_status(window: &Window, app: &App) -> Option<AppStatus> {
    window
        .statuses()
        .into_iter()
        .find(|status| status.app.as_ref() == app)
}

pub fn open_app(window: &Window, status: AppStatus) {
    AppDialog::new(window, status).present();
}

pub fn open_package(window: &Window, package: &CatalogPackage) {
    PackageDialog::new(window, package.clone()).present();
}

/// Add an app from a GitHub link.
pub fn open_link(window: &Window, link: &str) {
    AddDialog::new(window, link).present();
}
