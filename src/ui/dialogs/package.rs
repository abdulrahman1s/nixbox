use std::rc::Rc;

use crate::structures::CatalogPackage;
use crate::ui::Window;

/// The page of a package that is not installed yet.
pub struct PackageDialog {}

impl PackageDialog {
    pub fn new(_window: &Window, _package: CatalogPackage) -> Rc<Self> {
        todo!()
    }

    pub fn present(self: &Rc<Self>) {
        todo!()
    }
}
