use super::Source;
use crate::structures::{App, Release};
use crate::utils::{Error, Result};

pub struct Nixpkgs;

fn no_releases(app: &App) -> Error {
    Error::new(format!("{} has no releases of its own", app.name))
}

impl Source for Nixpkgs {
    fn latest(&self, app: &App) -> Result<String> {
        Err(no_releases(app))
    }

    fn resolve(&self, app: &App, _: &str) -> Result<Release> {
        Err(no_releases(app))
    }

    fn url(&self, app: &App, _: &str) -> Result<String> {
        Err(no_releases(app))
    }

    fn notes_url(&self, app: &App, _: &str) -> String {
        let name = &app.attribute;
        format!("https://search.nixos.org/packages?channel=unstable&show={name}&query={name}")
    }
}
