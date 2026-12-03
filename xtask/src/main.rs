//! Frame Desktop distribution build.
//!
//! `cargo xtask dist` runs the release-feature tests, builds the host and the
//! headset client without the `dev` feature under the `dist` profile, proves
//! no dev path is left in either binary, and lays out `dist/` with SteamPipe
//! script templates and `SHA256SUMS`. Set `FRAME_DESKTOP_PREBUILT_CLIENT` to
//! reuse a client binary built on another runner.
//! `cargo xtask client` runs client release-feature tests, builds the ARM64
//! headset client, and scans it.
//! `cargo xtask check-dist` repeats the tests and the binary scan on an
//! existing `dist/`. `cargo xtask sums` rewrites `SHA256SUMS` after the exe
//! is signed. Nothing is uploaded.

mod compile;
mod layout;
mod scan;
mod steampipe;
mod sums;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{ensure, Result};

const USAGE: &str = "usage: cargo xtask dist | client | check-dist | sums";

fn main() -> ExitCode {
    let result = match std::env::args().nth(1).as_deref() {
        Some("dist") => dist(),
        Some("client") => client_only(),
        Some("check-dist") => check_dist(),
        Some("sums") => resum(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace root").to_path_buf()
}

fn client_only() -> Result<()> {
    let root = root();
    compile::client_feature_tests(&root)?;
    let client = compile::client(&root)?;
    scan::client(&client, &root)?;
    eprintln!("xtask: built and verified {}", client.display());
    Ok(())
}

fn dist() -> Result<()> {
    let root = root();
    compile::feature_tests(&root)?;
    let client = match std::env::var_os("FRAME_DESKTOP_PREBUILT_CLIENT") {
        Some(path) => {
            let path = PathBuf::from(path);
            ensure!(path.is_file(), "FRAME_DESKTOP_PREBUILT_CLIENT not found: {}", path.display());
            path
        }
        None => compile::client(&root)?,
    };
    let host = compile::host(&root, Some(&client))?;
    let artifacts = layout::Artifacts { host, client };
    scan::host(&artifacts.host, &root)?;
    scan::client(&artifacts.client, &root)?;
    let out = layout::write(&root, &artifacts)?;
    steampipe::write(&out, &compile::version(&root)?)?;
    let files = sums::write(&out)?;
    sums::print(&out, &files);
    Ok(())
}

fn resum() -> Result<()> {
    let out = layout::out_dir(&root());
    let files = sums::write(&out)?;
    sums::print(&out, &files);
    Ok(())
}

fn check_dist() -> Result<()> {
    let root = root();
    compile::feature_tests(&root)?;
    let out = layout::out_dir(&root);
    scan::host(&out.join(layout::HOST_EXE), &root)?;
    scan::client(&out.join(layout::CLIENT_BIN), &root)?;
    sums::verify(&out)?;
    eprintln!("xtask: {} matches SHA256SUMS and has no dev path", out.display());
    Ok(())
}
