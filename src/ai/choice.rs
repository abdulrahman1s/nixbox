use serde_json::{Map, Value, json};

use crate::ai::models;
use crate::structures::{ASSISTANTS, Assistant, AssistantChoice, AssistantModel, AssistantRequest};
use crate::utils::{json as js, process};

/// The Choice out of the saved one ({"assistant": ..., "claude": {...}}) and
/// what was asked for now; None when nothing is installed.
pub fn choose(
    saved: &Value,
    asked: &AssistantRequest,
    there: &[Assistant],
) -> Option<AssistantChoice> {
    choose_with(saved, asked, there, &models::fetch)
}

fn choose_with(
    saved: &Value,
    asked: &AssistantRequest,
    there: &[Assistant],
    models: &dyn Fn(Assistant) -> Vec<AssistantModel>,
) -> Option<AssistantChoice> {
    let wanted = asked
        .assistant
        .or_else(|| Assistant::named(js::text(saved, "assistant")));
    let assistant = wanted
        .filter(|assistant| there.contains(assistant))
        .or_else(|| there.first().copied())?;
    let own = &saved[assistant.command()];
    let pick = |asked: &Option<String>, name| {
        asked
            .clone()
            .unwrap_or_else(|| js::text(own, name).to_owned())
    };
    let (mut model, mut effort, models) = (
        pick(&asked.model, "model"),
        pick(&asked.effort, "effort"),
        models(assistant),
    );
    // A model can be gone since it was saved.
    if !models.iter().any(|known| known.id == model) {
        model.clear();
    }
    if !models::find_efforts(&models, &model).contains(&effort.as_str()) {
        effort.clear();
    }
    Some(AssistantChoice {
        assistant,
        model,
        effort,
    })
}

/// `saved` with this choice, for the next time.
pub fn remember(saved: Value, chosen: &AssistantChoice) -> Value {
    let mut saved = if let Value::Object(saved) = saved {
        saved
    } else {
        Map::new()
    };
    saved.insert("assistant".into(), json!(chosen.assistant.command()));
    saved.insert(
        chosen.assistant.command().into(),
        json!({"model": chosen.model, "effort": chosen.effort}),
    );
    Value::Object(saved)
}

/// The ones that are installed.
pub fn find_installed() -> Vec<Assistant> {
    ASSISTANTS
        .into_iter()
        .filter(|assistant| process::which(assistant.command()).is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::models::{claude_models, codex_models};
    use crate::config::choices;

    fn chosen(assistant: Assistant, model: &str, effort: &str) -> AssistantChoice {
        AssistantChoice {
            assistant,
            model: model.into(),
            effort: effort.into(),
        }
    }

    #[test]
    fn the_choice_is_kept_for_each_assistant() {
        let folder = tempfile::tempdir().unwrap();
        let (state, list) = (
            folder.path().join("state"),
            folder.path().join("models_cache.json"),
        );
        let listed = json!({"models": [{"slug": "gpt-old", "visibility": "hide", "supported_reasoning_levels": []},
            {"slug": "gpt-x", "display_name": "GPT-6-X", "visibility": "list", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "odd"}]},
            {"slug": "codex-review", "visibility": "hide", "supported_reasoning_levels": []}]});
        std::fs::write(&list, listed.to_string()).unwrap();
        let model = |id: &str, title: &str, efforts| AssistantModel {
            id: id.into(),
            title: title.into(),
            efforts,
        };
        assert_eq!(
            codex_models(folder.path()),
            [
                model("gpt-x", "GPT-6 X", vec!["low"]),
                model("gpt-old", "gpt-old", vec![])
            ]
        );

        let models = |assistant| {
            if assistant == Assistant::Claude {
                claude_models(folder.path())
            } else {
                codex_models(folder.path())
            }
        };
        let load = |asked: &AssistantRequest| {
            choose_with(
                choices::load(&state).get("ai").unwrap_or(&Value::Null),
                asked,
                &ASSISTANTS,
                &models,
            )
            .unwrap()
        };
        assert_eq!(
            load(&AssistantRequest::default()),
            chosen(Assistant::Claude, "", "")
        );
        choices::save_limits(&state, 5, 0).unwrap();
        choices::save_choice(&state, &chosen(Assistant::Claude, "opus", "max"));
        choices::save_choice(&state, &chosen(Assistant::Codex, "gpt-x", "low"));
        choices::save_limits(&state, 7, 0).unwrap();
        assert_eq!(
            (
                load(&AssistantRequest::default()),
                choices::load_limits(&state)
            ),
            (chosen(Assistant::Codex, "gpt-x", "low"), (7, 0))
        );
        let wanted = |assistant, effort: Option<&str>| AssistantRequest {
            assistant: Some(assistant),
            model: None,
            effort: effort.map(str::to_owned),
        };
        assert_eq!(
            load(&wanted(Assistant::Claude, None)),
            chosen(Assistant::Claude, "opus", "max")
        );
        // This model does not know that effort.
        assert_eq!(
            load(&wanted(Assistant::Codex, Some("max"))),
            chosen(Assistant::Codex, "gpt-x", "")
        );
        std::fs::remove_file(list).unwrap();
        assert_eq!(
            load(&AssistantRequest::default()),
            chosen(Assistant::Codex, "", "low")
        );
        assert_eq!(
            choose(&Value::Null, &AssistantRequest::default(), &[]),
            None
        );
    }
}
