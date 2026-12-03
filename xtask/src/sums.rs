//! `dist/SHA256SUMS` in the `sha256sum` format: lowercase hex, two spaces,
//! the path relative to `dist/` with forward slashes.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const SUMS: &str = "SHA256SUMS";

pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

pub fn write(out: &Path) -> Result<Vec<Entry>> {
    let entries = hash_tree(out)?;
    let text: String = entries.iter().map(|entry| format!("{}  {}\n", entry.sha256, entry.path)).collect();
    let path = out.join(SUMS);
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(entries)
}

pub fn verify(out: &Path) -> Result<()> {
    let path = out.join(SUMS);
    let listed = std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let actual: String = hash_tree(out)?.iter().map(|entry| format!("{}  {}\n", entry.sha256, entry.path)).collect();
    if listed.replace("\r\n", "\n") != actual {
        bail!("{} does not match the files in {}", path.display(), out.display());
    }
    Ok(())
}

pub fn print(out: &Path, entries: &[Entry]) {
    eprintln!("xtask: wrote {}", out.display());
    for entry in entries {
        eprintln!("  {:>10}  {}  {}", entry.size, &entry.sha256[..16], entry.path);
    }
}

fn hash_tree(out: &Path) -> Result<Vec<Entry>> {
    let mut files = Vec::new();
    walk(out, &mut files)?;
    files.sort();
    files
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name != SUMS))
        .map(|path| {
            let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            let relative = path.strip_prefix(out).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            Ok(Entry { path: relative, size: bytes.len() as u64, sha256: hex(&Sha256::digest(&bytes)) })
        })
        .collect()
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    #[test]
    fn hashes_match_the_published_test_vector() {
        assert_eq!(
            super::hex(&Sha256::digest(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
