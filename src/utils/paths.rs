use std::path::PathBuf;

pub fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    base.unwrap_or_else(|| {
        std::env::home_dir()
            .unwrap_or_else(|| "/".into())
            .join(".local/state")
    })
    .join("nixbox")
}

pub fn repo_path() -> PathBuf {
    let path = std::env::var("NIXBOX_REPO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| crate::settings::SETTINGS.flake.clone());
    path.strip_prefix("~/")
        .map(|rest| std::env::home_dir().unwrap_or_default().join(rest))
        .unwrap_or(path.into())
}
