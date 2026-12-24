use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use super::fetch_caches;
use crate::structures::{Download, PackageDetails};
use crate::utils::{
    Control, Hasher, Headers, Result, from_hex, has_hash, http, is_match, parse_sri, process, regex,
};

const NIX32: &[u8] = b"0123456789abcdfghijklmnpqrsvwxyz";

/// Questions to the caches at the same time.
const LOOKUPS: usize = 32;

#[derive(Debug, Clone)]
pub struct Archive {
    pub path: String,
    pub narinfo: String,
    pub download: Download,
    pub headers: Headers,
}

fn field<'a>(narinfo: &'a str, name: &str) -> &'a str {
    narinfo
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
        .unwrap_or_default()
}

/// The part of a store path that tells it apart.
pub fn store_hash(path: &str) -> &str {
    path.strip_prefix("/nix/store/")
        .and_then(|name| name.get(..32))
        .unwrap_or_default()
}

/// The name of a store path without its hash.
pub fn store_name(path: &str) -> &str {
    path.get(44..).unwrap_or(path)
}

impl Archive {
    pub fn field(&self, name: &str) -> &str {
        field(&self.narinfo, name)
    }

    pub fn details(&self) -> PackageDetails {
        PackageDetails {
            host: http::host(&self.download.url).into(),
            unpacked: self.field("NarSize").parse().unwrap_or(0),
            needs: self
                .field("References")
                .split_whitespace()
                .map(|name| format!("/nix/store/{name}"))
                .collect(),
        }
    }

    /// Whether a file holds what the cache signed. That is the unpacked
    /// content: a cache may have packed it again and still name the old checksum
    /// of the packed file, which Nix does not look at either.
    pub fn genuine(&self, file: &Path) -> bool {
        has_hash(file, &self.download.hash).unwrap_or(false)
            || self.unpacks_right(file).unwrap_or(false)
    }

    fn unpacks_right(&self, file: &Path) -> io::Result<bool> {
        let packed = File::open(file)?;
        let mut unpacked: Box<dyn Read> = match self.field("Compression") {
            "zstd" => Box::new(zstd::Decoder::new(packed)?),
            "xz" => Box::new(liblzma::read::XzDecoder::new_multi_decoder(packed)),
            "bzip2" => Box::new(bzip2::read::MultiBzDecoder::new(packed)),
            "gzip" => Box::new(flate2::read::MultiGzDecoder::new(packed)),
            "none" => Box::new(packed),
            _ => return Ok(false),
        };
        let (Some(sri), Ok(size)) = (
            sri_from_nix(self.field("NarHash")),
            self.field("NarSize").parse::<u64>(),
        ) else {
            return Ok(false);
        };
        let Some((algorithm, wanted)) = parse_sri(&sri) else {
            return Ok(false);
        };
        let Some(mut hasher) = Hasher::new(algorithm) else {
            return Ok(false);
        };
        let (mut seen, mut buffer) = (0, vec![0; 1 << 20]);
        while seen <= size {
            match unpacked.read(&mut buffer)? {
                0 => break,
                read => {
                    seen += read as u64;
                    hasher.update(&buffer[..read]);
                }
            }
        }
        Ok(seen == size && hasher.finalize() == wanted)
    }
}

/// The store paths that need one of the `bad` ones, also indirectly.
pub fn find_dependents(archives: &[Archive], bad: &[String]) -> HashSet<String> {
    let mut late: HashSet<String> = bad.iter().cloned().collect();
    let needs: Vec<(&String, Vec<String>)> = archives
        .iter()
        .map(|archive| (&archive.path, archive.details().needs))
        .collect();
    loop {
        let found: Vec<String> = needs
            .iter()
            .filter(|(path, wanted)| {
                !late.contains(*path) && wanted.iter().any(|need| late.contains(need))
            })
            .map(|(path, _)| (*path).clone())
            .collect();
        if found.is_empty() {
            break;
        }
        late.extend(found);
    }
    late.retain(|path| !bad.contains(path));
    late
}

/// `sha256:<base 32 or 16>` as an SRI hash.
pub fn sri_from_nix(value: &str) -> Option<String> {
    let digest = value.strip_prefix("sha256:")?;
    let raw = if digest.len() == 64 {
        from_hex(digest)
    } else {
        // The digits are 5 bits each, the last one the lowest.
        let mut raw = vec![0u8; 32];
        for (place, character) in digest.bytes().rev().enumerate() {
            let (value, bit) = (
                NIX32.iter().position(|digit| *digit == character)? as u16,
                place * 5,
            );
            let shifted = value << (bit % 8);
            *raw.get_mut(bit / 8)? |= shifted as u8;
            if let Some(next) = raw.get_mut(bit / 8 + 1) {
                *next |= (shifted >> 8) as u8;
            }
        }
        raw
    };
    (raw.len() == 32).then(|| format!("sha256-{}", BASE64_STANDARD.encode(raw)))
}

/// The Archive for a store path, or None when no cache answers for it.
fn find_archive(
    path: &str,
    caches: &[(String, Headers)],
    read: &dyn Fn(&str, &Headers) -> Result<Vec<u8>>,
) -> Option<Archive> {
    caches.iter().find_map(|(address, headers)| {
        let url = format!("{address}/{}.narinfo", store_hash(path));
        let narinfo = String::from_utf8(http::retry(|| read(&url, headers)).ok()?).ok()?;
        let file = field(&narinfo, "URL");
        if field(&narinfo, "StorePath") != path
            || !is_match(regex!(r"\A[\w./+=-]+\z"), file)
            || file.contains("..")
        {
            return None;
        }
        let download = Download {
            url: format!("{address}/{file}"),
            hash: sri_from_nix(field(&narinfo, "FileHash"))?,
            size: Some(field(&narinfo, "FileSize").parse().ok()?),
        };
        Some(Archive {
            path: path.into(),
            download,
            headers: headers.clone(),
            narinfo,
        })
    })
}

/// The Archives of the paths a cache has.
pub fn find_archives(
    paths: &[String],
    control: &Control,
    report: &(dyn Fn(usize, usize) + Sync),
) -> Result<Vec<Archive>> {
    let (caches, done) = (fetch_caches(), AtomicUsize::new(0));
    let found = process::parallel_map(paths, LOOKUPS, |path| {
        if control.stopped() {
            return None;
        }
        let found = find_archive(path, &caches, &|url, headers| {
            http::read(url, headers, None)
        });
        let done = done.fetch_add(1, Ordering::SeqCst) + 1;
        if done.is_multiple_of(25) || done == paths.len() {
            report(done, paths.len());
        }
        found
    });
    control.check()?;
    Ok(found.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::nix::download::tests::sri;
    use crate::utils::Error;
    use crate::utils::to_hex;

    #[test]
    fn hash() {
        assert_eq!(
            sri_from_nix("sha256:0vga7g1rnp0pqpfalwgq8qba10nq3zbbavwmy94gm5crimb6gy2c").unwrap(),
            "sha256-TPhnVo2ZlfpI8pVvtdYf2IKgFkb4carcxRdcm8M76m0="
        );
        assert_eq!(
            sri_from_nix(&format!("sha256:{}", to_hex(&Sha256::digest("x")))).unwrap(),
            sri(b"x")
        );
        assert_eq!(
            (sri_from_nix("md5:x"), sri_from_nix("sha256:e")),
            (None, None)
        );
    }

    #[test]
    fn a_path_no_cache_has() {
        let (path, caches) = (
            format!("/nix/store/{}-x", "a".repeat(32)),
            [
                ("https://a.b".to_owned(), vec![]),
                ("https://c.d".to_owned(), vec![]),
            ],
        );
        assert!(
            find_archive(&path, &caches, &|_, _| Err(Error::BadFile(
                "missing".into()
            )))
            .is_none()
        );
        let info = format!(
            "StorePath: {path}\nURL: nar/x.nar.xz\nFileHash: sha256:{}\nFileSize: 7\n",
            "0".repeat(64)
        );
        let answer = |url: &str, _: &Headers| {
            if url.starts_with("https://c.d/aaaa") {
                Ok(info.clone().into_bytes())
            } else {
                Err(Error::Status {
                    code: 404,
                    message: String::new(),
                })
            }
        };
        assert_eq!(
            find_archive(&path, &caches, &answer).unwrap().download.url,
            "https://c.d/nar/x.nar.xz"
        );
        for wrong in [
            info.replace("nar/x", "../x"),
            info.replace("-x\n", "-y\n"),
            info.replace("FileSize: 7", ""),
        ] {
            assert!(find_archive(&path, &caches, &|_, _| Ok(wrong.clone().into_bytes())).is_none());
        }
    }
}
