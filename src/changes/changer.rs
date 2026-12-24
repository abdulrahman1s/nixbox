//! Change what the configuration installs: the base of remove.rs and add.rs.
//!
//! The edit is made in a copy of the checkout and proven there: Nix lists the
//! installed packages before and after, only the expected one may differ, and
//! the whole system must build. The checkout is edited after the installation,
//! and edits the user made meanwhile are kept.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};

use serde_json::{Value, json};

use crate::ai::reader::AnswerReader;
use crate::ai::request::{self, QuestionOptions, TIMEOUT};
use crate::changes::history;
use crate::changes::machine::Build;
use crate::changes::pins::{self, NewPins};
use crate::changes::updater::Updater;
use crate::config::paths::{CONFIGURATION, SYSTEM_ATTR};
use crate::structures::{
    AnswerPart, AssistantChoice, ChangeResult, Confirm, Event, HistoryEntry, PackageListing,
    Proposal,
};
use crate::utils::{
    Error, Result, capture_output, last_chars, process, read_file, resolve, stdin_from,
};

/// Every installed package with the file that asks for it.
const PACKAGES: &str = include_str!("../../assets/packages.nix");

/// Something that changes the configuration.
pub trait Change: Send {
    fn run(self: Box<Self>, updater: Arc<Updater>, confirm: Confirm) -> Result<ChangeResult>;
}

/// The checkout's path of a file Nix names, or None for one of nixpkgs.
pub fn repo_file(file: &str) -> Option<&str> {
    let (store, name) = file.strip_prefix("/nix/store/")?.split_once('/')?;
    (store.ends_with("-source") && !name.starts_with("nixos/")).then_some(name)
}

pub fn fetch_packages(updater: &Updater, tree: &Path) -> Result<PackageListing> {
    let mut command = Command::new("nix");
    command
        .args([
            "eval",
            "--json",
            &format!(".#{}", *CONFIGURATION),
            "--apply",
            PACKAGES,
            "--no-update-lock-file",
        ])
        .current_dir(tree);
    let text = updater.query(
        &mut command,
        "Your configuration has an error; fix it first",
    )?;
    serde_json::from_str(&text).map_err(|error| {
        Error::with_details("The installed packages cannot be listed", error.to_string())
    })
}

/// The packages before the change, listed while something else is done.
pub struct PendingListing<'a>(Box<dyn FnOnce() -> Result<PackageListing> + 'a>);

impl PendingListing<'_> {
    pub fn listing(self) -> Result<PackageListing> {
        (self.0)()
    }
}

/// Edits of files: name, old text, new text. None for no file.
type FileEdits = Vec<(String, Option<String>, Option<String>)>;

/// A change while it is made.
pub struct Changer {
    pub updater: Arc<Updater>,
    pub assistant: Option<AssistantChoice>,
    confirm: Confirm,
    pub edits: FileEdits,
    pub pins: NewPins,
    /// Files that go along with every question.
    pub pictures: Vec<Vec<u8>>,
}

impl Changer {
    pub fn new(
        updater: Arc<Updater>,
        assistant: Option<AssistantChoice>,
        confirm: Confirm,
    ) -> Self {
        Self {
            updater,
            assistant,
            confirm,
            edits: FileEdits::new(),
            pins: NewPins::new(),
            pictures: Vec::new(),
        }
    }

    pub fn emit(&self, event: Event) {
        self.updater.emit(event);
    }

    pub fn listing(&self, tree: &Path) -> Result<PackageListing> {
        self.updater.machine.packages(&self.updater, tree)
    }

    /// Do the change: `change(self, copy of the checkout, work folder, packages
    /// before)`.
    pub fn run<T>(
        &mut self,
        change: impl FnOnce(&mut Self, &Path, &Path, PendingListing) -> Result<T>,
    ) -> Result<T> {
        let updater = self.updater.clone();
        let _turn = updater.take_turn()?;
        let work = tempfile::Builder::new().prefix("nixbox-").tempdir()?;
        updater.require_space(0)?;
        updater.emit(Event::Preparing);
        let tree = work.path().join("checkout");
        updater.stage(&tree)?;
        // The listing reads the copy too, so it needs one that is not edited.
        let original = work.path().join("original");
        updater.stage(&original)?;
        std::thread::scope(|scope| {
            let listing = scope.spawn(|| updater.machine.packages(&updater, &original));
            let before = PendingListing(Box::new(move || {
                listing
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }));
            let result = change(self, &tree, work.path(), before);
            if result.is_err() {
                updater.end_processes();
            }
            result
        })
    }

    // ── Files ────────────────────────────────────────────────

    /// Write a file of the copy, or delete it with None; Nix sees it.
    pub fn write(&mut self, tree: &Path, file: &str, text: Option<&str>) -> Result<()> {
        let new = text.map(str::to_owned);
        match self.edits.iter_mut().find(|(name, _, _)| name == file) {
            Some(edit) => edit.2 = new,
            None => self
                .edits
                .push((file.into(), read_optional(&tree.join(file))?, new)),
        }
        pins::put(tree, file, text)
    }

    pub fn take_back(&mut self, tree: &Path) -> Result<()> {
        for (file, old, _) in std::mem::take(&mut self.edits) {
            pins::put(tree, &file, old.as_deref())?;
        }
        Ok(())
    }

    /// The texts for the checkout, keeping edits made since the copy.
    fn merged(&self) -> Result<Vec<(&str, Option<String>)>> {
        let merge = |(file, old, new): &'_ (String, Option<String>, Option<String>)| {
            let now = read_optional(&self.updater.repo.join(file))?;
            if now == *old || now == *new {
                return Ok(new.clone());
            }
            let (Some(old), Some(new), Some(now)) = (old, new, now) else {
                return Err(Error::new(format!("{file} was changed meanwhile")));
            };
            merge_text(&now, old, new)?.map(Some).ok_or_else(|| {
                Error::new(format!("{file} was changed in the same place meanwhile"))
            })
        };
        self.edits
            .iter()
            .map(|edit| Ok((edit.0.as_str(), merge(edit)?)))
            .collect()
    }

    /// Make the change in the checkout itself.
    fn keep(&self) -> Result<()> {
        for (file, text) in self.merged()? {
            pins::put(&self.updater.repo, file, text.as_deref())?;
        }
        pins::write_pins(&self.updater.repo, &self.pins)
    }

    /// The edits as a diff.
    pub fn shown(&self) -> String {
        let diff = |(file, old, new): &(String, Option<String>, Option<String>)| {
            let (old, new) = (old.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
            similar::TextDiff::from_lines(old, new)
                .unified_diff()
                .context_radius(2)
                .missing_newline_hint(false)
                .header(&format!("a/{file}"), &format!("b/{file}"))
                .to_string()
        };
        self.edits
            .iter()
            .map(diff)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    // ── AI ───────────────────────────────────────────────────

    /// The assistant, or an error that says that there is none.
    pub fn need_assistant(&self) -> Result<&AssistantChoice> {
        self.assistant
            .as_ref()
            .ok_or_else(|| Error::new("This needs Claude Code or Codex, and neither is installed"))
    }

    /// Ask the assistant. What it does meanwhile goes out as Ai events.
    pub fn think(
        &self,
        work: &Path,
        system: &str,
        prompt: &str,
        schema: &Value,
        hard: bool,
    ) -> Result<Value> {
        let (assistant, folder) = (self.need_assistant()?, work.join("ai"));
        std::fs::create_dir_all(&folder)?;
        let mut pictures = Vec::new();
        for (number, data) in self.pictures.iter().enumerate() {
            pictures.push(folder.join(format!(
                "picture{}.{}",
                number + 1,
                request::picture_type(data)
            )));
            std::fs::write(&pictures[number], data)?;
        }
        let question = request::build_question(assistant, prompt, &self.pictures);
        let (name, mut silent) = (assistant.assistant.name(), false);
        loop {
            let words = request::build_command(
                assistant,
                system,
                schema,
                &folder,
                &QuestionOptions {
                    hard,
                    silent,
                    pictures: &pictures,
                },
            )?;
            let mut reader = AnswerReader::new(assistant.assistant);
            let (code, other) = self.listen(&words, &question, &mut reader, &folder, name)?;
            if !silent && code != 0 && other.contains("unknown option") {
                silent = true;
                continue;
            }
            self.updater.check()?;
            return reader.result().map_err(|error| {
                let command = assistant.assistant.command();
                Error::with_details(format!("{name} did not answer: {error}. Check that it is signed in by running {command} in a terminal"), last_chars(&other, 3000))
            });
        }
    }

    /// Run an assistant to its end; its exit code and what else it said.
    fn listen(
        &self,
        words: &[String],
        question: &str,
        reader: &mut AnswerReader,
        folder: &Path,
        name: &str,
    ) -> Result<(i32, String)> {
        if process::which(&words[0]).is_none() {
            return Err(Error::new(format!("{name} is not installed")));
        }
        let (errors, said) = capture_output()?;
        let mut command = process::command(words);
        request::clean_environment(&mut command);
        command
            .stdin(stdin_from(question)?)
            .stdout(Stdio::piped())
            .stderr(errors)
            .current_dir(folder);
        let (mut child, running) = self.updater.start(&mut command)?;
        let (finished, wait) = channel::<()>();
        let (code, other, late) = std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                let late = wait.recv_timeout(TIMEOUT) == Err(RecvTimeoutError::Timeout);
                if late {
                    running.kill();
                }
                late
            });
            let mut other = String::new();
            for line in child.stdout.take().into_iter().flat_map(process::lines) {
                if !line.starts_with('{') {
                    other += &(line.clone() + "\n");
                }
                if let Some((part, text)) = reader.feed(&line) {
                    self.emit(Event::Ai(part, text));
                }
            }
            let code = child.wait().map(process::exit_code);
            drop(finished);
            (code, other, watcher.join().unwrap_or(false))
        });
        if late {
            return Err(Error::new(format!(
                "{name} took too long to answer; try again"
            )));
        }
        Ok((code?, other + &said()))
    }

    pub fn tell_problem(&self, problem: &str) {
        self.emit(Event::Ai(
            AnswerPart::Problem,
            last_chars(problem, 1500).into(),
        ));
    }

    // ── The end ──────────────────────────────────────────────

    /// Build something in the copy; whether it worked, and the log.
    pub fn build(
        &self,
        tree: &Path,
        link: &Path,
        attributes: Vec<String>,
    ) -> Result<(bool, String)> {
        self.updater.machine.build(
            &self.updater,
            tree,
            link,
            Build {
                attributes,
                ..Build::default()
            },
        )
    }

    /// Build, ask, install, keep the edits, and note the event. Whether it
    /// takes effect with the next start.
    pub fn finish(
        &mut self,
        tree: &Path,
        work: &Path,
        before: &PackageListing,
        propose: &dyn Fn(&Self, &Path) -> Proposal,
        event: HistoryEntry,
    ) -> Result<bool> {
        self.emit(Event::Building(None));
        let updater = self.updater.clone();
        let (machine, link) = (&updater.machine, work.join("system"));
        let (worked, log) = self.build(tree, &link, vec![SYSTEM_ATTR.clone()])?;
        if !worked {
            return Err(Error::with_details(
                "The system does not build with this change; nothing was changed",
                last_chars(&log, 8000),
            ));
        }
        let system = resolve(&link);
        let next_boot = machine.next_boot(&system, false)?;
        let mut proposal = propose(self, &system);
        if Path::new(&before.system) != resolve(&machine.profile()) {
            proposal.text +=
                "\n\nYour configuration has edits that are not active yet. They are installed too.";
        }
        if next_boot {
            proposal.text +=
                "\n\nA system upgrade is waiting for a restart, so this takes effect then.";
        }
        self.merged()?;
        self.emit(Event::Asking);
        if !(self.confirm)(&proposal) {
            return Err(Error::Cancelled);
        }
        let (current, pins) = (resolve(&machine.profile()), pins::read_pins(&updater.repo)?);
        let clean = machine.install(&updater, &system, next_boot)?;
        self.keep().map_err(|error| Error::with_details(format!("Installed, but your configuration could not be edited, so the next rebuild undoes it: {error}"), self.shown()))?;
        let mut event = event;
        (event.before, event.after) = (
            current.to_string_lossy().into(),
            system.to_string_lossy().into(),
        );
        event.edits = self
            .edits
            .iter()
            .map(|(file, old, new)| (file.clone(), json!([old, new])))
            .collect();
        event.pins = self
            .pins
            .iter()
            .map(|(app, pin)| (app.id.clone(), json!([pins.get(&app.id), pin])))
            .collect();
        history::insert(&updater.state, event);
        if !clean {
            return Err(Error::unclean("Installed", &updater.now().log));
        }
        Ok(next_boot)
    }
}

/// The text of a file, None when there is none.
pub fn read_optional(file: &Path) -> Result<Option<String>> {
    if file.exists() {
        read_file(file).map(Some)
    } else {
        Ok(None)
    }
}

/// `now` with the change from `old` to `new`, None when both touch one place.
pub fn merge_text(now: &str, old: &str, new: &str) -> Result<Option<String>> {
    let folder = tempfile::tempdir()?;
    for (name, text) in [("now", now), ("old", old), ("new", new)] {
        std::fs::write(folder.path().join(name), text)?;
    }
    let merge = process::git(folder.path(), &["merge-file", "-p", "now", "old", "new"])?;
    Ok(merge.success().then_some(merge.out))
}

#[cfg(test)]
pub mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::changes::machine::{Machine, RealMachine};
    use crate::config::registry;
    use crate::structures::{InstalledPackage, diff_listings};
    use crate::utils::{Control, lock};

    /// A checkout whose apps are the lines of apps.nix and the folders of
    /// added-apps, on a computer where everything builds at once.
    /// Tests that change which apps are known take turns.
    pub static ALONE: Mutex<()> = Mutex::new(());

    pub struct Case {
        _alone: std::sync::MutexGuard<'static, ()>,
        folder: tempfile::TempDir,
        pub repo: PathBuf,
        pub state: PathBuf,
    }

    type During = Box<dyn Fn() + Send + Sync>;

    struct Fake {
        profile: PathBuf,
        /// What the user does while the system is installed.
        during: Mutex<Option<During>>,
    }

    impl Machine for Fake {
        fn profile(&self) -> PathBuf {
            self.profile.clone()
        }

        fn short_of_space(&self, _: (u64, u64)) -> bool {
            false
        }

        fn build(&self, _: &Updater, _: &Path, link: &Path, _: Build) -> Result<(bool, String)> {
            std::os::unix::fs::symlink("/nix/store", link)?;
            Ok((true, String::new()))
        }

        fn diff(&self, _: &Path) -> String {
            String::new()
        }

        fn next_boot(&self, _: &Path, _: bool) -> Result<bool> {
            Ok(false)
        }

        fn install(&self, updater: &Updater, _: &Path, _: bool) -> Result<bool> {
            updater.begin_installing()?;
            if let Some(during) = lock(&self.during).take() {
                during();
            }
            Ok(true)
        }

        fn packages(&self, _: &Updater, tree: &Path) -> Result<PackageListing> {
            let list = std::fs::read_to_string(tree.join("apps.nix"))?;
            let mut names: Vec<String> = list
                .lines()
                .filter_map(|line| Some(line.strip_prefix("  ")?.trim().to_owned()))
                .collect();
            names.extend(
                std::fs::read_dir(tree.join("added-apps"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned()),
            );
            let entry = |name: &String| InstalledPackage {
                scope: "me".into(),
                name: name.clone(),
                path: format!("/{name}"),
                file: "/nix/store/x-source/apps.nix".into(),
            };
            Ok(PackageListing {
                system: "/old".into(),
                apps: HashMap::new(),
                packages: names.iter().map(entry).collect(),
            })
        }
    }

    pub fn commit(folder: &Path) {
        for words in [
            &["init", "-q", "-b", "main"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t",
                "commit",
                "-qm",
                "t",
            ],
        ] {
            assert!(process::git(folder, words).unwrap().success());
        }
    }

    impl Case {
        pub fn new() -> Self {
            let alone = lock(&ALONE);
            let folder = tempfile::tempdir().unwrap();
            let repo = folder.path().join("repo");
            for (file, text) in [
                ("apps.nix", "[\n  a\n  b\n  c\n  d\n  e\n  f\n]\n"),
                (registry::shared_pins(), "{}\n"),
                (
                    registry::local_pins(),
                    "{\"tool\": {\"version\": \"1.0\"}}\n",
                ),
            ] {
                std::fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
                std::fs::write(repo.join(file), text).unwrap();
            }
            commit(&repo);
            Self {
                repo,
                state: folder.path().join("state"),
                folder,
                _alone: alone,
            }
        }

        pub fn apps(&self) -> String {
            std::fs::read_to_string(self.repo.join("apps.nix")).unwrap()
        }

        pub fn run(
            &self,
            change: Box<dyn Change>,
            agree: bool,
            during: Option<During>,
        ) -> Result<ChangeResult> {
            let machine = Fake {
                profile: self.folder.path().join("profile"),
                during: Mutex::new(during),
            };
            let updater = Updater::new(
                self.repo.clone(),
                self.state.clone(),
                Control::default(),
                Arc::new(machine),
                Arc::new(|_| ()),
            );
            change.run(
                Arc::new(updater.turns_in(self.folder.path())),
                Arc::new(move |_| agree),
            )
        }

        /// Nobody else is kept from updating.
        pub fn is_free(&self) -> bool {
            std::fs::read_dir(self.folder.path())
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".lock"))
        }
    }

    #[test]
    fn listings_are_compared_by_number() {
        let entry = |scope: &str, name: &str| InstalledPackage {
            scope: scope.into(),
            name: name.into(),
            path: String::new(),
            file: String::new(),
        };
        let listing = |packages| PackageListing {
            packages,
            ..PackageListing::default()
        };
        let before = listing(vec![
            entry("me", "a"),
            entry("me", "a"),
            entry("system", "b-sandboxed"),
        ]);
        let after = listing(vec![
            entry("me", "a"),
            entry("me", "b-sandboxed"),
            entry("me", "c"),
        ]);
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|&name| name.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            diff_listings(&before, &after),
            (names(&["a", "b"]), names(&["b", "c"]))
        );
    }

    #[test]
    fn files_of_the_checkout() {
        assert_eq!(
            repo_file("/nix/store/x-source/apps/default.nix"),
            Some("apps/default.nix")
        );
        assert_eq!(
            [
                repo_file("/nix/store/x-source/nixos/modules/x.nix"),
                repo_file("/etc/nixos/x.nix"),
                repo_file("/nix/store/x-other/a.nix")
            ],
            [None; 3]
        );
    }

    #[test]
    fn edits_are_shown_as_a_diff() {
        let case = Case::new();
        let updater = Updater::new(
            case.repo.clone(),
            case.state.clone(),
            Control::default(),
            Arc::new(RealMachine),
            Arc::new(|_| ()),
        );
        let mut changer = Changer::new(Arc::new(updater), None, Arc::new(|_| true));
        changer
            .write(
                &case.repo,
                "apps.nix",
                Some("[\n  a\n  b\n  c\n  e\n  f\n]\n"),
            )
            .unwrap();
        changer.write(&case.repo, "new.nix", Some("x")).unwrap();
        assert_eq!(
            changer.shown(),
            "--- a/apps.nix\n+++ b/apps.nix\n@@ -3,5 +3,4 @@\n   b\n   c\n-  d\n   e\n   f\n--- a/new.nix\n+++ b/new.nix\n@@ -0,0 +1 @@\n+x"
        );
        changer.take_back(&case.repo).unwrap();
        assert!(case.apps().contains("  d\n") && !case.repo.join("new.nix").exists());
    }
}
