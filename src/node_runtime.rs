//! BC Agents' own Node.js, for a Mac without one: most agents' one-line installers are `npm install -g …`, so before
//! this a newcomer had to install Node.js by hand first.
//!
//! - **Where from:** the official build on nodejs.org (`https://nodejs.org/dist`). The version is the newest LTS
//!   release in `index.json` that has this Mac's tarball, resolved when it is installed or updated, so a Node
//!   security release needs no BC Agents release; it must be Node 20+ (the browser runtime's floor).
//! - **Checked:** the tarball's SHA-256 must match the line for it in that release's `SHASUMS256.txt`, always fetched
//!   from nodejs.org over HTTPS (with `index.json`): a mirror (`BCA_NODE_MIRROR`) only serves the tarball, never
//!   the checksum. A mismatch deletes it and installs nothing. Every entry of the archive must lie inside its release
//!   folder, and its `bin/node` must be a regular file there, before it is run.
//! - **Where to:** `~/.bca/runtime/node-<version>`, unpacked in a temporary folder beside it and renamed into
//!   place, so the folder is either whole or not there. `~/.bca/runtime/node` is a symlink to the version in use,
//!   switched with one rename on update. Agents go into `~/.bca/runtime/npm-global` (`npm install -g --prefix`).
//!   No sudo, and nothing outside `~/.bca/runtime` is touched: not `/usr/local`, Homebrew or the user's npm config.
//!   Removing takes only what BC Agents made there, and a runtime folder that is a symlink is refused.
//! - **Lock:** `~/.bca/.node-runtime.lock`, outside the folder removal deletes and never unlinked, so install,
//!   update and remove always queue on the same file.
//! - **Who wins:** both `bin` folders go at the very end of the PATH BC Agents' sessions and detection use
//!   (`clis::fallback_dirs`), after the user's own PATH, so a Node or agent the user installed is always found first.
//! - **Used by:** `bca node install|update|remove|status` and the app's setup checklist (status and remove
//!   directly; install and update typed into a terminal tab as `bca node …`, so the person sees it run).

use serde::Serialize;
use serde_json::json;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Where official Node.js releases are published, and the only place the release list and checksums are read from.
pub const DIST: &str = "https://nodejs.org/dist";
/// StepFun's Pi runtime, in its own folder (`stepfun::default_runtime_path`), pinned as docs/STEPFUN.md says.
pub const STEPFUN_PI_INSTALL: &str =
    "npm install --prefix \"$HOME/.local/share/bca/stepfun\" --no-audit --no-fund --ignore-scripts @mariozechner/pi-coding-agent@0.73.1";
/// Where a person installs Node.js themselves: what every failure points to.
pub const DOWNLOAD_PAGE: &str = "https://nodejs.org/en/download";
/// Free space wanted before a download: the tarball (~50 MB) and the unpacked folder (~200 MB), with room to spare.
pub const MIN_FREE: u64 = 600 * 1024 * 1024;
/// The oldest Node the agents and the browser runtime accept.
const MIN_MAJOR: u32 = 20;

/// BC Agents' runtime folders under one user home.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    /// `<user_home>/.bca/runtime`: fixed, shared by the app and the CLI whatever `BCA_HOME` says.
    pub fn for_home(user_home: impl AsRef<Path>) -> Layout {
        Layout { root: user_home.as_ref().join(".bca/runtime") }
    }

    /// For `$HOME`.
    pub fn current() -> Layout {
        Layout::for_home(std::env::var_os("HOME").unwrap_or_default())
    }

    /// The symlink to the Node in use.
    pub fn node_link(&self) -> PathBuf {
        self.root.join("node")
    }

    pub fn node_bin(&self) -> PathBuf {
        self.node_link().join("bin")
    }

    /// Where agents installed with this Node go.
    pub fn npm_prefix(&self) -> PathBuf {
        self.root.join("npm-global")
    }

    pub fn npm_bin(&self) -> PathBuf {
        self.npm_prefix().join("bin")
    }

    fn version_dir(&self, version: &str) -> PathBuf {
        self.root.join(format!("node-{version}"))
    }

    /// The version the symlink points at (`v22.12.0`), when it points at a whole install.
    pub fn version(&self) -> Option<String> {
        let target = fs::read_link(self.node_link()).ok()?;
        let version = target.file_name()?.to_str()?.strip_prefix("node-")?.to_string();
        crate::clis::is_executable(&self.version_dir(&version).join("bin/node")).then_some(version)
    }

    /// `path` lies inside BC Agents' runtime folder.
    pub fn owns(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// `~/.bca/.node-runtime.lock`: outside the runtime folder, so removing it never takes the lock with it.
    pub fn lock_path(&self) -> PathBuf {
        self.root.parent().unwrap_or(Path::new("/")).join(".node-runtime.lock")
    }

    /// The root is `<home>/.bca/runtime` and, when it exists, a real folder (not a symlink to somewhere else).
    fn check(&self) -> Result<(), String> {
        let named = self.root.file_name().is_some_and(|n| n == "runtime")
            && self.root.parent().and_then(Path::file_name).is_some_and(|n| n == ".bca");
        if !named {
            return Err(crate::trf!("{} 不是 BC Agents 的运行时目录（~/.bca/runtime）", "{} is not BC Agents' runtime folder (~/.bca/runtime)", self.root.display()));
        }
        match fs::symlink_metadata(&self.root) {
            Ok(m) if !m.file_type().is_dir() => Err(crate::trf!(
                "{} 是链接或文件，不是 BC Agents 建的目录；没有动它",
                "{} is a link or a file, not the folder BC Agents made; it was left alone",
                self.root.display()
            )),
            _ => Ok(()),
        }
    }

    /// Holds the runtime's lock (released when dropped); the folder holding it is created if needed.
    fn lock(&self) -> Result<fs::File, String> {
        let path = self.lock_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| crate::trf!("创建 {} 失败：{e}", "Creating {} failed: {e}", dir.display()))?;
        }
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)
            .map_err(|e| crate::trf!("打开 {} 失败：{e}", "Opening {} failed: {e}", path.display()))?;
        file.lock().map_err(|e| crate::trf!("锁 {} 失败：{e}", "Locking {} failed: {e}", path.display()))?;
        Ok(file)
    }
}

/// The folders sessions and detection look in last: agents installed with BC Agents' Node, then that Node. Listed
/// whether or not they exist yet, so what an install puts there is found without a restart.
pub fn bin_dirs(user_home: &str) -> Vec<String> {
    if user_home.is_empty() {
        return Vec::new();
    }
    let layout = Layout::for_home(user_home);
    [layout.npm_bin(), layout.node_bin()].iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// `path` exactly as it is (empty entries too: they are the current folder, which project-local agents rely on;
/// a wholly empty PATH is one such entry), with BC Agents' runtime folders appended when it does not list them yet.
pub fn with_managed(path: &str, user_home: &str) -> String {
    let sep = crate::platform::PATH_SEP;
    let listed: Vec<&str> = path.split(sep).collect();
    let extra: Vec<String> = bin_dirs(user_home).into_iter().filter(|d| !listed.contains(&d.as_str())).collect();
    if extra.is_empty() { path.to_string() } else { format!("{path}{sep}{}", extra.join(&crate::platform::PATH_SEP.to_string())) }
}

/// This Mac's build on nodejs.org: its name in file names and its key in `index.json`'s `files`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Platform {
    pub dist: &'static str,
    pub key: &'static str,
}

pub const DARWIN_ARM64: Platform = Platform { dist: "darwin-arm64", key: "osx-arm64-tar" };
pub const DARWIN_X64: Platform = Platform { dist: "darwin-x64", key: "osx-x64-tar" };

/// `None` off macOS: there BC Agents does not offer its own Node and the person installs it.
pub fn platform() -> Option<Platform> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(DARWIN_ARM64),
        ("macos", "x86_64") => Some(DARWIN_X64),
        _ => None,
    }
}

/// What the checklist and `bca node status` show.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Status {
    /// BC Agents can download Node for this Mac.
    pub supported: bool,
    /// The version in use (`v22.12.0`); `None` when BC Agents' Node is not installed.
    pub version: Option<String>,
    pub dir: PathBuf,
    /// The programs agents installed with it put in its `bin` (they go when it is removed).
    pub agents: Vec<String>,
}

pub fn status(layout: &Layout) -> Status {
    let mut agents: Vec<String> = fs::read_dir(layout.npm_bin())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    agents.sort();
    Status { supported: platform().is_some(), version: layout.version(), dir: layout.root.clone(), agents }
}

/// Why BC Agents' Node could not be installed. Every message ends by pointing to nodejs.org, the way it was done before.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// nodejs.org could not be reached (offline, DNS, a proxy, a timeout).
    Offline(String),
    /// The download does not match its SHA-256 in SHASUMS256.txt.
    Checksum { file: String, expected: String, actual: String },
    /// Not enough free space, before or during the download or unpacking.
    DiskFull,
    /// BC Agents does not download Node for this system.
    Unsupported,
    Other(String),
}

impl Failure {
    pub fn code(&self) -> &'static str {
        match self {
            Failure::Offline(_) => "offline",
            Failure::Checksum { .. } => "checksum",
            Failure::DiskFull => "disk_full",
            Failure::Unsupported => "unsupported",
            Failure::Other(_) => "failed",
        }
    }

    /// One message in the CLI's language, ending with the nodejs.org page.
    pub fn message(&self) -> String {
        let what = match self {
            Failure::Offline(detail) => crate::trf!(
                "没连上 nodejs.org（{detail}）。联网后再试一次。",
                "Could not reach nodejs.org ({detail}). Try again once you are online."
            ),
            Failure::Checksum { file, expected, actual } => crate::trf!(
                "下载的 {file} 和 nodejs.org 公布的 SHA-256 不符（应为 {expected}，实为 {actual}），已删除，什么也没装。",
                "The downloaded {file} does not match the SHA-256 nodejs.org publishes (expected {expected}, got {actual}); it was deleted and nothing was installed."
            ),
            Failure::DiskFull => crate::trf!(
                "磁盘空间不够：BC Agents 的 Node.js 需要约 {} MB。清出空间后再试。",
                "Not enough disk space: BC Agents' Node.js needs about {} MB. Free some space and try again.",
                MIN_FREE / (1024 * 1024)
            ),
            Failure::Unsupported => crate::lang::tr("BC Agents 只在 Mac 上下载自己的 Node.js。", "BC Agents downloads its own Node.js only on a Mac.").to_string(),
            Failure::Other(detail) => crate::trf!("没装好 Node.js：{detail}", "Node.js was not installed: {detail}"),
        };
        crate::trf!("{what}\n也可以自己从 {} 安装 Node.js。", "{what}\nYou can also install Node.js yourself from {}.", DOWNLOAD_PAGE)
    }
}

/// A place releases are read from. Tests use a local `http://127.0.0.1` server.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub base: String,
}

impl Source {
    /// nodejs.org itself.
    pub fn official() -> Source {
        Source { base: DIST.into() }
    }

    /// Where the tarball comes from: an `https://` mirror in `mirror` (`BCA_NODE_MIRROR`) for people who cannot
    /// download from nodejs.org, else nodejs.org. The checksum it must match never comes from here.
    pub fn tarballs(mirror: Option<&str>) -> Source {
        let mirror = mirror.filter(|m| m.starts_with("https://")).map(|m| m.trim_end_matches('/').to_string());
        Source { base: mirror.unwrap_or_else(|| DIST.into()) }
    }

    /// The protocol curl may use: HTTPS, or plain HTTP only to this machine.
    fn proto(&self) -> Result<&'static str, Failure> {
        if self.base.starts_with("https://") {
            Ok("=https")
        } else if self.base.starts_with("http://127.0.0.1:") || self.base.starts_with("http://localhost:") {
            Ok("=http")
        } else {
            Err(Failure::Other(format!("{} is not an https:// address", self.base)))
        }
    }
}

/// How an install runs; the defaults are the real ones, tests change them.
#[derive(Debug, Clone)]
pub struct Options {
    /// Where the tarball is downloaded from (nodejs.org or a mirror).
    pub source: Source,
    /// Where `index.json` and `SHASUMS256.txt` are read from: nodejs.org, whatever `source` is.
    pub checksums: Source,
    pub platform: Platform,
    /// Free bytes required before downloading.
    pub min_free: u64,
    /// Show curl's progress bar (on stderr, for a person watching the terminal).
    pub progress: bool,
}

impl Options {
    pub fn here(progress: bool) -> Result<Options, Failure> {
        let mirror = std::env::var("BCA_NODE_MIRROR").ok();
        Ok(Options {
            source: Source::tarballs(mirror.as_deref()),
            checksums: Source::official(),
            platform: platform().ok_or(Failure::Unsupported)?,
            min_free: MIN_FREE,
            progress,
        })
    }
}

/// `v22.12.0` → (22, 12, 0); `None` for anything else (pre-releases included).
fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.strip_prefix('v')?.split('.').map(|p| p.parse::<u32>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// The newest LTS release in nodejs.org's `index.json` that has `platform`'s tarball and is Node 20+.
pub fn latest_lts(index_json: &str, platform: Platform) -> Option<String> {
    let releases: Vec<serde_json::Value> = serde_json::from_str(index_json).ok()?;
    releases
        .iter()
        .filter(|r| r["lts"].as_str().is_some_and(|name| !name.is_empty()))
        .filter(|r| r["files"].as_array().is_some_and(|f| f.iter().any(|k| k == platform.key)))
        .filter_map(|r| r["version"].as_str())
        .filter_map(|v| parse_version(v).filter(|p| p.0 >= MIN_MAJOR).map(|p| (p, v)))
        .max_by_key(|(p, _)| *p)
        .map(|(_, v)| v.to_string())
}

/// The SHA-256 SHASUMS256.txt gives for `file` (lowercase hex).
pub fn expected_sha(shasums: &str, file: &str) -> Option<String> {
    shasums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    let mut file = fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Bytes this user may still write on the disk holding `dir` (or its nearest existing parent).
fn free_bytes(dir: &Path) -> Option<u64> {
    crate::platform::free_bytes(dir)
}

fn is_disk_full(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENOSPC)
}

fn io_failure(what: &str, e: std::io::Error) -> Failure {
    if is_disk_full(&e) { Failure::DiskFull } else { Failure::Other(format!("{what}: {e}")) }
}

fn curl() -> Command {
    crate::platform::command(if Path::new("/usr/bin/curl").is_file() { "/usr/bin/curl" } else { "curl" })
}

/// curl's exit codes for a network that is not there (no DNS, no connection, a timeout, TLS cut off).
fn curl_failure(code: Option<i32>, stderr: &str, url: &str, dir: &Path, min_free: u64) -> Failure {
    // "curl: (7) Failed to connect…" → "Failed to connect…"
    let detail = stderr.trim().trim_start_matches("curl: ");
    let detail = detail.strip_prefix('(').and_then(|d| d.split_once(") ")).map_or(detail, |(_, rest)| rest).to_string();
    match code {
        Some(5 | 6 | 7 | 28 | 35 | 52 | 55 | 56) => Failure::Offline(if detail.is_empty() { url.into() } else { detail }),
        // A write error: most often the disk.
        Some(23) if free_bytes(dir).is_some_and(|f| f < min_free) => Failure::DiskFull,
        _ => Failure::Other(if detail.is_empty() { format!("curl {url}: {code:?}") } else { format!("{url}: {detail}") }),
    }
}

/// Downloads `url` into `out`, failing on HTTP errors and on a download that stalls for a minute.
fn download(opts: &Options, url: &str, out: &Path) -> Result<(), Failure> {
    let proto = opts.source.proto()?;
    let mut cmd = curl();
    cmd.args(["--fail", "--location", "--show-error", "--proto", proto, "--proto-redir", proto])
        .args(["--connect-timeout", "20", "--speed-limit", "1024", "--speed-time", "60"])
        .arg(if opts.progress { "--progress-bar" } else { "--silent" })
        .arg("--output")
        .arg(out)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if opts.progress { Stdio::inherit() } else { Stdio::piped() });
    let child = cmd.spawn().map_err(|e| Failure::Other(format!("curl: {e}")))?;
    let output = child.wait_with_output().map_err(|e| Failure::Other(format!("curl: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let dir = out.parent().unwrap_or(Path::new("/"));
    Err(curl_failure(output.status.code(), &String::from_utf8_lossy(&output.stderr), url, dir, opts.min_free))
}

/// A small text file (index.json, SHASUMS256.txt) from `opts.checksums`, that is nodejs.org.
fn fetch_text(opts: &Options, url: &str) -> Result<String, Failure> {
    let proto = opts.checksums.proto()?;
    let mut cmd = curl();
    cmd.args(["--fail", "--location", "--silent", "--show-error", "--proto", proto, "--proto-redir", proto])
        .args(["--connect-timeout", "20", "--max-time", "120"])
        .arg(url)
        .stdin(Stdio::null());
    let limits = crate::subprocess::Limits { timeout: Duration::from_secs(150), max_bytes: 16 * 1024 * 1024, own_group: true };
    let out = crate::subprocess::run(&mut cmd, &limits).map_err(|e| Failure::Other(format!("curl: {e}")))?;
    match out.status {
        Some(s) if s.success() && !out.stdout_truncated => String::from_utf8(out.stdout).map_err(|_| Failure::Other(format!("{url}: not text"))),
        status => Err(curl_failure(status.and_then(|s| s.code()), &String::from_utf8_lossy(&out.stderr), url, Path::new("/"), 0)),
    }
}

/// The newest LTS for `opts.platform`, asked of nodejs.org now.
pub fn resolve_latest(opts: &Options) -> Result<String, Failure> {
    let index = fetch_text(opts, &format!("{}/index.json", opts.checksums.base))?;
    latest_lts(&index, opts.platform).ok_or_else(|| Failure::Other(crate::lang::tr("nodejs.org 的版本列表里没有适合这台 Mac 的 LTS 版本", "nodejs.org's release list has no LTS build for this Mac").into()))
}

/// A folder deleted when dropped, unless kept: what a failed install leaves behind is removed.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Checks the root, takes the lock, creates the root and checks it again (it may have changed meanwhile).
fn lock_root(layout: &Layout) -> Result<fs::File, Failure> {
    layout.check().map_err(Failure::Other)?;
    let lock = layout.lock().map_err(Failure::Other)?;
    layout.check().map_err(Failure::Other)?;
    fs::create_dir_all(&layout.root).map_err(|e| io_failure(&layout.root.display().to_string(), e))?;
    layout.check().map_err(Failure::Other)?;
    Ok(lock)
}

/// Every entry `tar -tzf` lists lies inside `stem/`: no absolute path, no `..`, nothing beside it.
pub fn entries_inside(listing: &str, stem: &str) -> Result<(), String> {
    for entry in listing.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let entry = entry.strip_prefix("./").unwrap_or(entry);
        let inside = !entry.starts_with('/')
            && !entry.split('/').any(|part| part == "..")
            && (entry.trim_end_matches('/') == stem || entry.starts_with(&format!("{stem}/")));
        if !inside {
            return Err(crate::trf!("下载的压缩包里有 {stem}/ 以外的条目：{entry}", "The download has an entry outside {stem}/: {entry}"));
        }
    }
    Ok(())
}

/// `node` is a regular file (not a link) that really lies inside `top`.
fn node_inside(top: &Path, node: &Path) -> bool {
    let regular = fs::symlink_metadata(node).is_ok_and(|m| m.file_type().is_file());
    let inside = match (crate::platform::canonicalize(top), crate::platform::canonicalize(node)) {
        (Ok(top), Ok(node)) => node.starts_with(top),
        _ => false,
    };
    regular && inside
}

/// Temporary folders a crashed run left behind.
fn clear_leftovers(layout: &Layout) {
    for entry in fs::read_dir(&layout.root).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(".tmp-") {
            let path = entry.path();
            let _ = if path.is_dir() && !path.is_symlink() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        }
    }
}

/// Downloads, checks and unpacks Node `version` into `node-<version>`, then points `node` at it. The caller holds
/// the lock. A version already unpacked (whole: it is only ever renamed into place) is not downloaded again.
fn install_version(layout: &Layout, opts: &Options, version: &str) -> Result<(), Failure> {
    let target = layout.version_dir(version);
    if !crate::clis::is_executable(&target.join("bin/node")) {
        if free_bytes(&layout.root).is_some_and(|free| free < opts.min_free) {
            return Err(Failure::DiskFull);
        }
        let scratch = Scratch(layout.root.join(format!(".tmp-{}-{version}", std::process::id())));
        fs::create_dir_all(&scratch.0).map_err(|e| io_failure("mkdir", e))?;
        let stem = format!("node-{version}-{}", opts.platform.dist);
        let file = format!("{stem}.tar.gz");
        let release = format!("{}/{version}", opts.source.base);
        // The checksum comes from nodejs.org, even when a mirror serves the tarball.
        let shasums = fetch_text(opts, &format!("{}/{version}/SHASUMS256.txt", opts.checksums.base)).map_err(|f| match f {
            Failure::Offline(detail) if opts.checksums != opts.source => Failure::Offline(crate::trf!(
                "校验值只从 nodejs.org 取，不用镜像的：{detail}",
                "the checksum is only taken from nodejs.org, never from the mirror: {detail}"
            )),
            other => other,
        })?;
        let expected = expected_sha(&shasums, &file)
            .ok_or_else(|| Failure::Other(crate::trf!("SHASUMS256.txt 里没有 {file}", "SHASUMS256.txt does not list {file}")))?;
        let tarball = scratch.0.join(&file);
        if opts.progress {
            eprintln!("{}", crate::trf!("正在下载 Node.js {version}（{}）…", "Downloading Node.js {version} ({})…", opts.platform.dist));
        }
        download(opts, &format!("{release}/{file}"), &tarball)?;
        let actual = sha256_file(&tarball).map_err(|e| io_failure("sha256", e))?;
        if actual != expected {
            return Err(Failure::Checksum { file, expected, actual });
        }
        let tar = if Path::new("/usr/bin/tar").is_file() { "/usr/bin/tar" } else { "tar" };
        let listing = crate::platform::command(tar).arg("-tzf").arg(&tarball).stdin(Stdio::null()).output().map_err(|e| Failure::Other(format!("tar: {e}")))?;
        if !listing.status.success() {
            return Err(Failure::Other(format!("tar: {}", String::from_utf8_lossy(&listing.stderr).trim())));
        }
        entries_inside(&String::from_utf8_lossy(&listing.stdout), &stem).map_err(Failure::Other)?;
        let unpacked = scratch.0.join("unpacked");
        fs::create_dir_all(&unpacked).map_err(|e| io_failure("mkdir", e))?;
        let out = crate::platform::command(tar)
            .arg("-xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(&unpacked)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Failure::Other(format!("tar: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let full = stderr.contains("No space left") || free_bytes(&unpacked).is_some_and(|f| f < 16 * 1024 * 1024);
            return Err(if full { Failure::DiskFull } else { Failure::Other(format!("tar: {}", stderr.trim())) });
        }
        let top = unpacked.join(&stem);
        let node = top.join("bin/node");
        if !node_inside(&top, &node) {
            return Err(Failure::Other(crate::trf!(
                "下载里的 {stem}/bin/node 不是这个目录里的普通文件，没有运行它",
                "{stem}/bin/node in the download is not a regular file inside its folder; it was not run"
            )));
        }
        let says = crate::platform::command(&node).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok();
        let said = says.filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        if said.as_deref() != Some(version) {
            return Err(Failure::Other(crate::trf!(
                "解开的 {stem}/bin/node 不能运行或版本不对（{}）",
                "{stem}/bin/node from the download does not run or is not that version ({})",
                said.unwrap_or_default()
            )));
        }
        fs::rename(&top, &target).map_err(|e| io_failure("rename", e))?;
        drop(scratch);
    }
    // Point `node` at it with one rename, so the PATH never sees a missing folder.
    let link = layout.root.join(format!(".tmp-link-{}", std::process::id()));
    let _ = fs::remove_file(&link);
    crate::platform::symlink_dir(Path::new(&format!("node-{version}")), &link).map_err(|e| io_failure("symlink", e))?;
    fs::rename(&link, layout.node_link()).map_err(|e| {
        let _ = fs::remove_file(&link);
        io_failure("rename", e)
    })
}

/// Other `node-v*` folders than `keep`'s.
fn remove_other_versions(layout: &Layout, keep: &str) -> Vec<String> {
    let mut removed = Vec::new();
    for entry in fs::read_dir(&layout.root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(v) = name.strip_prefix("node-").filter(|v| *v != keep && parse_version(v).is_some())
            && fs::remove_dir_all(entry.path()).is_ok()
        {
            removed.push(v.to_string());
        }
    }
    removed
}

/// What `install` and `update` did.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Installed {
    pub version: String,
    /// The version it replaced, on an update.
    pub previous: Option<String>,
    /// Something was downloaded or switched.
    pub changed: bool,
}

/// Installs the newest LTS unless BC Agents' Node is already there (then nothing is downloaded: it works offline).
pub fn install(layout: &Layout, opts: &Options) -> Result<Installed, Failure> {
    let _lock = lock_root(layout)?;
    clear_leftovers(layout);
    if let Some(version) = layout.version() {
        return Ok(Installed { version, previous: None, changed: false });
    }
    let version = resolve_latest(opts)?;
    install_version(layout, opts, &version)?;
    remove_other_versions(layout, &version);
    Ok(Installed { version, previous: None, changed: true })
}

/// Moves to the newest LTS; the old version's folder goes once the new one is in use. Agents are kept.
pub fn update(layout: &Layout, opts: &Options) -> Result<Installed, Failure> {
    let _lock = lock_root(layout)?;
    clear_leftovers(layout);
    let previous = layout.version();
    let version = resolve_latest(opts)?;
    if previous.as_deref() == Some(&version) {
        return Ok(Installed { version, previous, changed: false });
    }
    install_version(layout, opts, &version)?;
    remove_other_versions(layout, &version);
    Ok(Installed { version, previous, changed: true })
}

/// What BC Agents makes in the runtime folder, and so may sweep away: `node-<version>` folders, `npm-global` and
/// `.tmp-*` staging. The `node` link is removed on its own, only while it is a symlink (BC Agents never makes anything
/// else there). Anything else is someone else's.
fn bca_made(name: &str) -> bool {
    name == "npm-global" || name.starts_with(".tmp-") || name.strip_prefix("node-").is_some_and(|v| parse_version(v).is_some())
}

/// Removes BC Agents' Node and the agents installed with it: only what BC Agents made in `~/.bca/runtime` (the folder
/// itself too once empty). The lock file stays. Returns the version removed.
pub fn remove(layout: &Layout) -> Result<Option<String>, String> {
    layout.check()?;
    let _lock = layout.lock()?;
    layout.check()?;
    if fs::symlink_metadata(&layout.root).is_err() {
        return Ok(None);
    }
    let version = layout.version();
    // The link first, so nothing finds a half-removed Node.
    if fs::symlink_metadata(layout.node_link()).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::remove_file(layout.node_link()).map_err(|e| crate::trf!("删不掉 {}：{e}", "Cannot remove {}: {e}", layout.node_link().display()))?;
    }
    for entry in fs::read_dir(&layout.root).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !bca_made(&name) {
            continue;
        }
        let path = entry.path();
        let kind = fs::symlink_metadata(&path).map(|m| m.file_type()).map_err(|e| e.to_string())?;
        let gone = if kind.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        gone.map_err(|e| crate::trf!("删不掉 {}：{e}", "Cannot remove {}: {e}", path.display()))?;
    }
    let _ = fs::remove_dir(&layout.root);
    Ok(version)
}

/// The line that installs an agent whose installer is an `npm …` command, given the PATH it runs with:
/// - with the user's own npm, theirs is used (for `npm install -g`, `clis::install_line`: their global folder, or
///   `~/.npm-global` when that is not theirs to write);
/// - without one, on a Mac, BC Agents' Node: `bca node install` first when it is not there yet, then its npm (its
///   own `bin` first on that one command's PATH, so npm runs on it); `install -g` goes to BC Agents' prefix, an
///   install with its own `--prefix` (StepFun's Pi runtime) stays where it says;
/// - anything else is typed as it is.
pub fn install_line(command: &str, path: &str, user_home: &str, bca_bin: &str, supported: bool) -> String {
    let Some(npm_args) = command.strip_prefix("npm ") else { return command.to_string() };
    let layout = Layout::for_home(user_home);
    match crate::clis::find_program(path, &["npm"]) {
        Some(npm) if !layout.owns(&npm) => {
            let writable = crate::clis::npm_global_prefix(&npm, user_home, |k| std::env::var(k).ok())
                .is_none_or(|prefix| crate::clis::npm_prefix_writable(&prefix));
            crate::clis::install_line(command, writable)
        }
        _ if !supported || user_home.is_empty() => command.to_string(),
        _ => {
            use crate::launch::sh_quote;
            let args = match npm_args.strip_prefix("install -g ") {
                Some(rest) => format!("install -g --prefix {} {rest}", sh_quote(&layout.npm_prefix().to_string_lossy())),
                None => npm_args.to_string(),
            };
            let line = format!("PATH={}:\"$PATH\" npm {args}", sh_quote(&layout.node_bin().to_string_lossy()));
            if layout.version().is_some() { line } else { format!("{} node install && {line}", sh_quote(bca_bin)) }
        }
    }
}

pub const USAGE: &str = "用法: bca node install|update|remove|status [--json]
  没有 Node.js 的 Mac 上，BC Agents 自己下载一份官方 Node.js（nodejs.org 最新的 LTS 版，校验 SHA-256），
  放在 ~/.bca/runtime，用它把 npm 类 Agent 装进 ~/.bca/runtime/npm-global。不用 sudo，不改系统、
  Homebrew 或你的 npm 设置；你自己装的 Node 和 Agent 总是优先。
  install  没装就下载（装好后不再联网）     update  换成最新的 LTS 版，已装的 Agent 保留
  remove   删掉 BC Agents 的 Node 和用它装的 Agent     status  看装了哪个版本
  下载慢时可设 BCA_NODE_MIRROR=https://…（同样的目录结构）：只从镜像下载压缩包，校验值仍从 nodejs.org 取。";

pub const USAGE_EN: &str = "usage: bca node install|update|remove|status [--json]
  On a Mac without Node.js, BC Agents downloads its own copy of the official Node.js (the newest LTS on nodejs.org,
  SHA-256 checked) into ~/.bca/runtime and installs npm-based agents with it into ~/.bca/runtime/npm-global.
  No sudo, and nothing changes in the system, Homebrew or your npm config; a Node or agent you installed always wins.
  install  download it if it is not there (no network needed after that)
  update   move to the newest LTS, keeping the agents installed with it
  remove   delete BC Agents' Node and the agents installed with it
  status   show which version is installed
  For a faster download, set BCA_NODE_MIRROR=https://… (same folder layout): only the tarball comes from the
  mirror; its checksum is still read from nodejs.org.";

fn usage() -> &'static str {
    crate::lang::tr(USAGE, USAGE_EN)
}

/// `bca node …`. `--json` prints one answer, `{"ok":…, "result"|"error":…}`, as `bca browser` does.
pub fn run(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|a| a == "--json");
    let rest: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--json").collect();
    let layout = Layout::current();
    let print = |value: serde_json::Value| println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
    // With --json the failure is the one answer on stdout (and the exit status still says it failed).
    let fail = |f: Failure| -> Result<(), String> {
        if json {
            print(json!({"ok":false,"error":{"code":f.code(),"message":f.message(),"url":DOWNLOAD_PAGE}}));
        }
        Err(f.message())
    };
    match rest.as_slice() {
        [] | ["status"] => {
            let s = status(&layout);
            if json {
                print(json!({"ok":true,"result":s}));
            } else {
                match &s.version {
                    Some(v) => println!("{}", crate::trf!("BC Agents 的 Node.js：{v}（{}）", "BC Agents' Node.js: {v} ({})", s.dir.display())),
                    None => println!("{}", crate::lang::tr("BC Agents 的 Node.js：没装（bca node install 安装）", "BC Agents' Node.js: not installed (bca node install installs it)")),
                }
                if !s.agents.is_empty() {
                    println!("{}", crate::trf!("用它装的：{}", "Installed with it: {}", s.agents.join(", ")));
                }
            }
            Ok(())
        }
        [verb @ ("install" | "update")] => {
            let opts = match Options::here(!json) {
                Ok(o) => o,
                Err(f) => return fail(f),
            };
            let done = if *verb == "install" { install(&layout, &opts) } else { update(&layout, &opts) };
            match done {
                Ok(d) if json => {
                    print(json!({"ok":true,"result":d}));
                    Ok(())
                }
                Ok(d) => {
                    let line = match (&d.previous, d.changed) {
                        (_, false) => crate::trf!("BC Agents 的 Node.js {} 已经是最新的。", "BC Agents' Node.js {} is up to date.", d.version),
                        (Some(old), true) => crate::trf!("BC Agents 的 Node.js 从 {old} 更新到 {}。", "BC Agents' Node.js was updated from {old} to {}.", d.version),
                        (None, true) => crate::trf!("BC Agents 的 Node.js {} 装好了（{}）。", "BC Agents' Node.js {} is installed ({}).", d.version, layout.root.display()),
                    };
                    eprintln!("{line}");
                    Ok(())
                }
                Err(f) => fail(f),
            }
        }
        ["remove"] => {
            let removed = remove(&layout)?;
            if json {
                print(json!({"ok":true,"result":{"removed":removed}}));
            } else {
                match removed {
                    Some(v) => println!("{}", crate::trf!("已删除 BC Agents 的 Node.js {v} 和用它装的 Agent。", "Removed BC Agents' Node.js {v} and the agents installed with it.")),
                    None => println!("{}", crate::lang::tr("BC Agents 的 Node.js 没装，没有要删的。", "BC Agents' Node.js is not installed; nothing to remove.")),
                }
            }
            Ok(())
        }
        ["help" | "-h" | "--help"] => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(crate::trf!("bca node 不认识 {rest:?}。\n{}", "bca node does not know {rest:?}.\n{}", usage())),
    }
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    const VERSION: &str = "v22.99.0";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bca-node-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A tiny release: `node-<v>-darwin-arm64/bin/node` (a script that prints its version) and `bin/npm`.
    fn fake_tarball(work: &Path, version: &str) -> Vec<u8> {
        fake_tarball_with(work, version, |_, _| Vec::new())
    }

    /// `fake_tarball`, changed by `tweak(work, release folder)`, which returns more paths (under `work`) to pack.
    fn fake_tarball_with(work: &Path, version: &str, tweak: impl Fn(&Path, &Path) -> Vec<String>) -> Vec<u8> {
        let stem = format!("node-{version}-darwin-arm64");
        let bin = work.join(&stem).join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, body) in [("node", format!("#!/bin/sh\necho {version}\n")), ("npm", "#!/bin/sh\necho npm\n".to_string())] {
            fs::write(bin.join(name), body).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(work.join(&stem).join("LICENSE"), "MIT").unwrap();
        let more = tweak(work, &work.join(&stem));
        let out = work.join("t.tar.gz");
        assert!(crate::platform::command("tar").arg("-czf").arg(&out).arg("-C").arg(work).arg(&stem).args(&more).status().unwrap().success());
        let bytes = fs::read(&out).unwrap();
        fs::remove_dir_all(work.join(&stem)).unwrap();
        for extra in more {
            let _ = fs::remove_dir_all(work.join(&extra));
            let _ = fs::remove_file(work.join(&extra));
        }
        fs::remove_file(out).unwrap();
        bytes
    }

    fn sha_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A local nodejs.org: path → body; anything else is a 404. Counts the requests.
    struct Fixture {
        base: String,
        files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        hits: Arc<Mutex<Vec<String>>>,
    }

    impl Fixture {
        fn start() -> Fixture {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
            let files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>> = Arc::default();
            let hits: Arc<Mutex<Vec<String>>> = Arc::default();
            let (f, h) = (files.clone(), hits.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let mut stream = stream;
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    h.lock().unwrap().push(path.clone());
                    let body = f.lock().unwrap().get(&path).cloned();
                    let (status, body) = match body {
                        Some(b) => ("200 OK", b),
                        None => ("404 Not Found", b"nope".to_vec()),
                    };
                    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(&body);
                }
            });
            Fixture { base, files, hits }
        }

        fn serve(&self, path: &str, body: Vec<u8>) {
            self.files.lock().unwrap().insert(path.into(), body);
        }

        /// index.json naming `version` as the newest LTS, its SHASUMS (with `sha`) and its tarball.
        fn release(&self, work: &Path, version: &str, sha: Option<&str>) {
            self.release_of(version, fake_tarball(work, version), sha);
        }

        fn release_of(&self, version: &str, tarball: Vec<u8>, sha: Option<&str>) {
            let file = format!("node-{version}-darwin-arm64.tar.gz");
            let sha = sha.map(Into::into).unwrap_or_else(|| sha_hex(&tarball));
            let index = format!(
                r#"[{{"version":"v99.0.0","lts":false,"files":["osx-arm64-tar"]}},{{"version":"{version}","lts":"Jod","files":["osx-arm64-tar"]}},{{"version":"v18.20.0","lts":"Hydrogen","files":["osx-arm64-tar"]}}]"#
            );
            self.serve("/index.json", index.into_bytes());
            self.serve(&format!("/{version}/SHASUMS256.txt"), format!("{}  node-{version}-linux-x64.tar.gz\n{sha}  {file}\n", "0".repeat(64)).into_bytes());
            self.serve(&format!("/{version}/{file}"), tarball);
        }

        fn options(&self) -> Options {
            let here = Source { base: self.base.clone() };
            Options { source: here.clone(), checksums: here, platform: DARWIN_ARM64, min_free: 0, progress: false }
        }
    }

    /// Only the runtime's own files are left in `root` (no temporary folder, no tarball).
    fn entries(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn the_newest_lts_with_this_macs_tarball_is_chosen() {
        let index = r#"[
            {"version":"v27.0.0","lts":false,"files":["osx-arm64-tar"]},
            {"version":"v24.23.0","lts":"Krypton","files":["osx-arm64-tar","osx-x64-tar"]},
            {"version":"v26.14.0","lts":"Lithium","files":["osx-arm64-tar"]},
            {"version":"v26.15.0-rc.1","lts":"Lithium","files":["osx-arm64-tar"]},
            {"version":"v18.20.0","lts":"Hydrogen","files":["osx-arm64-tar"]}
        ]"#;
        assert_eq!(latest_lts(index, DARWIN_ARM64).as_deref(), Some("v26.14.0"));
        assert_eq!(latest_lts(index, DARWIN_X64).as_deref(), Some("v24.23.0"));
        assert_eq!(latest_lts(r#"[{"version":"v18.20.0","lts":"Hydrogen","files":["osx-arm64-tar"]}]"#, DARWIN_ARM64), None, "below Node 20");
        assert_eq!(latest_lts("not json", DARWIN_ARM64), None);
    }

    #[test]
    fn the_checksum_is_read_for_exactly_that_file() {
        let a = "a".repeat(64);
        let sums = format!("{}  node-v22.1.0-darwin-arm64.tar.gz.sig\n{a}  node-v22.1.0-darwin-arm64.tar.gz\n", "b".repeat(64));
        assert_eq!(expected_sha(&sums, "node-v22.1.0-darwin-arm64.tar.gz"), Some(a));
        assert_eq!(expected_sha(&sums, "node-v22.1.0-darwin-x64.tar.gz"), None);
        assert_eq!(expected_sha("short  node.tar.gz", "node.tar.gz"), None);
    }

    #[test]
    fn a_verified_download_is_unpacked_whole_and_used() {
        let work = temp("ok");
        let fixture = Fixture::start();
        fixture.release(&work, VERSION, None);
        let layout = Layout::for_home(work.join("home"));
        let got = install(&layout, &fixture.options()).unwrap();
        assert_eq!(got, Installed { version: VERSION.into(), previous: None, changed: true });
        assert_eq!(layout.version().as_deref(), Some(VERSION));
        assert!(crate::clis::is_executable(&layout.node_bin().join("node")));
        assert!(layout.node_link().join("LICENSE").is_file());
        assert_eq!(entries(&layout.root), ["node", &format!("node-{VERSION}")]);
        // Installed once, it works offline: no request is made again.
        let before = fixture.hits.lock().unwrap().len();
        assert!(!install(&layout, &fixture.options()).unwrap().changed);
        assert_eq!(fixture.hits.lock().unwrap().len(), before);
        // Status, then remove: nothing of it is left.
        fs::create_dir_all(layout.npm_bin()).unwrap();
        fs::write(layout.npm_bin().join("codex"), "").unwrap();
        let s = status(&layout);
        assert_eq!((s.version.as_deref(), s.agents.clone()), (Some(VERSION), vec!["codex".to_string()]));
        assert_eq!(remove(&layout).unwrap().as_deref(), Some(VERSION));
        assert!(!layout.root.exists());
        assert_eq!(remove(&layout).unwrap(), None);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn a_checksum_mismatch_installs_nothing_and_leaves_nothing() {
        let work = temp("badsum");
        let fixture = Fixture::start();
        fixture.release(&work, VERSION, Some(&"0".repeat(64)));
        let layout = Layout::for_home(work.join("home"));
        let err = install(&layout, &fixture.options()).unwrap_err();
        assert!(matches!(&err, Failure::Checksum { expected, .. } if expected == &"0".repeat(64)), "{err:?}");
        assert!(err.message().contains(DOWNLOAD_PAGE));
        assert_eq!(layout.version(), None);
        assert!(entries(&layout.root).is_empty());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn offline_and_a_full_disk_fail_clearly_and_leave_nothing() {
        let work = temp("offline");
        // A port nobody listens on.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", closed.local_addr().unwrap().port());
        drop(closed);
        let layout = Layout::for_home(work.join("home"));
        let opts = Options { source: Source { base: base.clone() }, checksums: Source { base }, platform: DARWIN_ARM64, min_free: 0, progress: false };
        let err = install(&layout, &opts).unwrap_err();
        assert!(matches!(err, Failure::Offline(_)), "{err:?}");
        assert!(err.message().contains("nodejs.org/en/download"), "{}", err.message());
        assert!(entries(&layout.root).is_empty());

        let fixture = Fixture::start();
        fixture.release(&work, VERSION, None);
        let full = Options { min_free: u64::MAX, ..fixture.options() };
        assert_eq!(install(&layout, &full).unwrap_err(), Failure::DiskFull);
        assert!(entries(&layout.root).is_empty());
        // A release whose tarball is gone (404) is a failure too, with nothing left behind.
        fixture.files.lock().unwrap().retain(|k, _| !k.ends_with(".tar.gz"));
        assert!(matches!(install(&layout, &fixture.options()).unwrap_err(), Failure::Other(_)));
        assert!(entries(&layout.root).is_empty());
        // Only https, or http to this machine.
        let far = Options { checksums: Source { base: "http://example.com".into() }, ..fixture.options() };
        assert!(matches!(install(&layout, &far).unwrap_err(), Failure::Other(_)));
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn leftovers_of_a_crashed_run_are_cleared_and_an_update_switches_versions() {
        let work = temp("update");
        let fixture = Fixture::start();
        fixture.release(&work, "v22.1.0", None);
        let layout = Layout::for_home(work.join("home"));
        install(&layout, &fixture.options()).unwrap();
        fs::create_dir_all(layout.root.join(".tmp-123-v22.0.0/unpacked")).unwrap();
        fs::create_dir_all(layout.npm_bin()).unwrap();
        fs::write(layout.npm_bin().join("gemini"), "").unwrap();
        fixture.release(&work, "v22.2.0", None);
        let got = update(&layout, &fixture.options()).unwrap();
        assert_eq!(got, Installed { version: "v22.2.0".into(), previous: Some("v22.1.0".into()), changed: true });
        assert_eq!(entries(&layout.root), ["node", "node-v22.2.0", "npm-global"]);
        assert!(layout.npm_bin().join("gemini").exists(), "agents are kept");
        assert!(!update(&layout, &fixture.options()).unwrap().changed);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn bcas_folders_come_after_the_users_own() {
        let home = "/Users/e";
        let path = with_managed("/Users/e/.nvm/versions/node/v22.0.0/bin:/usr/bin", home);
        assert_eq!(path, "/Users/e/.nvm/versions/node/v22.0.0/bin:/usr/bin:/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin");
        // In every list sessions and detection use, they are last.
        let dirs = crate::clis::fallback_dirs(home);
        assert_eq!(&dirs[dirs.len() - 2..], ["/Users/e/.bca/runtime/npm-global/bin", "/Users/e/.bca/runtime/node/bin"]);
        assert!(bin_dirs("").is_empty());
    }

    #[test]
    fn agents_in_bcas_prefix_are_detected_but_the_users_own_win() {
        let work = temp("detect");
        let home = work.join("home");
        let h = home.to_string_lossy().into_owned();
        let layout = Layout::for_home(&home);
        let user_bin = work.join("user-bin");
        for p in [layout.npm_bin().join("codex"), user_bin.join("gemini"), layout.npm_bin().join("gemini")] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = with_managed(&user_bin.to_string_lossy(), &h);
        let found = crate::clis::detect_with(&path, &[]);
        let at = |kind: &str| found.iter().find(|f| f.kind == kind).unwrap().path.clone().unwrap();
        assert_eq!(at("codex"), layout.npm_bin().join("codex").to_string_lossy());
        assert_eq!(at("gemini"), user_bin.join("gemini").to_string_lossy());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn npm_installs_use_the_users_npm_else_bcas_node() {
        let work = temp("line");
        let home = work.join("home");
        let h = home.to_string_lossy().into_owned();
        let layout = Layout::for_home(&home);
        let codex = "npm install -g @openai/codex";
        let q = |p: PathBuf| crate::launch::sh_quote(&p.to_string_lossy());
        let managed = format!("PATH={}:\"$PATH\" npm install -g --prefix {} @openai/codex", q(layout.node_bin()), q(layout.npm_prefix()));
        // No npm anywhere: BC Agents' Node is installed first.
        assert_eq!(install_line(codex, "/nowhere", &h, "/A b/bca", true), format!("'/A b/bca' node install && {managed}"));
        // Not on a Mac: as it is.
        assert_eq!(install_line(codex, "/nowhere", &h, "bca", false), codex);
        // Other installers are never changed.
        assert_eq!(install_line("curl -fsSL https://claude.ai/install.sh | bash", "/nowhere", &h, "bca", true), "curl -fsSL https://claude.ai/install.sh | bash");
        // BC Agents' Node already there (its npm found on the PATH): straight to npm.
        let node_dir = home.join(format!(".bca/runtime/node-{VERSION}/bin"));
        fs::create_dir_all(&node_dir).unwrap();
        for name in ["node", "npm"] {
            fs::write(node_dir.join(name), "#!/bin/sh\n").unwrap();
            fs::set_permissions(node_dir.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(format!("node-{VERSION}"), layout.node_link()).unwrap();
        assert_eq!(install_line(codex, &with_managed("/nowhere", &h), &h, "bca", true), managed);
        // The user's own npm wins, with its own prefix when that is writable.
        let user_bin = work.join("prefix/bin");
        fs::create_dir_all(&user_bin).unwrap();
        fs::write(user_bin.join("npm"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(user_bin.join("npm"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(install_line(codex, &with_managed(&user_bin.to_string_lossy(), &h), &h, "bca", true), codex);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn empty_path_entries_are_kept_and_the_managed_bins_appended() {
        // An empty entry is the current folder: `bca new` relies on it for project-local agents (#287).
        assert_eq!(with_managed(":/nowhere", "/Users/e"), ":/nowhere:/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin");
        assert_eq!(with_managed("/a::/b:", "/Users/e"), "/a::/b::/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin");
        // Already there: the PATH is left exactly as it is.
        let full = "/x:/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin";
        assert_eq!(with_managed(full, "/Users/e"), full);
        // `PATH=''` is one empty entry, the current folder too: it is kept.
        assert_eq!(with_managed("", "/Users/e"), ":/Users/e/.bca/runtime/npm-global/bin:/Users/e/.bca/runtime/node/bin");
    }

    #[test]
    fn remove_takes_only_what_bca_made() {
        let work = temp("owned");
        let fixture = Fixture::start();
        fixture.release(&work, VERSION, None);
        let layout = Layout::for_home(work.join("home"));
        install(&layout, &fixture.options()).unwrap();
        fs::create_dir_all(layout.npm_bin()).unwrap();
        fs::create_dir_all(layout.root.join(".tmp-9-v1.0.0")).unwrap();
        fs::write(layout.root.join("notes.txt"), "mine").unwrap();
        fs::create_dir_all(layout.root.join("keep-me")).unwrap();
        fs::create_dir_all(layout.root.join("node-not-a-version")).unwrap();
        assert_eq!(remove(&layout).unwrap().as_deref(), Some(VERSION));
        assert_eq!(entries(&layout.root), ["keep-me", "node-not-a-version", "notes.txt"]);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn an_ordinary_file_or_folder_named_node_is_never_removed() {
        for (i, folder) in [true, false].into_iter().enumerate() {
            let work = temp(&format!("plain-node-{i}"));
            let layout = Layout::for_home(work.join("home"));
            fs::create_dir_all(layout.npm_bin()).unwrap();
            if folder {
                fs::create_dir_all(layout.node_link().join("bin")).unwrap();
                fs::write(layout.node_link().join("bin/mine"), "x").unwrap();
            } else {
                fs::write(layout.node_link(), "mine").unwrap();
            }
            assert_eq!(remove(&layout).unwrap(), None);
            assert!(!layout.npm_prefix().exists());
            assert_eq!(entries(&layout.root), ["node"]);
            assert!(if folder { layout.node_link().join("bin/mine").is_file() } else { layout.node_link().is_file() });
            fs::remove_dir_all(&work).unwrap();
        }
    }

    #[test]
    fn a_runtime_root_that_is_a_symlink_or_elsewhere_is_refused() {
        let work = temp("symroot");
        let elsewhere = work.join("elsewhere");
        fs::create_dir_all(elsewhere.join("node-v22.1.0")).unwrap();
        fs::write(elsewhere.join("precious"), "x").unwrap();
        fs::create_dir_all(work.join("home/.bca")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, work.join("home/.bca/runtime")).unwrap();
        let layout = Layout::for_home(work.join("home"));
        assert!(remove(&layout).is_err());
        assert!(elsewhere.join("node-v22.1.0").is_dir() && elsewhere.join("precious").is_file());
        let fixture = Fixture::start();
        fixture.release(&work, VERSION, None);
        assert!(install(&layout, &fixture.options()).is_err());
        assert!(!elsewhere.join("node").exists());
        let odd = Layout { root: work.join("somewhere/else") };
        assert!(remove(&odd).is_err());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn the_lock_lives_outside_the_runtime_and_is_never_unlinked() {
        let work = temp("lock");
        let fixture = Fixture::start();
        fixture.release(&work, VERSION, None);
        let layout = Layout::for_home(work.join("home"));
        install(&layout, &fixture.options()).unwrap();
        let lock = work.join("home/.bca/.node-runtime.lock");
        assert!(lock.is_file());
        assert!(!layout.root.join(".lock").exists());
        remove(&layout).unwrap();
        assert!(!layout.root.exists());
        assert!(lock.is_file(), "a waiting install keeps the same lock file");
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn stepfuns_pi_runtime_installs_with_bcas_node_into_its_own_folder() {
        let spec = crate::agents_spec::AGENTS.iter().find(|a| a.id == "stepfun").unwrap();
        let pi = spec.install_command.expect("StepFun has a one-line install of its Pi runtime");
        assert_eq!(pi, STEPFUN_PI_INSTALL);
        assert!(pi.contains("--prefix \"$HOME/.local/share/bca/stepfun\"") && pi.contains("@mariozechner/pi-coding-agent@0.73.1"), "{pi}");
        let work = temp("pi");
        let h = work.join("home").to_string_lossy().into_owned();
        let layout = Layout::for_home(&h);
        let line = install_line(pi, "/nowhere", &h, "bca", true);
        let rest = pi.strip_prefix("npm ").unwrap();
        assert_eq!(line, format!("'bca' node install && PATH={}:\"$PATH\" npm {rest}", crate::launch::sh_quote(&layout.node_bin().to_string_lossy())));
        assert_eq!(install_line(pi, "/nowhere", &h, "bca", false), pi);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn the_checksum_comes_from_nodejs_org_never_from_the_mirror() {
        // The real options: whatever the mirror, the release list and checksums are nodejs.org's.
        assert_eq!(Source::tarballs(Some("https://mirror.example/node/")), Source { base: "https://mirror.example/node".into() });
        assert_eq!(Source::tarballs(Some("http://mirror.example")), Source::official(), "only an https mirror");
        assert_eq!(Source::tarballs(None), Source::official());
        assert_eq!(Source::official().base, "https://nodejs.org/dist");

        let work = temp("mirror");
        let official = Fixture::start();
        official.release(&work, VERSION, None);
        // The mirror serves a different tarball, with a SHASUMS256.txt that vouches for it.
        let mirror = Fixture::start();
        let tampered = fake_tarball_with(&work, VERSION, |_, dir| {
            fs::write(dir.join("EXTRA"), "not official").unwrap();
            Vec::new()
        });
        mirror.release_of(VERSION, tampered, None);
        let layout = Layout::for_home(work.join("home"));
        let opts = Options { source: Source { base: mirror.base.clone() }, ..official.options() };
        let err = install(&layout, &opts).unwrap_err();
        assert!(matches!(err, Failure::Checksum { .. }), "{err:?}");
        assert!(entries(&layout.root).is_empty());
        let asked: Vec<String> = mirror.hits.lock().unwrap().clone();
        assert_eq!(asked, [format!("/{VERSION}/node-{VERSION}-darwin-arm64.tar.gz")], "only the tarball is asked of the mirror");
        // nodejs.org cannot be reached for the checksum: no install, and the message says why.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = Source { base: format!("http://127.0.0.1:{}", closed.local_addr().unwrap().port()) };
        drop(closed);
        let err = install(&layout, &Options { checksums: gone, ..opts.clone() }).unwrap_err();
        assert!(matches!(err, Failure::Offline(_)), "{err:?}");
        // With nodejs.org's tarball from the mirror, it installs.
        mirror.release(&work, VERSION, None);
        official.release_of(VERSION, mirror.files.lock().unwrap()[&format!("/{VERSION}/node-{VERSION}-darwin-arm64.tar.gz")].clone(), None);
        assert!(install(&layout, &opts).unwrap().changed);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn archive_entries_must_stay_inside_the_release_folder() {
        let stem = "node-v22.1.0-darwin-arm64";
        assert!(entries_inside("node-v22.1.0-darwin-arm64/\nnode-v22.1.0-darwin-arm64/bin/node\n./node-v22.1.0-darwin-arm64/LICENSE\n", stem).is_ok());
        for bad in ["/etc/passwd", "node-v22.1.0-darwin-arm64/../../x", "other/file", "node-v22.1.0-darwin-arm64-evil/x", "../x"] {
            assert!(entries_inside(bad, stem).is_err(), "{bad}");
        }
        // A real archive with something beside the release folder installs nothing.
        let work = temp("escape");
        let fixture = Fixture::start();
        let tarball = fake_tarball_with(&work, VERSION, |work, _| {
            fs::create_dir_all(work.join("beside")).unwrap();
            fs::write(work.join("beside/x"), "x").unwrap();
            vec!["beside".into()]
        });
        fixture.release_of(VERSION, tarball, None);
        let layout = Layout::for_home(work.join("home"));
        let err = install(&layout, &fixture.options()).unwrap_err();
        assert!(matches!(&err, Failure::Other(m) if m.contains("beside")), "{err:?}");
        assert!(entries(&layout.root).is_empty());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn a_staged_node_that_is_a_link_is_never_run() {
        let work = temp("nodelink");
        let marker = work.join("ran");
        let outside = work.join("outside-node");
        fs::write(&outside, format!("#!/bin/sh\ntouch {}\necho {VERSION}\n", marker.display())).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
        let fixture = Fixture::start();
        let tarball = fake_tarball_with(&work, VERSION, |_, dir| {
            fs::remove_file(dir.join("bin/node")).unwrap();
            std::os::unix::fs::symlink(&outside, dir.join("bin/node")).unwrap();
            Vec::new()
        });
        fixture.release_of(VERSION, tarball, None);
        let layout = Layout::for_home(work.join("home"));
        let err = install(&layout, &fixture.options()).unwrap_err();
        assert!(matches!(&err, Failure::Other(m) if m.contains("bin/node")), "{err:?}");
        assert!(!marker.exists(), "the linked program was not run");
        assert!(entries(&layout.root).is_empty());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn every_failure_names_nodejs_org() {
        for f in [Failure::Offline("x".into()), Failure::DiskFull, Failure::Unsupported, Failure::Other("x".into()), Failure::Checksum { file: "f".into(), expected: "a".into(), actual: "b".into() }] {
            assert!(f.message().contains(DOWNLOAD_PAGE), "{f:?}");
            assert!(!f.code().is_empty());
        }
    }
}
