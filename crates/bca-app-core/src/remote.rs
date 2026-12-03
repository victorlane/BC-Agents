//! Remote access (the Tauri app's `remote.rs` and `remotecontrol.rs`), protocol unchanged.
//!
//! - This computer as a host: the `bca-remote` component shipped beside the app runs `manage` with one JSON action
//!   on stdin and answers its state as JSON on stdout. Credentials only ever travel on stdin, never as arguments.
//! - Other computers this one controls: their pairing records in `<home>/remote-macs.json`, written private.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

// ---- This computer as a host ----------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct RelayState {
    /// "connecting", "online" or "offline".
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub revoked: bool,
    /// For a request waiting for approval: the code the asking device shows (requests made over the tailnet),
    /// and the Tailscale login it came from.
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub login: Option<String>,
    /// Where the device's own gateway answers on the tailnet, when it said so: this computer pairs back there.
    #[serde(default)]
    pub back: Option<String>,
}

/// What `bca-remote manage` reports (`RemoteStatus` in the Tauri app's api.ts).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Status {
    pub available: bool,
    pub running: bool,
    pub managed: bool,
    pub compatible: bool,
    pub autostart: bool,
    pub port: Option<u16>,
    pub relay: Option<String>,
    pub host: Option<String>,
    pub status: Option<RelayState>,
    pub devices: Vec<Device>,
    pub pending: Vec<Device>,
}

impl Status {
    /// No component in this build.
    pub fn unavailable() -> Self {
        Status { compatible: true, ..Default::default() }
    }

    /// The one line the settings show (`statusLabel` in remote.ts).
    pub fn label(&self) -> String {
        if !self.available {
            return "Remote component not installed".into();
        }
        if !self.running {
            return if self.managed { "Service recovering" } else { "Off" }.into();
        }
        if !self.compatible {
            return "Service needs an update".into();
        }
        if self.relay.is_none() {
            return "Relay not set up".into();
        }
        match &self.status {
            Some(s) if s.state == "online" => "Relay connected".into(),
            Some(s) if s.state == "offline" => {
                s.error.clone().unwrap_or_else(|| "Relay offline for now".into())
            }
            _ => "Connecting to relay".into(),
        }
    }

    /// On, or coming back on by itself.
    pub fn active(&self) -> bool {
        self.running || self.managed
    }
}

/// A pairing offer: the address to paste on the controlling device, its QR code (SVG) and when it expires.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Pair {
    pub url: String,
    pub svg: String,
    /// Unix seconds.
    pub expires: f64,
}

/// Where the component and its web files are: `BCA_REMOTE_BIN` / `BCA_REMOTE_WEB`, else `remote/` among the app's
/// resources (`Contents/Resources/remote` in a macOS bundle, beside the executable elsewhere).
pub fn runtime() -> (PathBuf, PathBuf) {
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default();
    let bundled = exe_dir.parent().map(|p| p.join("Resources").join("remote")).filter(|d| cfg!(target_os = "macos") && d.is_dir());
    let directory = bundled.unwrap_or_else(|| exe_dir.join("remote"));
    runtime_from(&directory, std::env::var_os("BCA_REMOTE_BIN"), std::env::var_os("BCA_REMOTE_WEB"))
}

fn runtime_from(directory: &Path, bin: Option<std::ffi::OsString>, web: Option<std::ffi::OsString>) -> (PathBuf, PathBuf) {
    let binary = bin.map(PathBuf::from).unwrap_or_else(|| directory.join(format!("bca-remote{}", std::env::consts::EXE_SUFFIX)));
    let web = web.map(PathBuf::from).unwrap_or_else(|| directory.join("web"));
    (binary, web)
}

/// One `manage` action. Blocks until the component answers.
pub fn run(binary: &Path, web: &Path, action: &Value) -> Result<Value, String> {
    let mut child = bca::platform::command(binary)
        .arg("manage")
        .env("BCA_REMOTE_WEB", web)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the remote component: {e}"))?;
    // Credentials must never become process arguments or shell history.
    let written = child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(&serde_json::to_vec(action).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Could not submit the remote settings: {e}"));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    written?;
    if !output.status.success() {
        return Err(format!("Remote action failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| "The remote component returned an invalid state".into())
}

/// The component of this build, or why there is none.
fn control(action: Value) -> Result<Value, String> {
    let (binary, web) = runtime();
    if !binary.is_file() {
        return Err("This BC Agents build has no remote component; use a package that includes it".into());
    }
    run(&binary, &web, &action)
}

fn status_of(value: Value) -> Result<Status, String> {
    serde_json::from_value(value).map_err(|_| "The remote component returned an invalid state".into())
}

pub fn status() -> Result<Status, String> {
    if !runtime().0.is_file() {
        return Ok(Status::unavailable());
    }
    status_of(control(serde_json::json!({"action": "status"}))?)
}

pub fn start() -> Result<Status, String> {
    status_of(control(serde_json::json!({"action": "start"}))?)
}

pub fn stop() -> Result<Status, String> {
    status_of(control(serde_json::json!({"action": "stop"}))?)
}

pub fn configure(relay: &str, token: &str) -> Result<(), String> {
    control(serde_json::json!({"action": "configure", "relay": relay, "token": token})).map(|_| ())
}

pub fn pair() -> Result<Pair, String> {
    serde_json::from_value(control(serde_json::json!({"action": "pair"}))?)
        .map_err(|_| "The remote component returned an invalid state".into())
}

pub fn approve(id: &str) -> Result<(), String> {
    control(serde_json::json!({"action": "approve", "id": id})).map(|_| ())
}

pub fn deny(id: &str) -> Result<(), String> {
    control(serde_json::json!({"action": "deny", "id": id})).map(|_| ())
}

pub fn revoke(id: &str) -> Result<(), String> {
    control(serde_json::json!({"action": "revoke", "id": id})).map(|_| ())
}

pub fn autostart(enabled: bool) -> Result<Status, String> {
    status_of(control(serde_json::json!({"action": "autostart", "enabled": enabled}))?)
}

// ---- Computers this one controls ------------------------------------------------------------------------------

/// Serializes reads and writes of the pairing file within this process.
#[derive(Default)]
pub struct RemoteMacs(Mutex<()>);

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Credential {
    pub id: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct RemoteMac {
    pub name: String,
    pub relay: String,
    pub host: String,
    pub credential: Credential,
}

pub const MACS_FILE: &str = "remote-macs.json";

fn hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate(mac: &RemoteMac) -> Result<(), String> {
    let url = url::Url::parse(&mac.relay).map_err(|_| "Invalid remote address")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || mac.relay != url.origin().ascii_serialization()
        || mac.name.trim().is_empty()
        || mac.name.chars().count() > 80
        || !hex(&mac.host, 32)
        || !hex(&mac.credential.id, 32)
        || !hex(&mac.credential.key, 64)
    {
        return Err("The remote connection details are invalid; pair again".into());
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Vec<RemoteMac>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read the remote connections: {e}")),
    };
    let macs: Vec<RemoteMac> = serde_json::from_slice(&bytes)
        .map_err(|_| "The remote connection file is damaged; keep it and check it")?;
    for mac in &macs {
        validate(mac)?;
    }
    Ok(macs)
}

/// Whole or not at all, and readable only by this user from the first byte (it holds the pairing keys).
fn write(path: &Path, macs: &[RemoteMac]) -> Result<(), String> {
    let text = serde_json::to_string(macs).map_err(|e| e.to_string())?;
    bca::app_session::write_atomic_private(path, &text)
        .map_err(|e| format!("Could not save the remote connections: {e}"))
}

pub fn save(path: &Path, mac: RemoteMac) -> Result<(), String> {
    validate(&mac)?;
    let mut macs = load(path)?;
    if let Some(current) = macs.iter_mut().find(|m| m.relay == mac.relay && m.host == mac.host) {
        *current = mac;
    } else {
        macs.push(mac);
    }
    write(path, &macs)
}

pub fn forget(path: &Path, relay: &str, host: &str) -> Result<(), String> {
    let mut macs = load(path)?;
    macs.retain(|m| m.relay != relay || m.host != host);
    write(path, &macs)
}

impl RemoteMacs {
    pub fn load(&self, home: &Path) -> Result<Vec<RemoteMac>, String> {
        let _guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        load(&home.join(MACS_FILE))
    }

    pub fn save(&self, home: &Path, mac: RemoteMac) -> Result<(), String> {
        let _guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        save(&home.join(MACS_FILE), mac)
    }

    pub fn forget(&self, home: &Path, relay: &str, host: &str) -> Result<(), String> {
        let _guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        forget(&home.join(MACS_FILE), relay, host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac() -> RemoteMac {
        RemoteMac {
            name: "California Mac".into(),
            relay: "https://relay.example".into(),
            host: "1".repeat(32),
            credential: Credential { id: "2".repeat(32), key: "3".repeat(64) },
        }
    }

    #[test]
    fn saves_credentials_and_forgets_only_the_selected_host() {
        let folder = std::env::temp_dir().join(format!("bca-core-remote-store-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(MACS_FILE);
        assert!(load(&path).unwrap().is_empty());
        save(&path, mac()).unwrap();
        let mut second = mac();
        second.host = "4".repeat(32);
        save(&path, second).unwrap();
        let mut renamed = mac();
        renamed.name = "US Mac".into();
        save(&path, renamed).unwrap();
        assert_eq!(load(&path).unwrap().len(), 2);
        assert_eq!(load(&path).unwrap()[0].name, "US Mac");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        forget(&path, "https://relay.example", &"1".repeat(32)).unwrap();
        assert_eq!(load(&path).unwrap()[0].host, "4".repeat(32));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn rejects_invalid_connections_and_does_not_overwrite_corrupt_storage() {
        let mut bad = mac();
        bad.relay = "http://public.example".into();
        assert!(validate(&bad).is_err());
        bad = mac();
        bad.credential.key = "bad-key".into();
        assert!(validate(&bad).is_err());
        bad = mac();
        bad.relay = "https://relay.example/path#secret".into();
        assert!(validate(&bad).is_err());
        let mut local = mac();
        local.relay = "http://localhost:8080".into();
        assert!(validate(&local).is_ok());
        let path = std::env::temp_dir().join(format!("bca-core-remote-corrupt-{}.json", std::process::id()));
        std::fs::write(&path, b"broken").unwrap();
        assert!(save(&path, mac()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn status_reads_the_components_answer_and_labels_it() {
        let s: Status = serde_json::from_value(serde_json::json!({
            "available": true, "running": true, "managed": true, "compatible": true, "autostart": false,
            "port": 4100, "relay": "https://r.example", "host": "h",
            "status": {"state": "online", "error": null},
            "devices": [{"id": "d1", "name": "Phone", "revoked": false}],
            "pending": [{"id": "p1", "name": "Tablet"}]
        }))
        .unwrap();
        assert_eq!(s.label(), "Relay connected");
        assert_eq!(s.pending[0].name, "Tablet");
        assert!(s.active());
        assert_eq!(Status::unavailable().label(), "Remote component not installed");
        let off = Status { available: true, compatible: true, ..Default::default() };
        assert_eq!(off.label(), "Off");
        let offline = Status { status: Some(RelayState { state: "offline".into(), error: Some("dns".into()) }), relay: Some("x".into()), ..s };
        assert_eq!(offline.label(), "dns");
    }

    #[test]
    fn the_component_is_found_beside_the_app_unless_overridden() {
        let dir = Path::new("app").join("remote");
        let (bin, web) = runtime_from(&dir, None, None);
        assert_eq!(bin, dir.join(format!("bca-remote{}", std::env::consts::EXE_SUFFIX)));
        assert_eq!(web, dir.join("web"));
        let (bin, web) = runtime_from(&dir, Some("x/bin".into()), Some("x/web".into()));
        assert_eq!((bin, web), (PathBuf::from("x/bin"), PathBuf::from("x/web")));
    }

    #[cfg(unix)]
    #[test]
    fn run_sends_credentials_on_stdin_and_reports_failures() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!("bca-core-remote-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let binary = directory.join("sidecar.sh");
        std::fs::write(&binary, "#!/bin/sh\n[ \"$1\" = manage ] || exit 3\nin=$(cat)\ncase \"$in\" in *fail*) echo 'fixture failed' >&2; exit 7;; esac\ncase \"$in\" in *fixture-secret*) echo '{\"received\":true}';; *) echo '{\"received\":false}';; esac\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let web = directory.join("web");
        let result = run(&binary, &web, &serde_json::json!({"action": "configure", "token": "fixture-secret"})).unwrap();
        assert_eq!(result["received"], true);
        assert!(run(&binary, &web, &serde_json::json!({"action": "fail"})).unwrap_err().contains("fixture failed"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
