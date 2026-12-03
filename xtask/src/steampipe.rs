//! SteamPipe build script templates in `dist/steampipe/`. The app and depot
//! ids are placeholders until the Steamworks app exists, and `Preview` is on,
//! so running them as written uploads nothing.

use std::path::Path;

use anyhow::{Context, Result};

pub fn write(out: &Path, version: &str) -> Result<()> {
    let dir = out.join("steampipe");
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    for (name, text) in [
        ("app_build.vdf", app_build(version)),
        ("depot_build_windows.vdf", depot_build("WINDOWS_DEPOT_ID", "windows")),
        ("depot_build_frame.vdf", depot_build("FRAME_DEPOT_ID", "frame")),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

fn app_build(version: &str) -> String {
    format!(
        "\"AppBuild\"\n{{\n\
         \t\"AppID\" \"APP_ID\"\n\
         \t\"Desc\" \"Frame Desktop {version}\"\n\
         \t\"Preview\" \"1\"\n\
         \t\"ContentRoot\" \"..\\\"\n\
         \t\"BuildOutput\" \"..\\..\\target\\steampipe\\\"\n\
         \t\"Depots\"\n\t{{\n\
         \t\t\"WINDOWS_DEPOT_ID\" \"depot_build_windows.vdf\"\n\
         \t\t\"FRAME_DEPOT_ID\" \"depot_build_frame.vdf\"\n\
         \t}}\n}}\n"
    )
}

fn depot_build(id: &str, folder: &str) -> String {
    format!(
        "\"DepotBuild\"\n{{\n\
         \t\"DepotID\" \"{id}\"\n\
         \t\"FileMapping\"\n\t{{\n\
         \t\t\"LocalPath\" \"{folder}\\*\"\n\
         \t\t\"DepotPath\" \".\"\n\
         \t\t\"Recursive\" \"1\"\n\
         \t}}\n\
         \t\"FileExclusion\" \"*.pdb\"\n}}\n"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn templates_upload_nothing_until_filled_in() {
        let app = super::app_build("0.1.0");
        assert!(app.contains("\"Preview\" \"1\""));
        assert!(app.contains("\"AppID\" \"APP_ID\""));
        let depot = super::depot_build("FRAME_DEPOT_ID", "frame");
        assert!(depot.contains("\"LocalPath\" \"frame\\*\""));
    }
}
