//! Records what apps use, in the background (`nixbox-record`, a user service).
//!
//! It runs as the user and needs no rights beyond that:
//!
//!   screen time   the compositor's focused window, unless the user is away
//!   processor,    the app's control group. The launcher of a sandbox gives
//!   memory, disk  every start its own (nix/sandbox/launcher.nix); another
//!                 program is known by the group its window belongs to
//!   internet      the counters of the sandbox's own network, or systemd's for
//!                 an app that runs as its own user. Programs in the computer's
//!                 own network cannot be told apart, so they are not measured
//!   permissions   PipeWire's links for microphone, camera and screen, and open
//!                 device files. Only that they were used, never what was in it
//!
//! It looks every few seconds, so a use shorter than that can be missed.

mod devices;
pub mod names;
mod presence;
mod space;
mod units;
mod windows;

use crate::{
    config::{paths::repo_path, registry},
    database::ActivityDatabase,
    structures::*,
    utils::process::run,
    utils::{is_match, measure::*, now, regex, time::*},
};
use devices::{fetch_app, fetch_devices, fetch_process, fetch_streams};
use names::{Origin, find_app, find_sandbox};
use presence::Presence;
use rusqlite::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{atomic::Ordering, mpsc},
    time::{Duration, Instant},
};
use units::{CGROUPS, Counters, Unit, fetch_cgroup, fetch_network, read};
use windows::{Window, fetch_focused};

/// Between looks at the window, at the apps, and writes.
const LOOK: Duration = Duration::from_secs(5);
const SAMPLE: Duration = Duration::from_secs(15);
const SAVE: Duration = Duration::from_secs(60);
/// After the start, so that it does not slow down logging in.
const SPACE: Duration = Duration::from_secs(300);

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    boot: String,
    counters: HashMap<String, Counters>,
}

struct Recorder {
    database: ActivityDatabase,
    /// Not written yet, by hour and app.
    pending: BTreeMap<(i64, String), Figures>,
    counters: HashMap<String, Counters>,
    /// Nothing is known yet about the apps that run.
    first: bool,
    /// Control groups of programs outside our sandboxes; None for one that has
    /// windows of several, such as a launcher's.
    windows: HashMap<PathBuf, Option<String>>,
    /// The uses that go on, with their row.
    using: HashMap<(String, &'static str), i64>,
    /// The control group of the user's programs.
    programs: Option<PathBuf>,
    network: Option<u64>,
}

fn fetch_boot_id() -> String {
    read("/proc/sys/kernel/random/boot_id").trim().into()
}

impl Recorder {
    fn new(database: ActivityDatabase) -> Self {
        let own = fetch_cgroup("self").unwrap_or_default();
        let session = own.ancestors().find(|part| {
            part.file_name().is_some_and(|name| {
                is_match(regex!(r"\Auser@\d+\.service\z"), &name.to_string_lossy())
            })
        });
        // A restart must neither lose nor repeat what was counted.
        let saved: Saved = database
            .fetch_memo("counters")
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let known = !saved.boot.is_empty() && saved.boot == fetch_boot_id();
        Self {
            programs: session.map(|session| session.join("app.slice")),
            network: fetch_network("self"),
            pending: BTreeMap::new(),
            counters: if known {
                saved.counters
            } else {
                HashMap::new()
            },
            first: !known,
            windows: HashMap::new(),
            using: HashMap::new(),
            database,
        }
    }

    fn note(&mut self, app: &str, now: f64, new: &Figures) {
        self.pending
            .entry((hour_of(now), app.into()))
            .or_default()
            .add(new);
    }

    fn save(&mut self) -> Result<()> {
        let saved = Saved {
            boot: fetch_boot_id(),
            counters: self.counters.clone(),
        };
        let saved = serde_json::to_string(&saved).unwrap_or_default();

        let tx = self.database.connection.unchecked_transaction()?;
        for ((hour, app), figures) in &self.pending {
            self.database.insert_usage(*hour, app, figures)?;
        }
        self.database.update_memo("counters", &saved)?;
        tx.commit()?;

        self.pending.clear();
        Ok(())
    }

    /// Screen time.
    fn look(&mut self, now: f64, seconds: f64, window: Option<Window>) {
        self.note(
            "",
            now,
            &Figures {
                open: Some(seconds),
                ..Figures::default()
            },
        );
        let Some(window) = window else { return };
        let group = window
            .process
            .and_then(|process| fetch_cgroup(&process.to_string()));
        let app = match group.as_deref().and_then(find_sandbox) {
            Some((app, ..)) => app,
            None => {
                let app = find_app(&window.app).unwrap_or(window.app);
                if let Some(group) = group.filter(|group| {
                    self.programs
                        .as_ref()
                        .is_some_and(|programs| group.parent() == Some(programs))
                }) {
                    self.windows
                        .entry(group)
                        .and_modify(|other| *other = other.take().filter(|other| *other == app))
                        .or_insert_with(|| Some(app.clone()));
                }
                app
            }
        };
        self.note(
            &app,
            now,
            &Figures {
                screen: Some(seconds),
                ..Figures::default()
            },
        );
    }

    fn units(&mut self) -> Vec<Unit> {
        let services = PathBuf::from(CGROUPS).join("sandboxed.slice");
        let mut found = Vec::new();
        for folder in self.programs.iter().chain([&services]) {
            let inside = fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path());
            found.extend(
                inside
                    .filter(|path| path.is_dir())
                    .filter_map(|path| find_sandbox(&path)),
            );
        }
        self.windows.retain(|path, _| path.exists());
        found.extend(
            self.windows
                .iter()
                .filter_map(|(path, app)| Some((app.clone()?, Origin::Window, path.clone()))),
        );
        found
            .into_iter()
            .filter_map(|(app, origin, path)| Unit::new(app, origin, path))
            .collect()
    }

    /// Resources and permissions.
    fn sample(&mut self, now: f64, seconds: f64) -> Result<()> {
        let units = self.units();
        let mut alive = HashMap::new();
        let mut open: BTreeMap<&str, Option<f64>> = BTreeMap::new();
        for unit in &units {
            let before = self.counters.get(&unit.key).cloned();
            let after = unit.counters(self.network);
            // A program known by its window can have run for hours before its
            // window was first in front; only what it uses from now on counts.
            if before.is_some() || !self.first && unit.origin != Origin::Window {
                let mut new = after.since(before.as_ref().unwrap_or(&Counters::default()));
                new.opened = before.is_none().then_some(1.0);
                self.note(&unit.app, now, &new);
            }
            alive.insert(unit.key.clone(), after.or(&before.unwrap_or_default()));
            let memory = open.entry(&unit.app).or_default();
            if let Some(used) = unit.memory() {
                *memory = Some(memory.unwrap_or(0.0) + used);
            }
        }
        for (app, memory) in open {
            self.note(
                app,
                now,
                &Figures {
                    open: Some(seconds),
                    memory: memory.map(|memory| memory * seconds),
                    peak: memory,
                    ..Figures::default()
                },
            );
        }
        (self.counters, self.first) = (alive, false);

        let apps: HashMap<&str, &str> = units
            .iter()
            .flat_map(|unit| {
                unit.processes
                    .iter()
                    .map(|process| (process.as_str(), unit.app.as_str()))
            })
            .collect();
        let mut found: HashSet<(String, &'static str)> = fetch_devices(&apps)
            .into_iter()
            .map(|(app, kind)| (app.to_owned(), kind))
            .collect();
        // Without PipeWire there is nothing to see.
        if let Ok(dump) = run(&mut Command::new("pw-dump"))
            .map(|done| serde_json::from_str::<Value>(&done.out).unwrap_or_default())
        {
            found.extend(
                fetch_streams(&dump)
                    .into_iter()
                    .filter_map(|(kind, client)| {
                        Some((fetch_app(&client, &apps, fetch_process)?, kind))
                    }),
            );
        }
        self.uses(found, now)
    }

    fn uses(&mut self, found: HashSet<(String, &'static str)>, now: f64) -> Result<()> {
        self.using.retain(|using, _| found.contains(using));
        for using in found {
            if let Some(id) = self.using.get(&using) {
                self.database.update_access(*id, now)?;
            } else {
                let id = self.database.insert_access(&using.0, using.1, now)?;
                self.using.insert(using, id);
            }
        }
        Ok(())
    }
}

pub fn run_forever(state: &Path) -> std::result::Result<(), String> {
    let database = ActivityDatabase::connect(state)
        .map_err(|error| format!("cannot write the history: {error}"))?;
    let lock = fs::File::create(state.join("activity.lock")).map_err(|error| error.to_string())?;
    lock.try_lock().map_err(|_| "already running")?;
    registry::register(&repo_path());

    let (stop, stopped) = mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = stop.send(());
    })
    .map_err(|error| error.to_string())?;

    let report = |result: Result<()>| result.unwrap_or_else(|error| log::error!("{error}"));
    let (mut recorder, presence) = (Recorder::new(database), Presence::new());
    // This clock stands still while the computer sleeps.
    let began = Instant::now();
    let (mut looked, mut sampled, mut saved, mut measured) = (began, began, began, began);
    while stopped.recv_timeout(LOOK).is_err() {
        let (time, at) = (now(), Instant::now());
        let window = if presence.away.load(Ordering::Relaxed) {
            None
        } else {
            fetch_focused()
        };
        recorder.look(time, (at - looked).as_secs_f64(), window);
        looked = at;
        if at - sampled >= SAMPLE {
            report(recorder.sample(time, (at - sampled).as_secs_f64()));
            sampled = at;
        }
        if at - saved >= SAVE {
            report(recorder.save());
            saved = at;
        }
        if at - measured >= SPACE {
            // Large folders take a while. The time of the windows goes on.
            let state = state.to_owned();
            std::thread::spawn(move || {
                space::measure(&state).unwrap_or_else(|error| log::error!("{error}"))
            });
            measured = at;
        }
    }
    report(recorder.sample(now(), sampled.elapsed().as_secs_f64()));
    report(recorder.save());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_is_one_row_until_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::new(ActivityDatabase::connect(folder.path()).unwrap());
        let microphone = || HashSet::from([("a".to_owned(), "microphone")]);
        for (found, now) in [
            (microphone(), 100.0),
            (microphone(), 115.0),
            (HashSet::new(), 130.0),
            (microphone(), 145.0),
        ] {
            recorder.uses(found, now).unwrap();
        }
        let uses = ActivityDatabase::connect_readonly(folder.path())
            .unwrap()
            .unwrap()
            .fetch_accesses(None, 0.0, 10)
            .unwrap();
        assert_eq!(
            uses.iter()
                .map(|one| (one.start, one.end))
                .collect::<Vec<_>>(),
            [(145.0, 145.0), (100.0, 115.0)]
        );
    }

    #[test]
    fn a_restart_goes_on_counting() {
        let folder = tempfile::tempdir().unwrap();
        let mut recorder = Recorder::new(ActivityDatabase::connect(folder.path()).unwrap());
        assert!(recorder.first);
        recorder.counters.insert(
            "a:1".into(),
            Counters {
                cpu: Some(5.0),
                ..Counters::default()
            },
        );
        recorder.look(
            7200.0,
            5.0,
            Some(Window {
                app: "org.example.Unknown".into(),
                process: None,
            }),
        );
        recorder.save().unwrap();
        let next = Recorder::new(ActivityDatabase::connect(folder.path()).unwrap());
        // A build has no boot number to compare with.
        assert!(fetch_boot_id().is_empty() || !next.first && next.counters["a:1"].cpu == Some(5.0));
        assert_eq!(
            ActivityDatabase::connect_readonly(folder.path())
                .unwrap()
                .unwrap()
                .fetch_totals(0.0)
                .unwrap()["org.example.Unknown"]
                .used
                .screen,
            Some(5.0)
        );
    }
}
