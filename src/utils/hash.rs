use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use base64::prelude::{BASE64_STANDARD, Engine};
use sha2::{Digest, Sha256, Sha512};

use super::text::{is_match, regex};
use super::{Error, Result};

pub enum Hasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    pub fn new(algorithm: &str) -> Option<Self> {
        match algorithm {
            "sha256" => Some(Self::Sha256(Sha256::new())),
            "sha512" => Some(Self::Sha512(Sha512::new())),
            _ => None,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha256(hasher) => hasher.update(data),
            Self::Sha512(hasher) => hasher.update(data),
        }
    }

    pub fn finalize(self) -> Vec<u8> {
        match self {
            Self::Sha256(hasher) => hasher.finalize().to_vec(),
            Self::Sha512(hasher) => hasher.finalize().to_vec(),
        }
    }
}

pub fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

/// The algorithm and digest of an SRI hash.
pub fn parse_sri(sri: &str) -> Option<(&str, Vec<u8>)> {
    let (algorithm, digest) = sri.split_once('-')?;
    Some((algorithm, BASE64_STANDARD.decode(digest).ok()?))
}

/// A hexadecimal SHA-256 as Nix takes it.
pub fn sri_from_hex(digest: &str) -> Result<String> {
    if !is_match(regex!(r"\A[0-9a-f]{64}\z"), digest) {
        return Err(Error::new("the release has no valid SHA-256 checksum"));
    }
    Ok(format!(
        "sha256-{}",
        BASE64_STANDARD.encode(from_hex(digest))
    ))
}

pub fn from_hex(digits: &str) -> Vec<u8> {
    let byte = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    (0..digits.len() / 2)
        .filter_map(|place| byte(place * 2))
        .collect()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn has_hash(file: &Path, sri: &str) -> io::Result<bool> {
    let Some((algorithm, digest)) = parse_sri(sri) else {
        return Ok(false);
    };
    let Some(mut hasher) = Hasher::new(algorithm) else {
        return Ok(false);
    };
    let mut file = File::open(file)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finalize() == digest),
            size => hasher.update(&buffer[..size]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_required() {
        assert!(sri_from_hex("").is_err() && sri_from_hex("xyz").is_err());
        assert_eq!(
            sri_from_hex(&"0".repeat(64)).unwrap(),
            format!("sha256-{}=", "A".repeat(43))
        );
    }
}
