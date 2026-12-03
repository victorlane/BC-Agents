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
    /// The name its gateway gives (the computer's name, as join requests carry it), when it gives one.
    pub machine: Option<String>,
}

/// The `tailscale` command (`bca::platform::tailscale_bin`: also `tailscale.exe` and the Windows install folder).
fn tailscale() -> Option<PathBuf> {
    bca::platform::tailscale_bin()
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

/// The address where `dns` runs a BC Agents gateway (443, else 8443), if it does. Generous: Tailscale fetches a
/// machine's HTTPS certificate on the first visit, which can take several seconds.
fn gateway_url(dns: &str) -> Option<(String, Option<String>)> {
    let http = agent(Duration::from_secs(10));
    ["", ":8443"].into_iter().map(|port| format!("https://{dns}{port}")).find_map(|url| {
        let health = http
            .get(format!("{url}/health"))
            .call()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|mut r| r.body_mut().read_json::<Value>().ok())
            .filter(|v| v.get("api").is_some())?;
        Some((url, health["name"].as_str().map(str::to_string)))
    })
}

/// The tailnet computers of this user that run BC Agents and are not among `saved` yet. Asks each online peer in
/// parallel, a few seconds at most.
pub fn discover(saved: &[RemoteMac]) -> Result<Vec<Peer>, String> {
    let tailscale = tailscale().ok_or("Tailscale is not installed on this computer.")?;
    let out = bca::platform::command(tailscale).args(["status", "--json"]).output().map_err(|e| format!("Cannot run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(format!("tailscale status: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let peers = own_peers(&String::from_utf8_lossy(&out.stdout));
    let known = |dns: &str| saved.iter().any(|m| m.relay.contains(dns));
    let probes: Vec<_> = peers
        .into_iter()
        .filter(|(_, dns, _)| !known(dns))
        .map(|(name, dns, os)| std::thread::spawn(move || gateway_url(&dns).map(|(url, machine)| Peer { name, os, url, machine })))
        .collect();
    Ok(probes.into_iter().filter_map(|probe| probe.join().ok().flatten()).collect())
}

/// Starts this computer's gateway when tailnet access is on and it is not running.
pub fn keep_tailnet_gateway(home: &Path) {
    let Some(remote) = remote_bin() else { return };
    let on = exposure(home, &remote).is_ok_and(|said| said.contains("https://"));
    if on && crate::remote::status().is_ok_and(|s| s.available && !s.active()) {
        if let Err(e) = crate::remote::start() {
            eprintln!("bca-app: tailnet access is on but its gateway did not start: {e}");
        }
    }
}

/// This computer's own tailnet address, from `bca remote expose`, while tailnet access is on.
pub fn own_url(home: &Path, remote: &Path) -> Option<String> {
    let said = exposure(home, remote).ok()?;
    said.split_whitespace().find(|w| w.starts_with("https://")).map(|w| w.trim_end_matches(['.', ',', ')']).to_string())
}

/// After an update, a gateway an older build started still runs the old binary (the installer replaced its file
/// under it): restart it once, so tailnet access answers with this build's gateway. `gateway-build` in the app's home
/// records which build last started or checked it.
fn renew_gateway(home: &Path) {
    let marker = home.join("gateway-build");
    let build = crate::update::build().to_string();
    if std::fs::read_to_string(&marker).is_ok_and(|b| b.trim() == build) {
        return;
    }
    if crate::remote::status().is_ok_and(|s| s.available && s.active()) {
        let _ = crate::remote::stop();
        if let Err(e) = crate::remote::start() {
            eprintln!("bca-app: restarting the gateway after an update: {e}");
            return;
        }
    }
    let _ = std::fs::write(&marker, build);
}

/// How often pairing is made two-way and tailnet access's gateway is kept running.
const MUTUAL_EVERY: Duration = Duration::from_secs(20);

/// Pairing works both ways, in a thread of its own: a device this computer approved over the tailnet is asked to let
/// this computer in too, and a request from a machine this computer already joined is approved without a person
/// (both run under the same Tailscale login, which the gateway checks before any request gets this far, and a
/// person approved the first direction with a matching code). Also keeps tailnet access's gateway running.
/// Removing a machine on the Machines page removes both directions, so nothing here pairs it again.
pub fn spawn_mutual(home: PathBuf, macs: std::sync::Arc<crate::remote::RemoteMacs>) {
    std::thread::Builder::new()
        .name("bca fleet mutual".into())
        .spawn(move || {
            let mut asking: Vec<(String, JoinRequest)> = Vec::new();
            // Devices whose machine turned this computer down: not asked again while the app runs.
            let mut refused: Vec<String> = Vec::new();
            renew_gateway(&home);
            loop {
                keep_tailnet_gateway(&home);
                if let (Some(remote), Ok(status)) = (remote_bin(), crate::remote::status()) {
                    if status.active() {
                        mutual_round(&home, &remote, &macs, &status, &mut asking, &mut refused);
                    }
                }
                std::thread::sleep(MUTUAL_EVERY);
            }
        })
        .ok();
}

/// Whether two computer names are the same one (case, and a typographic apostrophe, aside).
pub fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().replace('\u{2019}', "'").to_lowercase();
    norm(a) == norm(b)
}

fn mutual_round(home: &Path, remote: &Path, macs: &crate::remote::RemoteMacs, status: &crate::remote::Status, asking: &mut Vec<(String, JoinRequest)>, refused: &mut Vec<String>) {
    let saved = macs.load(home).unwrap_or_default();
    // A machine this computer joined asks back: approve it.
    for p in &status.pending {
        let from_saved = saved.iter().any(|m| p.back.as_deref().is_some_and(|b| b == m.relay) || same_name(&p.name, &m.name));
        if p.code.is_some() && p.login.is_some() && from_saved {
            if let Err(e) = crate::remote::approve(&p.id) {
                eprintln!("bca-app: approving {} back: {e}", p.name);
            }
        }
    }
    // Requests sent back earlier: save the machine once approved, drop the ones that are over.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    asking.retain(|(id, request)| match join_state(request) {
        _ if request.expires != 0 && request.expires < now => false,
        Ok(JoinOutcome::Waiting) | Err(_) => true,
        Ok(JoinOutcome::Joined(mac)) => {
            if let Err(e) = macs.save(home, mac) {
                eprintln!("bca-app: saving {}: {e}", request.name);
            }
            false
        }
        Ok(JoinOutcome::Denied) => {
            refused.push(id.clone());
            false
        }
        Ok(JoinOutcome::Lapsed) => false,
    });
    // Devices approved here that this computer cannot reach yet: ask to join them.
    let missing: Vec<_> = status
        .devices
        .iter()
        .filter(|d| !d.revoked && !refused.contains(&d.id) && !asking.iter().any(|(id, _)| *id == d.id))
        .filter(|d| !saved.iter().any(|m| d.back.as_deref().is_some_and(|b| b == m.relay) || same_name(&d.name, &m.name)))
        .collect();
    if missing.is_empty() {
        return;
    }
    let Some(back) = own_url(home, remote) else { return };
    let peers = discover(&saved).unwrap_or_default();
    let name = this_computer_name();
    for d in missing {
        let url = d.back.clone().or_else(|| peers.iter().find(|p| p.machine.as_deref().is_some_and(|m| same_name(m, &d.name))).map(|p| p.url.clone()));
        let Some(url) = url else { continue };
        match request_join(&url, &name, Some(&back)) {
            Ok(request) => asking.push((d.id.clone(), request)),
            Err(e) => eprintln!("bca-app: pairing back with {}: {e}", d.name),
        }
    }
}

/// This computer's name as people know it, for a machine's list of approved devices.
pub fn this_computer_name() -> String {
    bca::platform::computer_name().unwrap_or_else(|| "BC Agents".into())
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    bca::platform::random_bytes(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// A request to join a machine, waiting for a person to approve it there (or from a device approved earlier).
#[derive(Clone, Debug, PartialEq)]
pub struct JoinRequest {
    pub url: String,
    /// The machine's name, as it gave it.
    pub name: String,
    pub host: String,
    /// The code both screens show, `123-456`.
    pub code: String,
    /// When the request lapses, seconds since the Unix epoch.
    pub expires: u64,
    credential: Credential,
}

/// Where a join request stands.
#[derive(Clone, Debug, PartialEq)]
pub enum JoinOutcome {
    Waiting,
    /// Approved: the machine to save.
    Joined(RemoteMac),
    Denied,
    /// Expired, or the machine no longer knows it.
    Lapsed,
}

/// Asks the gateway at `url` (a tailnet address `discover` found) to let this computer in as `device_name`. Nothing
/// is granted yet: someone approves it on that machine, or from a device it approved before.
/// `back` is this computer's own tailnet address, so the machine can pair back once it approves.
pub fn request_join(url: &str, device_name: &str, back: Option<&str>) -> Result<JoinRequest, String> {
    let credential = Credential { id: random_hex(16)?, key: random_hex(32)? };
    let body = serde_json::json!({"id": credential.id, "key": credential.key, "name": device_name, "back": back});
    let mut response = agent(Duration::from_secs(10))
        .post(format!("{url}/api/fleet/join"))
        .send_json(&body)
        .map_err(|e| format!("Cannot reach {url}: {e}"))?;
    if !response.status().is_success() {
        let message = response.body_mut().read_to_string().unwrap_or_default();
        return Err(format!("{url} did not take the request ({}): {message}", response.status()));
    }
    let asked: Value = response.body_mut().read_json().map_err(|e| e.to_string())?;
    let field = |key: &str| asked[key].as_str().map(str::to_string).ok_or_else(|| format!("The machine's answer has no {key}."));
    let host = field("host")?;
    let code = field("code")?;
    if code != request_code(&host, &credential.key) {
        return Err("The machine's code does not match this request; not continuing.".into());
    }
    Ok(JoinRequest { url: url.to_string(), name: field("name").unwrap_or_else(|_| url.to_string()), host, code, expires: asked["expires"].as_u64().unwrap_or(0), credential })
}

/// The code for a request of the device with `device_key` to the machine `host`; the same rule as the gateway's
/// (`pairing::request_code`), so this screen shows what the machine shows without trusting its word for it.
pub fn request_code(host: &str, device_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("bca-join-v1/{host}/{device_key}").as_bytes());
    let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03}-{:03}", n / 1000, n % 1000)
}

/// Asks the machine where `request` stands.
pub fn join_state(request: &JoinRequest) -> Result<JoinOutcome, String> {
    let mut response = agent(Duration::from_secs(10))
        .get(format!("{}/api/fleet/join/{}", request.url, request.credential.id))
        .call()
        .map_err(|e| format!("Cannot reach {}: {e}", request.url))?;
    let state: Value = response.body_mut().read_json().map_err(|e| e.to_string())?;
    Ok(match state["state"].as_str() {
        Some("pending") => JoinOutcome::Waiting,
        Some("approved") => {
            let mac = RemoteMac { name: request.name.clone(), relay: request.url.clone(), host: request.host.clone(), credential: request.credential.clone() };
            crate::remote::validate(&mac)?;
            JoinOutcome::Joined(mac)
        }
        Some("denied") => JoinOutcome::Denied,
        _ => JoinOutcome::Lapsed,
    })
}

/// `bca-remote`: the one shipped with this app (`remote::runtime`, as Remote Access uses), else where `bca remote`
/// installs it, else the PATH.
pub fn remote_bin() -> Option<PathBuf> {
    let beside = Some(crate::remote::runtime().0);
    let file = format!("bca-remote{}", std::env::consts::EXE_SUFFIX);
    let installed = bca::platform::home_dir().join(".bca/remote/bin").join(&file);
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(&file)).collect::<Vec<_>>()).unwrap_or_default();
    beside.into_iter().chain([installed]).chain(on_path).find(|p| p.is_file())
}

/// The conversations on `mac`, as `bca remote agents --json` lists them (exited ones included).
pub fn agents(home: &Path, remote: &Path, mac: &RemoteMac) -> Result<Vec<Value>, String> {
    let out = bca::platform::command(remote)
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

/// Runs `bca-remote <args…>` with this app's home and returns what it printed, or its error.
fn remote_cli(home: &Path, remote: &Path, args: &[&str]) -> Result<String, String> {
    let out = bca::platform::command(remote).args(args).env("BCA_HOME", home).output().map_err(|e| format!("Cannot run bca-remote: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("bca remote: ").to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The requests to join `mac` that wait for a person, each with its id, name, code and login: this computer, already
/// approved there, may approve or deny them.
pub fn requests(home: &Path, remote: &Path, mac: &RemoteMac) -> Result<Vec<Value>, String> {
    let text = remote_cli(home, remote, &["requests", "--json", "--mac-id", &mac.host])?;
    serde_json::from_str::<Value>(&text).ok().and_then(|v| v.as_array().cloned()).ok_or_else(|| "bca-remote sent an unreadable list.".to_string())
}

/// Approves (`allow`) or turns down a request to join `mac`.
pub fn answer_request(home: &Path, remote: &Path, mac: &RemoteMac, request: &str, allow: bool) -> Result<(), String> {
    remote_cli(home, remote, &[if allow { "allow" } else { "refuse" }, "--mac-id", &mac.host, request]).map(|_| ())
}

/// Who can reach this computer's gateway, as `bca remote expose` reports it.
pub fn exposure(home: &Path, remote: &Path) -> Result<String, String> {
    remote_cli(home, remote, &["expose"])
}

/// Sets who can reach this computer's gateway: `tailnet`, `lan` or `off` (`bca remote expose`).
pub fn expose(home: &Path, remote: &Path, mode: &str) -> Result<String, String> {
    remote_cli(home, remote, &["expose", mode])
}

/// Pairs with the machine of a relay pairing address (`bca remote pair-with`): blocks until a person approves it
/// there (up to the address's ten minutes) and the machine is saved as `name`.
pub fn pair_with(home: &Path, remote: &Path, address: &str, name: &str) -> Result<String, String> {
    remote_cli(home, remote, &["pair-with", address.trim(), name.trim()])
}

/// What `mac` can start: its projects (each with its path, name and git origin) and its agents (kind, name, and
/// whether installed), as `bca remote projects --json` reports them.
pub fn remote_projects(home: &Path, remote: &Path, mac: &RemoteMac) -> Result<Value, String> {
    let text = remote_cli(home, remote, &["projects", "--json", "--mac-id", &mac.host])?;
    serde_json::from_str(&text).map_err(|_| "bca-remote sent an unreadable catalog.".to_string())
}

/// The path on `mac` of its checkout of the repository `origin`, from `remote_projects`' catalog.
pub fn machine_project(catalog: &Value, origin: &str) -> Option<String> {
    let wanted = normalize_origin(origin);
    catalog["projects"].as_array()?.iter().find_map(|p| {
        (p["origin"].as_str().map(normalize_origin).as_deref() == Some(wanted.as_str())).then(|| p["path"].as_str().map(str::to_string)).flatten()
    })
}

/// The folder on `mac` for the project in `local`: its own checkout of the same repository, else one cloned or
/// copied there now (`bca-remote provision`), so a conversation can start there whatever that machine had.
pub fn provision(home: &Path, remote: &Path, mac: &RemoteMac, local: &Path) -> Result<String, String> {
    remote_cli(home, remote, &["provision", &local.to_string_lossy(), "--mac-id", &mac.host])
}

/// Starts a `kind` conversation (claude or codex) in `project` (a path from the catalog) on `mac`; returns its name
/// there.
pub fn start_on(home: &Path, remote: &Path, mac: &RemoteMac, project: &str, kind: &str) -> Result<String, String> {
    remote_cli(home, remote, &["new", "--mac-id", &mac.host, project, kind])
}

/// Sends `text` to conversation `name` on `mac`, as typed into it (`bca-remote tell`).
pub fn tell_on(home: &Path, remote: &Path, mac: &RemoteMac, name: &str, text: &str) -> Result<String, String> {
    remote_cli(home, remote, &["tell", "--mac-id", &mac.host, name, text])
}

/// Where checkpoints pulled from other machines are kept: `<home>/fleet/checkpoints/<host>/<conversation>/`.
pub fn checkpoints_dir(home: &Path) -> PathBuf {
    home.join("fleet").join("checkpoints")
}

/// Copies `mac`'s newer checkpoints into this computer's folder for it.
pub fn pull_checkpoints(home: &Path, remote: &Path, mac: &RemoteMac) -> Result<String, String> {
    let into = checkpoints_dir(home).join(&mac.host);
    std::fs::create_dir_all(&into).map_err(|e| e.to_string())?;
    remote_cli(home, remote, &["checkpoint-pull", &into.to_string_lossy(), "--mac-id", &mac.host])
}

/// How often the machines' checkpoints are pulled, matching how often they are taken.
const SYNC_EVERY: Duration = Duration::from_secs(120);

/// Pulls every joined machine's checkpoints now and then every two minutes, in a thread of its own, so they are here
/// when a machine goes away. A machine that does not answer is skipped until the next round.
pub fn spawn_sync(home: PathBuf) {
    std::thread::Builder::new()
        .name("bca fleet sync".into())
        .spawn(move || loop {
            if let (Some(remote), Ok(macs)) = (remote_bin(), crate::remote::load(&home.join(crate::remote::MACS_FILE))) {
                for mac in &macs {
                    let _ = pull_checkpoints(&home, &remote, mac);
                }
            }
            std::thread::sleep(SYNC_EVERY);
        })
        .ok();
}

/// A conversation that can continue on this computer: its machine and its newest checkpoint here.
#[derive(Clone, Debug)]
pub struct Resumable {
    pub host: String,
    pub machine: String,
    pub meta: bca::checkpoint::Meta,
    pub dir: PathBuf,
}

/// The pulled checkpoints, newest first, with their machine's name.
pub fn resumable(home: &Path) -> Vec<Resumable> {
    let names: std::collections::HashMap<String, String> =
        crate::remote::load(&home.join(crate::remote::MACS_FILE)).unwrap_or_default().into_iter().map(|m| (m.host, m.name)).collect();
    let mut found: Vec<Resumable> = std::fs::read_dir(checkpoints_dir(home))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|host| {
            let host_id = host.file_name().to_string_lossy().into_owned();
            std::fs::read_dir(host.path()).into_iter().flatten().flatten().map(move |c| (host_id.clone(), c.path()))
        })
        .filter_map(|(host, dir)| {
            let meta = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).ok()?).ok()?;
            Some(Resumable { machine: names.get(&host).cloned().unwrap_or_else(|| host.clone()), host, meta, dir })
        })
        .collect();
    found.sort_by(|a, b| b.meta.created.cmp(&a.meta.created));
    found
}

/// `origin` as one string per repository: scheme, user, `.git` and the `:`/`/` difference of SSH and HTTPS left out.
pub fn normalize_origin(origin: &str) -> String {
    let s = origin.trim().trim_end_matches('/').trim_end_matches(".git");
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    let s = s.split_once('@').map_or(s, |(_, rest)| rest);
    s.replacen(':', "/", 1).to_lowercase()
}

/// A checkout of `origin` on this computer, among the projects BC Agents knows (`tasks.json`).
pub fn local_checkout(home: &Path, origin: &str) -> Option<PathBuf> {
    let wanted = normalize_origin(origin);
    let tasks: Value = serde_json::from_slice(&std::fs::read(home.join("tasks.json")).ok()?).ok()?;
    let projects: std::collections::BTreeSet<String> =
        tasks["tasks"].as_array()?.iter().filter_map(|t| t["project"].as_str().map(str::to_string)).collect();
    projects.into_iter().map(PathBuf::from).find(|project| {
        Command::new("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(project)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .is_some_and(|o| normalize_origin(&String::from_utf8_lossy(&o.stdout)) == wanted)
    })
}

/// The words that make `kind` reopen the conversation `session` (Claude's `--resume <id>`, Codex's `resume <id>`).
pub fn resume_words(kind: bca::agent::Kind, session: &str) -> Vec<String> {
    match kind {
        bca::agent::Kind::Codex => vec!["resume".into(), session.into()],
        _ => bca::agents_spec::of_kind(kind).map(|spec| bca::agents_spec::fill(spec.resume_by_id, "id", session)).unwrap_or_default(),
    }
}

/// The program and arguments that show `session` of `mac` in a terminal (`bca remote attach`), for a terminal tab.
pub fn attach_command(home: &Path, remote: &Path, mac: &RemoteMac, session: &str) -> (String, Vec<String>, Vec<(String, String)>) {
    // The environment goes on the command itself (no `/usr/bin/env`), so the same works on Windows.
    let args = vec!["attach".into(), "--mac-id".into(), mac.host.clone(), session.to_string()];
    (remote.display().to_string(), args, vec![("BCA_HOME".into(), home.display().to_string())])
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
    fn one_repository_has_one_origin_whatever_the_url() {
        let ssh = normalize_origin("git@github.com:victorlane/BC-Agents.git");
        assert_eq!(ssh, "github.com/victorlane/bc-agents");
        assert_eq!(normalize_origin("https://github.com/victorlane/BC-Agents"), ssh);
        assert_eq!(normalize_origin("ssh://git@github.com/victorlane/BC-Agents.git/"), ssh);
        assert_ne!(normalize_origin("git@github.com:victorlane/other.git"), ssh);
    }

    #[test]
    fn a_machine_s_checkout_is_found_by_origin() {
        let catalog = serde_json::json!({"projects": [
            {"path": "/home/v/other", "name": "other", "origin": "git@github.com:v/other.git"},
            {"path": "C:/dev/BC-Agents", "name": "BC-Agents", "origin": "https://github.com/victorlane/BC-Agents"},
            {"path": "/tmp/plain", "name": "plain"}
        ]});
        assert_eq!(machine_project(&catalog, "git@github.com:victorlane/BC-Agents.git").as_deref(), Some("C:/dev/BC-Agents"));
        assert_eq!(machine_project(&catalog, "git@github.com:v/missing.git"), None);
    }

    #[test]
    fn resuming_names_the_conversation() {
        assert_eq!(resume_words(bca::agent::Kind::Claude, "s-1"), ["--resume", "s-1"]);
        assert_eq!(resume_words(bca::agent::Kind::Codex, "s-1"), ["resume", "s-1"]);
    }

    #[test]
    fn codes_match_the_gateway_s() {
        // Same input and output as remote/src/pairing.rs `request_code`.
        let code = request_code("h", "k1");
        assert_eq!(code, request_code("h", "k1"));
        assert_ne!(code, request_code("h", "k2"));
        assert!(code.len() == 7 && code.as_bytes()[3] == b'-');
    }

    #[test]
    fn attach_runs_bca_remote_with_this_home() {
        let mac = RemoteMac {
            name: "PC".into(),
            relay: "https://pc.tail.ts.net".into(),
            host: "0".repeat(32),
            credential: Credential { id: "1".repeat(32), key: "2".repeat(64) },
        };
        let (program, args, env) = attach_command(Path::new("/h"), Path::new("/b/bca-remote"), &mac, "claude-x");
        assert_eq!(program, Path::new("/b/bca-remote").display().to_string());
        assert_eq!(args, ["attach", "--mac-id", &"0".repeat(32), "claude-x"]);
        assert_eq!(env, [("BCA_HOME".to_string(), Path::new("/h").display().to_string())]);
    }
}
