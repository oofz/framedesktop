//! The `dist/` folder. One directory per Steam depot, plus the store art
//! that is uploaded in Steamworks rather than shipped:
//!
//! - `windows/`: the Windows depot. The host exe, its SteamVR manifests, and
//!   the SteamVR library tile those manifests point at.
//! - `frame/`: the Linux arm64 depot for the headset. The client and the
//!   launcher that puts the SteamVR runtime on the library path.
//! - `store/`: capsules, library art, and icons from `assets/branding`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub const HOST_EXE: &str = "windows/FrameDesktop.exe";
pub const CLIENT_BIN: &str = "frame/framedesktop-client";
/// Kept in `assets/branding` but not store uploads: capsule sizes Steamworks
/// stopped accepting in August 2024, and the SteamVR tile, which ships in the
/// Windows depot instead.
const NOT_STORE_ART: [&str; 5] = [
    "header-460x215.png",
    "capsule-small-231x87.png",
    "capsule-main-616x353.png",
    "steamvr-460x215.png",
    "library-hero-1920x620.png",
];

pub struct Artifacts {
    pub host: PathBuf,
    pub client: PathBuf,
}

pub fn out_dir(root: &Path) -> PathBuf {
    root.join("dist")
}

pub fn write(root: &Path, artifacts: &Artifacts) -> Result<PathBuf> {
    let out = out_dir(root);
    if out.exists() {
        std::fs::remove_dir_all(&out).with_context(|| format!("clear {}", out.display()))?;
    }
    let steam = root.join("steam");
    let assets = root.join("assets");
    let branding = assets.join("branding");

    copy(&artifacts.host, &out.join(HOST_EXE))?;
    copy(&assets.join("steamvr-460x215.png"), &out.join("windows/frame-desktop-tile.png"))?;
    copy(&assets.join("steam-capsule-600x900.png"), &out.join("windows/frame-desktop-capsule.png"))?;
    copy(&steam.join("framedesktop.vrmanifest"), &out.join("windows/framedesktop.vrmanifest"))?;
    copy(&steam.join("framedesktop.scene.vrmanifest"), &out.join("windows/framedesktop.scene.vrmanifest"))?;

    copy(&artifacts.client, &out.join(CLIENT_BIN))?;
    copy_unix_text(&steam.join("depot_frame/framedesktop-run.sh"), &out.join("frame/framedesktop-run.sh"))?;

    if branding.is_dir() {
        for entry in std::fs::read_dir(&branding).with_context(|| format!("list {}", branding.display()))? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default();
            let store_art = path.is_file()
                && !NOT_STORE_ART.iter().any(|skip| name == *skip)
                && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("ico"));
            if store_art {
                copy(&path, &out.join("store").join(name))?;
            }
        }
    }
    Ok(out)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if !from.is_file() {
        bail!("missing {}", from.display());
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::copy(from, to).with_context(|| format!("copy {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// A shell script must reach the headset with LF line ends whatever the
/// checkout uses.
fn copy_unix_text(from: &Path, to: &Path) -> Result<()> {
    let text = std::fs::read_to_string(from).with_context(|| format!("read {}", from.display()))?;
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(to, unix_lines(&text)).with_context(|| format!("write {}", to.display()))
}

fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn scripts_lose_carriage_returns() {
        assert_eq!(super::unix_lines("#!/bin/sh\r\nexec a\r\n"), "#!/bin/sh\nexec a\n");
    }
}
