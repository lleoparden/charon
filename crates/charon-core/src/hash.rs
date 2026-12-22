//! File checksums (MD5, SHA-1, SHA-256, SHA-512) through Windows' own certutil.

use anyhow::{Context, Result};
use std::os::windows::process::CommandExt;
use std::path::Path;

pub const ALGOS: [&str; 4] = ["MD5", "SHA1", "SHA256", "SHA512"];

/// The hex digest of `path` (lower case).
pub fn digest(path: &Path, algo: &str) -> Result<String> {
    anyhow::ensure!(ALGOS.contains(&algo), "Unknown hash: {algo}");
    anyhow::ensure!(path.is_file(), "Not a file: {}", path.display());
    if path.metadata()?.len() == 0 {
        // certutil refuses empty files; their digests never change.
        return Ok(match algo {
            "MD5" => "d41d8cd98f00b204e9800998ecf8427e",
            "SHA1" => "da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "SHA256" => "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            _ => "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        }
        .into());
    }
    let out = crate::tool("certutil").arg("-hashfile").arg(path).arg(algo).creation_flags(0x0800_0000).output().context("certutil is missing")?;
    parse(&String::from_utf8_lossy(&out.stdout)).with_context(|| format!("Couldn't hash {}", path.display()))
}

/// certutil prints a header line, the digest (sometimes spaced in pairs), then a status line.
fn parse(out: &str) -> Option<String> {
    out.lines().map(|l| l.replace(' ', "").to_ascii_lowercase()).find(|l| l.len() >= 32 && l.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Which algorithm's digest equals `wanted` (any case, spaces ignored), if any.
pub fn matches<'a>(digests: &'a [(&'a str, String)], wanted: &str) -> Option<&'a str> {
    let w: String = wanted.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    if w.is_empty() {
        return None;
    }
    digests.iter().find(|(_, d)| *d == w).map(|(a, _)| *a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_a_known_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("abc.txt");
        std::fs::write(&f, "abc").unwrap();
        assert_eq!(digest(&f, "MD5").unwrap(), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(digest(&f, "SHA1").unwrap(), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(digest(&f, "SHA256").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let all: Vec<(&str, String)> = ALGOS.iter().map(|a| (*a, digest(&f, a).unwrap())).collect();
        assert_eq!(matches(&all, "A999 3E36 4706816ABA3E25717850C26C9CD0D89D"), Some("SHA1"));
        assert_eq!(matches(&all, "nope"), None);
        assert!(digest(d.path(), "MD5").is_err());
        std::fs::write(&f, "").unwrap();
        assert_eq!(digest(&f, "MD5").unwrap(), "d41d8cd98f00b204e9800998ecf8427e", "an empty file has a checksum too");
    }
}
