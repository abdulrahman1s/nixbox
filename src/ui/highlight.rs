//! Colours for Nix, JSON and diffs in a text view.
//!
//! A few patterns rather than a parser: the text is often still being written,
//! so an open string or comment simply reaches to the end.

use fancy_regex::Regex;
use gtk::prelude::*;

use crate::utils::{find_all, is_match, regex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// Nix, JSON, or the YAML-like answer of an assistant.
    Code,
    Diff,
    /// A log of which only the lines with errors matter.
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Comment,
    String,
    /// An expression inside a string.
    Inserted,
    Keyword,
    Number,
    Property,
    Field,
    File,
    Place,
    Added,
    Removed,
}

/// The colours on dark and on light.
const COLORS: [(Token, &str, &str); 11] = [
    (Token::Comment, "#9a9996", "#77767b"),
    (Token::String, "#8ff0a4", "#1b7f4c"),
    (Token::Inserted, "#f9c56b", "#9c4f00"),
    (Token::Keyword, "#dc8add", "#813d9c"),
    (Token::Number, "#ffa348", "#b84100"),
    (Token::Property, "#99c1f1", "#1a5fb4"),
    (Token::Field, "#62a0ea", "#1c71d8"),
    (Token::File, "#9a9996", "#77767b"),
    (Token::Place, "#dc8add", "#813d9c"),
    (Token::Added, "#8ff0a4", "#1b7f4c"),
    (Token::Removed, "#ff8f87", "#c01c28"),
];

impl Language {
    fn pattern(self) -> &'static Regex {
        match self {
            Self::Code => regex!(
                r#"(?xsm)
                (^(?:possible|reason|name|summary|kind|command|icon|presets|folders|configDir|dataDirs|note|package|edits|file|find|replace):(?=[ ]|$))
              | (\#[^\n]*|/\*.*?(?:\*/|\z))
              | ("(?:\\.|[^"\\\n])*"(?=\s*:)|(?<![\w.'-])[A-Za-z_][\w.'-]*(?=\s*=(?!=)))
              | (''(?:'''|''[$\\]|'(?!')|[^'])*(?:''|\z)|"(?:\\.|[^"\\])*(?:"|\z))
              | ((?<![\w.'-])(?:let|in|with|rec|inherit|if|then|else|assert|or|true|false|null)(?![\w'-]))
              | ((?<![\w.'-])\d+(?:\.\d+)*(?![\w.'-]))
                "#
            ),
            Self::Diff => {
                regex!(r"(?m)(^(?:---|\+\+\+) .*$)|(^@@.*$)|(^\+.*$)|(^-.*$)")
            }
            Self::Error => regex!(r"(?mi)(^.*\berror\b.*$)"),
        }
    }

    /// What the groups of the pattern are.
    fn tokens(self) -> &'static [Token] {
        match self {
            Self::Code => &[
                Token::Field,
                Token::Comment,
                Token::Property,
                Token::String,
                Token::Keyword,
                Token::Number,
            ],
            Self::Diff => &[Token::File, Token::Place, Token::Added, Token::Removed],
            Self::Error => &[Token::Removed],
        }
    }
}

/// Start and end in bytes; a later one lies on top of an earlier one.
fn find_spans(text: &str, language: Language) -> Vec<(usize, usize, Token)> {
    let mut spans = Vec::new();
    for found in find_all(language.pattern(), text) {
        for (number, token) in language.tokens().iter().enumerate() {
            let Some(part) = found.get(number + 1) else {
                continue;
            };
            spans.push((part.start(), part.end(), *token));
            if *token == Token::String {
                let inserted = find_all(regex!(r"(?<!')\$\{[^}\n]*\}?"), part.as_str());
                spans.extend(
                    inserted
                        .filter_map(|inner| inner.get(0))
                        .map(|inner| (part.start() + inner.start(), part.start() + inner.end()))
                        .map(|(start, end)| (start, end, Token::Inserted)),
                );
            }
        }
    }
    spans
}

/// The language of a text for people, None when it is plain.
pub fn guess(text: &str) -> Option<Language> {
    if is_match(regex!(r"(?m)^(--- a/|@@ )"), text) {
        return Some(Language::Diff);
    }
    text.trim_start()
        .starts_with(['{', '#'])
        .then_some(Language::Code)
}

/// Colours parts of one text buffer.
pub struct Painter {
    buffer: gtk::TextBuffer,
    tags: Vec<(Token, gtk::TextTag)>,
}

impl Painter {
    pub fn new(buffer: &gtk::TextBuffer, dark: bool) -> Self {
        let tag = |(token, on_dark, on_light): (Token, &str, &str)| {
            let tag = gtk::TextTag::builder()
                .foreground(if dark { on_dark } else { on_light })
                .weight(if token == Token::Field { 700 } else { 400 })
                .build();
            buffer.tag_table().add(&tag);
            (token, tag)
        };
        Self {
            buffer: buffer.clone(),
            tags: COLORS.map(tag).into(),
        }
    }

    /// `text` is what the buffer holds from the character `start` on.
    pub fn paint(&self, start: i32, text: &str, language: Language) {
        let count = |text: &str| text.chars().count() as i32;
        let (from, to) = (
            self.buffer.iter_at_offset(start),
            self.buffer.iter_at_offset(start + count(text)),
        );
        for (_, tag) in &self.tags {
            self.buffer.remove_tag(tag, &from, &to);
        }
        // The buffer counts characters; the spans begin in order, so each is
        // counted from the one before.
        let (mut at, mut offset) = (0, start);
        for (begin, end, token) in find_spans(text, language) {
            let first = if begin >= at {
                offset + count(&text[at..begin])
            } else {
                offset - count(&text[begin..at])
            };
            (at, offset) = (begin, first);
            let last = first + count(&text[begin..end]);
            if let Some((_, tag)) = self.tags.iter().find(|(known, _)| *known == token) {
                self.buffer.apply_tag(
                    tag,
                    &self.buffer.iter_at_offset(first),
                    &self.buffer.iter_at_offset(last),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str, language: Language) -> Vec<(&str, Token)> {
        find_spans(text, language)
            .into_iter()
            .map(|(start, end, token)| (&text[start..end], token))
            .collect()
    }

    #[test]
    fn nix() {
        let found = tokens(
            "{ lib }: # note é\nlet a-b = \"x ${lib.y} \\\" z\"; in { v.w = 12; s = ''\n  it's ''${no} ${yes}\n''; inherit a; }",
            Language::Code,
        );
        for wanted in [
            ("# note é", Token::Comment),
            ("let", Token::Keyword),
            ("a-b", Token::Property),
            ("\"x ${lib.y} \\\" z\"", Token::String),
            ("${lib.y}", Token::Inserted),
            ("in", Token::Keyword),
            ("v.w", Token::Property),
            ("12", Token::Number),
            ("''\n  it's ''${no} ${yes}\n''", Token::String),
            ("${yes}", Token::Inserted),
            ("inherit", Token::Keyword),
        ] {
            assert!(found.contains(&wanted), "{wanted:?}");
        }
        assert!(!found.contains(&("${no}", Token::Inserted)));
    }

    #[test]
    fn json_and_unfinished_text() {
        assert_eq!(
            tokens("{\"a\": \"b\", \"c\": tru", Language::Code),
            [
                ("\"a\"", Token::Property),
                ("\"b\"", Token::String),
                ("\"c\"", Token::Property)
            ]
        );
        assert_eq!(
            tokens("x = ''\n  half", Language::Code),
            [("x", Token::Property), ("''\n  half", Token::String)]
        );
        assert_eq!(
            tokens("name: Tool\n  name: x", Language::Code),
            [("name:", Token::Field)]
        );
    }

    #[test]
    fn diffs() {
        assert_eq!(
            tokens("--- a/x\n+++ b/x\n@@ -1 @@\n-a\n+b\n c", Language::Diff),
            [
                ("--- a/x", Token::File),
                ("+++ b/x", Token::File),
                ("@@ -1 @@", Token::Place),
                ("-a", Token::Removed),
                ("+b", Token::Added)
            ]
        );
        assert_eq!(
            ["--- a/x\n+++ b/x", "{ lib }: x", "tool: 1 -> 2"].map(guess),
            [Some(Language::Diff), Some(Language::Code), None]
        );
    }

    #[test]
    fn long_open_strings_are_found() {
        let text = format!("package = ''\n{}", "  line of a script\n".repeat(5000));
        let found = tokens(&text, Language::Code);
        assert_eq!(found.last().unwrap().1, Token::String);
    }
}
