//! Pure GitHub Releases parsing, SemVer comparison, SHA256SUMS parsing, and URL checks.

pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/oofz/framedesktop/releases/latest";
pub const ASSET_EXE: &str = "FrameDesktop.exe";
pub const ASSET_SUMS: &str = "SHA256SUMS";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub html_url: String,
    pub exe_url: String,
    pub sums_url: String,
}

/// Parses `"v0.1.2"` or `"0.1.2"` into `(major, minor, patch)`.
/// Rejects prerelease/build suffixes (anything with `-` or `+`) so prereleases never auto-prompt.
pub fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if trimmed.is_empty() || trimmed.contains('-') || trimmed.contains('+') {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(current: &str, remote: &str) -> bool {
    match (parse_version(current), parse_version(remote)) {
        (Some(cur), Some(rem)) => rem > cur,
        _ => false,
    }
}

/// Only HTTPS URLs on GitHub's release domains are accepted.
pub fn is_allowed_download_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        host.as_str(),
        "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
    )
}

/// Extracts the 64-char lowercase hex SHA-256 digest for `filename` from a `SHA256SUMS` file.
pub fn parse_sha256_for(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name.eq_ignore_ascii_case(filename)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Parses the subset of GitHub's `/releases/latest` JSON we need:
/// top-level `tag_name`, `html_url`, `draft`, `prerelease`, and `assets[]`
/// (`name` + `browser_download_url`).
pub fn parse_latest_release(json: &str) -> Option<ReleaseInfo> {
    if find_top_level_bool(json, "draft") == Some(true)
        || find_top_level_bool(json, "prerelease") == Some(true)
    {
        return None;
    }
    let tag_name = find_top_level_string(json, "tag_name")?;
    let (maj, min, pat) = parse_version(&tag_name)?;
    let version = format!("{maj}.{min}.{pat}");
    let html_url = find_top_level_string(json, "html_url")?;
    if !is_allowed_download_url(&html_url) {
        return None;
    }
    let assets_slice = find_top_level_array(json, "assets")?;
    let mut exe_url = None;
    let mut sums_url = None;
    for obj in iter_array_objects(assets_slice) {
        let Some(name) = find_top_level_string(obj, "name") else {
            continue;
        };
        let Some(url) = find_top_level_string(obj, "browser_download_url") else {
            continue;
        };
        if !is_allowed_download_url(&url) {
            continue;
        }
        if name.eq_ignore_ascii_case(ASSET_EXE) {
            exe_url = Some(url);
        } else if name.eq_ignore_ascii_case(ASSET_SUMS) {
            sums_url = Some(url);
        }
    }
    Some(ReleaseInfo {
        version,
        html_url,
        exe_url: exe_url?,
        sums_url: sums_url?,
    })
}

fn find_top_level_value<'a>(obj: &'a str, key: &str) -> Option<&'a str> {
    let bytes = obj.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                let (decoded, next) = parse_json_string(obj, i)?;
                i = next;
                if depth == 1 && decoded == key {
                    let mut j = skip_ws(bytes, i);
                    if j < bytes.len() && bytes[j] == b':' {
                        j = skip_ws(bytes, j + 1);
                        return Some(&obj[j..]);
                    }
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn find_top_level_string(obj: &str, key: &str) -> Option<String> {
    let val = find_top_level_value(obj, key)?;
    if !val.starts_with('"') {
        return None;
    }
    parse_json_string(val, 0).map(|(s, _)| s)
}

fn find_top_level_bool(obj: &str, key: &str) -> Option<bool> {
    let val = find_top_level_value(obj, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn find_top_level_array<'a>(obj: &'a str, key: &str) -> Option<&'a str> {
    let val = find_top_level_value(obj, key)?;
    if !val.starts_with('[') {
        return None;
    }
    let end = matching_bracket(val, b'[', b']')?;
    Some(&val[..=end])
}

fn iter_array_objects(array: &str) -> Vec<&str> {
    let bytes = array.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let Some((_, next)) = parse_json_string(array, i) else {
                    break;
                };
                i = next;
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
            }
            b'{' if depth == 1 => {
                let Some(rel_end) = matching_bracket(&array[i..], b'{', b'}') else {
                    break;
                };
                out.push(&array[i..=i + rel_end]);
                i += rel_end + 1;
            }
            _ => i += 1,
        }
    }
    out
}

fn matching_bracket(s: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let (_, next) = parse_json_string(s, i)?;
                i = next;
            }
            b if b == open => {
                depth += 1;
                i += 1;
            }
            b if b == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_json_string(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        let hex = s.get(i + 1..i + 5)?;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                        i += 4;
                    }
                    _ => return None,
                }
                i += 1;
            }
            _ => {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(parse_version("v0.1.2"), Some((0, 1, 2)));
        assert_eq!(parse_version("0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_version("v0.2.0-rc1"), None);
        assert_eq!(parse_version("v1.2"), None);
        assert!(is_newer("0.1.1", "v0.1.2"));
        assert!(is_newer("0.1.9", "v0.2.0"));
        assert!(is_newer("0.9.9", "v1.0.0"));
        assert!(!is_newer("0.1.1", "v0.1.1"));
        assert!(!is_newer("0.1.2", "v0.1.1"));
        assert!(!is_newer("0.1.1", "v0.1.2-beta"));
    }

    #[test]
    fn url_allowlist_blocks_http_and_spoofed_hosts() {
        assert!(is_allowed_download_url(
            "https://github.com/oofz/framedesktop/releases/download/v0.1.2/FrameDesktop.exe"
        ));
        assert!(is_allowed_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(is_allowed_download_url(
            "https://release-assets.githubusercontent.com/bar"
        ));
        assert!(!is_allowed_download_url(
            "http://github.com/oofz/framedesktop/releases/download/v0.1.2/FrameDesktop.exe"
        ));
        assert!(!is_allowed_download_url(
            "https://github.com.evil.example/FrameDesktop.exe"
        ));
        assert!(!is_allowed_download_url(
            "https://github.com@evil.example/FrameDesktop.exe"
        ));
    }

    #[test]
    fn parses_github_release_json_with_escaped_urls() {
        let json = r#"{
          "html_url": "https:\/\/github.com\/oofz\/framedesktop\/releases\/tag\/v0.1.2",
          "tag_name": "v0.1.2",
          "draft": false,
          "prerelease": false,
          "author": { "tag_name": "ignored_nested" },
          "assets": [
            {
              "name": "FrameDesktop.exe",
              "browser_download_url": "https://github.com/oofz/framedesktop/releases/download/v0.1.2/FrameDesktop.exe"
            },
            {
              "name": "SHA256SUMS",
              "browser_download_url": "https://github.com/oofz/framedesktop/releases/download/v0.1.2/SHA256SUMS"
            }
          ]
        }"#;
        let info = parse_latest_release(json).expect("valid release");
        assert_eq!(info.version, "0.1.2");
        assert_eq!(
            info.html_url,
            "https://github.com/oofz/framedesktop/releases/tag/v0.1.2"
        );
        assert!(info.exe_url.ends_with("/FrameDesktop.exe"));
        assert!(info.sums_url.ends_with("/SHA256SUMS"));
    }

    #[test]
    fn rejects_release_without_sha256sums_or_prerelease() {
        let no_sums = r#"{
          "html_url": "https://github.com/oofz/framedesktop/releases/tag/v0.1.2",
          "tag_name": "v0.1.2",
          "draft": false,
          "prerelease": false,
          "assets": [
            {
              "name": "FrameDesktop.exe",
              "browser_download_url": "https://github.com/oofz/framedesktop/releases/download/v0.1.2/FrameDesktop.exe"
            }
          ]
        }"#;
        assert!(parse_latest_release(no_sums).is_none());

        let pre = r#"{
          "html_url": "https://github.com/oofz/framedesktop/releases/tag/v0.1.2",
          "tag_name": "v0.1.2",
          "draft": false,
          "prerelease": true,
          "assets": [
            {
              "name": "FrameDesktop.exe",
              "browser_download_url": "https://github.com/oofz/framedesktop/releases/download/v0.1.2/FrameDesktop.exe"
            },
            {
              "name": "SHA256SUMS",
              "browser_download_url": "https://github.com/oofz/framedesktop/releases/download/v0.1.2/SHA256SUMS"
            }
          ]
        }"#;
        assert!(parse_latest_release(pre).is_none());
    }

    #[test]
    fn parses_sha256sums_lines() {
        let digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let text = format!("{digest}  FrameDesktop.exe\n");
        assert_eq!(parse_sha256_for(&text, "FrameDesktop.exe").as_deref(), Some(digest));

        let upper = format!("{} *framedesktop.exe\r\n", digest.to_ascii_uppercase());
        assert_eq!(parse_sha256_for(&upper, "FrameDesktop.exe").as_deref(), Some(digest));

        assert_eq!(parse_sha256_for("deadbeef  FrameDesktop.exe\n", "FrameDesktop.exe"), None);
    }
}
