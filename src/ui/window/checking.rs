//! Which apps have a newer version.

use super::Window;
use crate::changes::apps::check;
use crate::structures::AppStatus;
use crate::ui::run_in_background;
use crate::utils::{Result, now};

/// Whether the rows would look the same and open the same dialogs.
fn is_same(one: &AppStatus, other: &AppStatus) -> bool {
    let app = |status: &AppStatus| {
        let app = &status.app;
        (
            app.id.clone(),
            app.name.clone(),
            app.summary.clone(),
            app.info.clone(),
        )
    };
    let found = |status: &AppStatus| {
        (
            status.installed.clone(),
            status.latest.clone(),
            status.size,
            status.error.clone(),
        )
    };
    app(one) == app(other) && found(one) == found(other)
}

fn are_same(some: &[AppStatus], others: &[AppStatus]) -> bool {
    some.len() == others.len()
        && some
            .iter()
            .zip(others)
            .all(|(one, other)| is_same(one, other))
}

/// Why nothing at all could be checked.
fn find_failure(result: &Result<Vec<AppStatus>>) -> Option<String> {
    match result {
        Err(error) => Some(error.to_string()),
        Ok(found) if found.iter().all(|status| status.error.is_some()) => {
            found.first()?.error.clone()
        }
        Ok(_) => None,
    }
}

impl Window {
    /// Show the last answer, with the versions installed now.
    pub(super) fn recall(&self) {
        if let Some((found, checked)) = check::load(&self.0.state, &self.0.repo) {
            self.0.checked.set(checked);
            self.0.statuses.replace(found);
            self.show_list();
        }
    }

    pub(super) fn check(&self) {
        if self.busy() || self.0.checking.replace(true) {
            return;
        }
        if self.0.statuses.borrow().is_empty() {
            self.0.list.show_loading();
            self.sync_busy();
        } else {
            self.show_head();
        }
        let (repo, state) = (self.0.repo.clone(), self.0.state.clone());
        let to = self.clone();
        run_in_background(
            move || {
                let found = check::fetch(&repo, true)?;
                check::save(&state, &found);
                Ok(found)
            },
            move |result| to.show_checked(result),
        );
    }

    fn show_checked(&self, result: Result<Vec<AppStatus>>) {
        self.0.checking.set(false);
        if self.closed() {
            return;
        }
        if let Some(message) = find_failure(&result) {
            self.drop_queue();
            self.sync_busy();
            if self.0.statuses.borrow().is_empty() {
                self.0.list.show_failure(&message);
            } else {
                // The last answer is still worth showing.
                self.show_head();
                self.toast(&format!("Could not check for updates: {message}"));
            }
            self.leave();
            return;
        }
        let found = result.unwrap_or_default();
        self.0.checked.set(now());
        let same = are_same(&found, &self.0.statuses.borrow());
        if same && !found.is_empty() {
            // Keep the rows, and with them the focus and the place.
            self.show_head();
        } else {
            self.0.statuses.replace(found);
            self.show_list();
            self.security_news();
        }
        self.start_queue();
        self.leave();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::structures::app::tests::tool;
    use crate::utils::Error;

    fn status(latest: &str, summary: &str) -> AppStatus {
        let mut status = AppStatus::new(Arc::new(tool(json!({"summary": summary}))), "1.0");
        status.latest = Some(latest.into());
        status
    }

    #[test]
    fn changes_are_noticed() {
        let before = [status("1.1", "A tool")];
        assert!(are_same(&before, &[status("1.1", "A tool")]));
        assert!(!are_same(&before, &[status("1.2", "A tool")]));
        // Only its description was edited.
        assert!(!are_same(&before, &[status("1.1", "The tool")]));
        assert!(!are_same(&before, &[]));
    }

    #[test]
    fn one_broken_app_is_no_failure() {
        let mut broken = status("1.1", "A tool");
        broken.error = Some("No connection".into());
        let some = Ok(vec![broken.clone(), status("1.1", "A tool")]);
        assert_eq!(find_failure(&some), None);
        assert_eq!(
            find_failure(&Ok(vec![broken])),
            Some("No connection".into())
        );
        assert_eq!(find_failure(&Ok(Vec::new())), None);
        assert_eq!(find_failure(&Err(Error::new("No"))), Some("No".into()));
    }
}
