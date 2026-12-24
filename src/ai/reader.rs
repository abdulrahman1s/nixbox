use serde_json::Value;

use crate::structures::{AnswerPart, Assistant};
use crate::utils::{find, first_chars, json as js, regex};

/// The JSON of an answer that is still being written, for people.
fn format_partial_answer(raw: &str) -> String {
    // The end can still become a field name, or an escaped character.
    let raw = find(regex!(r#""?\s*[,}]?\s*(?:"\w*"?:?\s*"?)?\z"#), raw)
        .map_or(raw, |end| &raw[..end.start()]);
    let raw = find(regex!(r"(?s)\A(?:[^\\]|\\u[0-9a-fA-F]{4}|\\[^u])*"), raw)
        .map_or("", |found| found.as_str());
    if raw == "{" {
        return String::new();
    }
    let raw = regex!(r#"(?:^\{|"?,)\s*"(\w+)":\s*"?"#).replace_all(raw, r"\n${1}: ");
    let (mut found, mut rest) = (String::new(), raw.as_ref());
    while let Some(at) = rest.find('\\') {
        found.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let code = rest
            .strip_prefix('u')
            .and_then(|digits| digits.get(..4))
            .and_then(|digits| u32::from_str_radix(digits, 16).ok());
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
pub struct AnswerReader {
    assistant: Assistant,
    raw: String,
    shown: String,
    answer: Option<Value>,
    error: String,
}

impl AnswerReader {
    pub fn new(assistant: Assistant) -> Self {
        Self {
            assistant,
            raw: String::new(),
            shown: String::new(),
            answer: None,
            error: String::new(),
        }
    }

    /// What there is to show of a line: new text of the thinking or the answer.
    pub fn feed(&mut self, line: &str) -> Option<(AnswerPart, String)> {
        let event: Value = serde_json::from_str(line).ok()?;
        let new = match self.assistant {
            Assistant::Claude => self.read_claude(&event),
            Assistant::Codex => self.read_codex(&event),
        };
        new.filter(|(_, text)| !text.is_empty())
    }

    /// What became readable of the answer since the last time.
    fn more(&mut self) -> (AnswerPart, String) {
        let now = format_partial_answer(&self.raw);
        let new = now.chars().skip(self.shown.chars().count()).collect();
        self.shown = now;
        (AnswerPart::Answer, new)
    }

    fn read_claude(&mut self, event: &Value) -> Option<(AnswerPart, String)> {
        if js::text(event, "type") == "result" {
            self.answer = if js::flag(event, "is_error", false) {
                None
            } else {
                event.get("structured_output").cloned()
            };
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
                Some((
                    AnswerPart::Thinking,
                    if js::text(&event["content_block"], "type") == "tool_use" {
                        ""
                    } else {
                        "\n\n"
                    }
                    .into(),
                ))
            }
            "thinking_delta" => Some((AnswerPart::Thinking, js::text(delta, "thinking").into())),
            "text_delta" => Some((AnswerPart::Thinking, js::text(delta, "text").into())),
            "input_json_delta" => {
                self.raw += js::text(delta, "partial_json");
                Some(self.more())
            }
            _ => None,
        }
    }

    /// Codex tells what it thought in headlines, and its answer in one piece.
    fn read_codex(&mut self, event: &Value) -> Option<(AnswerPart, String)> {
        let (item, text) = (&event["item"], js::text(&event["item"], "text"));
        match (js::text(event, "type"), js::text(item, "type")) {
            ("error" | "turn.failed", _) => {
                let message =
                    Some(js::text(event, "message")).filter(|message| !message.is_empty());
                self.error = message
                    .unwrap_or_else(|| js::text(&event["error"], "message"))
                    .into();
                None
            }
            ("item.completed", "reasoning") => Some((
                AnswerPart::Thinking,
                format!("\n{}", text.replace("**", "")),
            )),
            ("item.completed", "agent_message") => {
                let Ok(answer) = serde_json::from_str(text) else {
                    return Some((AnswerPart::Thinking, format!("\n\n{text}")));
                };
                (self.answer, self.raw, self.shown) = (Some(answer), text.into(), String::new());
                Some(self.more())
            }
            _ => None,
        }
    }

    /// The whole answer, or why there is none.
    pub fn result(&self) -> Result<Value, String> {
        let answer = self
            .answer
            .as_ref()
            .filter(|answer| answer.is_object())
            .cloned();
        answer.ok_or_else(|| {
            if self.error.is_empty() {
                "no answer".into()
            } else {
                first_chars(&self.error, 600).into()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn answers_and_errors_of_claude() {
        let mut reader = AnswerReader::new(Assistant::Claude);
        reader.feed(r#"{"type": "result", "structured_output": {"a": 1}}"#);
        assert_eq!(reader.result(), Ok(json!({"a": 1})));
        reader.feed(r#"{"type": "result", "is_error": true, "result": "limit reached"}"#);
        assert_eq!(reader.result(), Err("limit reached".into()));
    }

    #[test]
    fn the_answer_is_readable_while_it_is_written() {
        let answer = json!({"possible": true, "reason": "", "name": "Hex \"Tool\"", "presets": ["gpu", "x11"], "package": "{ lib }:\n  a = \"b\", c = \"é\\\\n\";\n"});
        for whole in [js::to_ascii(&answer), js::to_line(&answer)] {
            let (mut reader, mut seen) = (AnswerReader::new(Assistant::Claude), String::new());
            for part in whole.chars().collect::<Vec<_>>().chunks(3) {
                let delta = json!({"type": "input_json_delta", "partial_json": part.iter().collect::<String>()});
                if let Some((part, text)) = reader.feed(&json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": delta}}).to_string()) {
                    assert_eq!(part, AnswerPart::Answer);
                    seen += &text;
                }
            }
            assert_eq!(seen, format_partial_answer(&whole));
            assert!(seen.contains("\nname: Hex \"Tool\"\n"), "{seen}");
            assert!(
                seen.contains("package: { lib }:\n  a = \"b\", c = \"é\\\\n\";"),
                "{seen}"
            );
        }
    }

    #[test]
    fn codex_events() {
        let mut reader = AnswerReader::new(Assistant::Codex);
        let thought = reader.feed(
            r#"{"type": "item.completed", "item": {"type": "reasoning", "text": "**Checking**"}}"#,
        );
        assert_eq!(thought, Some((AnswerPart::Thinking, "\nChecking".into())));
        assert_eq!(reader.feed("Reading prompt from stdin"), None);
        reader.feed(r#"{"type": "turn.failed", "error": {"message": "usage limit"}}"#);
        assert_eq!(reader.result(), Err("usage limit".into()));
        reader.feed(r#"{"type": "item.completed", "item": {"type": "agent_message", "text": "{\"a\": 1}"}}"#);
        assert_eq!(reader.result(), Ok(json!({"a": 1})));
    }
}
