//! Self-updates for the native app (bca-ui), without Tauri's updater plugin.
//!
//! The feed is `latest-native.json` on the fixed `update-feed-preview` release, next to the retired Tauri app's
//! `latest.json` (the two apps never read each other's manifest). `release-native.yml` attaches one to every draft
//! and `update-feed.yml` copies it to the feed when the draft is published. Shape:
//!
//! ```json
//! {"version": "0.4.16", "notes": "…", "pub_date": "…",
//!  "platforms": {"windows-x86_64": {"url": "…_x64-setup.exe", "signature": "<base64 minisign .sig>"},
//!                "darwin-aarch64": {"url": "….app.tar.gz",   "signature": "…"}}}
//! ```
//!
//! Every package is checked against the release key (the same minisign key the Tauri app's updater uses) before
//! it runs or replaces anything. Installing restarts the app; agents keep running in tmux/psmux meanwhile.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The release feed the native app reads; `BCA_UPDATE_ENDPOINT` replaces it (tests).
pub const FEED_URL: &str = "https://github.com/victorlane/BC-Agents/releases/download/update-feed-preview/latest-native.json";
/// `~/.tauri/bc-agents.key.pub`, as base64 of the minisign public key file (the retired Tauri app's updater pubkey).
/// The package scripts sign with its private half (`TAURI_SIGNING_PRIVATE_KEY`, docs/RELEASING.md).
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE1RDI3RjFBQ0NGREI1ODAKUldTQXRmM01Hbi9TcFZXMUhvcGJjNHpNU2VENHZraWxkUXVEc21wNGtlYVg5T2FmRHV0ZG8yanIK";
/// This build's version: the workspace version every crate shares.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Package {
    pub url: String,
    pub signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub pub_date: String,
    pub platforms: BTreeMap<String, Package>,
}

/// A newer release for this platform.
#[derive(Clone, Debug, Serialize)]
pub struct Available {
    pub version: String,
    pub notes: String,
    pub package: Package,
}

/// The feed's key for this build.
pub fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "aarch64") => "windows-aarch64",
        ("windows", _) => "windows-x86_64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("macos", _) => "darwin-aarch64",
        (_, "aarch64") => "linux-aarch64",
        _ => "linux-x86_64",
    }
}

/// `1.2.3` (an optional `v` and a `-pre` suffix ignored) as numbers.
fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// True when `offered` is a newer release than `current`.
pub fn newer(offered: &str, current: &str) -> bool {
    matches!((parse(offered), parse(current)), (Some(o), Some(c)) if o > c)
}

/// What the manifest offers this platform, if it is newer than `current`.
pub fn pick(manifest: &Manifest, platform: &str, current: &str) -> Option<Available> {
    if !newer(&manifest.version, current) {
        return None;
    }
    let package = manifest.platforms.get(platform)?.clone();
    Some(Available { version: manifest.version.clone(), notes: manifest.notes.clone(), package })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn feed_url() -> String {
    std::env::var("BCA_UPDATE_ENDPOINT").ok().filter(|e| !e.is_empty()).unwrap_or_else(|| FEED_URL.to_string())
}

/// Only https, except a loopback address (tests): the signature is checked either way.
fn allowed(url: &str) -> bool {
    url.starts_with("https://")
        || ["http://127.0.0.1", "http://localhost"].iter().any(|p| {
            url.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
        })
}

/// Ask the feed (blocking). `Ok(None)`: up to date, or no package for this platform.
pub fn check() -> Result<Option<Available>, String> {
    let url = feed_url();
    if !allowed(&url) {
        return Err(format!("refusing a non-https update feed: {url}"));
    }
    let manifest: Manifest = agent()
        .get(&url)
        .call()
        .map_err(|e| format!("update feed: {e}"))?
        .body_mut()
        .read_json()
        .map_err(|e| format!("update feed: {e}"))?;
    Ok(pick(&manifest, platform_key(), CURRENT))
}

/// Check the package against the release key. `signature` is the base64 of a minisign `.sig` file, as Tauri's
/// signer writes it.
pub fn verify(data: &[u8], signature: &str) -> Result<(), String> {
    verify_with(PUBKEY, data, signature)
}

fn b64(text: &str) -> Result<String, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|e| format!("bad base64: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "not text".to_string())
}

fn verify_with(pubkey: &str, data: &[u8], signature: &str) -> Result<(), String> {
    let key_file = b64(pubkey)?;
    let key_line = key_file.lines().nth(1).ok_or("public key has no key line")?;
    let key = minisign_verify::PublicKey::from_base64(key_line.trim()).map_err(|e| format!("public key: {e}"))?;
    let sig = minisign_verify::Signature::decode(&b64(signature)?).map_err(|e| format!("signature: {e}"))?;
    key.verify(data, &sig, true).map_err(|_| "the update's signature does not match the release key".to_string())
}

/// Download and verify the package into the temp folder (blocking); returns its path.
pub fn download(available: &Available) -> Result<PathBuf, String> {
    let url = &available.package.url;
    if !allowed(url) {
        return Err(format!("refusing a non-https package: {url}"));
    }
    let data = agent()
        .get(url)
        .call()
        .map_err(|e| format!("download: {e}"))?
        .body_mut()
        .with_config()
        .limit(1 << 30)
        .read_to_vec()
        .map_err(|e| format!("download: {e}"))?;
    verify(&data, &available.package.signature)?;
    let name = url.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("bc-agents-update");
    let dir = std::env::temp_dir().join(format!("bc-agents-update-{}", available.version));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, &data).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Start installing a downloaded package. The caller quits the app right after: on Windows the installer replaces
/// the files once this process is gone and starts the new version; on macOS the bundle is swapped here and the new
/// one opened.
pub fn install(package: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        // The NSIS installer (packaging/windows/bc-agents.nsi): /S silent, /UPDATE waits for this process to end
        // and starts the app again.
        bca::platform::command(package)
            .args(["/S", "/UPDATE"])
            .arg(format!("/PID={}", std::process::id()))
            .spawn()
            .map(drop)
            .map_err(|e| format!("could not start the installer: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).ok_or("not running from an .app bundle")?;
        let staging = package.with_extension("staging");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let ok = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(package)
            .arg("-C")
            .arg(&staging)
            .status()
            .map_err(|e| e.to_string())?
            .success();
        if !ok {
            return Err("could not unpack the update".into());
        }
        let new = std::fs::read_dir(&staging)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or("the update holds no .app")?;
        let old = bundle.with_extension("app.old");
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(bundle, &old).map_err(|e| format!("could not move the old app aside: {e}"))?;
        if let Err(e) = std::fs::rename(&new, bundle) {
            let _ = std::fs::rename(&old, bundle);
            return Err(format!("could not put the new app in place: {e}"));
        }
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&staging);
        std::process::Command::new("/usr/bin/open").arg("-n").arg(bundle).spawn().map(drop).map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = package;
        Err("self-update is not supported on this platform".into())
    }
}

/// When the app last asked the feed on its own, and how often it may.
const BACKGROUND_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

fn stamp(home: &Path) -> PathBuf {
    home.join("app").join("update-checked")
}

/// True when the quiet launch check is due (once a day), and records that it ran.
pub fn background_due(home: &Path) -> bool {
    let path = stamp(home);
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < BACKGROUND_EVERY);
    if fresh {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, b"");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("0.4.16", "0.4.15"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("v1.0.0", "0.99.99"));
        assert!(!newer("0.4.15", "0.4.15"));
        assert!(!newer("0.4.14", "0.4.15"));
        assert!(!newer("garbage", "0.4.15"));
        assert!(!newer("0.4", "0.3.0"));
        assert!(!newer("0.4.16-preview.1", "0.4.16"));
    }

    #[test]
    fn pick_wants_a_newer_version_with_a_package_for_this_platform() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"version":"0.5.0","notes":"n","platforms":{"windows-x86_64":{"url":"https://x/a.exe","signature":"s"}}}"#,
        )
        .unwrap();
        let got = pick(&manifest, "windows-x86_64", "0.4.15").unwrap();
        assert_eq!((got.version.as_str(), got.package.url.as_str()), ("0.5.0", "https://x/a.exe"));
        assert!(pick(&manifest, "darwin-aarch64", "0.4.15").is_none());
        assert!(pick(&manifest, "windows-x86_64", "0.5.0").is_none());
    }

    #[test]
    fn only_https_or_loopback() {
        assert!(allowed("https://github.com/x"));
        assert!(allowed("http://127.0.0.1:8080/latest.json"));
        assert!(allowed("http://localhost/x"));
        assert!(!allowed("http://localhost.evil.com/x"));
        assert!(!allowed("http://example.com/x"));
        assert!(!allowed("file:///c:/x"));
    }

    #[test]
    fn the_release_key_decodes_and_rejects_a_bad_signature() {
        let key_file = b64(PUBKEY).unwrap();
        assert!(key_file.starts_with("untrusted comment: minisign public key"));
        use base64::Engine;
        let fake = base64::engine::general_purpose::STANDARD.encode("untrusted comment: x\nnot a signature\n");
        assert!(verify(b"data", &fake).is_err());
    }

    /// `hello\n` signed with the release key (`tauri signer sign`).
    const PROBE_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTQXRmM01Hbi9TcGZrSWxHZE1jWFV4a2ttNXlhT2hrb1BWRThtejVydEtSNDNzRFEybUx4N3Z3WDNPR2hsNjB5VndpTDdkTy9hMGgyaEVRaWQwKzlrcU9FSEZKMmFDUFFJPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MjMxMjQ0CWZpbGU6cHJvYmUuYmluCnVDNjZCbFhMellaU0tiWDAvaFl4TUhQUldGd1lxQ0I2S1Q3ODJzM3ZOcGpjRisycVg2eXNxYVhCSkVGaXpsTG1UMis0TlhtYUpna3lHK3g0Ry9rZUFnPT0K";

    #[test]
    fn a_package_signed_with_the_release_key_verifies_and_a_changed_one_does_not() {
        assert_eq!(verify(b"hello\n", PROBE_SIG), Ok(()));
        assert!(verify(b"hellO\n", PROBE_SIG).is_err());
    }

    #[test]
    fn the_background_check_runs_once_a_day() {
        let home = std::env::temp_dir().join(format!("bca-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(background_due(&home));
        assert!(!background_due(&home));
        let _ = std::fs::remove_dir_all(&home);
    }
}
