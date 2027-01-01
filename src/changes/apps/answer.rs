//! What an assistant may write. Its answers build on files from strangers, so
//! nothing in them is trusted.

use std::path::Path;

use crate::config::registry;
use crate::structures::{AppSettings, CATEGORIES, FOLDERS, Grants, PRESETS, PackageAnswer};
use crate::utils::platform::SYSTEM;
use crate::utils::{find, find_all, group, is_match, last_chars, process, regex};

/// A problem of an answer, in words for the assistant.
type Checked = Result<(), String>;

pub fn check_answer(
    answer: &PackageAnswer,
    sandboxed: bool,
    id: &str,
    version: &str,
    is_taken: &dyn Fn(&str) -> bool,
) -> Checked {
    check_package(&answer.package, id, version)?;
    check_settings(&answer.settings, sandboxed, id, is_taken)
}

fn check_package(package: &str, id: &str, version: &str) -> Checked {
    let forbidden = [
        (regex!(r"\bfetch\w*|\bprefetch\w*"), "downloads"),
        (regex!(r"\bbuiltins\b"), "`builtins`"),
        (regex!(r"\bimport\b"), "the word `import`"),
        (
            regex!(r"\b(readFile|readDir|fileContents|importJSON|importTOML|getEnv|storePath)\b"),
            "functions that read files",
        ),
        (regex!(r"<nixpkgs"), "<nixpkgs>"),
        (
            regex!(r"\boutputHash\w*|__noChroot|__impure|\bimpureEnvVars\b"),
            "ways out of the build sandbox",
        ),
        (
            regex!(
                r"--no-sandbox|--disable-setuid-sandbox|disable-features=\S*Sandbox|--disable-seccomp|--disable-gpu-sandbox|ELECTRON_DISABLE_SANDBOX"
            ),
            "options that switch off a sandbox",
        ),
        (
            regex!(r#"autoPatchelfIgnoreMissingDeps\s*=\s*(true|\[\s*"\*")"#),
            "ignoring every missing library",
        ),
    ];
    for (pattern, name) in forbidden {
        if let Some(found) = find(pattern, package) {
            let found = found.as_str();
            return Err(format!("package.nix must not use {name} (found `{found}`)"));
        }
    }
    if version.len() > 2 && package.contains(version) {
        return Err(format!(
            "package.nix contains the version number {version}; use ${{version}}"
        ));
    }
    let named = regex!(r#"\bpname\s*=\s*"([^"]*)""#);
    if !find_all(named, package).any(|found| group(&found, 1) == id) {
        return Err(format!("pname must be \"{id}\""));
    }
    Ok(())
}

/// Letters and digits, to compare names by.
fn letters(text: &str) -> String {
    let lower = text.to_lowercase();
    lower.chars().filter(char::is_ascii_alphanumeric).collect()
}

pub fn check_settings(
    answer: &AppSettings,
    sandboxed: bool,
    id: &str,
    is_taken: &dyn Fn(&str) -> bool,
) -> Checked {
    if !is_match(regex!(r"\A[A-Za-z0-9][A-Za-z0-9._+-]*\z"), &answer.command) {
        return Err("command must be a plain file name".into());
    }
    if !is_match(regex!(r"\A[A-Za-z0-9._-]*\z"), &answer.icon) {
        return Err("icon must be a plain name".into());
    }
    for (field, text, limit) in [("name", &answer.name, 40), ("summary", &answer.summary, 80)] {
        if text.trim().is_empty() || text.chars().count() > limit || text.contains('\n') {
            return Err(format!(
                "{field} must be one line of at most {limit} characters"
            ));
        }
    }
    if !CATEGORIES.contains(&answer.category.as_str()) {
        return Err(format!("category must be one of {}", CATEGORIES.join(", ")));
    }
    let grants = answer.grants();
    let unknown = grants.unknown_to(&Grants::default());
    if !unknown.is_empty() {
        return Err(format!(
            "unknown presets or folders: {}",
            unknown.join(", ")
        ));
    }
    if answer.is_gui() && sandboxed && !grants.has_window() {
        return Err("a windowed app needs the wayland or the x11 preset".into());
    }
    if !answer.is_gui() && grants.names().next().is_some() {
        return Err("a cli program has no presets and no folders".into());
    }
    check_folders(answer, id, is_taken)
}

/// Its own folders only, never one that holds another program's secrets.
fn check_folders(answer: &AppSettings, id: &str, is_taken: &dyn Fn(&str) -> bool) -> Checked {
    let icon = answer.icon.rsplit('.').next().unwrap_or_default();
    let own = [id, &answer.name, &answer.command, icon].map(letters);
    let folders = answer.own_folders();
    for (place, folder) in folders.iter().enumerate() {
        let possible = regex!(
            r"\A(\.(?:config|local/share|local/state)/[A-Za-z0-9][A-Za-z0-9 ._+-]*|\.[A-Za-z0-9][A-Za-z0-9_+-]*)\z"
        );
        let shared = [".config", ".local", ".cache", ".ssh", ".gnupg", ".pki"];
        if !is_match(possible, folder) || shared.contains(&folder.as_str()) {
            return Err(format!(
                "{folder} is not a folder an app can have; use .config/<name>, .local/share/<name>, .local/state/<name> or .<name>"
            ));
        }
        let name = letters(folder.rsplit('/').next().unwrap_or_default());
        let is_own = |own: &String| own.len() > 2 && (name.contains(own) || own.contains(&name));
        if name.len() <= 2 || !own.iter().any(is_own) {
            return Err(format!(
                "{folder} does not carry the app's name; leave it out"
            ));
        }
        if is_taken(folder) {
            return Err(format!(
                "{folder} already belongs to another app of this computer; leave it out"
            ));
        }
        if folders[..place].contains(folder) {
            return Err("a folder is listed twice".into());
        }
    }
    Ok(())
}

/// Home folders that the configuration already names: they can hold another
/// program's logins.
pub struct ClaimedFolders(String);

impl ClaimedFolders {
    pub fn find(tree: &Path) -> Self {
        let mut nix = String::new();
        collect_nix(tree, &tree.join(registry::added_folder()), &mut nix);
        Self(nix)
    }

    /// Whether `.config/x` is named, or a folder inside it.
    pub fn has(&self, folder: &str) -> bool {
        [
            format!("\"{folder}\""),
            format!("\"/{folder}\""),
            format!("\"/{folder}/"),
        ]
        .iter()
        .any(|text| self.0.contains(text))
    }
}

fn collect_nix(folder: &Path, except: &Path, found: &mut String) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && path != except {
            collect_nix(&path, except, found);
        } else if kind.is_file() && path.extension().is_some_and(|ending| ending == "nix") {
            found.push_str(&std::fs::read(&path).map_or(String::new(), process::lossy));
            found.push('\n');
        }
    }
}

/// The end of a build log, without the pages autoPatchelf prints.
pub fn shorten_log(log: &str) -> String {
    let noise = regex!(
        r"-> found: |setting (RPATH|interpreter)|searching for dependencies|PosixPath\(|^building '|\bShrinking|shrinking RPATHs|patching script interpreter"
    );
    let lines: Vec<&str> = log.lines().filter(|line| !is_match(noise, line)).collect();
    last_chars(&lines.join("\n"), 9000).into()
}

/// A prompt with the names that the program and the configuration know.
pub fn fill_prompt(prompt: &str) -> String {
    let presets: Vec<String> = PRESETS
        .iter()
        .map(|(name, text)| format!("  {name}: {text}"))
        .collect();
    prompt
        .replace("{presets}", &presets.join("\n"))
        .replace("{folders}", &FOLDERS.join(", "))
        .replace("{categories}", &CATEGORIES.join(", "))
        .replace("{system}", SYSTEM)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn answer() -> PackageAnswer {
        let texts = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        PackageAnswer {
            possible: true,
            reason: String::new(),
            settings: AppSettings {
                name: "Hex Tool".into(),
                summary: "Views files".into(),
                category: "Development".into(),
                kind: "gui".into(),
                command: "hex-tool".into(),
                icon: "hex-tool".into(),
                presets: texts(&["wayland", "gpu"]),
                folders: Vec::new(),
                config_dir: "hex-tool".into(),
                data_dirs: Vec::new(),
            },
            note: String::new(),
            package: "{ stdenv, src, version }:\nstdenv.mkDerivation { pname = \"hex-tool\"; inherit src version; }".into(),
        }
    }

    fn check_with(change: impl FnOnce(&mut PackageAnswer)) -> Checked {
        let mut answer = answer();
        change(&mut answer);
        check_answer(&answer, true, "hex-tool", "1.2.3", &|_| false)
    }

    #[test]
    fn a_good_answer() {
        assert_eq!(check_with(|_| ()), Ok(()));
    }

    #[test]
    fn only_a_sandboxed_window_needs_a_display_preset() {
        let mut answer = answer();
        answer.settings.presets.clear();
        let check = |sandboxed| check_answer(&answer, sandboxed, "hex-tool", "1.2.3", &|_| false);
        assert!(check(true).is_err());
        assert_eq!(check(false), Ok(()));
    }

    #[test]
    fn dangerous_packages_are_refused() {
        for text in [
            "src = fetchurl { }",
            "builtins.readFile ./x",
            "import ./x",
            "outputHash = 1",
            "makeWrapper --add-flags --no-sandbox",
            "version = \"1.2.3\"",
            "lib.readFile /x",
        ] {
            assert!(
                check_with(|answer| answer.package += text).is_err(),
                "{text}"
            );
        }
        assert!(check_package("pname = \"other\";", "hex-tool", "1").is_err());
    }

    #[test]
    fn only_its_own_folders() {
        for folder in [
            ".ssh",
            ".config",
            ".config/BraveSoftware",
            ".local/share/../../x",
            "Documents",
            ".gnupg",
            ".local/share/keyrings",
        ] {
            let result = check_with(|answer| answer.settings.data_dirs = vec![folder.into()]);
            assert!(result.is_err(), "{folder}");
        }
        let own = vec![".local/share/Hex Tool".into(), ".hextool".into()];
        assert_eq!(check_with(|answer| answer.settings.data_dirs = own), Ok(()));
        let twice = vec![".config/hex-tool".into()];
        assert!(check_with(|answer| answer.settings.data_dirs = twice).is_err());
        let taken = |folder: &str| folder == ".config/hex-tool";
        assert!(check_answer(&answer(), true, "hex-tool", "1.2.3", &taken).is_err());
    }

    #[test]
    fn folders_of_other_apps_are_found() {
        let tree = tempfile::tempdir().unwrap();
        for (file, text) in [
            (
                "system/impermanence.nix",
                "directories = [ \".config/zed\" ];",
            ),
            (
                "sandboxed-apps/unityhub.nix",
                "persist.directories = [ \"/.config/unityhub\" \"/.config/BraveSoftware/Brave-Agent\" ];",
            ),
            ("added-apps/own/sandbox.nix", "[ \".config/own\" ]"),
        ] {
            let file = tree.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let claimed = ClaimedFolders::find(tree.path());
        for (folder, wanted) in [
            (".config/zed", true),
            (".config/unityhub", true),
            (".config/BraveSoftware", true),
            (".config/unity", false),
            (".config/own", false),
        ] {
            assert_eq!(claimed.has(folder), wanted, "{folder}");
        }
    }

    #[test]
    fn access() {
        let mut settings = answer().settings;
        let check =
            |settings: &AppSettings| check_settings(settings, true, "hex-tool", &|_| false).is_ok();
        for (kind, presets, wanted) in [
            ("gui", &["wayland", "host-network"][..], false),
            ("gui", &["gpu"], false),
            ("cli", &["wayland", "gpu"], false),
            ("cli", &[], true),
        ] {
            settings.kind = kind.into();
            settings.presets = presets.iter().map(|&name| name.to_owned()).collect();
            assert_eq!(check(&settings), wanted, "{kind} {presets:?}");
        }
    }

    #[test]
    fn prompts_are_complete() {
        for prompt in [
            include_str!("../../../assets/prompts/package.md"),
            include_str!("../../../assets/prompts/permissions.md"),
        ] {
            let prompt = fill_prompt(prompt);
            assert!(prompt.contains("  webcam: the camera\n"));
            assert!(!prompt.contains("{presets}") && !prompt.contains("{folders}"));
            assert!(!prompt.contains("{system}"));
        }
    }
}
