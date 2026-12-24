//! Running a command as root.

/// Only these copies may become root. A launcher's PATH can lead to the plain
/// pkexec in the system profile, which fails without asking anything.
pub const PKEXEC: &str = "/run/wrappers/bin/pkexec";

pub const SUDO: &str = "/run/wrappers/bin/sudo";

/// pkexec starts programs with a PATH that is empty on NixOS; nixos-rebuild
/// looks up systemd-run and others there.
pub const ROOT_ENV: [&str; 2] = [
    "/run/current-system/sw/bin/env",
    "PATH=/run/wrappers/bin:/run/current-system/sw/bin",
];

/// pkexec: the prompt was closed.
pub const DISMISSED: i32 = 126;

/// pkexec: not allowed, or no prompt.
pub const REFUSED: i32 = 127;
