//! Opt-in local GitHub Releases updater with fail-closed SHA-256 verification.
//!
//! Never makes background network requests unless `settings.auto_check_updates` is explicitly
//! enabled or the user triggers a check in Settings or via `--check-update`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/happypeepo/Cadence/releases/latest";
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub html_url: String,
    pub notes: String,
    pub asset: ReleaseAsset,
    pub sha256_asset: Option<ReleaseAsset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate { current: String, latest: String },
    Available(ReleaseInfo),
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate(String),
    Available(ReleaseInfo),
    Downloading(f32),
    Downloaded(PathBuf),
    Error(String),
}

/// Parses `(major, minor, patch)` from tags like `"v0.3.1"` or `"0.3.1-rc1"`.
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` strictly when `candidate` is a newer semver release than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(cand), Some(cur)) => cand > cur,
        _ => false,
    }
}

/// Selects the installer asset and matching `.sha256` manifest for `(os, arch)`.
pub fn select_asset_for_platform(
    assets: &[ReleaseAsset],
    os: &str,
    arch: &str,
) -> Option<(ReleaseAsset, Option<ReleaseAsset>)> {
    let installer = match (os, arch) {
        ("macos", "aarch64") => assets
            .iter()
            .find(|a| a.name.ends_with(".dmg") && a.name.contains("aarch64"))
            .or_else(|| assets.iter().find(|a| a.name.ends_with(".dmg"))),
        ("windows", _) => assets
            .iter()
            .find(|a| a.name.ends_with("-setup.exe") || a.name.ends_with(".exe")),
        ("linux", _) => assets
            .iter()
            .find(|a| a.name.ends_with("_amd64.deb") || a.name.ends_with(".deb"))
            .or_else(|| assets.iter().find(|a| a.name.ends_with("-linux.tar.gz"))),
        _ => None,
    }?
    .clone();

    let sha_hint = match os {
        "macos" => "aarch64-apple-darwin.sha256",
        "windows" => "windows.sha256",
        "linux" => "linux.sha256",
        _ => ".sha256",
    };

    let sha256_asset = assets
        .iter()
        .find(|a| a.name.ends_with(".sha256") && a.name.contains(sha_hint))
        .or_else(|| {
            assets.iter().find(|a| {
                a.name.ends_with(".sha256")
                    && (a.name == format!("{}.sha256", installer.name)
                        || a.name.to_ascii_lowercase().contains(os))
            })
        })
        .cloned();

    Some((installer, sha256_asset))
}

/// Extracts and validates the lowercase hex SHA-256 digest for `filename` from a `.sha256` file.
pub fn parse_sha256_manifest(manifest_text: &str, filename: &str) -> Result<String> {
    for raw in manifest_text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(name_part) = parts.next() else {
            continue;
        };
        let clean_name = name_part.trim_start_matches('*');
        let matches_file = Path::new(clean_name)
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|base| base == filename);
        if matches_file
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(digest.to_ascii_lowercase());
        }
    }
    bail!("SHA-256 checksum for {filename} not found in release manifest");
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(300)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build()
        .into()
}

pub fn check_latest_release(current_version: &str) -> Result<UpdateCheck> {
    let mut resp = agent()
        .get(LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", &format!("cadence-desktop/{current_version}"))
        .call()
        .context("could not reach GitHub Releases")?;

    let raw_json = resp
        .body_mut()
        .read_to_string()
        .context("reading GitHub release metadata")?;
    let v: serde_json::Value =
        serde_json::from_str(&raw_json).context("invalid GitHub release metadata")?;

    if v.get("draft").and_then(|x| x.as_bool()).unwrap_or(false)
        || v.get("prerelease")
            .and_then(|x| x.as_bool())
            .unwrap_or(false)
    {
        return Ok(UpdateCheck::UpToDate {
            current: current_version.to_string(),
            latest: current_version.to_string(),
        });
    }

    let tag = v["tag_name"]
        .as_str()
        .context("release missing tag_name")?
        .to_string();
    let version = tag.trim_start_matches('v').to_string();
    if !is_newer(&version, current_version) {
        return Ok(UpdateCheck::UpToDate {
            current: current_version.to_string(),
            latest: version,
        });
    }

    let assets: Vec<ReleaseAsset> = v["assets"]
        .as_array()
        .context("release missing assets")?
        .iter()
        .filter_map(|a| {
            let name = a["name"].as_str()?.to_string();
            let url = a["browser_download_url"].as_str()?.to_string();
            let size = a["size"].as_u64().unwrap_or(0);
            Some(ReleaseAsset { name, url, size })
        })
        .collect();

    let (asset, sha256_asset) = select_asset_for_platform(
        &assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
    .with_context(|| {
        format!(
            "no installer found in release {tag} for {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;

    Ok(UpdateCheck::Available(ReleaseInfo {
        tag,
        version,
        html_url: v["html_url"].as_str().unwrap_or_default().to_string(),
        notes: v["body"].as_str().unwrap_or_default().to_string(),
        asset,
        sha256_asset,
    }))
}

pub fn download_verified_update(
    info: &ReleaseInfo,
    dest_dir: &Path,
    mut progress: impl FnMut(f32),
) -> Result<PathBuf> {
    let sha_asset = info
        .sha256_asset
        .as_ref()
        .context("release does not provide a SHA-256 manifest; refusing unverified update")?;
    ensure!(
        info.asset.size <= MAX_DOWNLOAD_BYTES,
        "installer exceeds maximum safe update size"
    );

    let client = agent();
    let sha_text = client
        .get(&sha_asset.url)
        .header("User-Agent", "cadence-desktop-updater")
        .call()
        .context("downloading update checksums")?
        .body_mut()
        .read_to_string()
        .context("reading update checksums")?;
    let expected_sha = parse_sha256_manifest(&sha_text, &info.asset.name)?;

    std::fs::create_dir_all(dest_dir)?;
    let final_path = dest_dir.join(&info.asset.name);
    let part_path = dest_dir.join(format!(".{}.part.{}", info.asset.name, std::process::id()));
    let _ = std::fs::remove_file(&part_path);

    let mut body = client
        .get(&info.asset.url)
        .header("User-Agent", "cadence-desktop-updater")
        .call()
        .with_context(|| format!("downloading {}", info.asset.name))?
        .into_body()
        .into_reader();

    let res = (|| -> Result<PathBuf> {
        let mut out = std::fs::File::create_new(&part_path)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 65_536];
        let mut downloaded = 0u64;
        loop {
            let n = body.read(&mut buf)?;
            if n == 0 {
                break;
            }
            downloaded = downloaded.saturating_add(n as u64);
            ensure!(
                downloaded <= MAX_DOWNLOAD_BYTES,
                "downloaded update exceeded safety cap"
            );
            out.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            if info.asset.size > 0 {
                progress((downloaded as f32 / info.asset.size as f32).clamp(0.0, 1.0));
            }
        }
        out.sync_all()?;
        drop(out);

        let actual_sha = format!("{:x}", hash.finalize());
        if actual_sha != expected_sha {
            bail!(
                "{}: SHA-256 verification failed (expected {expected_sha}, got {actual_sha})",
                info.asset.name
            );
        }
        std::fs::rename(&part_path, &final_path)?;
        Ok(final_path)
    })();

    if res.is_err() {
        let _ = std::fs::remove_file(&part_path);
    }
    res
}

pub fn open_installer(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(path).spawn()?;
    #[cfg(target_os = "windows")]
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .spawn()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    std::process::Command::new("xdg-open").arg(path).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(parse_semver("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_semver("0.10.2-beta.1"), Some((0, 10, 2)));
        assert_eq!(parse_semver("bad"), None);

        assert!(is_newer("v0.3.1", "0.3.0"));
        assert!(is_newer("0.10.0", "0.3.9"));
        assert!(!is_newer("v0.3.0", "0.3.0"));
        assert!(!is_newer("v0.2.9", "0.3.0"));
    }

    #[test]
    fn selects_right_asset_and_sha256_for_each_os() {
        let assets = vec![
            ReleaseAsset { name: "Cadence_0.3.1_aarch64.dmg".into(), url: "https://example/dmg".into(), size: 10 },
            ReleaseAsset { name: "cadence-desktop-0.3.1-aarch64-apple-darwin.sha256".into(), url: "https://example/mac.sha".into(), size: 1 },
            ReleaseAsset { name: "cadence-desktop_0.3.1_x64-setup.exe".into(), url: "https://example/exe".into(), size: 10 },
            ReleaseAsset { name: "cadence-desktop-0.3.1-x86_64-pc-windows-msvc.sha256".into(), url: "https://example/win.sha".into(), size: 1 },
            ReleaseAsset { name: "cadence-desktop_0.3.1_amd64.deb".into(), url: "https://example/deb".into(), size: 10 },
            ReleaseAsset { name: "Cadence_0.3.1_x86_64-linux.tar.gz".into(), url: "https://example/tgz".into(), size: 10 },
            ReleaseAsset { name: "cadence-desktop-0.3.1-x86_64-unknown-linux-gnu.sha256".into(), url: "https://example/lin.sha".into(), size: 1 },
        ];

        let (mac_bin, mac_sha) = select_asset_for_platform(&assets, "macos", "aarch64").unwrap();
        assert_eq!(mac_bin.name, "Cadence_0.3.1_aarch64.dmg");
        assert_eq!(mac_sha.unwrap().name, "cadence-desktop-0.3.1-aarch64-apple-darwin.sha256");

        let (win_bin, win_sha) = select_asset_for_platform(&assets, "windows", "x86_64").unwrap();
        assert_eq!(win_bin.name, "cadence-desktop_0.3.1_x64-setup.exe");
        assert_eq!(win_sha.unwrap().name, "cadence-desktop-0.3.1-x86_64-pc-windows-msvc.sha256");

        let (lin_bin, lin_sha) = select_asset_for_platform(&assets, "linux", "x86_64").unwrap();
        assert_eq!(lin_bin.name, "cadence-desktop_0.3.1_amd64.deb");
        assert_eq!(lin_sha.unwrap().name, "cadence-desktop-0.3.1-x86_64-unknown-linux-gnu.sha256");
    }

    #[test]
    fn parses_sha256_manifest_and_rejects_missing_or_malformed() {
        let digest = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let manifest = format!("{digest}  Cadence_0.3.1_aarch64.dmg\n");
        assert_eq!(
            parse_sha256_manifest(&manifest, "Cadence_0.3.1_aarch64.dmg").unwrap(),
            digest
        );
        assert!(parse_sha256_manifest(&manifest, "other.dmg").is_err());
        assert!(parse_sha256_manifest("short  Cadence_0.3.1_aarch64.dmg", "Cadence_0.3.1_aarch64.dmg").is_err());
    }
}
