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
//!
//! Two channels (`CHANNEL`, set at build time): `stable`, the tagged releases above, and `dev`, which follows `main`:
//! dev-feed.yml builds every push to `main` and puts it on the `update-feed-dev` release, its manifest carrying
//! `"build"` (the commit time). A build of the same version with a later `build` is an update, so a copy built from
//! source on a developer's machine (dev, with its own commit time) moves on to newer `main` builds as well.
//!
//! On macOS the app carries the Computer Use helper; after an update it replaces an installed older copy
//! ([`sync_computer_helper`]).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// The release feed the native app reads; `BCA_UPDATE_ENDPOINT` replaces it (tests).
pub const FEED_URL: &str = "https://github.com/victorlane/BC-Agents/releases/download/update-feed-preview/latest-native.json";
/// The dev channel's feed (dev-feed.yml): the newest build of `main`.
pub const DEV_FEED_URL: &str = "https://github.com/victorlane/BC-Agents/releases/download/update-feed-dev/latest-native.json";
/// `stable` or `dev` (build.rs).
pub const CHANNEL: &str = env!("BCA_CHANNEL");

/// The commit time this was built from (build.rs); 0 when unknown.
pub fn build() -> u64 {
    env!("BCA_BUILD").parse().unwrap_or(0)
}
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
    /// The commit time of a dev build (see the module docs); 0 on the stable feed.
    #[serde(default)]
    pub build: u64,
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

/// What the manifest offers this platform, if it is newer than `current` (built at `current_build`): a higher
/// version, or the same version built from a later commit.
pub fn pick(manifest: &Manifest, platform: &str, current: &str, current_build: u64) -> Option<Available> {
    let same = parse(&manifest.version).is_some() && parse(&manifest.version) == parse(current);
    let later = same && manifest.build > current_build;
    if !newer(&manifest.version, current) && !later {
        return None;
    }
    let package = manifest.platforms.get(platform)?.clone();
    let version = if later { format!("{} (build {})", manifest.version, bca::automation::format_time(manifest.build as i64)) } else { manifest.version.clone() };
    Some(Available { version, notes: manifest.notes.clone(), package })
}

/// How long a check may take; downloads get the agent's longer limit.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn feed_url() -> String {
    let channel = if CHANNEL == "stable" { FEED_URL } else { DEV_FEED_URL };
    std::env::var("BCA_UPDATE_ENDPOINT").ok().filter(|e| !e.is_empty()).unwrap_or_else(|| channel.to_string())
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
    let response = agent().get(&url).config().timeout_global(Some(CHECK_TIMEOUT)).build().call();
    let mut response = match response {
        // No release has been published to the feed yet: nothing newer than this build.
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(format!("could not reach the update feed: {e}")),
        Ok(response) => response,
    };
    let manifest: Manifest = response.body_mut().read_json().map_err(|e| format!("the update feed is not readable: {e}"))?;
    Ok(pick(&manifest, platform_key(), CURRENT, build()))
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
/// The download folder for `version`. A dev build's version reads "0.4.16 (build 2026-12-03 18:00)", and Windows
/// refuses `:` in a folder name, so only letters, digits, `.` and `-` are kept.
fn download_dir_name(version: &str) -> String {
    let safe: String = version.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
    format!("bc-agents-update-{}", safe.trim_matches('-'))
}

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
    let dir = std::env::temp_dir().join(download_dir_name(&available.version));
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
/// Once a day on the stable channel; hourly on dev, which moves with every push to `main`.
fn background_every() -> Duration {
    Duration::from_secs(if CHANNEL == "stable" { 24 * 60 * 60 } else { 60 * 60 })
}

fn stamp(home: &Path) -> PathBuf {
    home.join("update-checked")
}

/// `"update_check": false` in the app's `settings.json` turns the quiet launch check off; Check for Updates… still
/// asks the feed.
fn background_enabled(home: &Path) -> bool {
    std::fs::read_to_string(home.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|settings| settings["update_check"].as_bool())
        .unwrap_or(true)
}

/// True when the quiet launch check is due (once a day, unless turned off), and records that it ran. `home` is the
/// app's home (`~/.bca/app`).
pub fn background_due(home: &Path) -> bool {
    if !background_enabled(home) {
        return false;
    }
    let path = stamp(home);
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < background_every());
    if fresh {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, b"");
    true
}

// ---- Computer Use helper ----------------------------------------------------------------------------------------

const HELPER: &str = "BC Agents Computer Use.app";
const HELPER_ID: &str = "eu.bmlabs.bcagents.computer-use";
/// Helpers from the releases signed with BC Agents' own "BC Agents Release Signing" certificate (0.4.1 to the last
/// release before notarization) are tied to this certificate.
const OLD_RELEASE_LEAF: &str = "656f84a16146cebd29c641a87c361defa0c45e53";
/// The Apple Developer team whose Developer ID signs this build (package-native-mac.sh exports it when it signs with
/// one). Only then may an installed helper move from the old certificate to this team's signature.
const APPLE_TEAM: Option<&str> = option_env!("BCA_APPLE_TEAM_ID");

/// The `.app` an executable at `X.app/Contents/MacOS/<name>` belongs to.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && app.extension()? == "app").then(|| app.to_path_buf())
}

/// A packaged BC Agents.app carries the Computer Use helper built with it (`Contents/Resources/helpers`). When the
/// person installed the helper (`~/Applications/BC Agents Computer Use.app`) and it differs from the one inside this
/// app, it is replaced, so an update brings the helper along; the previous copy is kept in
/// `~/.bca/computer/backups/app-update-*`. Only a helper with the same designated requirement (same certificate and
/// identifier) is replaced: macOS then keeps its Accessibility and Screen Recording permissions. The one exception
/// is the move to Apple's Developer ID: a helper signed with the old BC Agents Release Signing certificate is replaced
/// by one signed by this build's own team, once. Answers what to tell the person: after that move (macOS asks for
/// both permissions again), and when the helper should have been updated and could not be. `cli` is the `bca` that
/// stops the running helper first. Blocking (codesign, `bca computer stop`); run it off the UI thread at start.
pub fn sync_computer_helper(cli: &str) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let bundled = bundle_of(&exe)?.join("Contents/Resources/helpers").join(HELPER);
    let installed = installed_helper();
    match sync_helper(&bundled, &installed, &computer_home(), cli) {
        Ok(Some(Replaced { backup, new_signature: false })) => {
            eprintln!("bc-agents: updated {} (previous copy in {})", installed.display(), backup.display());
            None
        }
        Ok(Some(Replaced { backup, new_signature: true })) => {
            eprintln!("bc-agents: moved {} to the Developer ID signature (previous copy in {})", installed.display(), backup.display());
            Some("The Computer Use helper now carries Apple's notarized signature, so macOS treats it as a new app: the next time you use Computer Use, turn Accessibility and Screen Recording back on for BC Agents Computer Use in System Settings > Privacy & Security (remove the old entry with the minus button first). This happens once; later updates keep them.".into())
        }
        Ok(None) => None,
        Err(e) => {
            eprintln!("bc-agents: Computer Use helper not updated: {e}");
            Some(format!(
                "The Computer Use helper was not updated with BC Agents ({e}). Replace {} with the one from the same version's download, or run bca computer install after removing it.",
                installed.display()
            ))
        }
    }
}

/// Where `bca computer` looks for the helper (`BCA_COMPUTER_HELPER` is its executable).
fn installed_helper() -> PathBuf {
    if let Some(exe) = std::env::var_os("BCA_COMPUTER_HELPER").map(PathBuf::from)
        && let Some(app) = exe.parent().and_then(Path::parent).and_then(Path::parent)
    {
        return app.to_path_buf();
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Applications").join(HELPER)
}

fn computer_home() -> PathBuf {
    std::env::var_os("BCA_COMPUTER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca/computer"))
}

#[derive(Debug, PartialEq)]
struct Replaced {
    /// The folder holding the previous copy.
    backup: PathBuf,
    /// The helper moved from the old certificate to the Developer ID one: macOS asks for its permissions again.
    new_signature: bool,
}

/// `Ok(Some(_))` after a replacement; `Ok(None)` when there is nothing to do.
fn sync_helper(bundled: &Path, installed: &Path, computer_home: &Path, cli: &str) -> Result<Option<Replaced>, String> {
    if !bundled.is_dir() || !installed.is_dir() || same_helper(bundled, installed) {
        return Ok(None);
    }
    let new_signature = match (designated(bundled), designated(installed)) {
        (Ok(a), Ok(b)) if a == b => false,
        _ if moves_to_developer_id(bundled, installed, APPLE_TEAM) => true,
        // Another signature (a local build, an old ad-hoc copy): replacing it would cost the person their
        // permissions, so it is left to them.
        _ => return Ok(None),
    };
    let parent = installed.parent().ok_or("no folder")?;
    let stage = parent.join(format!(".bca-computer-update.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let result = (|| {
        let staged = stage.join(HELPER);
        run(bca::platform::command("/usr/bin/ditto").arg(bundled).arg(&staged))?;
        run(bca::platform::command("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&staged))?;
        // The copy that is about to be installed, checked again (the bundled one could change in between).
        if new_signature && !APPLE_TEAM.and_then(developer_id_requirement).is_some_and(|r| satisfies(&staged, &r)) {
            return Err("the new helper is not signed by this build's Apple team".into());
        }
        // The bridge runs the old helper until stopped; the next `bca computer` starts the new one.
        run(bca::platform::command(cli).args(["computer", "stop"]))?;
        let backups = computer_home.join("backups");
        std::fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
        // One previous copy is kept; older ones this app made are removed.
        for old in std::fs::read_dir(&backups).map_err(|e| e.to_string())?.flatten() {
            if old.file_name().to_string_lossy().starts_with("app-update-") {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let backup = backups.join(format!("app-update-{now}"));
        std::fs::create_dir_all(&backup).map_err(|e| e.to_string())?;
        let kept = backup.join(HELPER);
        std::fs::rename(installed, &kept).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&staged, installed) {
            let _ = std::fs::rename(&kept, installed);
            return Err(e.to_string());
        }
        Ok(backup)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    result.map(|backup| Some(Replaced { backup, new_signature }))
}

/// The one change of signature that is allowed: the installed helper is the old BC Agents Release Signing build and
/// the bundled one is signed with Apple's Developer ID by `team`, the team this app was built for. Both are checked
/// by codesign against pinned requirements, not taken from what the helpers say about themselves.
fn moves_to_developer_id(bundled: &Path, installed: &Path, team: Option<&str>) -> bool {
    let Some(new) = team.and_then(developer_id_requirement) else { return false };
    satisfies(installed, &old_release_requirement()) && satisfies(bundled, &new)
}

fn old_release_requirement() -> String {
    format!("identifier \"{HELPER_ID}\" and certificate leaf = H\"{OLD_RELEASE_LEAF}\"")
}

/// A Developer ID Application signature of `team` (Apple's anchor, Apple's Developer ID intermediate and leaf
/// markers); `None` for anything that is not a ten-character team id.
fn developer_id_requirement(team: &str) -> Option<String> {
    (team.len() == 10 && team.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())).then(|| {
        format!(
            "identifier \"{HELPER_ID}\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{team}\""
        )
    })
}

/// Whether `app` has a valid signature that meets `requirement`.
fn satisfies(app: &Path, requirement: &str) -> bool {
    bca::platform::command("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run(command: &mut Command) -> Result<(), String> {
    let out = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("{:?}: {}", command.get_program(), String::from_utf8_lossy(&out.stderr).trim()))
}

/// Same executable, Info.plist and signature seal: the same build.
fn same_helper(a: &Path, b: &Path) -> bool {
    ["Contents/MacOS/bca-computer-use-macos", "Contents/Info.plist", "Contents/_CodeSignature/CodeResources"].iter().all(|rel| {
        matches!((std::fs::read(a.join(rel)), std::fs::read(b.join(rel))), (Ok(x), Ok(y)) if x == y)
    })
}

/// The designated requirement macOS ties the helper's permissions to.
fn designated(app: &Path) -> Result<String, String> {
    let out = bca::platform::command("/usr/bin/codesign").args(["-d", "-r-"]).arg(app).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("unsigned".into());
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    parse_designated(&text).ok_or_else(|| "no designated requirement".into())
}

fn parse_designated(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("designated => "))
        .map(|r| r.trim().to_string())
        // An ad-hoc signature's requirement is its own hash: no other build can match it.
        .filter(|r| !r.starts_with("cdhash "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_executable_inside_an_app_bundle_has_one() {
        let exe = Path::new("/Users/a/Applications/BC Agents.app/Contents/MacOS/bc-agents");
        assert_eq!(bundle_of(exe), Some(PathBuf::from("/Users/a/Applications/BC Agents.app")));
        assert_eq!(bundle_of(Path::new("/repo/target/release/bc-agents")), None);
        assert_eq!(bundle_of(Path::new("/x/BC Agents.app/Contents/Resources/bin/bca")), None);
    }

    #[test]
    fn ad_hoc_helpers_never_match() {
        let signed = "Executable=/x\ndesignated => identifier \"eu.bmlabs.bcagents.computer-use\" and certificate leaf = H\"ab\"\n";
        assert_eq!(parse_designated(signed).as_deref(), Some("identifier \"eu.bmlabs.bcagents.computer-use\" and certificate leaf = H\"ab\""));
        assert_eq!(parse_designated("designated => cdhash H\"0123\""), None);
        assert_eq!(parse_designated("nothing"), None);
    }

    #[test]
    fn only_a_developer_id_team_may_take_over_the_old_certificate() {
        assert_eq!(
            developer_id_requirement("AB12CD34EF").as_deref(),
            Some("identifier \"eu.bmlabs.bcagents.computer-use\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"AB12CD34EF\"")
        );
        for bad in ["", "ab12cd34ef", "AB12CD34E", "AB12CD34EF1", "AB12\" or 1"] {
            assert_eq!(developer_id_requirement(bad), None, "{bad}");
        }
        assert!(old_release_requirement().ends_with("certificate leaf = H\"656f84a16146cebd29c641a87c361defa0c45e53\""));
        let dir = std::env::temp_dir().join(format!("bca-helper-move-test-{}", std::process::id()));
        assert!(!moves_to_developer_id(&dir.join("a.app"), &dir.join("b.app"), None), "no team built in: never");
        assert!(!moves_to_developer_id(&dir.join("a.app"), &dir.join("b.app"), Some("AB12CD34EF")), "unsigned: never");
    }

    #[test]
    fn nothing_happens_without_an_installed_or_bundled_helper() {
        let dir = std::env::temp_dir().join(format!("bca-helper-test-{}", std::process::id()));
        assert_eq!(sync_helper(&dir.join("bundled.app"), &dir.join("installed.app"), &dir, "/bin/false"), Ok(None));
    }

    #[test]
    fn the_same_build_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("bca-helper-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for app in ["bundled.app", "installed.app"] {
            for (rel, text) in [("Contents/MacOS/bca-computer-use-macos", "bin"), ("Contents/Info.plist", "plist"), ("Contents/_CodeSignature/CodeResources", "seal")] {
                let path = dir.join(app).join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
        }
        assert!(same_helper(&dir.join("bundled.app"), &dir.join("installed.app")));
        // `/bin/false` as the CLI: had it tried to replace anything, stopping the helper would have failed.
        assert_eq!(sync_helper(&dir.join("bundled.app"), &dir.join("installed.app"), &dir, "/bin/false"), Ok(None));
        std::fs::write(dir.join("bundled.app/Contents/Info.plist"), "newer").unwrap();
        assert!(!same_helper(&dir.join("bundled.app"), &dir.join("installed.app")));
        // Unsigned copies: another signature, left to the person.
        assert_eq!(sync_helper(&dir.join("bundled.app"), &dir.join("installed.app"), &dir, "/bin/false"), Ok(None));
        assert!(dir.join("installed.app/Contents/Info.plist").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
        let got = pick(&manifest, "windows-x86_64", "0.4.15", 0).unwrap();
        assert_eq!((got.version.as_str(), got.package.url.as_str()), ("0.5.0", "https://x/a.exe"));
        assert!(pick(&manifest, "darwin-aarch64", "0.4.15", 0).is_none());
        assert!(pick(&manifest, "windows-x86_64", "0.5.0", 0).is_none());
    }

    #[test]
    fn a_dev_build_downloads_into_a_folder_windows_accepts() {
        assert_eq!(download_dir_name("0.4.17"), "bc-agents-update-0.4.17");
        let dev = download_dir_name("0.4.16 (build 2026-12-03 18:00)");
        assert_eq!(dev, "bc-agents-update-0.4.16--build-2026-12-03-18-00");
        assert!(!dev.contains([':', ' ', '(', ')']));
        let dir = std::env::temp_dir().join(&dev);
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn a_later_build_of_the_same_version_is_an_update() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"version":"0.4.16","build":2000,"platforms":{"windows-x86_64":{"url":"https://x/a.exe","signature":"s"}}}"#,
        )
        .unwrap();
        assert!(pick(&manifest, "windows-x86_64", "0.4.16", 1000).unwrap().version.starts_with("0.4.16 (build "));
        assert!(pick(&manifest, "windows-x86_64", "0.4.16", 2000).is_none(), "the same build");
        assert!(pick(&manifest, "windows-x86_64", "0.4.16", 3000).is_none(), "an older build");
        assert!(pick(&manifest, "windows-x86_64", "0.4.17", 0).is_none(), "a newer version, whatever its build");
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
        assert!(home.join("update-checked").is_file(), "the stamp sits in the app's home");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn update_check_false_turns_the_background_check_off() {
        let home = std::env::temp_dir().join(format!("bca-update-optout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert!(background_enabled(&home), "on when there is no settings.json");
        std::fs::write(home.join("settings.json"), r#"{"agent_permissions":"own","update_check":true}"#).unwrap();
        assert!(background_enabled(&home));
        std::fs::write(home.join("settings.json"), "not json").unwrap();
        assert!(background_enabled(&home), "an unreadable file does not turn it off");
        std::fs::write(home.join("settings.json"), r#"{"agent_permissions":"own","update_check":false}"#).unwrap();
        assert!(!background_due(&home));
        assert!(!home.join("update-checked").exists(), "a check that is off records nothing");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
