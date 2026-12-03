//! Proof that a distribution binary has no dev path left in it. Every name
//! the dev code reads, writes, or accepts is a string literal, so a binary
//! that still contains one still has that path. Local directories are
//! checked too, so no user name ships inside a panic location.

use std::path::Path;

use anyhow::{bail, Context, Result};

/// Environment knobs and the dev switch, on both sides.
const SHARED: &[&str] = &["FRAME_DESKTOP_", "--dev"];
const HOST: &[&str] = &["decoded-back", "framedesktop-dump", "FrameDesktop.log", "--overlay-card"];
const CLIENT: &[&str] = &[
    "framedesktop-dev.log",
    "framedesktop-decode.log",
    "framedesktop-frame.nv12",
    "framedesktop-extensions.txt",
    "--pattern",
    "--decode-file",
    "--key",
];

pub fn host(path: &Path, root: &Path) -> Result<()> {
    check(path, HOST, root)
}

pub fn client(path: &Path, root: &Path) -> Result<()> {
    check(path, CLIENT, root)?;
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    if contains(&bytes, b".symtab") {
        bail!("{} still has a symbol table", path.display());
    }
    Ok(())
}

fn check(path: &Path, extra: &[&str], root: &Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let mut needles: Vec<String> = SHARED.iter().chain(extra).map(|needle| needle.to_string()).collect();
    needles.extend(private_paths(root));
    let found = found(&bytes, &needles);
    if !found.is_empty() {
        bail!("{} still contains {}", path.display(), found.join(", "));
    }
    eprintln!("xtask: {} has none of {} dev and local-path strings", path.display(), needles.len());
    Ok(())
}

fn private_paths(root: &Path) -> Vec<String> {
    let mut paths = vec![root.display().to_string()];
    if let Some(home) = crate::compile::home_dir() {
        paths.push(home.display().to_string());
    }
    let forward: Vec<String> = paths.iter().map(|path| path.replace('\\', "/")).collect();
    paths.extend(forward);
    paths.sort();
    paths.dedup();
    paths
}

pub fn found<'a>(bytes: &[u8], needles: &'a [String]) -> Vec<&'a str> {
    needles.iter().filter(|needle| contains(bytes, needle.as_bytes())).map(String::as_str).collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_knob_name_anywhere_in_the_bytes_is_found() {
        let needles: Vec<String> = SHARED.iter().chain(HOST).map(|needle| needle.to_string()).collect();
        let dev = b"\x00\x01FRAME_DESKTOP_NV_PRESETdecoded-back.png\x7f";
        assert_eq!(found(dev, &needles), vec!["FRAME_DESKTOP_", "decoded-back"]);
        assert!(found(b"\x00Frame Desktop --stream --scene\x00", &needles).is_empty());
    }

    #[test]
    fn local_paths_cover_both_slash_styles() {
        let paths = private_paths(Path::new(r"C:\Work\Example"));
        assert!(paths.iter().any(|path| path == r"C:\Work\Example"));
        assert!(paths.iter().any(|path| path == "C:/Work/Example"));
    }
}
