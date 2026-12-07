//! Cross-platform pure-Rust HTTPS client (`ureq` + `rustls` with `ring`) and SHA-256 (`sha2`).

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Once;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const MAX_TEXT_BYTES: u64 = 512 * 1024;
pub const MAX_EXE_BYTES: u64 = 200 * 1024 * 1024;
pub const MIN_EXE_BYTES: u64 = 1024 * 1024;

static TLS_INIT: Once = Once::new();

fn ensure_tls_provider() {
    TLS_INIT.call_once(|| {
        // Reuse `ring` already in Cargo.lock so Windows/Linux builds do not require CMake/NASM.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn build_agent(total_timeout: Duration) -> ureq::Agent {
    ensure_tls_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_global(Some(total_timeout))
        .user_agent(format!("FrameDesktop/{}", env!("CARGO_PKG_VERSION")))
        .build();
    config.into()
}

pub fn get_text(url: &str, accept_json: bool) -> Result<String> {
    if !url.starts_with("https://") {
        bail!("refusing non-HTTPS URL");
    }
    let agent = build_agent(Duration::from_secs(30));
    let mut req = agent.get(url);
    if accept_json {
        req = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let mut response = req.call().with_context(|| format!("HTTPS GET {url}"))?;
    let mut buf = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut buf)
        .context("read HTTPS text body")?;
    if buf.len() as u64 > MAX_TEXT_BYTES {
        bail!("response exceeded text size cap");
    }
    String::from_utf8(buf).context("response is not UTF-8")
}

pub fn download_to_file(
    url: &str,
    file: &mut File,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64> {
    if !url.starts_with("https://") {
        bail!("refusing non-HTTPS URL");
    }
    let agent = build_agent(Duration::from_secs(300));
    let mut response = agent
        .get(url)
        .call()
        .with_context(|| format!("HTTPS download {url}"))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(len) = total {
        if len > MAX_EXE_BYTES {
            bail!("asset exceeds maximum size ({len} bytes)");
        }
    }
    let mut reader = response.body_mut().as_reader();
    let mut written = 0u64;
    let mut buf = [0u8; 64 * 1024];
    on_progress(0, total);
    loop {
        let n = reader.read(&mut buf).context("read update stream")?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > MAX_EXE_BYTES {
            bail!("download exceeded maximum size");
        }
        file.write_all(&buf[..n]).context("write staged update")?;
        on_progress(written, total);
    }
    file.flush().context("flush staged update")?;
    Ok(written)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    sha256_reader(&mut file)
}

pub fn sha256_reader(reader: &mut impl Read) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).context("read for SHA-256")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answer_vectors() {
        let mut empty: &[u8] = b"";
        assert_eq!(
            sha256_reader(&mut empty).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut abc: &[u8] = b"abc";
        assert_eq!(
            sha256_reader(&mut abc).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
