use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::paths;
use crate::structures::{Assistant, AssistantModel, EFFORTS};
use crate::utils::{json as js, regex};

const CLAUDE_MODELS: [(&str, &str); 4] = [
    ("sonnet", "Sonnet"),
    ("opus", "Opus"),
    ("fable", "Fable"),
    ("haiku", "Haiku"),
];

fn config_folder(variable: &str, name: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|path| !path.is_empty())
        .map_or_else(|| paths::home().join(name), PathBuf::from)
}

fn all_efforts() -> Vec<&'static str> {
    EFFORTS.iter().map(|(id, _)| *id).collect()
}

/// The models of an assistant, best known first.
pub fn fetch(assistant: Assistant) -> Vec<AssistantModel> {
    match assistant {
        Assistant::Claude => claude_models(&config_folder("CLAUDE_CONFIG_DIR", ".claude")),
        Assistant::Codex => codex_models(&config_folder("CODEX_HOME", ".codex")),
    }
}

fn read(file: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The short names always run the newest model of their kind; the list that
/// Claude Code keeps for its own menu tells which version that is. Another
/// version of Claude Code may have no such list; the names still work.
pub(super) fn claude_models(folder: &Path) -> Vec<AssistantModel> {
    let files = std::fs::read_dir(folder.join("cache/model-catalog"))
        .into_iter()
        .flatten()
        .flatten();
    let lists = files
        .map(|file| file.path())
        .filter(|path| path.to_string_lossy().ends_with("-cc.json"));
    let catalog = lists
        .max_by_key(|path| path.metadata().and_then(|about| about.modified()).ok())
        .and_then(|file| read(&file))
        .unwrap_or_default();
    let mut newest: HashMap<&str, &str> = HashMap::new();
    for model in catalog["catalog"]["config"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| js::text(model, "section") == "main")
    {
        if let (Some(kind), Some(name)) = (
            js::text(model, "id").split('-').nth(1),
            model["name"].as_str(),
        ) {
            newest.entry(kind).or_insert(name);
        }
    }
    let model = |(id, title): (&str, &str)| AssistantModel {
        id: id.into(),
        title: newest.get(id).copied().unwrap_or(title).into(),
        efforts: all_efforts(),
    };
    CLAUDE_MODELS.into_iter().map(model).collect()
}

/// All that Codex offers this account. Those it leaves out of its own menu work
/// too, except its internal ones; they come last.
pub(super) fn codex_models(folder: &Path) -> Vec<AssistantModel> {
    let listed = read(&folder.join("models_cache.json")).unwrap_or_default();
    let mut models: Vec<&Value> = listed["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| {
            !js::text(model, "slug").is_empty() && !js::text(model, "slug").starts_with("codex-")
        })
        .collect();
    models.sort_by_key(|model| js::text(model, "visibility") != "list");
    let model = |model: &Value| {
        let id = js::text(model, "slug");
        let title = Some(js::text(model, "display_name"))
            .filter(|title| !title.is_empty())
            .unwrap_or(id);
        let levels: Vec<&str> = model["supported_reasoning_levels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|level| js::text(level, "effort"))
            .collect();
        AssistantModel {
            id: id.into(),
            title: regex!(r"(?<=\d)-").replace_all(title, " ").into_owned(),
            efforts: levels
                .iter()
                .filter_map(|level| EFFORTS.iter().find(|(id, _)| id == level))
                .map(|(id, _)| *id)
                .collect(),
        }
    };
    models.into_iter().map(model).collect()
}

/// The efforts of a model, or all when it is picked automatically.
pub fn find_efforts(models: &[AssistantModel], model: &str) -> Vec<&'static str> {
    models
        .iter()
        .find(|known| known.id == model)
        .map_or_else(all_efforts, |known| known.efforts.clone())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn versions_of_claude_models() {
        let folder = tempfile::tempdir().unwrap();
        let names = || {
            claude_models(folder.path())
                .into_iter()
                .map(|model| model.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(), ["Sonnet", "Opus", "Fable", "Haiku"]);
        let file = folder.path().join("cache/model-catalog/x-cc.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let model = |(name, section): (&str, &str)| json!({"id": format!("claude-{}", name.to_lowercase().replace(' ', "-")), "name": name, "section": section});
        let listed = [
            ("Opus 9.1", "main"),
            ("Opus 9", "main"),
            ("Sonnet 8", "overflow"),
            ("Haiku 7", "main"),
        ]
        .map(model);
        std::fs::write(
            &file,
            json!({"catalog": {"config": {"models": listed}}}).to_string(),
        )
        .unwrap();
        assert_eq!(names(), ["Sonnet", "Opus 9.1", "Fable", "Haiku 7"]);
        std::fs::write(&file, "[]").unwrap();
        assert_eq!(names(), ["Sonnet", "Opus", "Fable", "Haiku"]);
    }
}
