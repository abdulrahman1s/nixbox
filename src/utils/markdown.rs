use std::borrow::Cow;
use std::cell::RefCell;

use crate::structures::{Block, BlockKind};
use crate::utils::{Captures, captures, group, is_match, regex};

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attribute(text: &str) -> String {
    escape(text).replace('"', "&quot;").replace('\'', "&#x27;")
}

/// The characters that HTML has names for, as far as people write them.
fn unescape(text: &str) -> Cow<'_, str> {
    regex!(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[A-Za-z]+);").replace_all(text, |found: &Captures| {
        let name = group(found, 1);
        let number = match name.strip_prefix('#') {
            Some(digits) => digits.strip_prefix(['x', 'X']).map_or_else(
                || digits.parse().ok(),
                |digits| u32::from_str_radix(digits, 16).ok(),
            ),
            None => None,
        };
        if let Some(character) = number.and_then(char::from_u32) {
            return character.to_string();
        }
        match name {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            "nbsp" => "\u{a0}",
            "ndash" => "–",
            "mdash" => "—",
            "hellip" => "…",
            "lsquo" => "‘",
            "rsquo" => "’",
            "ldquo" => "“",
            "rdquo" => "”",
            "laquo" => "«",
            "raquo" => "»",
            "bull" => "•",
            "middot" => "·",
            "times" => "×",
            "deg" => "°",
            "copy" => "©",
            "reg" => "®",
            "trade" => "™",
            "larr" => "←",
            "rarr" => "→",
            _ => group(found, 0),
        }
        .into()
    })
}

fn link(url: &str, text: &str) -> String {
    format!("<a href=\"{}\">{text}</a>", escape_attribute(url))
}

/// One line of Markdown as Pango markup.
fn format_inline(text: &str) -> String {
    let kept = RefCell::new(Vec::new());
    let keep = |markup: String| {
        kept.borrow_mut().push(markup);
        format!("\0{}\0", kept.borrow().len() - 1)
    };

    let text = text.replace('\0', "");
    let text = regex!(r"`+([^`]+)`+").replace_all(&text, |found: &Captures| {
        keep(format!("<tt>{}</tt>", escape_attribute(group(found, 1))))
    });
    let text = regex!(r"!\[[^\]]*\]\([^)]*\)").replace_all(&text, "");
    let text = regex!(r"</?[A-Za-z][^>]*>").replace_all(&text, "");
    let text = unescape(&text);
    let text = regex!(r"\[([^\]]+)\]\((https?://[^\s)]+)[^)]*\)")
        .replace_all(&text, |found: &Captures| {
            keep(link(group(found, 2), &escape_attribute(group(found, 1))))
        });
    let text = regex!(r"\[([^\]]+)\]\([^)]*\)").replace_all(&text, "${1}");
    let text = regex!(r"https?://github\.com/[\w.-]+/[\w.-]+/(?:pull|issues)/(\d+)")
        .replace_all(&text, |found: &Captures| {
            keep(link(group(found, 0), &format!("#{}", group(found, 1))))
        });
    let text = regex!(r"https?://[^\s<>)\x00]+").replace_all(&text, |found: &Captures| {
        keep(link(group(found, 0), &escape_attribute(group(found, 0))))
    });
    let text = escape(&text);
    let text = regex!(r"\*\*(\S(?:.*?\S)?)\*\*|__(\S(?:.*?\S)?)__")
        .replace_all(&text, |found: &Captures| {
            format!("<b>{}{}</b>", group(found, 1), group(found, 2))
        });
    let mut text = regex!(r"(?<![\w*])\*(\S(?:[^*]*\S)?)\*(?![\w*])")
        .replace_all(&text, "<i>${1}</i>")
        .into_owned();
    // Kept parts can hold others: a link whose text is code.
    let kept = kept.borrow();
    for _ in 0..kept.len() {
        text = regex!(r"\x00(\d+)\x00")
            .replace_all(&text, |found: &Captures| {
                let number: usize = group(found, 1).parse().unwrap_or(usize::MAX);
                kept.get(number).cloned().unwrap_or_default()
            })
            .into_owned();
    }
    text.trim().to_owned()
}

fn indentation(text: &str) -> usize {
    text.chars().fold(0, |width, character| match character {
        '\t' => (width / 4 + 1) * 4,
        _ => width + 1,
    })
}

fn flush(paragraph: &mut Vec<&str>, result: &mut Vec<Block>) {
    let markup = format_inline(&paragraph.join(" "));
    if !markup.is_empty() {
        result.push(Block::new(BlockKind::Text, 0, markup));
    }
    paragraph.clear();
}

/// The parts of a Markdown text, as Pango markup.
pub fn parse_markdown(markdown: &str) -> Vec<Block> {
    let markdown = regex!(r"(?s)<!--.*?-->").replace_all(markdown, "");
    let (mut result, mut paragraph) = (Vec::<Block>::new(), Vec::new());
    let mut code: Option<Vec<&str>> = None;

    for line in markdown.split('\n') {
        if is_match(regex!(r"\A\s*(```|~~~)"), line) {
            flush(&mut paragraph, &mut result);
            code = match code {
                None => Some(Vec::new()),
                Some(lines) => {
                    let markup = escape_attribute(&lines.join("\n"));
                    result.push(Block::new(BlockKind::Code, 0, markup));
                    None
                }
            };
        } else if let Some(lines) = &mut code {
            lines.push(line);
        } else if let Some(heading) = captures(regex!(r"\A(#{1,6})\s+(.*?)\s*#*\z"), line) {
            flush(&mut paragraph, &mut result);
            let markup = format_inline(group(&heading, 2));
            if !markup.is_empty() {
                let level = group(&heading, 1).len();
                result.push(Block::new(BlockKind::Heading, level, markup));
            }
        } else if let Some(item) = captures(regex!(r"\A(\s*)(?:[-*+]|\d+[.)])\s+(.*)"), line) {
            flush(&mut paragraph, &mut result);
            let level = (indentation(group(&item, 1)) / 2).min(3);
            result.push(Block::new(BlockKind::Item, level, group(&item, 2)));
        } else if line.trim().is_empty() || is_match(regex!(r"\A\s*([-*_])(\s*\1){2,}\s*\z"), line)
        {
            flush(&mut paragraph, &mut result);
        } else if line.starts_with(char::is_whitespace)
            && paragraph.is_empty()
            && let Some(item) = result.last_mut()
            && item.kind == BlockKind::Item
        {
            item.markup = format!("{} {}", item.markup, line.trim());
        } else {
            let line = line.trim();
            paragraph.push(line.strip_prefix("> ").unwrap_or(line));
        }
    }
    flush(&mut paragraph, &mut result);
    if let Some(lines) = code.filter(|lines| !lines.is_empty()) {
        let markup = escape_attribute(&lines.join("\n"));
        result.push(Block::new(BlockKind::Code, 0, markup));
    }

    // Items collect their following lines first, so they are formatted last.
    for item in &mut result {
        if item.kind == BlockKind::Item {
            item.markup = format_inline(&item.markup);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline() {
        for (text, markup) in [
            ("**Bold** & `a<b`", "<b>Bold</b> &amp; <tt>a&lt;b</tt>"),
            (
                "[`x`](https://a.b/c?d=1&e=2)",
                "<a href=\"https://a.b/c?d=1&amp;e=2\"><tt>x</tt></a>",
            ),
            (
                "by @me in https://github.com/a/b/pull/12",
                "by @me in <a href=\"https://github.com/a/b/pull/12\">#12</a>",
            ),
            ("![pic](https://a.b/c.png)text <br> 1 < 2", "text  1 &lt; 2"),
            ("[bad](javascript:alert)", "bad"),
            (
                "2 * 3 * 4 and snake_case_name",
                "2 * 3 * 4 and snake_case_name",
            ),
            ("&#8364; &#x41; &mdash; &no;", "€ A — &amp;no;"),
            ("*so* and __so__", "<i>so</i> and <b>so</b>"),
        ] {
            assert_eq!(format_inline(text), markup);
        }
    }

    #[test]
    fn blocks() {
        let text =
            "## New\n<!-- hidden -->\n- one\n  more\n    - two\n\nA long\nline\n```\n<x>\n```\n---";
        assert_eq!(
            parse_markdown(text),
            [
                Block::new(BlockKind::Heading, 2, "New"),
                Block::new(BlockKind::Item, 0, "one more"),
                Block::new(BlockKind::Item, 2, "two"),
                Block::new(BlockKind::Text, 0, "A long line"),
                Block::new(BlockKind::Code, 0, "&lt;x&gt;"),
            ]
        );
    }
}
