//! JSON as the files of this program and of the user's configuration have it.
//!
//! The spacing is fixed: a versions file is in the user's Git, and a tidied up
//! copy of it would show changes that nobody made.

use std::io::{self, Write};

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};

/// One line with a space after `,` and `:`.
struct Line {
    ascii: bool,
}

impl Formatter for Line {
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        writer.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if !self.ascii || fragment.is_ascii() {
            return writer.write_all(fragment.as_bytes());
        }
        for character in fragment.chars() {
            if character.is_ascii() {
                write!(writer, "{character}")?;
            } else {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

fn serialize<F: Formatter>(content: &impl Serialize, formatter: F) -> String {
    let mut text = Vec::new();
    content
        .serialize(&mut Serializer::with_formatter(&mut text, formatter))
        .expect("plain data can always be written");
    String::from_utf8(text).expect("JSON is UTF-8")
}

/// One line, with other characters than ASCII escaped.
pub fn to_ascii(content: &impl Serialize) -> String {
    serialize(content, Line { ascii: true })
}

/// One line.
pub fn to_line(content: &impl Serialize) -> String {
    serialize(content, Line { ascii: false })
}

/// Indented by two spaces, with a line break at the end: a whole file.
pub fn to_pretty(content: &impl Serialize) -> String {
    serialize(content, PrettyFormatter::new()) + "\n"
}

/// The text at `name`, "" when there is none.
pub fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// The texts of the list at `name`.
pub fn texts(value: &Value, name: &str) -> Vec<String> {
    value
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Whether `name` is true, or `otherwise` when nothing is said.
pub fn flag(value: &Value, name: &str, otherwise: bool) -> bool {
    value
        .get(name)
        .and_then(Value::as_bool)
        .unwrap_or(otherwise)
}

/// A time or an amount. Whole zeros are written as `0`, which is how "none"
/// has always been saved.
pub fn number(value: f64) -> Value {
    if value == 0.0 {
        Value::from(0)
    } else {
        Value::from(value)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn spacing_and_escapes() {
        let content =
            json!({"b": [1, 2.5, null, true], "a": {}, "c": [], "d": "é\"\n\u{1f600}\u{1}"});
        assert_eq!(
            to_ascii(&content),
            r#"{"b": [1, 2.5, null, true], "a": {}, "c": [], "d": "\u00e9\"\n\ud83d\ude00\u0001"}"#
        );
        assert_eq!(
            to_line(&content),
            "{\"b\": [1, 2.5, null, true], \"a\": {}, \"c\": [], \"d\": \"é\\\"\\n\u{1f600}\\u0001\"}"
        );
        assert_eq!(
            to_pretty(&json!({"a": {"b": [1]}, "c": {}})),
            "{\n  \"a\": {\n    \"b\": [\n      1\n    ]\n  },\n  \"c\": {}\n}\n"
        );
    }
}
