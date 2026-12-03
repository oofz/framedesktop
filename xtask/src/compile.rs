//! The cargo runs behind `dist`: the release feature set (no `dev`), the
//! `dist` profile, and path remapping so no local directory ships inside a
//! binary. Output lands in `target/dist` and
//! `target/aarch64-unknown-linux-gnu/dist`, never `target/release`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

pub const CLIENT_TARGET: &str = "aarch64-unknown-linux-gnu";
/// Repoints the PC's default audio devices. It must never run from here.
const NEVER_RUN: &str = "headset_session_points_defaults_at_steam_and_puts_them_back";

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn run(mut cmd: Command, root: &Path) -> Result<()> {
    cmd.current_dir(root);
    eprintln!("xtask: {cmd:?}");
    let status = cmd.status().with_context(|| format!("start {cmd:?}"))?;
    if !status.success() {
        bail!("{cmd:?} failed ({status})");
    }
    Ok(())
}

/// The tests that exist only without `dev`: dev mode is off, every knob
/// reads `None`, no dump opens, and dev switches are unknown.
pub fn feature_tests(root: &Path) -> Result<()> {
    let mut host = cargo();
    host.args(["test", "--locked", "-p", "framedesktop-host", "--no-default-features", "--", "devknob::", "--skip", NEVER_RUN]);
    run(host, root)?;
    client_feature_tests(root)
}

pub fn client_feature_tests(root: &Path) -> Result<()> {
    let mut client = cargo();
    client.args(["test", "--locked", "-p", "framedesktop-client", "--no-default-features", "--", "args::", "devknob::"]);
    run(client, root)
}

pub fn host(root: &Path, packed_client: Option<&Path>) -> Result<PathBuf> {
    let mut cmd = cargo();
    cmd.args(["build", "--locked", "--profile", "dist", "-p", "framedesktop-host", "--no-default-features"]);
    cmd.env("CARGO_ENCODED_RUSTFLAGS", remap_flags(root));
    if let Some(client) = packed_client {
        cmd.env("FRAME_DESKTOP_CLIENT_BIN", client);
    }
    run(cmd, root)?;
    Ok(root.join("target").join("dist").join("FrameDesktop.exe"))
}

pub fn client(root: &Path) -> Result<PathBuf> {
    let mut cmd = cargo();
    cmd.args(["zigbuild", "--locked", "--profile", "dist", "-p", "framedesktop-client", "--target", CLIENT_TARGET, "--no-default-features"]);
    cmd.env("CARGO_ENCODED_RUSTFLAGS", remap_flags(root));
    run(cmd, root).context("the headset client needs cargo-zigbuild and zig on PATH")?;
    Ok(root.join("target").join(CLIENT_TARGET).join("dist").join("framedesktop-client"))
}

/// Panic locations embed source paths: registry crates under cargo home,
/// the standard library under rustup home when rust-src is installed, and
/// the checkout. rustc applies the last matching prefix, so the user's home
/// directory goes first as the catch-all.
fn remap_flags(root: &Path) -> OsString {
    let mut prefixes = Vec::new();
    if let Some(home) = home_dir() {
        prefixes.push((home, "/home"));
    }
    if let Some(rustup) = tool_home("RUSTUP_HOME", ".rustup") {
        prefixes.push((rustup, "/rustup"));
    }
    if let Some(cargo) = tool_home("CARGO_HOME", ".cargo") {
        prefixes.push((cargo, "/cargo"));
    }
    prefixes.push((root.to_path_buf(), "/framedesktop"));
    let flags: Vec<String> =
        prefixes.iter().map(|(from, to)| format!("--remap-path-prefix={}={to}", from.display())).collect();
    flags.join("\u{1f}").into()
}

fn tool_home(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).or_else(|| home_dir().map(|home| home.join(default)))
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// The host crate's version, used in the SteamPipe build description.
pub fn version(root: &Path) -> Result<String> {
    let manifest = root.join("crates").join("host").join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).with_context(|| format!("read {}", manifest.display()))?;
    text.lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"').map(str::to_string))
        .with_context(|| format!("no version in {}", manifest.display()))
}
