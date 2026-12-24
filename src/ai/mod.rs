//! Ask Claude Code or Codex for one structured answer.
//!
//! Both run with the user's own login, but as a plain text model: no tools, no
//! settings or plugins of the user, an empty working folder. What they read
//! includes files from strangers (a README, a release), so an answer is only
//! ever data that the caller checks; it cannot do anything by itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Map, Value, json};

use crate::changes::event::Part;
use crate::config::paths::home;
use crate::util::text::{find, regex, start};
use crate::util::{json as js, process};

pub const TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const EFFORTS: [(&str, &str); 5] = [("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high"), ("max", "Maximum")];
const CLAUDE_MODELS: [(&str, &str); 4] = [("sonnet", "Sonnet"), ("opus", "Opus"), ("fable", "Fable"), ("haiku", "Haiku")];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assistant {
    Claude,
    Codex,
}

pub const ASSISTANTS: [Assistant; 2] = [Assistant::Claude, Assistant::Codex];

impl Assistant {
    pub fn named(command: &str) -> Option<Assistant> {
        ASSISTANTS.into_iter().find(|assistant| assistant.command() == command)
    }

    pub fn command(self) -> &'static str {
        match self {
            Assistant::Claude => "claude",
            Assistant::Codex => "codex",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Assistant::Claude => "Claude",
            Assistant::Codex => "Codex",
        }
    }
}

/// Who writes, and how. An empty model or effort is picked automatically, and
/// raised when the first answers do not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub assistant: Assistant,
    pub model: String,
    pub effort: String,
}

/// What was asked for now, instead of what is saved.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    pub assistant: Option<Assistant>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub title: String,
    /// The efforts it knows.
    pub efforts: Vec<&'static str>,
}

fn folder(variable: &str, name: &str) -> PathBuf {
    std::env::var_os(variable).filter(|path| !path.is_empty()).map_or_else(|| home().join(name), PathBuf::from)
}

fn all_efforts() -> Vec<&'static str> {
    EFFORTS.iter().map(|(id, _)| *id).collect()
}

/// The models of an assistant, best known first.
pub fn models(assistant: Assistant) -> Vec<Model> {
    match assistant {
        Assistant::Claude => claude_models(&folder("CLAUDE_CONFIG_DIR", ".claude")),
        Assistant::Codex => codex_models(&folder("CODEX_HOME", ".codex")),
    }
}

fn read(file: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The short names always run the newest model of their kind; the list that
/// Claude Code keeps for its own menu tells which version that is. Another
/// version of Claude Code may have no such list; the names still work.
fn claude_models(folder: &Path) -> Vec<Model> {
    let files = std::fs::read_dir(folder.join("cache/model-catalog")).into_iter().flatten().flatten();
    let lists = files.map(|file| file.path()).filter(|path| path.to_string_lossy().ends_with("-cc.json"));
    let catalog = lists.max_by_key(|path| path.metadata().and_then(|about| about.modified()).ok()).and_then(|file| read(&file)).unwrap_or_default();
    let mut newest: HashMap<&str, &str> = HashMap::new();
    for model in catalog["catalog"]["config"]["models"].as_array().into_iter().flatten().filter(|model| js::text(model, "section") == "main") {
        if let (Some(kind), Some(name)) = (js::text(model, "id").split('-').nth(1), model["name"].as_str()) {
            newest.entry(kind).or_insert(name);
        }
    }
    let model = |(id, title): (&str, &str)| Model { id: id.into(), title: newest.get(id).copied().unwrap_or(title).into(), efforts: all_efforts() };
    CLAUDE_MODELS.into_iter().map(model).collect()
}

/// All that Codex offers this account. Those it leaves out of its own menu work
/// too, except its internal ones; they come last.
fn codex_models(folder: &Path) -> Vec<Model> {
    let listed = read(&folder.join("models_cache.json")).unwrap_or_default();
    let mut models: Vec<&Value> =
        listed["models"].as_array().into_iter().flatten().filter(|model| !js::text(model, "slug").is_empty() && !js::text(model, "slug").starts_with("codex-")).collect();
    models.sort_by_key(|model| js::text(model, "visibility") != "list");
    let model = |model: &Value| {
        let id = js::text(model, "slug");
        let title = Some(js::text(model, "display_name")).filter(|title| !title.is_empty()).unwrap_or(id);
        let levels: Vec<&str> = model["supported_reasoning_levels"].as_array().into_iter().flatten().map(|level| js::text(level, "effort")).collect();
        Model {
            id: id.into(),
            title: regex!(r"(?<=\d)-").replace_all(title, " ").into_owned(),
            efforts: levels.iter().filter_map(|level| EFFORTS.iter().find(|(id, _)| id == level)).map(|(id, _)| *id).collect(),
        }
    };
    models.into_iter().map(model).collect()
}

/// The efforts of a model, or all when it is picked automatically.
pub fn efforts(models: &[Model], model: &str) -> Vec<&'static str> {
    models.iter().find(|known| known.id == model).map_or_else(all_efforts, |known| known.efforts.clone())
}

/// The Choice out of the saved one ({"assistant": ..., "claude": {...}}) and
/// what was asked for now; None when nothing is installed.
pub fn choice(saved: &Value, asked: &Asked, there: &[Assistant]) -> Option<Choice> {
    choice_with(saved, asked, there, &models)
}

fn choice_with(saved: &Value, asked: &Asked, there: &[Assistant], models: &dyn Fn(Assistant) -> Vec<Model>) -> Option<Choice> {
    let wanted = asked.assistant.or_else(|| Assistant::named(js::text(saved, "assistant")));
    let assistant = wanted.filter(|assistant| there.contains(assistant)).or_else(|| there.first().copied())?;
    let own = &saved[assistant.command()];
    let pick = |asked: &Option<String>, name| asked.clone().unwrap_or_else(|| js::text(own, name).to_owned());
    let (mut model, mut effort, models) = (pick(&asked.model, "model"), pick(&asked.effort, "effort"), models(assistant));
    // A model can be gone since it was saved.
    if !models.iter().any(|known| known.id == model) {
        model.clear();
    }
    if !efforts(&models, &model).contains(&effort.as_str()) {
        effort.clear();
    }
    Some(Choice { assistant, model, effort })
}

/// `saved` with this choice, for the next time.
pub fn remember(saved: Value, chosen: &Choice) -> Value {
    let mut saved = if let Value::Object(saved) = saved { saved } else { Map::new() };
    saved.insert("assistant".into(), json!(chosen.assistant.command()));
    saved.insert(chosen.assistant.command().into(), json!({"model": chosen.model, "effort": chosen.effort}));
    Value::Object(saved)
}

/// The ones that are installed.
pub fn available() -> Vec<Assistant> {
    ASSISTANTS.into_iter().filter(|assistant| process::which(assistant.command()).is_some()).collect()
}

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
pub fn question(chosen: &Choice, prompt: &str, pictures: &[Vec<u8>]) -> String {
    if chosen.assistant != Assistant::Claude || pictures.is_empty() {
        return prompt.into();
    }
    let picture =
        |data: &Vec<u8>| json!({"type": "image", "source": {"type": "base64", "media_type": format!("image/{}", picture_type(data)), "data": BASE64_STANDARD.encode(data)}});
    let mut content: Vec<Value> = pictures.iter().map(picture).collect();
    content.push(json!({"type": "text", "text": prompt}));
    js::ascii(&json!({"type": "user", "message": {"role": "user", "content": content}})) + "\n"
}

/// How to ask.
#[derive(Default)]
pub struct Way<'a> {
    /// Raise what was left to choose, for when the usual did not manage.
    pub hard: bool,
    /// Leave out the summary of the thinking, which `claude --help` does not
    /// list and another version may not know.
    pub silent: bool,
    /// Files.
    pub pictures: &'a [PathBuf],
}

/// The command that reads the `question`. Codex gets its schema from `folder`.
pub fn request(chosen: &Choice, system: &str, schema: &Value, folder: &Path, way: &Way) -> std::io::Result<Vec<String>> {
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
        add(&["--safe-mode", "--tools", "", "--strict-mcp-config", "--no-session-persistence", "--system-prompt", system, "--json-schema", &js::ascii(schema)]);
        if !way.silent {
            add(&["--thinking-display", "summarized"]);
        }
        if !way.pictures.is_empty() {
            add(&["--input-format", "stream-json"]);
        }
        add(&["--output-format", "stream-json", "--verbose", "--include-partial-messages"]);
        return Ok(words);
    }
    let file = folder.join("schema.json");
    std::fs::write(&file, js::ascii(schema))?;
    add(&["codex", "exec", "--json", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only"]);
    for picture in way.pictures {
        add(&[&format!("--image={}", picture.display())]);
    }
    for feature in ["shell_tool", "unified_exec", "plugins", "apps", "hooks", "skill_search", "multi_agent"] {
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
    add(&["-c", "web_search=disabled", "-c", &format!("model_reasoning_effort={effort}"), "-c", "model_reasoning_summary=detailed"]);
    add(&["-c", &format!("developer_instructions={}", js::ascii(&system)), "--output-schema", &file.to_string_lossy(), "-"]);
    Ok(words)
}

/// The JSON of an answer that is still being written, for people.
fn readable(raw: &str) -> String {
    // The end can still become a field name, or an escaped character.
    let raw = find(regex!(r#""?\s*[,}]?\s*(?:"\w*"?:?\s*"?)?\z"#), raw).map_or(raw, |end| &raw[..end.start()]);
    let raw = find(regex!(r"(?s)\A(?:[^\\]|\\u[0-9a-fA-F]{4}|\\[^u])*"), raw).map_or("", |found| found.as_str());
    if raw == "{" {
        return String::new();
    }
    let raw = regex!(r#"(?:^\{|"?,)\s*"(\w+)":\s*"?"#).replace_all(raw, r"\n${1}: ");
    let (mut found, mut rest) = (String::new(), raw.as_ref());
    while let Some(at) = rest.find('\\') {
        found.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let code = rest.strip_prefix('u').and_then(|digits| digits.get(..4)).and_then(|digits| u32::from_str_radix(digits, 16).ok());
        if let Some(code) = code {
            found.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            rest = &rest[5..];
        } else if let Some(character) = rest.chars().next() {
            match character {
                'n' => found.push('\n'),
                't' => found.push('\t'),
                'r' | 'b' | 'f' => (),
                other => found.push(other),
            }
            rest = &rest[character.len_utf8()..];
        }
    }
    found + rest
}

/// Follows the events of an assistant.
pub struct Reader {
    assistant: Assistant,
    raw: String,
    shown: String,
    answer: Option<Value>,
    error: String,
}

impl Reader {
    pub fn new(assistant: Assistant) -> Self {
        Reader { assistant, raw: String::new(), shown: String::new(), answer: None, error: String::new() }
    }

    /// What there is to show of a line: new text of the thinking or the answer.
    pub fn feed(&mut self, line: &str) -> Option<(Part, String)> {
        let event: Value = serde_json::from_str(line).ok()?;
        let new = match self.assistant {
            Assistant::Claude => self.read_claude(&event),
            Assistant::Codex => self.read_codex(&event),
        };
        new.filter(|(_, text)| !text.is_empty())
    }

    /// What became readable of the answer since the last time.
    fn more(&mut self) -> (Part, String) {
        let now = readable(&self.raw);
        let new = now.chars().skip(self.shown.chars().count()).collect();
        self.shown = now;
        (Part::Answer, new)
    }

    fn read_claude(&mut self, event: &Value) -> Option<(Part, String)> {
        if js::text(event, "type") == "result" {
            self.answer = if js::flag(event, "is_error", false) { None } else { event.get("structured_output").cloned() };
            self.error = js::text(event, "result").into();
        }
        if js::text(event, "type") != "stream_event" {
            return None;
        }
        let (event, delta) = (&event["event"], &event["event"]["delta"]);
        match js::text(delta, "type") {
            _ if js::text(event, "type") == "content_block_start" => {
                self.raw.clear();
                self.shown.clear();
                Some((Part::Thinking, if js::text(&event["content_block"], "type") == "tool_use" { "" } else { "\n\n" }.into()))
            }
            "thinking_delta" => Some((Part::Thinking, js::text(delta, "thinking").into())),
            "text_delta" => Some((Part::Thinking, js::text(delta, "text").into())),
            "input_json_delta" => {
                self.raw += js::text(delta, "partial_json");
                Some(self.more())
            }
            _ => None,
        }
    }

    /// Codex tells what it thought in headlines, and its answer in one piece.
    fn read_codex(&mut self, event: &Value) -> Option<(Part, String)> {
        let (item, text) = (&event["item"], js::text(&event["item"], "text"));
        match (js::text(event, "type"), js::text(item, "type")) {
            ("error" | "turn.failed", _) => {
                let message = Some(js::text(event, "message")).filter(|message| !message.is_empty());
                self.error = message.unwrap_or_else(|| js::text(&event["error"], "message")).into();
                None
            }
            ("item.completed", "reasoning") => Some((Part::Thinking, format!("\n{}", text.replace("**", "")))),
            ("item.completed", "agent_message") => {
                let Ok(answer) = serde_json::from_str(text) else { return Some((Part::Thinking, format!("\n\n{text}"))) };
                (self.answer, self.raw, self.shown) = (Some(answer), text.into(), String::new());
                Some(self.more())
            }
            _ => None,
        }
    }

    /// The whole answer, or why there is none.
    pub fn result(&self) -> Result<Value, String> {
        let answer = self.answer.as_ref().filter(|answer| answer.is_object()).cloned();
        answer.ok_or_else(|| if self.error.is_empty() { "no answer".into() } else { start(&self.error, 600).into() })
    }
}

#[cfg(test)]
fn flag_value<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
    words.iter().position(|word| word == flag).map(|at| words[at + 1].as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::choices;

    fn chosen(assistant: Assistant, model: &str, effort: &str) -> Choice {
        Choice { assistant, model: model.into(), effort: effort.into() }
    }

    fn asked(assistant: Assistant, way: &Way, folder: &Path) -> Vec<String> {
        request(&chosen(assistant, "", ""), "s", &json!({}), folder, way).unwrap()
    }

    #[test]
    fn no_tools() {
        let folder = tempfile::tempdir().unwrap();
        let words = asked(Assistant::Claude, &Way::default(), folder.path());
        assert_eq!(flag_value(&words, "--tools"), Some(""));
        assert!(words.contains(&"--strict-mcp-config".into()));
        let mut reader = Reader::new(Assistant::Claude);
        reader.feed(r#"{"type": "result", "structured_output": {"a": 1}}"#);
        assert_eq!(reader.result(), Ok(json!({"a": 1})));
        reader.feed(r#"{"type": "result", "is_error": true, "result": "limit reached"}"#);
        assert_eq!(reader.result(), Err("limit reached".into()));
        let words = asked(Assistant::Codex, &Way::default(), folder.path());
        assert_eq!(flag_value(&words, "--sandbox"), Some("read-only"));
        assert!(words.contains(&"shell_tool".into()));
    }

    #[test]
    fn pictures_go_along() {
        let (folder, picture) = (tempfile::tempdir().unwrap(), vec![b"\x89PNG".to_vec()]);
        let files = [folder.path().join("picture1.png")];
        let way = Way { pictures: &files, ..Way::default() };
        assert_eq!(flag_value(&asked(Assistant::Claude, &way, folder.path()), "--input-format"), Some("stream-json"));
        assert!(asked(Assistant::Codex, &way, folder.path()).contains(&format!("--image={}", files[0].display())));
        let (claude, codex) = (chosen(Assistant::Claude, "", ""), chosen(Assistant::Codex, "", ""));
        let content: Value = serde_json::from_str(&question(&claude, "why?", &picture)).unwrap();
        let content = &content["message"]["content"];
        assert_eq!((&content[0]["source"]["media_type"], &content[0]["source"]["data"], &content[1]["text"]), (&json!("image/png"), &json!("iVBORw=="), &json!("why?")));
        assert_eq!((question(&codex, "why?", &picture), question(&claude, "why?", &[])), ("why?".into(), "why?".into()));
    }

    #[test]
    fn the_answer_is_readable_while_it_is_written() {
        let answer = json!({"possible": true, "reason": "", "name": "Hex \"Tool\"", "presets": ["gpu", "x11"], "package": "{ lib }:\n  a = \"b\", c = \"é\\\\n\";\n"});
        for whole in [js::ascii(&answer), js::line(&answer)] {
            let (mut reader, mut seen) = (Reader::new(Assistant::Claude), String::new());
            for part in whole.chars().collect::<Vec<_>>().chunks(3) {
                let delta = json!({"type": "input_json_delta", "partial_json": part.iter().collect::<String>()});
                if let Some((part, text)) = reader.feed(&json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": delta}}).to_string()) {
                    assert_eq!(part, Part::Answer);
                    seen += &text;
                }
            }
            assert_eq!(seen, readable(&whole));
            assert!(seen.contains("\nname: Hex \"Tool\"\n"), "{seen}");
            assert!(seen.contains("package: { lib }:\n  a = \"b\", c = \"é\\\\n\";"), "{seen}");
        }
    }

    #[test]
    fn codex_events() {
        let mut reader = Reader::new(Assistant::Codex);
        let thought = reader.feed(r#"{"type": "item.completed", "item": {"type": "reasoning", "text": "**Checking**"}}"#);
        assert_eq!(thought, Some((Part::Thinking, "\nChecking".into())));
        assert_eq!(reader.feed("Reading prompt from stdin"), None);
        reader.feed(r#"{"type": "turn.failed", "error": {"message": "usage limit"}}"#);
        assert_eq!(reader.result(), Err("usage limit".into()));
        reader.feed(r#"{"type": "item.completed", "item": {"type": "agent_message", "text": "{\"a\": 1}"}}"#);
        assert_eq!(reader.result(), Ok(json!({"a": 1})));
    }

    #[test]
    fn model_and_effort() {
        let folder = tempfile::tempdir().unwrap();
        let flags = |chosen: &Choice, hard| {
            let words = request(chosen, "s", &json!({}), folder.path(), &Way { hard, ..Way::default() }).unwrap();
            let effort = words.iter().find_map(|word| word.strip_prefix("model_reasoning_effort=")).or_else(|| flag_value(&words, "--effort"));
            (flag_value(&words, "--model").unwrap_or("").to_owned(), effort.unwrap_or("").to_owned())
        };
        let pair = |model: &str, effort: &str| (model.to_owned(), effort.to_owned());
        assert_eq!([false, true].map(|hard| flags(&chosen(Assistant::Claude, "", ""), hard)), [pair("sonnet", ""), pair("opus", "")]);
        assert_eq!(flags(&chosen(Assistant::Claude, "fable", "low"), true), pair("fable", "low"));
        assert_eq!([false, true].map(|hard| flags(&chosen(Assistant::Codex, "", ""), hard)), [pair("", "high"), pair("", "xhigh")]);
        assert_eq!(flags(&chosen(Assistant::Codex, "gpt-x", "max"), true), pair("gpt-x", "max"));
    }

    #[test]
    fn versions_of_claude_models() {
        let folder = tempfile::tempdir().unwrap();
        let names = || claude_models(folder.path()).into_iter().map(|model| model.title).collect::<Vec<_>>();
        assert_eq!(names(), ["Sonnet", "Opus", "Fable", "Haiku"]);
        let file = folder.path().join("cache/model-catalog/x-cc.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let model = |(name, section): (&str, &str)| json!({"id": format!("claude-{}", name.to_lowercase().replace(' ', "-")), "name": name, "section": section});
        let listed = [("Opus 9.1", "main"), ("Opus 9", "main"), ("Sonnet 8", "overflow"), ("Haiku 7", "main")].map(model);
        std::fs::write(&file, json!({"catalog": {"config": {"models": listed}}}).to_string()).unwrap();
        assert_eq!(names(), ["Sonnet", "Opus 9.1", "Fable", "Haiku 7"]);
        std::fs::write(&file, "[]").unwrap();
        assert_eq!(names(), ["Sonnet", "Opus", "Fable", "Haiku"]);
    }

    #[test]
    fn the_choice_is_kept_for_each_assistant() {
        let folder = tempfile::tempdir().unwrap();
        let (state, list) = (folder.path().join("state"), folder.path().join("models_cache.json"));
        let listed = json!({"models": [{"slug": "gpt-old", "visibility": "hide", "supported_reasoning_levels": []},
            {"slug": "gpt-x", "display_name": "GPT-6-X", "visibility": "list", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "odd"}]},
            {"slug": "codex-review", "visibility": "hide", "supported_reasoning_levels": []}]});
        std::fs::write(&list, listed.to_string()).unwrap();
        let model = |id: &str, title: &str, efforts| Model { id: id.into(), title: title.into(), efforts };
        assert_eq!(codex_models(folder.path()), [model("gpt-x", "GPT-6 X", vec!["low"]), model("gpt-old", "gpt-old", vec![])]);

        let models = |assistant| if assistant == Assistant::Claude { claude_models(folder.path()) } else { codex_models(folder.path()) };
        let load = |asked: &Asked| choice_with(choices::load_settings(&state).get("ai").unwrap_or(&Value::Null), asked, &ASSISTANTS, &models).unwrap();
        assert_eq!(load(&Asked::default()), chosen(Assistant::Claude, "", ""));
        choices::save_limits(&state, 5, 0);
        choices::save_choice(&state, &chosen(Assistant::Claude, "opus", "max"));
        choices::save_choice(&state, &chosen(Assistant::Codex, "gpt-x", "low"));
        choices::save_limits(&state, 7, 0);
        assert_eq!((load(&Asked::default()), choices::load_limits(&state)), (chosen(Assistant::Codex, "gpt-x", "low"), (7, 0)));
        let wanted = |assistant, effort: Option<&str>| Asked { assistant: Some(assistant), model: None, effort: effort.map(str::to_owned) };
        assert_eq!(load(&wanted(Assistant::Claude, None)), chosen(Assistant::Claude, "opus", "max"));
        // This model does not know that effort.
        assert_eq!(load(&wanted(Assistant::Codex, Some("max"))), chosen(Assistant::Codex, "gpt-x", ""));
        std::fs::remove_file(list).unwrap();
        assert_eq!(load(&Asked::default()), chosen(Assistant::Codex, "", "low"));
        assert_eq!(choice(&Value::Null, &Asked::default(), &[]), None);
    }
}
