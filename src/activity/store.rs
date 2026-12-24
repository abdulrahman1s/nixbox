//! What apps used and when: screen time, resources and permissions.
//!
//! recorder.rs writes it, the Activity page and `nixbox activity` read it. It
//! is one SQLite file in the state folder that never leaves this computer.
//!
//! `usage` has a row per app and hour. The app "" is the recorder itself: its
//! `open` says for how long that hour was recorded. A figure that could not be
//! measured is NULL, never 0.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gtk::glib;
use rusqlite::{Connection, OpenFlags, Result, params, params_from_iter};

use super::figures::{Figures, Metric, about, sum};
use crate::history::{now, shown_time};

pub const HOUR: i64 = 3600;
const DAY: f64 = 86400.0;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS usage (
  hour INTEGER, app TEXT,
  screen REAL,     -- seconds in front of the user
  open REAL,       -- seconds running
  cpu REAL,        -- seconds of one core
  memory REAL,     -- bytes times seconds
  peak REAL,       -- most bytes of memory at once
  read REAL, written REAL,   -- bytes from and to disks
  received REAL, sent REAL,  -- bytes from and to the network
  opened REAL,     -- times started
  PRIMARY KEY (hour, app)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS access (id INTEGER PRIMARY KEY, app TEXT, kind TEXT, start REAL, end REAL);
CREATE INDEX IF NOT EXISTS access_app ON access (app, kind, end);
CREATE TABLE IF NOT EXISTS disk (day TEXT, app TEXT, program REAL, data REAL, PRIMARY KEY (day, app)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS memo (name TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
";

/// As in engine.rs.
pub fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").filter(|path| !path.is_empty()).map(PathBuf::from);
    base.unwrap_or_else(|| std::env::home_dir().unwrap_or_else(|| "/".into()).join(".local/state")).join("nixbox")
}

pub fn repo_path() -> PathBuf {
    let path = std::env::var("NIXBOX_REPO").ok().filter(|path| !path.is_empty()).unwrap_or_else(|| crate::settings::SETTINGS.flake.clone());
    path.strip_prefix("~/").map(|rest| std::env::home_dir().unwrap_or_default().join(rest)).unwrap_or(path.into())
}

pub fn file(state: &Path) -> PathBuf {
    state.join("activity.db")
}

/// For the recorder: creates the file, which only the user may read.
pub fn create(state: &Path) -> Result<Connection> {
    let _ = std::fs::create_dir_all(state);
    let _ = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(file(state));
    let base = Connection::open(file(state))?;
    base.busy_timeout(Duration::from_secs(10))?;
    // What is deleted must be gone from the file as well.
    base.pragma_update(None, "secure_delete", true)?;
    base.execute_batch(SCHEMA)?;
    Ok(base)
}

/// Adds to the row of an hour; None leaves a figure as it is.
pub fn add(base: &Connection, hour: i64, app: &str, new: &Figures) -> Result<()> {
    base.prepare_cached(
        "INSERT INTO usage (hour, app, screen, open, cpu, memory, peak, read, written, received, sent, opened)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT DO UPDATE SET
           screen = coalesce(screen + excluded.screen, screen, excluded.screen),
           open = coalesce(open + excluded.open, open, excluded.open),
           cpu = coalesce(cpu + excluded.cpu, cpu, excluded.cpu),
           memory = coalesce(memory + excluded.memory, memory, excluded.memory),
           peak = coalesce(max(peak, excluded.peak), peak, excluded.peak),
           read = coalesce(read + excluded.read, read, excluded.read),
           written = coalesce(written + excluded.written, written, excluded.written),
           received = coalesce(received + excluded.received, received, excluded.received),
           sent = coalesce(sent + excluded.sent, sent, excluded.sent),
           opened = coalesce(opened + excluded.opened, opened, excluded.opened)",
    )?
    .execute(params![hour, app, new.screen, new.open, new.cpu, new.memory, new.peak, new.read, new.written, new.received, new.sent, new.opened])?;
    Ok(())
}

/// Deletes what is older than `days`.
pub fn forget(base: &Connection, days: u32, now: f64) -> Result<()> {
    let oldest = now - f64::from(days) * DAY;
    base.execute("DELETE FROM usage WHERE hour < ?1", [hour_of(oldest)])?;
    base.execute("DELETE FROM access WHERE end < ?1", [oldest])?;
    base.execute("DELETE FROM disk WHERE day < ?1", [day_of(oldest)])?;
    Ok(())
}

/// Deletes the history; recording goes on.
pub fn clear(state: &Path) -> Result<()> {
    if !file(state).exists() {
        return Ok(());
    }
    let base = create(state)?;
    base.execute_batch("BEGIN; DELETE FROM usage; DELETE FROM access; DELETE FROM disk; DELETE FROM memo WHERE name = 'space'; COMMIT; VACUUM;")
}

pub fn hour_of(time: f64) -> i64 {
    (time as i64).div_euclid(HOUR)
}

pub fn day_of(time: f64) -> String {
    shown_time(time, "%Y-%m-%d")
}

/// The start of a day, `later` days after the one of `time`. Days have 23 or
/// 25 hours when the clocks change.
pub fn midnight(time: f64, later: i32) -> f64 {
    let start = || {
        let day = glib::DateTime::from_unix_local(time as i64)
            .and_then(|at| glib::DateTime::from_local(at.year(), at.month(), at.day_of_month(), 12, 0, 0.0))
            .ok()?
            .add_days(later)
            .ok()?;
        glib::DateTime::from_local(day.year(), day.month(), day.day_of_month(), 0, 0, 0.0).ok()
    };
    start().map_or(time, |start| start.to_unix() as f64)
}

/// What one app used, with the room it took when that was last measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    pub app: String,
    /// `memory` is the average while the app was open.
    pub used: Figures,
    pub program: Option<f64>,
    pub data: Option<f64>,
}

impl Totals {
    pub fn value(&self, metric: Metric) -> Option<f64> {
        let used = &self.used;
        match metric {
            Metric::Screen => used.screen,
            Metric::Processor => used.cpu,
            Metric::Memory => used.memory,
            Metric::Internet => sum(used.received, used.sent),
            Metric::Disk => sum(used.read, used.written),
            Metric::Space => sum(self.program, self.data),
        }
    }
}

/// A bar of the chart. None where nothing was recorded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub start: f64,
    pub end: f64,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub app: String,
    pub kind: String,
    pub start: f64,
    pub end: f64,
}

/// Reading it, for one page or one command.
pub struct History {
    base: Connection,
}

impl History {
    /// None when nothing was recorded yet.
    pub fn open(state: &Path) -> Option<Self> {
        let base = Connection::open_with_flags(file(state), OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        base.busy_timeout(Duration::from_secs(3)).ok()?;
        base.pragma_update(None, "query_only", true).ok()?;
        base.prepare("SELECT 1 FROM usage, disk, access").ok()?;
        Some(History { base })
    }

    /// The first recorded moment.
    pub fn began(&self) -> Result<Option<f64>> {
        let first: Option<i64> = self.base.query_row("SELECT min(hour) FROM usage", [], |row| row.get(0))?;
        Ok(first.map(|hour| (hour * HOUR) as f64))
    }

    /// By app, since a moment.
    pub fn totals(&self, since: f64) -> Result<BTreeMap<String, Totals>> {
        let mut found = BTreeMap::new();
        let mut question = self.base.prepare(
            "SELECT app, sum(screen), sum(open), sum(cpu), sum(memory), max(peak), sum(read), sum(written), sum(received), sum(sent), sum(opened)
             FROM usage WHERE hour >= ?1 AND app != '' GROUP BY app",
        )?;
        let mut rows = question.query([hour_of(since)])?;
        while let Some(row) = rows.next()? {
            let app: String = row.get(0)?;
            let open: Option<f64> = row.get(2)?;
            let memory: Option<f64> = row.get(4)?;
            let used = Figures {
                screen: row.get(1)?,
                open,
                cpu: row.get(3)?,
                memory: memory.zip(open).filter(|(_, open)| *open > 0.0).map(|(memory, open)| memory / open),
                peak: row.get(5)?,
                read: row.get(6)?,
                written: row.get(7)?,
                received: row.get(8)?,
                sent: row.get(9)?,
                opened: row.get(10)?,
            };
            found.insert(app.clone(), Totals { app, used, ..Totals::default() });
        }
        let mut question = self.base.prepare("SELECT app, program, data FROM disk WHERE day = (SELECT max(day) FROM disk)")?;
        let mut rows = question.query([])?;
        while let Some(row) = rows.next()? {
            let app: String = row.get(0)?;
            let entry = found.entry(app.clone()).or_insert_with(|| Totals { app, ..Totals::default() });
            (entry.program, entry.data) = (row.get(1)?, row.get(2)?);
        }
        Ok(found)
    }

    /// The last `days` days up to `now`: by hour for one day, by day for more.
    /// Of all apps together without `app`.
    pub fn series(&self, metric: Metric, days: i32, app: Option<&str>, now: f64) -> Result<Vec<Slot>> {
        let edges: Vec<f64> = if days == 1 {
            let (start, end) = (midnight(now, 0), midnight(now, 1));
            (0..=((end - start) / HOUR as f64).round() as i64).map(|hour| start + (hour * HOUR) as f64).collect()
        } else {
            (1 - days..=1).map(|later| midnight(now, later)).collect()
        };
        let slots = edges.windows(2).map(|edge| (edge[0], edge[1]));
        let whose = if app.is_some() { "app = ?2" } else { "app != ?2" };
        let whom = app.unwrap_or_default();
        let columns = metric.columns();
        let amount = columns.iter().map(|name| format!("coalesce({name}, 0)")).collect::<Vec<_>>().join(" + ");
        let known = columns.iter().map(|name| format!("{name} IS NOT NULL")).collect::<Vec<_>>().join(" OR ");
        if metric == Metric::Space {
            let mut question = self.base.prepare(&format!("SELECT day, sum({amount}) FROM disk WHERE day >= ?1 AND {whose} AND ({known}) GROUP BY day"))?;
            let by_day: HashMap<String, f64> = question.query_map(params![day_of(edges[0]), whom], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_>>()?;
            return Ok(slots.map(|(start, end)| Slot { start, end, value: by_day.get(&day_of(start)).copied() }).collect());
        }
        let first = hour_of(edges[0]);
        let mut question = self.base.prepare(&format!("SELECT hour, sum({amount}), sum(coalesce(open, 0)) FROM usage WHERE hour >= ?1 AND {whose} AND ({known}) GROUP BY hour"))?;
        let used: HashMap<i64, (f64, f64)> = question.query_map(params![first, whom], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?.collect::<Result<_>>()?;
        let mut question = self.base.prepare("SELECT hour, open FROM usage WHERE hour >= ?1 AND app = '' AND open > 0")?;
        let recorded: HashMap<i64, f64> = question.query_map([first], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_>>()?;
        Ok(slots
            .map(|(start, end)| {
                let hours = hour_of(start)..hour_of(end);
                let found: Vec<(f64, f64)> = hours.clone().filter_map(|hour| used.get(&hour).copied()).collect();
                let total: f64 = found.iter().map(|(value, _)| value).sum();
                let seconds: f64 = hours.filter_map(|hour| recorded.get(&hour)).sum();
                let value = if metric == Metric::Memory {
                    // Over the time the app was open; for all of them, over the time recorded.
                    let over = if app.is_some() { found.iter().map(|(_, open)| open).sum() } else { seconds };
                    (!found.is_empty() && over > 0.0).then(|| total / over)
                } else {
                    (!found.is_empty() || seconds > 0.0).then_some(total)
                };
                Slot { start, end, value }
            })
            .collect())
    }

    /// Newest first.
    pub fn uses(&self, app: Option<&str>, since: f64, most: u32) -> Result<Vec<Use>> {
        let whose = if app.is_some() { "app = ?3" } else { "app != ?3" };
        let mut question = self.base.prepare(&format!("SELECT app, kind, start, end FROM access WHERE end >= ?1 AND {whose} ORDER BY end DESC, id DESC LIMIT ?2"))?;
        question.query_map(params![since, most, app.unwrap_or_default()], |row| Ok(Use { app: row.get(0)?, kind: row.get(1)?, start: row.get(2)?, end: row.get(3)? }))?.collect()
    }

    /// {permission: when the app last used it}. What is missing was not seen,
    /// which is not to say that it never happened.
    pub fn last_used(&self, app: &str) -> Result<HashMap<&'static str, f64>> {
        let mut question = self.base.prepare("SELECT kind, max(end) FROM access WHERE app = ?1 GROUP BY kind")?;
        let rows: Vec<(String, f64)> = question.query_map([app], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_>>()?;
        let mut found: HashMap<&'static str, f64> = rows.iter().filter_map(|(kind, when)| Some((about(kind)?.permission, *when))).collect();
        let online: Option<i64> = self.base.query_row("SELECT max(hour) FROM usage WHERE app = ?1 AND coalesce(received, 0) + coalesce(sent, 0) > 0", [app], |row| row.get(0))?;
        if let Some(hour) = online {
            let when = (((hour + 1) * HOUR) as f64).min(now());
            found.extend([("network", when), ("host-network", when)]);
        }
        Ok(found)
    }
}

/// The apps of a list with their value, largest first; those without one are left out.
pub fn ranked(totals: &BTreeMap<String, Totals>, metric: Metric) -> Vec<(&Totals, f64)> {
    let mut found: Vec<_> = totals.values().filter_map(|entry| Some((entry, entry.value(metric).filter(|value| *value > 0.0)?))).collect();
    found.sort_by(|one, other| other.1.total_cmp(&one.1));
    found
}

/// Replaces the measurements of a day.
pub fn save_space(base: &Connection, day: &str, rows: &[(String, Option<f64>, Option<f64>)]) -> Result<()> {
    let mut statement = base.prepare("INSERT OR REPLACE INTO disk VALUES (?1, ?2, ?3, ?4)")?;
    for (app, program, data) in rows {
        statement.execute(params![day, app, program, data])?;
    }
    Ok(())
}

pub fn memo(base: &Connection, name: &str) -> Option<String> {
    base.query_row("SELECT value FROM memo WHERE name = ?1", [name], |row| row.get(0)).ok()
}

pub fn set_memo(base: &Connection, name: &str, value: &str) -> Result<()> {
    base.execute("INSERT OR REPLACE INTO memo VALUES (?1, ?2)", params_from_iter([name, value])).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn figures(screen: f64, open: f64, memory: f64) -> Figures {
        Figures { screen: Some(screen), open: Some(open), memory: Some(memory), peak: Some(memory / open), ..Figures::default() }
    }

    #[test]
    fn hours_add_up() {
        let folder = tempfile::tempdir().unwrap();
        assert!(History::open(folder.path()).is_none());
        let base = create(folder.path()).unwrap();
        let now = midnight(now(), 0) + 10.5 * HOUR as f64;
        let hour = hour_of(now);
        add(&base, hour, "a", &figures(60.0, 100.0, 1000.0)).unwrap();
        add(&base, hour, "a", &Figures { received: Some(5.0), ..figures(30.0, 100.0, 3000.0) }).unwrap();
        add(&base, hour - 1, "b", &figures(10.0, 50.0, 500.0)).unwrap();
        add(&base, hour, "", &Figures { open: Some(400.0), ..Figures::default() }).unwrap();
        let history = History::open(folder.path()).unwrap();
        let totals = history.totals(midnight(now, 0)).unwrap();
        let used = &totals["a"].used;
        assert_eq!((used.screen, used.memory, used.peak, used.received, used.sent, used.cpu), (Some(90.0), Some(20.0), Some(30.0), Some(5.0), None, None));
        assert!(!totals.contains_key(""));
        assert_eq!(ranked(&totals, Metric::Screen).iter().map(|(entry, _)| entry.app.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(ranked(&totals, Metric::Internet).len(), 1);

        let value = |metric, app, place: usize| history.series(metric, 1, app, now).unwrap()[place].value;
        assert_eq!((value(Metric::Screen, None, 10), value(Metric::Screen, None, 9), value(Metric::Screen, None, 8)), (Some(90.0), Some(10.0), None));
        assert_eq!((value(Metric::Memory, Some("a"), 10), value(Metric::Memory, None, 10)), (Some(20.0), Some(10.0)));
        // Recorded, but the app was not open.
        assert_eq!(value(Metric::Screen, Some("b"), 10), Some(0.0));
        let week = history.series(Metric::Screen, 7, None, now).unwrap();
        assert_eq!((week.len(), week[6].value, week[5].value), (7, Some(100.0), None));
        assert_eq!(history.began().unwrap(), Some(((hour - 1) * HOUR) as f64));
    }

    #[test]
    fn permissions_and_what_is_forgotten() {
        let folder = tempfile::tempdir().unwrap();
        let base = create(folder.path()).unwrap();
        let now = now();
        for (kind, end) in [("microphone", now - 100.0 * DAY), ("microphone", now - 60.0), ("camera", now - 100.0 * DAY)] {
            base.execute("INSERT INTO access (app, kind, start, end) VALUES ('a', ?1, ?2, ?3)", params![kind, end - 5.0, end]).unwrap();
        }
        save_space(&base, &day_of(now), &[("a".into(), Some(5.0), None)]).unwrap();
        let history = History::open(folder.path()).unwrap();
        assert_eq!(history.last_used("a").unwrap().len(), 2);
        forget(&base, 90, now).unwrap();
        assert_eq!(history.last_used("a").unwrap(), HashMap::from([("audio", now - 60.0)]));
        assert_eq!(history.uses(None, 0.0, 10).unwrap().len(), 1);
        assert_eq!(history.series(Metric::Space, 7, None, now).unwrap()[6].value, Some(5.0));
        clear(folder.path()).unwrap();
        assert!(history.uses(None, 0.0, 10).unwrap().is_empty() && history.totals(0.0).unwrap().is_empty());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(file(folder.path())).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
