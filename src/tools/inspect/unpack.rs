use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::elf;
use crate::utils::process::{self, Output};
use crate::utils::{Error, Result};

/// A release that can be looked into.
#[derive(Debug, PartialEq)]
pub enum Contents {
    /// The files are in this folder.
    Files { kind: &'static str, root: PathBuf },
    /// A bare program, or something nobody can unpack.
    Single(PathBuf),
}

/// How far from its end a zip archive can have the record it is known by.
const ZIP_TAIL: u64 = 22 + 0xffff;

pub fn unpack(source: &Path, target: &Path) -> Result<Contents> {
    let files = |kind| {
        Ok(Contents::Files {
            kind,
            root: target.into(),
        })
    };
    if source.is_dir() {
        return Ok(Contents::Files {
            kind: "source code",
            root: source.into(),
        });
    }

    fs::create_dir_all(target)?;
    let magic = first_bytes(source, 12)?;
    if magic.starts_with(b"!<arch>") {
        unpack_deb(source, target)?;
        return files("Debian package");
    }
    if magic.starts_with(elf::MAGIC) && magic.get(8..11) == Some(b"AI\x02") {
        unpack_appimage(source, target)?;
        return files("AppImage");
    }
    if is_zip(source)? {
        unpack_zip(source, target)?;
        return files("zip archive");
    }

    let plain = if magic.starts_with(b"\x28\xb5\x2f\xfd") {
        unpack_zstd(source, target)?
    } else {
        source.into()
    };
    if unpack_tar(&plain, target)? {
        return files("tar archive");
    }
    Ok(Contents::Single(plain))
}

pub fn first_bytes(file: &Path, most: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(file)?.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn run(program: &str, arguments: &[&OsStr]) -> Result<Output> {
    process::run(Command::new(program).args(arguments).env("LC_ALL", "C"))
        .map_err(|error| Error::new(format!("{program} cannot be run: {error}")))
}

fn succeed(program: &str, output: Output) -> Result<()> {
    if output.success() {
        return Ok(());
    }
    Err(Error::with_details(
        format!("{program} could not unpack the file"),
        output.err,
    ))
}

fn unpack_deb(source: &Path, target: &Path) -> Result<()> {
    let data = target.with_extension("tar");
    let status = Command::new("dpkg-deb")
        .arg("--fsys-tarfile")
        .arg(source)
        .stdout(File::create(&data)?)
        .status()?;
    if !status.success() {
        return Err(Error::new("dpkg-deb could not unpack the file"));
    }
    let arguments = [
        "--no-same-owner".as_ref(),
        "--no-same-permissions".as_ref(),
        "-xf".as_ref(),
        data.as_os_str(),
        "-C".as_ref(),
        target.as_os_str(),
    ];
    succeed("tar", run("tar", &arguments)?)
}

/// The file system starts where the section table of the runtime ends.
fn unpack_appimage(source: &Path, target: &Path) -> Result<()> {
    let offset = elf::end_of_sections(source)?.to_string();
    let root = target.join("squashfs-root");
    // It complains about files that only root can create; the rest is there.
    run(
        "unsquashfs",
        &[
            "-q".as_ref(),
            "-no-progress".as_ref(),
            "-no-xattrs".as_ref(),
            "-o".as_ref(),
            offset.as_ref(),
            "-d".as_ref(),
            root.as_os_str(),
            source.as_os_str(),
        ],
    )?;
    Ok(())
}

/// By its end, as programs that unpack themselves have the archive there.
fn is_zip(source: &Path) -> Result<bool> {
    let mut file = File::open(source)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(ZIP_TAIL)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;

    let mut places = tail.windows(22).enumerate();
    Ok(places.any(|(place, record)| {
        let comment = u16::from_le_bytes([record[20], record[21]]);
        record.starts_with(b"PK\x05\x06") && place + 22 + usize::from(comment) == tail.len()
    }))
}

fn unpack_zip(source: &Path, target: &Path) -> Result<()> {
    let arguments = [
        "-q".as_ref(),
        source.as_os_str(),
        "-d".as_ref(),
        target.as_os_str(),
    ];
    let output = run("unzip", &arguments)?;
    // 1 is a warning, for example about what comes before the archive.
    if output.code == 1 {
        return Ok(());
    }
    succeed("unzip", output)
}

fn unpack_zstd(source: &Path, target: &Path) -> Result<PathBuf> {
    let name = source.file_stem().unwrap_or("plain".as_ref());
    let folder = target.with_extension("plain");
    fs::create_dir_all(&folder)?;
    let plain = folder.join(name);
    let arguments = [
        "-dqf".as_ref(),
        source.as_os_str(),
        "-o".as_ref(),
        plain.as_os_str(),
    ];
    succeed("zstd", run("zstd", &arguments)?)?;
    Ok(plain)
}

/// Whether it was one.
fn unpack_tar(source: &Path, target: &Path) -> Result<bool> {
    let arguments = [
        "--no-same-owner".as_ref(),
        "-xf".as_ref(),
        source.as_os_str(),
        "-C".as_ref(),
        target.as_os_str(),
    ];
    let output = run("tar", &arguments)?;
    // It searches other files for anything that could be the start of one.
    if output.err.contains("does not look like a tar archive") {
        fs::remove_dir_all(target)?;
        fs::create_dir(target)?;
    }
    if fs::read_dir(target)?.next().is_none() {
        return Ok(false);
    }
    succeed("tar", output)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack_bytes(name: &str, content: &[u8]) -> (tempfile::TempDir, Result<Contents>) {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join(name);
        fs::write(&source, content).unwrap();
        let found = unpack(&source, &folder.path().join("unpacked"));
        (folder, found)
    }

    #[test]
    fn what_is_no_archive_stays_a_file() {
        for content in [
            &b""[..],
            b"#!/bin/sh\necho hello\n",
            b"PK\x05\x06 is no zip",
        ] {
            let (folder, found) = unpack_bytes("tool", content);
            assert_eq!(
                found.unwrap(),
                Contents::Single(folder.path().join("tool")),
                "{content:?}"
            );
        }
    }

    #[test]
    fn a_zip_is_known_by_its_end() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        let mut content = b"#!/bin/sh\nPK\x05\x06".to_vec();
        content.extend([0; 16]);
        content.extend([2, 0]);
        content.extend(b"hi");
        fs::write(&file, &content).unwrap();
        assert!(is_zip(&file).unwrap());
        fs::write(&file, &content[..content.len() - 1]).unwrap();
        assert!(!is_zip(&file).unwrap());
    }

    #[test]
    fn a_broken_archive_is_an_error() {
        let (_folder, found) = unpack_bytes("a.deb", b"!<arch>\nbroken");
        assert!(found.is_err());
    }
}
