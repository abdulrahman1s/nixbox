use std::fmt;

use serde_json::{Map, Value, json};

use super::{Notes, Release};
use crate::config::registry;
use crate::sources::{self, Source};
use crate::utils::platform::{SYSTEM, X86_64};
use crate::utils::{Error, Result, VERSION_PATTERN, fill_template, json as js};

/// In the order in which the window lists them.
pub const CATEGORIES: [&str; 9] = [
    "AI",
    "Development",
    "Internet",
    "Media",
    "Office",
    "Games",
    "System",
    "Terminal",
    "Other",
];

const COMMON_FIELDS: [&str; 11] = [
    "id",
    "type",
    "pins",
    "name",
    "summary",
    "category",
    "icon",
    "package",
    "aliases",
    "hidden",
    "extraFiles",
];

/// What an app.json may say about its releases, as in the module's `apps`.
const RELEASE_FIELDS: [&str; 13] = [
    "type",
    "attribute",
    "repo",
    "follow",
    "extension",
    "page",
    "tag",
    "asset",
    "assets",
    "pattern",
    "listTags",
    "allNotes",
    "extraFiles",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Installed as nixpkgs has it, so a system update brings new versions.
    Nixpkgs,
    /// A file of a GitHub release.
    Github,
    /// Built from the source of a release, or of the newest commit.
    Repository,
    Npm,
    /// An extension of the Visual Studio Marketplace, as publisher.name.
    Vscode,
    /// Files that a web page links to, such as a Python package index.
    Page,
    ClaudeCode,
    Chatgpt,
}

impl SourceKind {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "nixpkgs" => Self::Nixpkgs,
            "github" => Self::Github,
            "source" => Self::Repository,
            "npm" => Self::Npm,
            "vscode" => Self::Vscode,
            "page" => Self::Page,
            "claude-code" => Self::ClaudeCode,
            "chatgpt" => Self::Chatgpt,
            _ => return None,
        })
    }

    /// The fields of a definition besides the common ones.
    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Nixpkgs => &["attribute"],
            Self::Github => &[
                "repo", "asset", "assets", "tag", "listTags", "pattern", "allNotes",
            ],
            Self::ClaudeCode => &["repo", "asset", "tag", "listTags", "pattern", "allNotes"],
            Self::Repository => &[
                "repo", "asset", "tag", "listTags", "pattern", "allNotes", "follow",
            ],
            Self::Npm => &["repo", "tag"],
            Self::Vscode => &["extension"],
            Self::Page => &["page", "asset", "pattern"],
            Self::Chatgpt => &[],
        }
    }

    fn source(self) -> &'static dyn Source {
        match self {
            Self::Nixpkgs => &sources::Nixpkgs,
            Self::Github => &sources::Github,
            Self::Repository => &sources::Repository,
            Self::Npm => &sources::Npm,
            Self::Vscode => &sources::Vscode,
            Self::Page => &sources::Page,
            Self::ClaudeCode => &sources::ClaudeCode,
            Self::Chatgpt => &sources::Chatgpt,
        }
    }
}

/// Two are the same when their ids are; everything else can change while the
/// program runs.
#[derive(Debug, Clone)]
pub struct App {
    /// Key in the versions file.
    pub id: String,
    pub name: String,
    pub summary: String,
    /// The versions file its pin is in.
    pub file: &'static str,
    /// One of CATEGORIES.
    pub category: String,
    /// Icon theme name.
    pub icon: Option<String>,
    /// Nix pname, when it differs from the id.
    pub package: Option<String>,
    pub aliases: Vec<String>,
    /// Pinned for the flake's package outputs, but not installed here.
    pub hidden: bool,
    /// From the added-apps folder.
    pub added: bool,
    /// Other files of the tagged source that the package needs: pin field, path.
    pub extra_files: Vec<(String, String)>,
    /// Installed by the configuration itself, perhaps inside another package,
    /// so the names in the system need not show it.
    pub indirect: bool,
    /// Takes effect with a restart.
    pub kernel_module: bool,
    pub gui: bool,
    pub sandboxed: bool,
    /// The assistant can start it and read about it.
    pub fixable: bool,
    /// Its whole app.json.
    pub info: Value,

    pub kind: SourceKind,
    pub repo: String,
    /// The file for x86_64-linux. `{v}` is the version, here and in `tag`.
    pub asset: String,
    /// Those for other systems: system, file.
    pub assets: Vec<(String, String)>,
    pub tag: String,
    /// Repositories that release several products need their tags listed.
    pub list_tags: bool,
    pub pattern: String,
    /// Off where nightly builds are tagged like releases.
    pub all_notes: bool,
    pub follow_commits: bool,
    pub extension: String,
    /// Ends with a slash.
    pub page: String,
    pub attribute: String,
}

impl PartialEq for App {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for App {}

impl App {
    /// From an entry of the module's `apps` option.
    pub fn from_definition(info: &Value) -> Result<Self> {
        let id = js::text(info, "id");
        let invalid = |reason: String| {
            let id = if id.is_empty() { "an app" } else { id };
            Error::new(format!("the definition of {id} is wrong: {reason}"))
        };
        let Some(fields) = info.as_object() else {
            return Err(invalid("it is no object".into()));
        };
        let type_name = fields
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("github");
        let Some(kind) = SourceKind::parse(type_name) else {
            return Err(invalid(format!("unknown type '{type_name}'")));
        };

        for (name, value) in fields {
            let name = name.as_str();
            let known = COMMON_FIELDS.contains(&name) || kind.fields().contains(&name);
            if !value.is_null() && !known {
                return Err(invalid(format!(
                    "'{name}' means nothing for the type {type_name}"
                )));
            }
        }
        for name in ["id", "name", "summary"] {
            if !fields.get(name).is_some_and(Value::is_string) {
                return Err(invalid(format!("'{name}' is missing")));
            }
        }

        let text = |name: &str| fields.get(name).and_then(Value::as_str).map(str::to_owned);
        let category = text("category").filter(|name| CATEGORIES.contains(&name.as_str()));
        let pairs = |name: &str| -> Vec<(String, String)> {
            let pairs = fields.get(name).and_then(Value::as_object);
            pairs
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect()
        };

        Ok(Self {
            id: id.into(),
            name: text("name").unwrap_or_default(),
            summary: text("summary").unwrap_or_default(),
            file: if js::text(info, "pins") == "local" {
                registry::local_pins()
            } else {
                registry::shared_pins()
            },
            category: category.unwrap_or_else(|| "Other".into()),
            icon: text("icon"),
            package: text("package"),
            aliases: js::texts(info, "aliases"),
            hidden: js::flag(info, "hidden", false),
            added: false,
            extra_files: pairs("extraFiles"),
            indirect: false,
            kernel_module: false,
            gui: false,
            sandboxed: false,
            fixable: false,
            info: Value::Null,
            kind,
            repo: text("repo").unwrap_or_default(),
            asset: text("asset").unwrap_or_default(),
            assets: pairs("assets"),
            tag: text("tag").unwrap_or_else(|| "v{v}".into()),
            list_tags: js::flag(info, "listTags", false),
            pattern: text("pattern").unwrap_or_else(|| VERSION_PATTERN.into()),
            all_notes: js::flag(info, "allNotes", true),
            follow_commits: js::text(info, "follow") == "commits",
            extension: text("extension").unwrap_or_default(),
            page: text("page").unwrap_or_default(),
            attribute: text("attribute")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| id.into()),
        })
    }

    /// From an added-apps/<id>/app.json.
    pub fn from_added(id: &str, info: &Value) -> Result<Self> {
        for name in ["name", "summary", "icon", "command"] {
            if !info.get(name).is_some_and(Value::is_string) {
                return Err(Error::new(format!(
                    "the definition of {id} is wrong: '{name}' is missing"
                )));
            }
        }

        let mut fields = Map::new();
        for name in RELEASE_FIELDS {
            if let Some(value) = info.get(name) {
                fields.insert(name.into(), value.clone());
            }
        }
        for name in ["name", "summary", "icon", "category"] {
            fields.insert(name.into(), info.get(name).cloned().unwrap_or_default());
        }
        fields.insert("id".into(), json!(id));
        fields.insert("pins".into(), json!("local"));

        let command = js::text(info, "command");
        let names = [command.to_owned()]
            .into_iter()
            .filter(|name| !name.is_empty());
        let app = Self::from_definition(&Value::Object(fields))?;
        let gui = js::text(info, "kind") == "gui";

        Ok(Self {
            icon: app.icon.filter(|icon| !icon.is_empty()),
            aliases: names.chain(js::texts(info, "aliases")).collect(),
            added: true,
            indirect: !js::flag(info, "install", true),
            kernel_module: js::flag(info, "kernelModule", false),
            // Themes and libraries have no command.
            fixable: !command.is_empty() && !app.repo.is_empty(),
            gui,
            sandboxed: gui && js::flag(info, "sandbox", true),
            info: info.clone(),
            ..app
        })
    }

    pub fn pname(&self) -> &str {
        self.package
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.id)
    }

    /// The files of a release: system, file.
    pub fn files(&self, version: &str) -> Vec<(&str, String)> {
        let main = [(X86_64, self.asset.as_str())].into_iter();
        let others = self
            .assets
            .iter()
            .map(|(system, file)| (&**system, &**file));
        main.chain(others)
            .filter(|(_, file)| !file.is_empty())
            .map(|(system, file)| (system, fill_template(file, version)))
            .collect()
    }

    /// The file of a release for this computer.
    pub fn own_file(&self, version: &str) -> Result<String> {
        let files = self.files(version).into_iter();
        files
            .filter(|(system, _)| *system == SYSTEM)
            .map(|(_, file)| file)
            .next()
            .ok_or_else(|| Error::new(format!("{} has no release for {SYSTEM}", self.name)))
    }

    /// Its version comes with the system.
    pub fn unpinned(&self) -> bool {
        self.kind == SourceKind::Nixpkgs
    }

    pub fn latest(&self) -> Result<String> {
        self.kind.source().latest(self)
    }

    /// What a version is pinned with, and what has to be downloaded for it.
    pub fn resolve(&self, version: &str) -> Result<Release> {
        self.kind.source().resolve(self, version)
    }

    pub fn url(&self, version: &str) -> Result<String> {
        self.kind.source().url(self, version)
    }

    /// The web page about a release.
    pub fn notes_url(&self, version: &str) -> String {
        self.kind.source().notes_url(self, version)
    }

    /// Versions worth showing notes for, newest first.
    pub fn versions_between(&self, installed: &str, latest: &str) -> Result<Vec<String>> {
        if installed == latest {
            return Ok(vec![latest.into()]);
        }
        self.kind.source().versions_between(self, installed, latest)
    }

    pub fn fetch_notes(&self, version: &str) -> Result<Option<Notes>> {
        self.kind.source().fetch_notes(self, version)
    }
}

impl fmt::Display for App {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn tool(more: Value) -> App {
        App::from_definition(&definition(more)).unwrap()
    }

    fn definition(more: Value) -> Value {
        let mut info = json!({"id": "tool", "name": "Tool", "summary": ""});
        info.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        info
    }

    #[test]
    fn a_wrong_definition_is_named() {
        for more in [
            json!({"speed": 1}),
            json!({"type": "npm", "asset": "x"}),
            json!({"type": "ftp"}),
            json!({"name": null}),
        ] {
            let error = App::from_definition(&definition(more.clone())).unwrap_err();
            assert!(error.to_string().contains("tool"), "{more}");
        }
        assert_eq!(tool(json!({"pins": "local"})).file, registry::local_pins());
        assert_eq!(tool(json!({})).file, registry::shared_pins());
    }

    #[test]
    fn added_apps_from_elsewhere() {
        let added = |more: Value| {
            let mut info = json!({
                "name": "Tool", "summary": "s", "command": "tool", "icon": "",
                "configDir": "", "dataDirs": [],
            });
            info.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            App::from_added("tool", &info).unwrap()
        };

        let app = added(json!({"type": "npm", "aliases": ["t"]}));
        assert_eq!(
            app.url("2").unwrap(),
            "https://registry.npmjs.org/tool/-/tool-2.tgz"
        );
        assert_eq!((app.file, app.added), (registry::local_pins(), true));
        assert_eq!(app.aliases, ["tool", "t"]);

        let app = added(json!({
            "repo": "o/tool", "asset": "tool-{v}", "assets": {"aarch64-linux": "tool-{v}"}, "extraFiles": {"icon": "a.png"}, "allNotes": false,
        }));
        assert_eq!(
            app.url("2").unwrap(),
            "https://github.com/o/tool/releases/download/v2/tool-2"
        );
        assert_eq!(app.extra_files, [("icon".into(), "a.png".into())]);
        assert!(app.fixable && !app.all_notes);

        let app = added(json!({
            "repo": "o/tool", "asset": "tool-{v}-x64", "assets": {"aarch64-linux": "tool-{v}-arm64"},
        }));
        assert_eq!(
            app.files("2"),
            [
                ("x86_64-linux", "tool-2-x64".into()),
                ("aarch64-linux", "tool-2-arm64".into())
            ]
        );
        let app = added(json!({"repo": "o/tool", "assets": {"riscv64-linux": "tool"}}));
        assert!(app.own_file("2").is_err());

        let app = added(json!({
            "command": "", "type": "source", "repo": "o/tool", "install": false, "kernelModule": true,
        }));
        assert!(app.aliases.is_empty() && !app.fixable);
        assert!(app.indirect && app.kernel_module);
    }
}
