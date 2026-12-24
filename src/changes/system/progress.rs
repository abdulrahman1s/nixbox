//! Following Nix's log of a build.

use std::collections::HashMap;
use std::time::Instant;

use crate::changes::event::Event;
use crate::changes::planning;
use crate::changes::updater::Updater;
use crate::nix::nixcache;
use crate::util::json as js;

/// Follows Nix's log of a build.
pub(super) struct Progresses<'a> {
    updater: &'a Updater,
    kinds: HashMap<u64, u64>,
    building: HashMap<u64, String>,
    finished: u64,
}

impl<'a> Progresses<'a> {
    pub(super) fn new(updater: &'a Updater) -> Self {
        Progresses { updater, kinds: HashMap::new(), building: HashMap::new(), finished: 0 }
    }

    /// Whether the line was one of Nix's events.
    pub(super) fn line(&mut self, line: &str) -> bool {
        let Some(event) = planning::event(line) else { return false };
        let up = self.updater;
        let (id, kind) = (event["id"].as_u64().unwrap_or_default(), event["type"].as_u64());
        let text = || event["fields"][0].as_str().unwrap_or_default().to_owned();
        match js::text(&event, "action") {
            "start" => {
                self.kinds.insert(id, kind.unwrap_or_default());
                if kind == Some(planning::BUILD) {
                    self.building.insert(id, text());
                    up.now().at_work.push((text(), Instant::now()));
                    up.emit(Event::Pieces(vec![text()], 0.0));
                }
            }
            "stop" => {
                self.kinds.remove(&id);
                if let Some(path) = self.building.remove(&id) {
                    up.now().at_work.retain(|(other, _)| *other != path);
                    up.emit(Event::Pieces(vec![path], 1.0));
                }
            }
            "result" if kind == Some(planning::PROGRESS) && self.kinds.get(&id) == Some(&planning::BUILDS) => {
                let number = |place: usize| event["fields"][place].as_u64().unwrap_or(0);
                let (done, expected) = (number(0), number(1));
                if expected > 0 {
                    up.emit(Event::Building(Some((done, expected))));
                }
                if done > self.finished && up.now().cores_wait {
                    up.apply_cores(true);
                }
                self.finished = done;
            }
            // A line of a build log.
            "result" if kind == Some(planning::LOG_LINE) => up.log(text()),
            "msg" if planning::is_important(&event) => up.log(planning::plain(js::text(&event, "msg"))),
            _ => (),
        }
        true
    }
}

pub fn piece_name(path: &str) -> &str {
    let name = nixcache::name(path);
    name.strip_suffix(".drv").unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::changes::change::tests::{ALONE, commit};
    use crate::changes::machine::Machine;
    use crate::changes::system::tests::{Pair, prepared};
    use crate::changes::updater::Applied;
    use crate::nix::control::Control;
    use crate::util::locks::hold;
    use crate::util::process::git;

    #[test]
    fn build_progress() {
        let case = Pair::new();
        let run = prepared(&case, "", Box::new(|_, _| unreachable!()));
        let mut progress = Progresses::new(&run.upgrade.updater);
        let drv = format!("/nix/store/{}-tool-1.0.drv", "a".repeat(32));
        for event in [
            json!({"action": "start", "id": 1, "type": 104}),
            json!({"action": "result", "id": 1, "type": 105, "fields": [3, 10, 1, 0]}),
            json!({"action": "msg", "level": 0, "msg": "\u{1b}[31merror:\u{1b}[0m broken"}),
            json!({"action": "start", "id": 2, "type": 105, "fields": [drv, "", 1, 1]}),
            json!({"action": "stop", "id": 2}),
        ] {
            assert!(progress.line(&format!("@nix {event}")));
        }
        assert!(!progress.line("other text"));
        assert_eq!(*hold(&run.events), [Event::Building(Some((3, 10))), Event::Pieces(vec![drv.clone()], 0.0), Event::Pieces(vec![drv.clone()], 1.0)]);
        assert_eq!(piece_name(&drv), "tool-1.0");
        assert_eq!(run.upgrade.updater.now().log, ["error: broken"]);
    }
}
