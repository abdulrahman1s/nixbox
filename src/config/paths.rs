//! Where things are.

use std::path::PathBuf;
use std::sync::LazyLock;

use crate::config::SETTINGS;

pub(crate) const PROFILE: &str = "/nix/var/nix/profiles/system";

pub static CONFIGURATION: LazyLock<String> =
    LazyLock::new(|| format!("nixosConfigurations.\"{}\"", SETTINGS.configuration));

pub static SYSTEM_ATTR: LazyLock<String> =
    LazyLock::new(|| format!("{}.config.system.build.toplevel", *CONFIGURATION));

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| "/".into())
}

pub fn repo_path() -> PathBuf {
    let path = std::env::var("NIXBOX_REPO")
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| SETTINGS.flake.clone());
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home().join(rest.trim_start_matches('/'))
        }
        _ => path.into(),
    }
}

/// Partial downloads, settings and history.
pub fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map_or_else(|| home().join(".local/state"), PathBuf::from);
    base.join("nixbox")
}

pub(crate) fn runtime_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|path| !path.is_empty())
        .map_or_else(|| "/tmp".into(), PathBuf::from)
}

pub fn system_profile() -> PathBuf {
    PROFILE.into()
}
