//! Finding and editing the text of a configuration that installs an app.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fancy_regex::Regex;
use serde_json::Value;

use crate::config::registry;
use crate::utils::{
    Result, captures, group, is_match, json as js, normalize, process, regex, unique,
};

/// Characters of configuration given to the assistant.
const MOST_TEXT: usize = 90_000;

/// The file without the one list line that is this app, or None.
pub fn remove_entry(text: &str, names: &BTreeSet<String>) -> Option<String> {
    let entry = regex!(r"\A\s*(?:[A-Za-z_][\w'-]*\.)*([A-Za-z_][\w'-]*)\s*(?:#.*)?\z");
    let (lines, wanted): (Vec<&str>, BTreeSet<String>) = (
        text.split_inclusive('\n').collect(),
        names.iter().map(|name| normalize(name)).collect(),
    );
    let is_it = |line: &str| {
        captures(entry, line.trim_end_matches('\n'))
            .is_some_and(|found| wanted.contains(&normalize(group(&found, 1))))
    };
    let mut found = (0..lines.len()).filter(|number| is_it(lines[*number]));
    let (Some(place), None) = (found.next(), found.next()) else {
        return None;
    };
    let (mut start, after) = (place, lines.get(place + 1).map_or("", |line| line.trim()));
    // A comment above a group of entries stays with the rest of the group.
    if after.is_empty() || after.starts_with(['#', ']']) {
        while start > 0 && lines[start - 1].trim().starts_with('#') {
            start -= 1;
        }
        if start > 0 && lines[start - 1].trim().is_empty() && after.is_empty() {
            start -= 1; // one of the two blank lines
        }
    }
    Some(lines[..start].concat() + &lines[place + 1..].concat())
}

/// Every file below a folder of the checkout.
pub fn list_files(tree: &Path, folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(tree.join(folder))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = folder.join(entry.file_name());
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.extend(list_files(tree, &name));
        } else {
            found.push(name.to_string_lossy().into_owned());
        }
    }
    found.sort();
    found
}

pub fn nix_path(name: &str) -> String {
    if name.ends_with(".nix") {
        name.into()
    } else {
        format!("{name}/default.nix")
    }
}

/// Files of the configuration by name.
pub type Files = BTreeMap<String, String>;

/// The files with the edits in them, or what is wrong with those.
pub fn apply_edits(given: &Files, edits: &[Value]) -> Result<Files, String> {
    let mut texts = Files::new();
    for edit in edits {
        let (file, find) = (js::text(edit, "file"), js::text(edit, "find"));
        let Some(text) = texts.get(file).or_else(|| given.get(file)) else {
            return Err(format!("{file} is not one of the given files"));
        };
        let count = if find.is_empty() {
            0
        } else {
            text.matches(find).count()
        };
        if count != 1 {
            return Err(format!("`find` occurs {count} times in {file}: {find:?}"));
        }
        let text = text.replace(find, js::text(edit, "replace"));
        texts.insert(file.into(), text);
    }
    if texts.is_empty() {
        Err("there are no edits".into())
    } else {
        Ok(texts)
    }
}

fn grep(tree: &Path, words: &[&str]) -> Vec<String> {
    process::git(tree, &[&["grep", "--name-only", "-I"], words].concat())
        .map_or(Vec::new(), |done| {
            done.out.lines().map(str::to_owned).collect()
        })
}

fn any_pattern<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names
        .into_iter()
        .map(fancy_regex::escape)
        .collect::<Vec<_>>()
        .join("|")
}

/// The Nix files that could install the app, the likeliest first.
pub fn find_relevant_files(
    tree: &Path,
    names: &BTreeSet<String>,
    files: &BTreeSet<&str>,
) -> Vec<(String, String)> {
    let words: BTreeSet<&str> = names
        .iter()
        .flat_map(|name| {
            name.split('-')
                .filter(|part| part.len() > 3)
                .chain([name.as_str()])
        })
        .collect();
    let mut paths: Vec<String> = files.iter().map(|file| nix_path(file)).collect();
    let mut rest = grep(tree, &["-i", "-E", &any_pattern(words), "--", "*.nix"]);
    rest.retain(|name| !paths.contains(name));
    let read = |name: &String| std::fs::read(tree.join(name)).map_or(String::new(), process::lossy);
    let exact = Regex::new(&format!(
        "(?i){}",
        any_pattern(names.iter().map(String::as_str))
    ))
    .ok();
    rest.sort_by_cached_key(|name| {
        (
            !exact
                .as_ref()
                .is_some_and(|exact| is_match(exact, &read(name))),
            name.clone(),
        )
    });
    paths.extend(rest);
    let (mut found, mut size) = (Vec::new(), 0);
    for path in unique(paths) {
        let text = read(&path);
        let length = text.chars().count();
        if length > 0 && size + length <= MOST_TEXT {
            size += length;
            found.push((path, text));
        }
    }
    found
}

/// Files besides the Nix code that name the app, such as a list of shortcuts.
pub fn find_mentions(tree: &Path, names: &BTreeSet<String>) -> Vec<String> {
    let mut words = vec![
        "-w".to_owned(),
        "-E".into(),
        any_pattern(names.iter().map(String::as_str)),
        "--".into(),
        ".".into(),
    ];
    let own = registry::pin_files()
        .into_iter()
        .chain([registry::added_folder()]);
    words.extend(
        ["*.nix", "*.md", "*.lock"]
            .into_iter()
            .chain(own)
            .map(|pattern| format!(":!{pattern}")),
    );
    let mut found = grep(tree, &words.iter().map(String::as_str).collect::<Vec<_>>());
    found.truncate(6);
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::changes::changer::tests::Case;
    use crate::changes::pins;

    const LIST: &str = "[\n  # Editors\n  neovim # text\n\n  # Shell\n  eza\n  # used by x\n  (foo { })\n  pkgs.gnome-logs\n]\n";

    fn without(text: &str, name: &str) -> Option<String> {
        remove_entry(text, &BTreeSet::from([name.to_owned()]))
    }

    #[test]
    fn one_line_goes() {
        assert_eq!(
            without(LIST, "gnome-logs"),
            Some(LIST.replace("  pkgs.gnome-logs\n", ""))
        );
    }

    #[test]
    fn its_comment_goes_only_with_a_whole_group() {
        assert_eq!(
            without(LIST, "neovim"),
            Some(LIST.replace("  # Editors\n  neovim # text\n", ""))
        );
        assert_eq!(
            without("[\n  # Both\n  a\n  b\n]\n", "a"),
            Some("[\n  # Both\n  b\n]\n".into())
        );
    }

    #[test]
    fn unclear_cases_are_left_alone() {
        assert_eq!(without(LIST, "foo"), None);
        assert_eq!(without("[\n a\n]\n[\n a\n]\n", "a"), None);
    }

    #[test]
    fn edits_must_be_exact() {
        let given = Files::from([("a.nix".into(), "x x y".into())]);
        let edit = |file: &str, find: &str| [json!({"file": file, "find": find, "replace": "z"})];
        for bad in [edit("b.nix", "x"), edit("a.nix", "x"), edit("a.nix", "")] {
            assert!(apply_edits(&given, &bad).is_err());
        }
        assert!(apply_edits(&given, &[]).is_err());
        assert_eq!(
            apply_edits(&given, &edit("a.nix", "y")).unwrap()["a.nix"],
            "x x z"
        );
    }

    #[test]
    fn other_files_that_name_it() {
        let case = Case::new();
        for (name, text) in [
            ("keys.conf", "bind x spawn a\n"),
            ("notes.md", "a\n"),
            ("more.nix", "a\n"),
            ("other.conf", "all\n"),
        ] {
            pins::put(&case.repo, name, Some(text)).unwrap();
        }
        assert_eq!(
            find_mentions(&case.repo, &BTreeSet::from(["a".to_owned()])),
            ["keys.conf"]
        );
    }
}
