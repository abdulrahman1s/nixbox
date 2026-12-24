use crate::structures::{DownloadEstimate, Proposal, SystemPlan};
use crate::utils::{human_size, plural};

/// Settings and small wrappers are always built here; this is more than those.
const MANY_BUILDS: usize = 400;

pub fn describe_download(needed: DownloadEstimate, limit: u64) -> Proposal {
    let size = if needed.size > 0 {
        format!("{} to download", human_size(needed.size))
    } else {
        "Everything is already downloaded".into()
    };
    let builds = if needed.builds > 0 {
        format!(", {} packages and settings to build here", needed.builds)
    } else {
        String::new()
    };
    let mut text = vec![format!("{size}{builds}.")];
    if needed.builds >= MANY_BUILDS {
        text.push(
            "That many can take hours, because GitHub has not built this version yet. \
             If you wait until it has, your computer only downloads."
                .into(),
        );
    }
    if needed.size > 0 && limit > 0 {
        text.push(format!(
            "The download is limited to {}/s.",
            human_size(limit)
        ));
    }
    Proposal::new(
        "Start the system update?".into(),
        &text,
        if needed.size > 0 { "Download" } else { "Build" },
        ("", String::new()),
    )
}

pub fn describe_plan(plan: &SystemPlan) -> Proposal {
    let mut notes = Vec::new();
    if plan.next_boot {
        notes.push("The NVIDIA driver changes, so the update takes effect after a restart.".into());
    } else if plan.restart {
        notes.push("It includes a new kernel, so restart afterwards.".into());
    }
    let count = plan.changes.len();
    notes.push(format!("{count} package{} change.", plural(count)));
    Proposal::new(
        "Install the system update?".into(),
        &notes,
        "Install",
        ("Changes", plan.changes.join("\n")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_before_the_download() {
        let needed = |size, builds| DownloadEstimate { size, builds };
        let asked = describe_download(needed(2_000_000_000, 500), 1_000_000);
        assert_eq!(asked.action, "Download");
        assert!(asked.text.starts_with(
            "2.0 GB to download, 500 packages and settings to build here.\n\nThat many"
        ));
        assert!(asked.text.ends_with("limited to 1.0 MB/s."));
        let asked = describe_download(needed(0, 0), 1_000_000);
        assert_eq!(asked.action, "Build");
        assert_eq!(asked.text, "Everything is already downloaded.");
    }

    #[test]
    fn what_is_asked_before_installing() {
        let plan = SystemPlan {
            changes: vec!["x: 1 → 2".into()],
            restart: true,
            ..SystemPlan::default()
        };
        let asked = describe_plan(&plan);
        assert_eq!(
            asked.text,
            "It includes a new kernel, so restart afterwards.\n\n1 package change."
        );
        assert_eq!(asked.details, ("Changes".into(), "x: 1 → 2".into()));
    }
}
