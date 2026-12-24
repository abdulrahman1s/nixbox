//! Checksums.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use sha2::{Digest, Sha256, Sha512};

pub enum Hasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    pub fn named(algorithm: &str) -> Option<Hasher> {
        match algorithm {
            "sha256" => Some(Hasher::Sha256(Sha256::new())),
            "sha512" => Some(Hasher::Sha512(Sha512::new())),
            _ => None,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Sha256(hasher) => hasher.update(data),
            Hasher::Sha512(hasher) => hasher.update(data),
        }
    }

    pub fn digest(self) -> Vec<u8> {
        match self {
            Hasher::Sha256(hasher) => hasher.finalize().to_vec(),
            Hasher::Sha512(hasher) => hasher.finalize().to_vec(),
        }
    }
}

/// The algorithm and digest of an SRI hash.
pub fn split_hash(sri: &str) -> Option<(&str, Vec<u8>)> {
    let (algorithm, digest) = sri.split_once('-')?;
    Some((algorithm, BASE64_STANDARD.decode(digest).ok()?))
}

pub fn matches(file: &Path, sri: &str) -> io::Result<bool> {
    let Some((mut hasher, digest)) = split_hash(sri).and_then(|(algorithm, digest)| Some((Hasher::named(algorithm)?, digest))) else { return Ok(false) };
    let (mut file, mut buffer) = (File::open(file)?, vec![0; 1 << 20]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.digest() == digest),
            size => hasher.update(&buffer[..size]),
        }
    }
}
