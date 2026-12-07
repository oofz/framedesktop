//! GitHub Releases update detector and verified self-updater for the Windows host.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};

mod http;
mod release;
mod replace;

pub use release::is_newer;
use release::{
    is_allowed_download_url, parse_latest_release, parse_sha256_for, ReleaseInfo, ASSET_EXE,
    RELEASES_API_URL,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Idle,
    Checking,
    UpToDate,
    Failed,
}

impl CheckStatus {
    pub fn button_label(self) -> &'static str {
        match self {
            CheckStatus::Idle => "Check for updates",
            CheckStatus::Checking => "Checking for updates...",
            CheckStatus::UpToDate => "Up to date",
            CheckStatus::Failed => "Check failed, retry",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Available {
        version: String,
    },
    Downloading {
        version: String,
        percent: Option<u8>,
    },
    Verifying {
        version: String,
    },
    Installing {
        version: String,
    },
    OpenedBrowser {
        version: String,
    },
    Failed {
        version: String,
    },
}

impl UpdateState {
    pub fn button_label(&self) -> Option<String> {
        match self {
            UpdateState::Idle => None,
            UpdateState::Available { version } => Some(format!("Update to v{version}")),
            UpdateState::Downloading { version, percent: Some(pct) } => {
                Some(format!("Downloading v{version}... {pct}%"))
            }
            UpdateState::Downloading { version, percent: None } => {
                Some(format!("Downloading v{version}..."))
            }
            UpdateState::Verifying { .. } => Some("Verifying update...".to_string()),
            UpdateState::Installing { .. } => Some("Restarting to update...".to_string()),
            UpdateState::OpenedBrowser { version } => {
                Some(format!("Opened v{version} download"))
            }
            UpdateState::Failed { .. } => Some("Update failed, retry".to_string()),
        }
    }

    pub fn is_prominent(&self) -> bool {
        matches!(self, UpdateState::Available { .. })
    }

    pub fn is_clickable(&self) -> bool {
        matches!(
            self,
            UpdateState::Available { .. }
                | UpdateState::Failed { .. }
                | UpdateState::OpenedBrowser { .. }
        )
    }
}

struct Inner {
    state: UpdateState,
    check: CheckStatus,
    release: Option<ReleaseInfo>,
    restart_exe: Option<PathBuf>,
}

static INNER: Mutex<Inner> = Mutex::new(Inner {
    state: UpdateState::Idle,
    check: CheckStatus::Idle,
    release: None,
    restart_exe: None,
});

static CHECK_STARTED: AtomicBool = AtomicBool::new(false);
static CHECK_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Remove any leftover `.old` / `.new` files from a completed or interrupted update.
pub fn cleanup_stale() {
    if let Ok(exe) = std::env::current_exe() {
        replace::cleanup_stale_for(&exe);
    }
}

pub fn snapshot() -> UpdateState {
    INNER
        .lock()
        .map(|guard| guard.state.clone())
        .unwrap_or(UpdateState::Idle)
}

pub fn check_status() -> CheckStatus {
    INNER
        .lock()
        .map(|guard| guard.check)
        .unwrap_or(CheckStatus::Idle)
}

pub fn take_restart_exe() -> Option<PathBuf> {
    INNER.lock().ok().and_then(|mut guard| guard.restart_exe.take())
}

/// Starts a single non-blocking background check against GitHub Releases on launch.
pub fn spawn_check() {
    if CHECK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    spawn_check_worker(true);
}

/// Triggers an on-demand update check from Settings -> Check for updates.
pub fn check_now() {
    if !matches!(snapshot(), UpdateState::Idle | UpdateState::Failed { .. } | UpdateState::OpenedBrowser { .. }) {
        return;
    }
    spawn_check_worker(false);
}

fn spawn_check_worker(startup_delay: bool) {
    if CHECK_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    if !startup_delay {
        if let Ok(mut guard) = INNER.lock() {
            guard.check = CheckStatus::Checking;
        }
    }
    let spawned = std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            if startup_delay {
                std::thread::sleep(Duration::from_millis(1500));
            }
            match check_once() {
                Ok(Some(info)) => {
                    crate::devlog::action(format!(
                        "update available: v{} (current v{})",
                        info.version,
                        current_version()
                    ));
                    if let Ok(mut guard) = INNER.lock() {
                        guard.state = UpdateState::Available {
                            version: info.version.clone(),
                        };
                        guard.check = CheckStatus::Idle;
                        guard.release = Some(info);
                    }
                }
                Ok(None) => {
                    crate::devlog::action(format!(
                        "update check: up to date (v{})",
                        current_version()
                    ));
                    if !startup_delay {
                        if let Ok(mut guard) = INNER.lock() {
                            guard.check = CheckStatus::UpToDate;
                        }
                    }
                }
                Err(err) => {
                    crate::devlog::action(format!("update check skipped: {err:#}"));
                    if !startup_delay {
                        if let Ok(mut guard) = INNER.lock() {
                            guard.check = CheckStatus::Failed;
                        }
                    }
                }
            }
            CHECK_IN_FLIGHT.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        CHECK_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

fn check_once() -> Result<Option<ReleaseInfo>> {
    let body = http::get_text(RELEASES_API_URL, true)?;
    let Some(info) = parse_latest_release(&body) else {
        return Ok(None);
    };
    if is_newer(current_version(), &info.version) {
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

/// Triggered when the user clicks the footer update button.
pub fn start_install() {
    let info = {
        let Ok(mut guard) = INNER.lock() else {
            return;
        };
        if !guard.state.is_clickable() {
            return;
        }
        let Some(info) = guard.release.clone() else {
            return;
        };
        guard.state = UpdateState::Downloading {
            version: info.version.clone(),
            percent: Some(0),
        };
        info
    };
    crate::devlog::action(format!("update install requested v{}", info.version));
    let _ = std::thread::Builder::new()
        .name("update-install".into())
        .spawn(move || {
            if let Err(err) = install_worker(&info) {
                crate::devlog::error(format!("update failed: {err:#}"));
                set_state(UpdateState::Failed {
                    version: info.version,
                });
            }
        });
}

fn set_state(next: UpdateState) {
    if let Ok(mut guard) = INNER.lock() {
        guard.state = next;
    }
}

fn install_worker(info: &ReleaseInfo) -> Result<()> {
    if !is_allowed_download_url(&info.exe_url) || !is_allowed_download_url(&info.sums_url) {
        bail!("disallowed release URL");
    }
    let current_exe = std::env::current_exe().context("locate current executable")?;
    let staged = replace::staged_path(&current_exe);

    let mut staged_file = match File::create(&staged) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            crate::devlog::action("update directory read-only, opening release page");
            if replace::open_release_page(&info.html_url) {
                set_state(UpdateState::OpenedBrowser {
                    version: info.version.clone(),
                });
                return Ok(());
            }
            return Err(err).context("create staged update file");
        }
        Err(err) => return Err(err).context("create staged update file"),
    };

    let result = (|| -> Result<()> {
        let sums_text = http::get_text(&info.sums_url, false).context("fetch SHA256SUMS")?;
        let expected_sha = parse_sha256_for(&sums_text, ASSET_EXE)
            .context("SHA256SUMS missing FrameDesktop.exe digest")?;

        let mut last_pct = 0u8;
        let version = info.version.clone();
        http::download_to_file(&info.exe_url, &mut staged_file, |done, total| {
            let pct = total.and_then(|t| {
                if t == 0 {
                    None
                } else {
                    Some(((done.saturating_mul(100)) / t).min(100) as u8)
                }
            });
            if pct != Some(last_pct) || pct.is_none() {
                if let Some(p) = pct {
                    last_pct = p;
                }
                set_state(UpdateState::Downloading {
                    version: version.clone(),
                    percent: pct,
                });
            }
        })
        .context("download FrameDesktop.exe")?;
        drop(staged_file);

        set_state(UpdateState::Verifying {
            version: info.version.clone(),
        });
        replace::validate_staged_exe(&staged)?;
        let actual_sha = http::sha256_file(&staged)?;
        if actual_sha != expected_sha {
            bail!("SHA-256 mismatch (expected {expected_sha}, got {actual_sha})");
        }

        set_state(UpdateState::Installing {
            version: info.version.clone(),
        });
        replace::swap_executable(&current_exe, &staged)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&staged);
        return result;
    }

    if let Ok(mut guard) = INNER.lock() {
        guard.restart_exe = Some(current_exe);
    }
    crate::devlog::action(format!(
        "update v{} installed and verified, restarting",
        info.version
    ));
    crate::state::APP_EXIT.store(crate::state::EXIT_UPDATE_RESTART, Ordering::SeqCst);
    crate::window::signal_window_shutdown();
    Ok(())
}
