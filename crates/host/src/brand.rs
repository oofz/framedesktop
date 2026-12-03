//! The SteamVR library tile. SteamVR has one image per app, 460×215, and uses
//! it for the library card and the dashboard icon. It lives beside the exe
//! because that is where the registered manifest resolves the path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const TILE_NAME: &str = "frame-desktop-tile.png";

const TILE_PNG: &[u8] = include_bytes!("../../../assets/steamvr-460x215.png");

pub fn install_tile(dir: &Path) -> Result<PathBuf> {
    let path = dir.join(TILE_NAME);
    if std::fs::read(&path).ok().as_deref() != Some(TILE_PNG) {
        std::fs::write(&path, TILE_PNG).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(path)
}

pub fn json_path(path: &str) -> String {
    path.replace('\\', "\\\\")
}
