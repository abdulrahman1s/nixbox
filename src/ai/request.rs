use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use crate::structures::{Assistant, AssistantChoice};
use crate::utils::json as js;

pub const TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Take away the marks of a session this may have been started from.
pub fn clean_environment(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name == "CLAUDECODE" || name.to_string_lossy().starts_with("CLAUDE_CODE_") {
            command.env_remove(name);
        }
    }
}

const PNG: &[u8] = b"\x89PNG";

/// The ending of a picture's file name.
pub fn picture_type(data: &[u8]) -> &'static str {
    if data.starts_with(PNG) { "png" } else { "jpeg" }
}

/// What the command of `request` reads.
pub fn build_question(chosen: &AssistantChoice, prompt: &str, pictures: &[Vec<u8>]) -> String {
    if chosen.assistant != Assistant::Claude || pictures.is_empty() {
        return prompt.into();
    }
    let picture = |data: &Vec<u8>| json!({"type": "image", "source": {"type": "base64", "media_type": format!("image/{}", picture_type(data)), "data": BASE64_STANDARD.encode(data)}});
    let mut content: Vec<Value> = pictures.iter().map(picture).collect();
    content.push(json!({"type": "text", "text": prompt}));
    js::to_ascii(&json!({"type": "user", "message": {"role": "user", "content": content}})) + "\n"
}

/// How to ask.
#[derive(Default)]
pub struct QuestionOptions<'a> {
    /// Raise what was left to choose, for when the usual did not manage.
    pub hard: bool,
    /// Leave out the summary of the thinking, which `claude --help` does not
    /// list and another version may not know.
    pub silent: bool,
    /// Files.
    pub pictures: &'a [PathBuf],
}

/// The command that reads the `question`. Codex gets its schema from `folder`.
pub fn build_command(
    chosen: &AssistantChoice,
    system: &str,
    schema: &Value,
    folder: &Path,
    way: &QuestionOptions,
) -> std::io::Result<Vec<String>> {
    let mut words: Vec<String> = Vec::new();
    let mut add = |given: &[&str]| words.extend(given.iter().map(|&word| word.to_owned()));
    if chosen.assistant == Assistant::Claude {
        let model = if !chosen.model.is_empty() {
            &chosen.model
        } else if way.hard {
            "opus"
        } else {
            "sonnet"
        };
        add(&["claude", "-p", "--model", model]);
        if !chosen.effort.is_empty() {
            add(&["--effort", &chosen.effort]);
        }
        add(&[
            "--safe-mode",
            "--tools",
            "",
            "--strict-mcp-config",
            "--no-session-persistence",
            "--system-prompt",
            system,
            "--json-schema",
            &js::to_ascii(schema),
        ]);
        if !way.silent {
            add(&["--thinking-display", "summarized"]);
        }
        if !way.pictures.is_empty() {
            add(&["--input-format", "stream-json"]);
        }
        add(&[
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]);
        return Ok(words);
    }
    let file = folder.join("schema.json");
    std::fs::write(&file, js::to_ascii(schema))?;
    add(&[
        "codex",
        "exec",
        "--json",
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
    ]);
    for picture in way.pictures {
        add(&[&format!("--image={}", picture.display())]);
    }
    for feature in [
        "shell_tool",
        "unified_exec",
        "plugins",
        "apps",
        "hooks",
        "skill_search",
        "multi_agent",
    ] {
        add(&["--disable", feature]);
    }
    if !chosen.model.is_empty() {
        add(&["--model", &chosen.model]);
    }
    let effort = if !chosen.effort.is_empty() {
        &chosen.effort
    } else if way.hard {
        "xhigh"
    } else {
        "high"
    };
    add(&[
        "-c",
        "web_search=disabled",
        "-c",
        &format!("model_reasoning_effort={effort}"),
        "-c",
        "model_reasoning_summary=detailed",
    ]);
    add(&[
        "-c",
        &format!("developer_instructions={}", js::to_ascii(&system)),
        "--output-schema",
        &file.to_string_lossy(),
        "-",
    ]);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag_value<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
        let at = words.iter().position(|word| word == flag)?;
        Some(&words[at + 1])
    }

    fn chosen(assistant: Assistant, model: &str, effort: &str) -> AssistantChoice {
        AssistantChoice {
            assistant,
            model: model.into(),
            effort: effort.into(),
        }
    }

    fn asked(assistant: Assistant, way: &QuestionOptions, folder: &Path) -> Vec<String> {
        build_command(&chosen(assistant, "", ""), "s", &json!({}), folder, way).unwrap()
    }

    #[test]
    fn no_tools() {
        let folder = tempfile::tempdir().unwrap();
        let words = asked(
            Assistant::Claude,
            &QuestionOptions::default(),
            folder.path(),
        );
        assert_eq!(flag_value(&words, "--tools"), Some(""));
        assert!(words.contains(&"--strict-mcp-config".into()));
        let words = asked(Assistant::Codex, &QuestionOptions::default(), folder.path());
        assert_eq!(flag_value(&words, "--sandbox"), Some("read-only"));
        assert!(words.contains(&"shell_tool".into()));
    }

    #[test]
    fn pictures_go_along() {
        let (folder, picture) = (tempfile::tempdir().unwrap(), vec![b"\x89PNG".to_vec()]);
        let files = [folder.path().join("picture1.png")];
        let way = QuestionOptions {
            pictures: &files,
            ..QuestionOptions::default()
        };
        assert_eq!(
            flag_value(
                &asked(Assistant::Claude, &way, folder.path()),
                "--input-format"
            ),
            Some("stream-json")
        );
        assert!(
            asked(Assistant::Codex, &way, folder.path())
                .contains(&format!("--image={}", files[0].display()))
        );
        let (claude, codex) = (
            chosen(Assistant::Claude, "", ""),
            chosen(Assistant::Codex, "", ""),
        );
        let content: Value =
            serde_json::from_str(&build_question(&claude, "why?", &picture)).unwrap();
        let content = &content["message"]["content"];
        assert_eq!(
            (
                &content[0]["source"]["media_type"],
                &content[0]["source"]["data"],
                &content[1]["text"]
            ),
            (&json!("image/png"), &json!("iVBORw=="), &json!("why?"))
        );
        assert_eq!(
            (
                build_question(&codex, "why?", &picture),
                build_question(&claude, "why?", &[])
            ),
            ("why?".into(), "why?".into())
        );
    }

    #[test]
    fn model_and_effort() {
        let folder = tempfile::tempdir().unwrap();
        let flags = |chosen: &AssistantChoice, hard| {
            let words = build_command(
                chosen,
                "s",
                &json!({}),
                folder.path(),
                &QuestionOptions {
                    hard,
                    ..QuestionOptions::default()
                },
            )
            .unwrap();
            let effort = words
                .iter()
                .find_map(|word| word.strip_prefix("model_reasoning_effort="))
                .or_else(|| flag_value(&words, "--effort"));
            (
                flag_value(&words, "--model").unwrap_or("").to_owned(),
                effort.unwrap_or("").to_owned(),
            )
        };
        let pair = |model: &str, effort: &str| (model.to_owned(), effort.to_owned());
        assert_eq!(
            [false, true].map(|hard| flags(&chosen(Assistant::Claude, "", ""), hard)),
            [pair("sonnet", ""), pair("opus", "")]
        );
        assert_eq!(
            flags(&chosen(Assistant::Claude, "fable", "low"), true),
            pair("fable", "low")
        );
        assert_eq!(
            [false, true].map(|hard| flags(&chosen(Assistant::Codex, "", ""), hard)),
            [pair("", "high"), pair("", "xhigh")]
        );
        assert_eq!(
            flags(&chosen(Assistant::Codex, "gpt-x", "max"), true),
            pair("gpt-x", "max")
        );
    }
}
