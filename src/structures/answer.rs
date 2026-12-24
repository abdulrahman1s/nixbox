use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::structures::Grants;

/// The part of app.json that an assistant can write.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub name: String,
    pub summary: String,
    pub category: String,
    /// "gui" or "cli"
    pub kind: String,
    pub command: String,
    pub icon: String,
    pub presets: Vec<String>,
    pub folders: Vec<String>,
    pub config_dir: String,
    pub data_dirs: Vec<String>,
}

impl AppSettings {
    pub fn is_gui(&self) -> bool {
        self.kind == "gui"
    }

    pub fn grants(&self) -> Grants {
        Grants {
            presets: self.presets.clone(),
            folders: self.folders.clone(),
        }
    }

    /// What it keeps in the home folder.
    pub fn own_folders(&self) -> Vec<String> {
        let own = (!self.config_dir.is_empty()).then(|| format!(".config/{}", self.config_dir));
        own.into_iter().chain(self.data_dirs.clone()).collect()
    }

    pub fn write_to(&self, info: &mut Map<String, Value>) {
        if let Ok(Value::Object(fields)) = serde_json::to_value(self) {
            info.extend(fields);
        }
    }
}

/// What an assistant answers when it writes a package.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PackageAnswer {
    pub possible: bool,
    pub reason: String,
    #[serde(flatten)]
    pub settings: AppSettings,
    /// For the user, before installing.
    pub note: String,
    /// The whole of package.nix.
    pub package: String,
}
