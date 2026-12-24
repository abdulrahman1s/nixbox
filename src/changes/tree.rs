//! The copy of the checkout in which an update is prepared.

use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::changes::updater::Updater;
use crate::utils::{Error, Hasher, Result, process};

impl Updater {
    /// The exact output of a Git command.
    fn git(&self, folder: &Path, words: &[&str]) -> Result<Vec<u8>> {
        let output = Command::new("git")
            .args(words)
            .current_dir(folder)
            .stdin(Stdio::null())
            .output();
        let output = output.map_err(|error| {
            Error::new(format!(
                "Git cannot be used in {}: {error}",
                folder.display()
            ))
        })?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::with_details(
                format!("Git cannot be used in {}", folder.display()),
                process::lossy(output.stderr),
            ))
        }
    }

    /// Changes whenever what a rebuild of the checkout would see changes.
    pub fn fingerprint(&self) -> Result<Vec<u8>> {
        let mut seen = Vec::new();
        for words in [
            &["rev-parse", "HEAD"][..],
            &["ls-files", "-z"],
            &["diff", "HEAD", "--binary"],
        ] {
            seen.extend(self.git(&self.repo, words)?);
        }
        let mut hasher = Hasher::new("sha256").expect("a known algorithm");
        hasher.update(&seen);
        Ok(hasher.finalize())
    }

    /// Copy the checkout as Nix sees it: tracked files, with their edits.
    pub fn stage(&self, target: &Path) -> Result<()> {
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
        self.git(
            &self.repo,
            &[
                "clone",
                "--quiet",
                "--shared",
                "--no-checkout",
                &self.repo.to_string_lossy(),
                &target.to_string_lossy(),
            ],
        )?;
        let index = self.git(&self.repo, &["rev-parse", "--git-path", "index"])?;
        fs::copy(
            self.repo
                .join(std::ffi::OsStr::from_bytes(index.trim_ascii())),
            target.join(".git/index"),
        )?;
        for name in self
            .git(&self.repo, &["ls-files", "-z"])?
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
        {
            let name = Path::new(std::ffi::OsStr::from_bytes(name));
            let (source, copy) = (self.repo.join(name), target.join(name));
            let Ok(about) = source.symlink_metadata() else {
                continue;
            };
            fs::create_dir_all(copy.parent().unwrap_or(target))?;
            if about.is_symlink() {
                std::os::unix::fs::symlink(fs::read_link(&source)?, &copy)?;
            } else if about.is_file() {
                fs::copy(&source, &copy)?;
                // Git then sees at a glance that the index still fits.
                let _ = File::options()
                    .append(true)
                    .open(&copy)
                    .and_then(|file| file.set_modified(about.modified()?));
            }
        }
        Ok(())
    }
}
