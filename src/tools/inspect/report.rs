use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::unpack::Contents;
use super::{elf, files};
use crate::utils::{Result, first_chars, process};

const MAX_FILES: usize = 220;
const MAX_PROGRAMS: usize = 12;
/// How many are asked for the libraries they need.
const MAX_ASKED: usize = 300;
const MAX_TEXTS: usize = 4;
const MAX_SCRIPT: u64 = 20_000;

pub fn describe(contents: &Contents) -> Result<String> {
    let (mut text, found, root) = match contents {
        Contents::Files { kind, root } => {
            (format!("kind: {kind}\n"), files::list(root), root.as_path())
        }
        Contents::Single(file) => {
            let about = process::run(Command::new("file").arg("-bL").arg(file))?.out;
            (
                format!("kind: a single file: {}\n", about.trim()),
                vec![file.clone()],
                file.parent().unwrap_or(file),
            )
        }
    };
    text += &describe_files(&found, root);
    text += &describe_programs(&found, root)?;
    text += &describe_texts(&found, root);
    Ok(text)
}

fn describe_files(found: &[PathBuf], root: &Path) -> String {
    let mut text = format!("\n## Files ({} in all)\n", found.len());
    for path in found.iter().take(MAX_FILES) {
        let about = match fs::read_link(path) {
            Ok(target) => format!("-> {}", target.display()),
            Err(_) => files::size(path).to_string(),
        };
        text += &format!("{}  {about}\n", files::name(path, root));
    }
    text
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn describe_programs(found: &[PathBuf], root: &Path) -> Result<String> {
    let elves: Vec<&PathBuf> = found
        .iter()
        .filter(|path| files::head(path) == elf::MAGIC)
        .collect();
    let mut programs: Vec<&PathBuf> = elves
        .iter()
        .copied()
        .filter(|path| !file_name(path).contains(".so"))
        .collect();
    programs.sort_by_key(|path| Reverse(files::size(path)));

    let mut text = format!("\n## Programs ({}), and what they need\n", programs.len());
    for path in programs.iter().take(MAX_PROGRAMS) {
        text += &elf::describe(path, &files::name(path, root))?;
    }

    let mut missing = BTreeSet::new();
    for path in elves.iter().take(MAX_ASKED) {
        missing.extend(elf::needed(path)?);
    }
    for path in found {
        missing.remove(&file_name(path));
    }
    let missing = if missing.is_empty() {
        "none".into()
    } else {
        missing.into_iter().collect::<Vec<_>>().join(" ")
    };
    text += &format!("\n## Libraries needed by anything here and not included\n{missing}\n");
    Ok(text)
}

fn describe_texts(found: &[PathBuf], root: &Path) -> String {
    let read = |path: &PathBuf| fs::read(path).map(process::lossy).ok();
    let mut text = String::new();

    let entries = found
        .iter()
        .filter(|path| path.extension().is_some_and(|name| name == "desktop"))
        .filter_map(|path| Some((path, read(path)?)));
    for (path, entry) in entries.take(MAX_TEXTS) {
        let name = files::name(path, root);
        text += &format!("\n## {name}\n{}\n", first_chars(&entry, 2000));
    }

    let scripts = found
        .iter()
        .filter(|path| files::head(path).starts_with(b"#!") && files::size(path) < MAX_SCRIPT)
        .filter_map(|path| Some((path, read(path)?)));
    for (path, script) in scripts.take(MAX_TEXTS) {
        let name = files::name(path, root);
        text += &format!("\n## Script {name}\n{}\n", first_chars(&script, 1500));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::super::unpack::unpack;
    use super::*;

    /// A release with a program, a library it brings, a script and a link.
    fn release() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("release");
        fs::create_dir_all(root.join("share/applications")).unwrap();
        fs::copy(std::env::current_exe().unwrap(), root.join("tool")).unwrap();
        fs::write(root.join("run.sh"), "#!/bin/sh\nexec ./tool\n").unwrap();
        fs::write(
            root.join("share/applications/tool.desktop"),
            "[Desktop Entry]\nExec=tool\n",
        )
        .unwrap();
        fs::write(root.join("libgcc_s.so.1"), "").unwrap();
        symlink("tool", root.join("link")).unwrap();
        symlink("share", root.join("folder")).unwrap();
        folder
    }

    fn check(text: &str, kind: &str) {
        assert!(text.starts_with(&format!("kind: {kind}\n")), "{text}");
        for part in [
            "## Files (5 in all)",
            "\nlink  -> tool\n",
            "\nrun.sh  22\n",
            "## Programs (1), and what they need\n\n[tool]\ninterpreter: /",
            "libc.so.6",
            "\n## share/applications/tool.desktop\n[Desktop Entry]\nExec=tool\n",
            "\n## Script run.sh\n#!/bin/sh\n",
        ] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        let missing = text.split("and not included\n").nth(1).unwrap();
        assert!(!missing.lines().next().unwrap().contains("libgcc_s"));
    }

    #[test]
    fn a_folder() {
        let folder = release();
        let root = folder.path().join("release");
        let found = unpack(&root, &folder.path().join("unpacked")).unwrap();
        check(&describe(&found).unwrap(), "source code");
    }

    #[test]
    fn an_archive() {
        let folder = release();
        let archive = folder.path().join("release.tar.gz");
        let made = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(folder.path().join("release"))
            .arg(".")
            .status();
        assert!(made.unwrap().success());
        let found = unpack(&archive, &folder.path().join("unpacked")).unwrap();
        check(&describe(&found).unwrap(), "tar archive");
    }

    #[test]
    fn a_compressed_program() {
        let folder = release();
        let packed = folder.path().join("tool.zst");
        let made = Command::new("zstd")
            .arg("-q")
            .arg(folder.path().join("release/tool"))
            .arg("-o")
            .arg(&packed)
            .status();
        assert!(made.unwrap().success());
        let found = unpack(&packed, &folder.path().join("unpacked")).unwrap();
        let text = describe(&found).unwrap();
        assert!(
            text.starts_with("kind: a single file: ELF 64-bit"),
            "{text}"
        );
        assert!(text.contains("\n[tool]\ninterpreter: /"), "{text}");
    }
}
