use super::sqlite;
use crate::{history::now, structures::*, utils::*};
use rusqlite::{Connection, Result, params};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

/// What apps used and when. One file in the state folder that never leaves
/// this computer; the recorder writes it, the window and the command read it.
pub struct ActivityDatabase {
    pub connection: Connection,
}

impl ActivityDatabase {
    pub fn file(state: &Path) -> PathBuf {
        state.join("activity.db")
    }

    pub fn connect(state: &Path) -> Result<Self> {
        let connection = sqlite::connect(&Self::file(state))?;
        Ok(Self { connection })
    }

    /// None when nothing was recorded yet.
    pub fn connect_readonly(state: &Path) -> Result<Option<Self>> {
        let connection = sqlite::connect_readonly(&Self::file(state))?;
        Ok(connection.map(|connection| Self { connection }))
    }

    /// Adds to the row of an hour; None leaves a figure as it is.
    pub fn insert_usage(&self, hour: i64, app: &str, new: &Figures) -> Result<()> {
        self.connection.prepare_cached(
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

    pub fn insert_access(&self, app: &str, kind: &str, now: f64) -> Result<i64> {
        self.connection.execute(
            "INSERT INTO access (app, kind, start, end) VALUES (?1, ?2, ?3, ?3)",
            params![app, kind, now],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn update_access(&self, id: i64, now: f64) -> Result<()> {
        self.connection
            .execute("UPDATE access SET end = ?1 WHERE id = ?2", params![now, id])?;
        Ok(())
    }

    pub fn insert_space(&self, day: &str, space: &Space) -> Result<()> {
        self.connection.execute(
            "INSERT OR REPLACE INTO disk VALUES (?1, ?2, ?3, ?4)",
            params![day, space.app, space.program, space.data],
        )?;
        Ok(())
    }

    pub fn fetch_memo(&self, name: &str) -> Option<String> {
        self.connection
            .query_row("SELECT value FROM memo WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .ok()
    }

    pub fn update_memo(&self, name: &str, value: &str) -> Result<()> {
        self.connection
            .execute("INSERT OR REPLACE INTO memo VALUES (?1, ?2)", [name, value])?;
        Ok(())
    }

    pub fn delete_older_than(&self, days: u32, now: f64) -> Result<()> {
        let oldest = now - f64::from(days) * DAY;
        self.connection
            .execute("DELETE FROM usage WHERE hour < ?1", [hour_of(oldest)])?;
        self.connection
            .execute("DELETE FROM access WHERE end < ?1", [oldest])?;
        self.connection
            .execute("DELETE FROM disk WHERE day < ?1", [day_of(oldest)])?;
        Ok(())
    }

    /// Recording goes on afterwards.
    pub fn delete_all(&self) -> Result<()> {
        self.connection.execute_batch("BEGIN; DELETE FROM usage; DELETE FROM access; DELETE FROM disk; DELETE FROM memo WHERE name = 'space'; COMMIT; VACUUM;")
    }

    pub fn fetch_start(&self) -> Result<Option<f64>> {
        let first: Option<i64> =
            self.connection
                .query_row("SELECT min(hour) FROM usage", [], |row| row.get(0))?;
        Ok(first.map(|hour| (hour * HOUR) as f64))
    }

    /// By app.
    pub fn fetch_totals(&self, since: f64) -> Result<BTreeMap<String, Totals>> {
        let mut found = BTreeMap::new();
        let mut statement = self.connection.prepare(
            "SELECT app, sum(screen), sum(open), sum(cpu), sum(memory), max(peak), sum(read), sum(written), sum(received), sum(sent), sum(opened)
             FROM usage WHERE hour >= ?1 AND app != '' GROUP BY app",
        )?;
        let mut rows = statement.query([hour_of(since)])?;
        while let Some(row) = rows.next()? {
            let app: String = row.get(0)?;
            let open: Option<f64> = row.get(2)?;
            let memory: Option<f64> = row.get(4)?;
            let used = Figures {
                screen: row.get(1)?,
                open,
                cpu: row.get(3)?,
                memory: memory
                    .zip(open)
                    .filter(|(_, open)| *open > 0.0)
                    .map(|(memory, open)| memory / open),
                peak: row.get(5)?,
                read: row.get(6)?,
                written: row.get(7)?,
                received: row.get(8)?,
                sent: row.get(9)?,
                opened: row.get(10)?,
            };
            found.insert(
                app.clone(),
                Totals {
                    app,
                    used,
                    ..Totals::default()
                },
            );
        }
        let mut statement = self.connection.prepare(
            "SELECT app, program, data FROM disk WHERE day = (SELECT max(day) FROM disk)",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let app: String = row.get(0)?;
            let entry = found.entry(app.clone()).or_insert_with(|| Totals {
                app,
                ..Totals::default()
            });
            (entry.program, entry.data) = (row.get(1)?, row.get(2)?);
        }
        Ok(found)
    }

    /// The last `days` days up to `now`: by hour for one day, by day for more.
    /// Of all apps together without `app`.
    pub fn fetch_series(
        &self,
        metric: Metric,
        days: i32,
        app: Option<&str>,
        now: f64,
    ) -> Result<Vec<Slot>> {
        let edges: Vec<f64> = if days == 1 {
            let (start, end) = (midnight(now, 0), midnight(now, 1));
            (0..=((end - start) / HOUR as f64).round() as i64)
                .map(|hour| start + (hour * HOUR) as f64)
                .collect()
        } else {
            (1 - days..=1).map(|later| midnight(now, later)).collect()
        };
        let slots = edges.windows(2).map(|edge| (edge[0], edge[1]));
        let whose = if app.is_some() {
            "app = ?2"
        } else {
            "app != ?2"
        };
        let whom = app.unwrap_or_default();
        let columns = metric.columns();
        let amount = columns
            .iter()
            .map(|name| format!("coalesce({name}, 0)"))
            .collect::<Vec<_>>()
            .join(" + ");
        let known = columns
            .iter()
            .map(|name| format!("{name} IS NOT NULL"))
            .collect::<Vec<_>>()
            .join(" OR ");
        if metric == Metric::Space {
            let mut statement = self.connection.prepare(&format!("SELECT day, sum({amount}) FROM disk WHERE day >= ?1 AND {whose} AND ({known}) GROUP BY day"))?;
            let by_day: HashMap<String, f64> = statement
                .query_map(params![day_of(edges[0]), whom], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect::<Result<_>>()?;
            return Ok(slots
                .map(|(start, end)| Slot {
                    start,
                    end,
                    value: by_day.get(&day_of(start)).copied(),
                })
                .collect());
        }
        let first = hour_of(edges[0]);
        let mut statement = self.connection.prepare(&format!("SELECT hour, sum({amount}), sum(coalesce(open, 0)) FROM usage WHERE hour >= ?1 AND {whose} AND ({known}) GROUP BY hour"))?;
        let used: HashMap<i64, (f64, f64)> = statement
            .query_map(params![first, whom], |row| {
                Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
            })?
            .collect::<Result<_>>()?;
        let mut statement = self
            .connection
            .prepare("SELECT hour, open FROM usage WHERE hour >= ?1 AND app = '' AND open > 0")?;
        let recorded: HashMap<i64, f64> = statement
            .query_map([first], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?;
        Ok(slots
            .map(|(start, end)| {
                let hours = hour_of(start)..hour_of(end);
                let found: Vec<(f64, f64)> = hours
                    .clone()
                    .filter_map(|hour| used.get(&hour).copied())
                    .collect();
                let total: f64 = found.iter().map(|(value, _)| value).sum();
                let seconds: f64 = hours.filter_map(|hour| recorded.get(&hour)).sum();
                let value = if metric == Metric::Memory {
                    // Over the time the app was open; for all of them, over the time recorded.
                    let over = if app.is_some() {
                        found.iter().map(|(_, open)| open).sum()
                    } else {
                        seconds
                    };
                    (!found.is_empty() && over > 0.0).then(|| total / over)
                } else {
                    (!found.is_empty() || seconds > 0.0).then_some(total)
                };
                Slot { start, end, value }
            })
            .collect())
    }

    /// Newest first.
    pub fn fetch_accesses(&self, app: Option<&str>, since: f64, limit: u32) -> Result<Vec<Access>> {
        let whose = if app.is_some() {
            "app = ?3"
        } else {
            "app != ?3"
        };
        let mut statement = self.connection.prepare(&format!("SELECT app, kind, start, end FROM access WHERE end >= ?1 AND {whose} ORDER BY end DESC, id DESC LIMIT ?2"))?;
        statement
            .query_map(params![since, limit, app.unwrap_or_default()], |row| {
                Ok(Access {
                    app: row.get(0)?,
                    kind: row.get(1)?,
                    start: row.get(2)?,
                    end: row.get(3)?,
                })
            })?
            .collect()
    }

    /// {permission: when the app last used it}. What is missing was not seen,
    /// which is not to say that it never happened.
    pub fn fetch_last_used(&self, app: &str) -> Result<HashMap<&'static str, f64>> {
        let mut statement = self
            .connection
            .prepare("SELECT kind, max(end) FROM access WHERE app = ?1 GROUP BY kind")?;
        let rows: Vec<(String, f64)> = statement
            .query_map([app], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?;
        let mut found: HashMap<&'static str, f64> = rows
            .iter()
            .filter_map(|(kind, when)| Some((find_access_kind(kind)?.permission, *when)))
            .collect();
        let online: Option<i64> = self.connection.query_row("SELECT max(hour) FROM usage WHERE app = ?1 AND coalesce(received, 0) + coalesce(sent, 0) > 0", [app], |row| row.get(0))?;
        if let Some(hour) = online {
            let when = (((hour + 1) * HOUR) as f64).min(now());
            found.extend([("network", when), ("host-network", when)]);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn figures(screen: f64, open: f64, memory: f64) -> Figures {
        Figures {
            screen: Some(screen),
            open: Some(open),
            memory: Some(memory),
            peak: Some(memory / open),
            ..Figures::default()
        }
    }

    #[test]
    fn hours_are_summed() {
        let folder = tempfile::tempdir().unwrap();
        assert!(
            ActivityDatabase::connect_readonly(folder.path())
                .unwrap()
                .is_none()
        );
        let base = ActivityDatabase::connect(folder.path()).unwrap();
        let now = midnight(now(), 0) + 10.5 * HOUR as f64;
        let hour = hour_of(now);
        base.insert_usage(hour, "a", &figures(60.0, 100.0, 1000.0))
            .unwrap();
        base.insert_usage(
            hour,
            "a",
            &Figures {
                received: Some(5.0),
                ..figures(30.0, 100.0, 3000.0)
            },
        )
        .unwrap();
        base.insert_usage(hour - 1, "b", &figures(10.0, 50.0, 500.0))
            .unwrap();
        base.insert_usage(
            hour,
            "",
            &Figures {
                open: Some(400.0),
                ..Figures::default()
            },
        )
        .unwrap();
        let history = ActivityDatabase::connect_readonly(folder.path())
            .unwrap()
            .unwrap();
        let totals = history.fetch_totals(midnight(now, 0)).unwrap();
        let used = &totals["a"].used;
        assert_eq!(
            (
                used.screen,
                used.memory,
                used.peak,
                used.received,
                used.sent,
                used.cpu
            ),
            (Some(90.0), Some(20.0), Some(30.0), Some(5.0), None, None)
        );
        assert!(!totals.contains_key(""));
        assert_eq!(
            rank(&totals, Metric::Screen)
                .iter()
                .map(|(entry, _)| entry.app.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(rank(&totals, Metric::Internet).len(), 1);

        let value = |metric, app, place: usize| {
            history.fetch_series(metric, 1, app, now).unwrap()[place].value
        };
        assert_eq!(
            (
                value(Metric::Screen, None, 10),
                value(Metric::Screen, None, 9),
                value(Metric::Screen, None, 8)
            ),
            (Some(90.0), Some(10.0), None)
        );
        assert_eq!(
            (
                value(Metric::Memory, Some("a"), 10),
                value(Metric::Memory, None, 10)
            ),
            (Some(20.0), Some(10.0))
        );
        // Recorded, but the app was not open.
        assert_eq!(value(Metric::Screen, Some("b"), 10), Some(0.0));
        let week = history.fetch_series(Metric::Screen, 7, None, now).unwrap();
        assert_eq!(
            (week.len(), week[6].value, week[5].value),
            (7, Some(100.0), None)
        );
        assert_eq!(
            history.fetch_start().unwrap(),
            Some(((hour - 1) * HOUR) as f64)
        );
    }

    #[test]
    fn old_rows_are_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let base = ActivityDatabase::connect(folder.path()).unwrap();
        let now = now();
        for (kind, end) in [
            ("microphone", now - 100.0 * DAY),
            ("microphone", now - 60.0),
            ("camera", now - 100.0 * DAY),
        ] {
            base.connection
                .execute(
                    "INSERT INTO access (app, kind, start, end) VALUES ('a', ?1, ?2, ?3)",
                    params![kind, end - 5.0, end],
                )
                .unwrap();
        }
        base.insert_space(
            &day_of(now),
            &Space {
                app: "a".into(),
                program: Some(5.0),
                data: None,
            },
        )
        .unwrap();
        let history = ActivityDatabase::connect_readonly(folder.path())
            .unwrap()
            .unwrap();
        assert_eq!(history.fetch_last_used("a").unwrap().len(), 2);
        base.delete_older_than(90, now).unwrap();
        assert_eq!(
            history.fetch_last_used("a").unwrap(),
            HashMap::from([("audio", now - 60.0)])
        );
        assert_eq!(history.fetch_accesses(None, 0.0, 10).unwrap().len(), 1);
        assert_eq!(
            history.fetch_series(Metric::Space, 7, None, now).unwrap()[6].value,
            Some(5.0)
        );
        base.delete_all().unwrap();
        assert!(
            history.fetch_accesses(None, 0.0, 10).unwrap().is_empty()
                && history.fetch_totals(0.0).unwrap().is_empty()
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(ActivityDatabase::file(folder.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
