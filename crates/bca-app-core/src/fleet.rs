//! Other machines running BC Agents: finding them on the tailnet, joining one, and reading and opening its
//! conversations. The protocol is `bca-remote`'s (the encrypted channel to a machine's gateway); this module runs
//! that CLI rather than speaking it a second time, so the app, the CLI and agents using `bca remote` agree.
//!
//! Machines are the saved remote computers (`remote::RemoteMac`, `remote-macs.json`). A machine joined over the
//! tailnet is saved with its tailnet address in place of a relay: its gateway answers the same route itself.

use crate::remote::{Credential, RemoteMac};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A computer on the tailnet that runs a BC Agents gateway this one has not joined yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    /// Its name on the tailnet.
    pub name: String,
    pub os: String,
    /// Where its gateway answers: `https://<machine>.<tailnet>.ts.net[:8443]`.
    pub url: String,
}

/// The `tailscale` command: on the PATH, else where the macOS app and the usual packages put it.
fn tailscale() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join("tailscale")).collect::<Vec<_>>()).unwrap_or_default();
    on_path
        .into_iter()
        .chain(["/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", "/usr/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"].map(PathBuf::from))
        .find(|p| p.is_file())
}

/// The online peers of this computer's own Tailscale user, as (name, DNS name, OS), from `tailscale status --json`.
pub fn own_peers(status: &str) -> Vec<(String, String, String)> {
    let Ok(v) = serde_json::from_str::<Value>(status) else { return Vec::new() };
    let me = &v["Self"]["UserID"];
    let mut peers: Vec<_> = v["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter(|p| p["UserID"] == *me && p["Online"] == true)
        .filter_map(|p| {
            let dns = p["DNSName"].as_str()?.trim_end_matches('.').to_string();
            (!dns.is_empty()).then(|| (p["HostName"].as_str().unwrap_or(&dns).to_string(), dns, p["OS"].as_str().unwrap_or_default().to_string()))
        })
        .collect();
    peers.sort();
    peers
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// The address where `dns` runs a BC Agents gateway (443, else 8443), if it does.
fn gateway_url(dns: &str) -> Option<String> {
    let http = agent(Duration::from_secs(3));
    ["", ":8443"].into_iter().map(|port| format!("https://{dns}{port}")).find(|url| {
        http.get(format!("{url}/health"))
            .call()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|mut r| r.body_mut().read_json::<Value>().ok())
            .is_some_and(|v| v.get("api").is_some())
    })
}

/// The tailnet computers of this user that run BC Agents and are not among `saved` yet. Asks each online peer in
/// parallel, a few seconds at most.
pub fn discover(saved: &[RemoteMac]) -> Result<Vec<Peer>, String> {
    let tailscale = tailscale().ok_or("Tailscale is not installed on this computer.")?;
    let out = Command::new(tailscale).args(["status", "--json"]).output().map_err(|e| format!("Cannot run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(format!("tailscale status: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let peers = own_peers(&String::from_utf8_lossy(&out.stdout));
    let known = |dns: &str| saved.iter().any(|m| m.relay.contains(dns));
    let probes: Vec<_> = peers
        .into_iter()
        .filter(|(_, dns, _)| !known(dns))
        .map(|(name, dns, os)| std::thread::spawn(move || gateway_url(&dns).map(|url| Peer { name, os, url })))
        .collect();
    Ok(probes.into_iter().filter_map(|probe| probe.join().ok().flatten()).collect())
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    bca::platform::random_bytes(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Joins the gateway at `url` (a tailnet address `discover` found) as `device_name`: the gateway checks this
/// user's Tailscale login and approves at once. Returns the machine to save.
pub fn join(url: &str, device_name: &str) -> Result<RemoteMac, String> {
    let credential = Credential { id: random_hex(16)?, key: random_hex(32)? };
    let body = serde_json::json!({"id": credential.id, "key": credential.key, "name": device_name});
    let mut response = agent(Duration::from_secs(10))
        .post(format!("{url}/api/fleet/join"))
        .send_json(&body)
        .map_err(|e| format!("Cannot reach {url}: {e}"))?;
    if !response.status().is_success() {
        let message = response.body_mut().read_to_string().unwrap_or_default();
        return Err(format!("{url} refused to add this computer ({}): {message}", response.status()));
    }
    let joined: Value = response.body_mut().read_json().map_err(|e| e.to_string())?;
    let host = joined["host"].as_str().ok_or("The machine sent no host ID.")?.to_string();
    let name = joined["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(url).to_string();
    let mac = RemoteMac { name, relay: url.to_string(), host, credential };
    crate::remote::validate(&mac)?;
    Ok(mac)
}

/// `bca-remote`: beside this app's `bca` (`Contents/Resources/bin`), else where `bca remote` installs it, else the
/// PATH.
pub fn remote_bin() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("../Resources/bin/bca-remote")));
    let installed = bca::platform::home_dir().join(".bca/remote/bin/bca-remote");
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join("bca-remote")).collect::<Vec<_>>()).unwrap_or_default();
    beside.into_iter().chain([installed]).chain(on_path).find(|p| p.is_file())
}

/// The conversations on `mac`, as `bca remote agents --json` lists them (exited ones included).
pub fn agents(home: &Path, remote: &Path, mac: &RemoteMac) -> Result<Vec<Value>, String> {
    let out = Command::new(remote)
        .args(["agents", "--all", "--json", "--mac-id", &mac.host])
        .env("BCA_HOME", home)
        .output()
        .map_err(|e| format!("Cannot run bca-remote: {e}"))?;
    if !out.status.success() {
        let message = String::from_utf8_lossy(&out.stderr);
        return Err(message.trim().trim_start_matches("bca remote: ").to_string());
    }
    serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .ok_or_else(|| "bca-remote sent an unreadable list.".to_string())
}

/// The program and arguments that show `session` of `mac` in a terminal (`bca remote attach`), for a terminal tab.
pub fn attach_command(home: &Path, remote: &Path, mac: &RemoteMac, session: &str) -> (String, Vec<String>) {
    let program = "/usr/bin/env".to_string();
    let args = vec![
        format!("BCA_HOME={}", home.display()),
        remote.display().to_string(),
        "attach".into(),
        "--mac-id".into(),
        mac.host.clone(),
        session.to_string(),
    ];
    (program, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_users_online_peers_with_a_name() {
        let status = r#"{"Self":{"UserID":1},"Peer":{
            "a":{"UserID":1,"Online":true,"DNSName":"pc.tail.ts.net.","HostName":"gaming-pc","OS":"windows"},
            "b":{"UserID":1,"Online":false,"DNSName":"off.tail.ts.net.","HostName":"off","OS":"linux"},
            "c":{"UserID":2,"Online":true,"DNSName":"theirs.tail.ts.net.","HostName":"theirs","OS":"macOS"},
            "d":{"UserID":1,"Online":true,"DNSName":"","HostName":"nameless","OS":"linux"}}}"#;
        assert_eq!(own_peers(status), vec![("gaming-pc".into(), "pc.tail.ts.net".into(), "windows".into())]);
        assert!(own_peers("not json").is_empty());
    }

    #[test]
    fn attach_runs_bca_remote_with_this_home() {
        let mac = RemoteMac {
            name: "PC".into(),
            relay: "https://pc.tail.ts.net".into(),
            host: "0".repeat(32),
            credential: Credential { id: "1".repeat(32), key: "2".repeat(64) },
        };
        let (program, args) = attach_command(Path::new("/h"), Path::new("/b/bca-remote"), &mac, "claude-x");
        assert_eq!(program, "/usr/bin/env");
        assert_eq!(args, ["BCA_HOME=/h", "/b/bca-remote", "attach", "--mac-id", &"0".repeat(32), "claude-x"]);
    }
}
