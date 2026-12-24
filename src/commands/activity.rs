//! `nixbox activity`: the history as text.

use std::path::Path;

use crate::commands::args::ActivityArguments;
use crate::config::paths::state_path;
use crate::config::{SETTINGS, registry};
use crate::recorder::names::display_name;
use crate::utils::now;
use crate::{database::ActivityDatabase, structures::*, utils::*};

const HINT: &str =
    "nothing is recorded; set programs.nixbox.activity.enable = true in your NixOS configuration";
const USES: u32 = 15;

pub fn run(given: &ActivityArguments) -> Result<()> {
    let app = given
        .name
        .as_deref()
        .map(|name| registry::find(name).map_or_else(|| name.to_owned(), |app| app.id.clone()));
    println!("{}", report(&state_path(), given.days, app.as_deref())?);
    Ok(())
}

/// What was recorded in the last `days` days, about one app or all.
fn report(state: &Path, days: i32, app: Option<&str>) -> Result<String> {
    let Some(history) = ActivityDatabase::connect_readonly(state).ok().flatten() else {
        return Err(Error::new(if SETTINGS.activity.is_some() {
            "nothing is recorded yet"
        } else {
            HINT
        }));
    };
    let written = || -> rusqlite::Result<Option<String>> {
        let since = midnight(now(), 1 - days);
        let totals = history.fetch_totals(since)?;
        let mut lines = Vec::new();
        match app {
            None => {
                let mut apps: Vec<&Totals> = totals.values().collect();
                let place = |entry: &Totals, metric| entry.value(metric).unwrap_or(0.0);
                apps.sort_by(|one, other| {
                    place(other, Metric::Screen)
                        .total_cmp(&place(one, Metric::Screen))
                        .then(
                            place(other, Metric::Processor)
                                .total_cmp(&place(one, Metric::Processor)),
                        )
                });
                let mut rows = vec![
                    std::iter::once("App")
                        .chain(Metric::ALL.map(Metric::title))
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                ];
                rows.extend(apps.iter().map(|entry| {
                    let figures = Metric::ALL.iter().map(|metric| {
                        entry
                            .value(*metric)
                            .map_or("-".into(), |value| metric.format(Some(value)))
                    });
                    std::iter::once(display_name(&entry.app))
                        .chain(figures)
                        .collect()
                }));
                lines.extend(table(&rows));
                if rank(&totals, Metric::Internet).len() < totals.len() {
                    lines.extend([
                        String::new(),
                        "- could not be measured; internet, for example, only in a sandbox.".into(),
                    ]);
                }
            }
            Some(app) => {
                let Some(entry) = totals.get(app) else {
                    return Ok(None);
                };
                let mut rows: Vec<Vec<String>> = Metric::ALL
                    .iter()
                    .map(|metric| vec![metric.title().into(), metric.format(entry.value(*metric))])
                    .collect();
                rows.insert(
                    1,
                    vec![
                        "Open".into(),
                        entry
                            .used
                            .open
                            .map_or("not measured".into(), format_duration),
                    ],
                );
                rows.push(vec![
                    "Started".into(),
                    format!("{:.0} times", entry.used.opened.unwrap_or(0.0)),
                ]);
                lines.extend(table(&rows));
            }
        }
        let uses = history.fetch_accesses(app, since, USES)?;
        if !uses.is_empty() {
            lines.extend([String::new(), "Permissions used".into()]);
            let rows: Vec<_> = uses
                .iter()
                .map(|one| {
                    vec![
                        format!(
                            "  {}",
                            find_access_kind(&one.kind)
                                .map_or(one.kind.as_str(), |access| access.title)
                        ),
                        display_name(&one.app),
                        format_moment(one.start, now()),
                        format_duration(one.end - one.start),
                    ]
                })
                .collect();
            lines.extend(table(&rows));
        }
        Ok(Some(lines.join("\n")))
    };
    written()
        .map_err(|error| Error::new(format!("the history cannot be read: {error}")))?
        .ok_or_else(|| Error::new("nothing was recorded about this app in that time"))
}

/// Columns side by side, the last one as long as it is.
fn table(rows: &[Vec<String>]) -> Vec<String> {
    let widths: Vec<usize> = (0..rows.first().map_or(0, Vec::len))
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            row.iter()
                .zip(&widths)
                .map(|(text, width)| format!("{text:<width$}  "))
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        let folder = tempfile::tempdir().unwrap();
        assert!(report(folder.path(), 1, None).is_err());
        let base = ActivityDatabase::connect(folder.path()).unwrap();
        base.insert_usage(
            hour_of(now()),
            "org.example.Unknown",
            &Figures {
                screen: Some(120.0),
                open: Some(300.0),
                received: Some(2e6),
                ..Figures::default()
            },
        )
        .unwrap();
        let all = report(folder.path(), 1, None).unwrap();
        assert!(
            all.starts_with("App ")
                && all.contains("2 min")
                && all.contains("2.0 MB")
                && all.contains(" - "),
            "{all}"
        );
        let one = report(folder.path(), 7, Some("org.example.Unknown")).unwrap();
        assert!(
            one.contains("Open           5 min") && one.contains("Processor      not measured"),
            "{one}"
        );
        assert!(report(folder.path(), 7, Some("other")).is_err());
    }
}
