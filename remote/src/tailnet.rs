//! How this computer's gateway is reached from other devices: not at all, over the tailnet, or on the local network.
//! One mode at a time (`exposure.json` in the gateway's home); the tailnet and the local network are never both on.
//!
//! - **Tailnet:** Tailscale Serve publishes `https://<machine>.<tailnet>.ts.net` (port 443, or 8443 when 443 already
//!   serves something else) and proxies it to a Unix socket in the gateway's home that only this user can open. Serve
//!   adds the visitor's Tailscale login to each request; the gateway admits only the logins in `owners` (the account
//!   that turned it on, unless more are added), and lets them in without the access code. The loopback port stays
//!   bound to 127.0.0.1 and never trusts Tailscale's headers: a local program could set them there, not on the socket.
//!   On Windows, Serve cannot proxy to a Unix socket, so the gateway opens a second listener on 127.0.0.1 (its port
//!   saved here as `proxy_port`) and Serve proxies to `http://127.0.0.1:<proxy_port>/<proxy_secret>`. That listener
//!   trusts Tailscale's headers only on requests whose path starts with the secret, which lives in this owner-only
//!   file: a local program can reach the port but cannot know the path, as it cannot open the socket on a Mac.
//! - **Local network:** the port is bound to every interface and the access code is needed, as before.
//! - **Off:** loopback only.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    Tailnet,
    Lan,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exposure {
    #[serde(default)]
    pub mode: Mode,
    /// The HTTPS port Serve publishes on, while the mode is `Tailnet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_port: Option<u16>,
    /// Tailscale logins let in over the tailnet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
    /// This machine's tailnet name (`macbook-pro.tail549be4.ts.net`), saved when the mode was turned on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    /// Windows: the loopback port Serve proxies to (see the module docs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_port: Option<u16>,
    /// Windows: the path prefix only Serve knows (see the module docs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_secret: Option<String>,
}

impl Exposure {
    /// The address other devices use, while the mode is `Tailnet`.
    pub fn url(&self) -> Option<String> {
        if self.mode != Mode::Tailnet {
            return None;
        }
        let name = self.dns_name.as_deref()?;
        Some(match self.https_port {
            Some(443) | None => format!("https://{name}"),
            Some(port) => format!("https://{name}:{port}"),
        })
    }

    /// Whether a request that came through Serve with this login may come in.
    pub fn admits(&self, login: &str) -> bool {
        self.mode == Mode::Tailnet && !login.is_empty() && self.owners.iter().any(|o| o.eq_ignore_ascii_case(login))
    }
}

fn path(home: &Path) -> PathBuf {
    home.join("exposure.json")
}

/// The Unix socket Serve proxies to.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join("tailnet.sock")
}

pub fn load(home: &Path) -> Exposure {
    std::fs::read(path(home)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(home: &Path, exposure: &Exposure) -> crate::Result<()> {
    crate::private_dir(home)?;
    crate::private_write(&path(home), &serde_json::to_vec_pretty(exposure).map_err(|e| e.to_string())?)
}

/// The `tailscale` command: on the PATH, else where the macOS app, the usual packages and the Windows installer put it.
pub fn tailscale() -> Option<PathBuf> {
    let exe = format!("tailscale{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(&exe)).collect::<Vec<_>>()).unwrap_or_default();
    let program_files = ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join("Tailscale").join("tailscale.exe"))
        .collect::<Vec<_>>();
    on_path
        .into_iter()
        .chain(
            ["/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", "/usr/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]
                .map(PathBuf::from),
        )
        .chain(program_files)
        .find(|p| p.is_file())
}

/// What Serve proxies to: the Unix socket, or on Windows the loopback port with its secret path.
pub fn target(exposure: &Exposure, socket: &Path) -> String {
    match (exposure.proxy_port, exposure.proxy_secret.as_deref()) {
        (Some(port), Some(secret)) => format!("http://127.0.0.1:{port}/{secret}"),
        _ => format!("unix:{}", socket.display()),
    }
}

/// Windows: a free loopback port and a fresh secret for Serve's target, kept while the mode stays on.
fn proxy_for(old: &Exposure) -> crate::Result<(Option<u16>, Option<String>)> {
    if !cfg!(windows) {
        return Ok((None, None));
    }
    if old.mode == Mode::Tailnet && old.proxy_port.is_some() && old.proxy_secret.is_some() {
        return Ok((old.proxy_port, old.proxy_secret.clone()));
    }
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|e| format!("No free local port: {e}"))?.port();
    let mut bytes = [0u8; 24];
    bca::platform::random_bytes(&mut bytes).map_err(|e| e.to_string())?;
    let secret: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok((Some(port), Some(secret)))
}

fn run(tailscale: &Path, args: &[&str]) -> crate::Result<String> {
    let out = Command::new(tailscale).args(args).output().map_err(|e| format!("Cannot run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(format!("tailscale {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What `tailscale status --json` says about this machine.
#[derive(Debug, PartialEq, Eq)]
pub struct Me {
    pub dns_name: String,
    pub login: String,
    /// HTTPS certificates are enabled for the tailnet (Serve needs them).
    pub https: bool,
}

/// Reads this machine's tailnet name and login from `tailscale status --json`.
pub fn parse_status(json: &str) -> crate::Result<Me> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if v["BackendState"] != "Running" {
        return Err("Tailscale is not connected: sign in and connect it first.".into());
    }
    let me = &v["Self"];
    let dns_name = me["DNSName"].as_str().unwrap_or_default().trim_end_matches('.').to_string();
    if dns_name.is_empty() {
        return Err("This computer has no tailnet name: turn on MagicDNS in the Tailscale admin console.".into());
    }
    let login = v["User"][me["UserID"].to_string()]["LoginName"].as_str().unwrap_or_default().to_string();
    let https = v["CertDomains"].as_array().is_some_and(|d| d.iter().any(|d| d.as_str() == Some(dns_name.as_str())));
    Ok(Me { dns_name, login, https })
}

/// The HTTPS port to publish on: 443 unless Serve already uses it for something that is not this gateway.
pub fn pick_port(serve_status: &str, ours: &str) -> u16 {
    let v: serde_json::Value = serde_json::from_str(serve_status).unwrap_or_default();
    let taken = |port: u16| {
        v["Web"].as_object().is_some_and(|web| {
            web.iter().any(|(host, handlers)| {
                host.ends_with(&format!(":{port}")) && !handlers.to_string().contains(ours)
            })
        }) || v["TCP"].get(port.to_string()).is_some()
    };
    if taken(443) { 8443 } else { 443 }
}

/// Switches to `mode`: publishes or withdraws the tailnet address first, then saves the mode. The gateway reads
/// the mode when it starts; `main` restarts a running one.
pub fn set(home: &Path, mode: Mode) -> crate::Result<Exposure> {
    let old = load(home);
    let socket = socket_path(home);
    if old.mode == Mode::Tailnet && mode != Mode::Tailnet {
        withdraw(&old, &socket)?;
    }
    let exposure = match mode {
        Mode::Tailnet => {
            let tailscale = tailscale().ok_or("The tailscale command was not found: install Tailscale first.")?;
            let me = parse_status(&run(&tailscale, &["status", "--json"])?)?;
            if !me.https {
                return Err("HTTPS certificates are off for this tailnet: turn on HTTPS Certificates on the DNS page of the Tailscale admin console.".into());
            }
            let (proxy_port, proxy_secret) = proxy_for(&old)?;
            let draft = Exposure { proxy_port, proxy_secret: proxy_secret.clone(), ..Exposure::default() };
            let to = target(&draft, &socket);
            let port = old.https_port.filter(|_| old.mode == Mode::Tailnet).unwrap_or_else(|| {
                pick_port(&run(&tailscale, &["serve", "status", "--json"]).unwrap_or_default(), &to)
            });
            run(&tailscale, &["serve", "--bg", &format!("--https={port}"), &to])?;
            let mut owners = old.owners.clone();
            if !owners.iter().any(|o| o.eq_ignore_ascii_case(&me.login)) {
                owners.push(me.login);
            }
            Exposure { mode, https_port: Some(port), owners, dns_name: Some(me.dns_name), proxy_port, proxy_secret }
        }
        Mode::Lan | Mode::Off => Exposure { mode, https_port: None, proxy_port: None, proxy_secret: None, ..old },
    };
    save(home, &exposure)?;
    Ok(exposure)
}

/// Takes the tailnet address down.
fn withdraw(old: &Exposure, socket: &Path) -> crate::Result<()> {
    let tailscale = tailscale().ok_or("The tailscale command was not found.")?;
    let port = old.https_port.unwrap_or(443);
    // `off` names the same target, so another service Serve publishes is left alone.
    run(&tailscale, &["serve", &format!("--https={port}"), &target(old, socket), "off"]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_targets_the_socket_or_the_loopback_port_with_its_secret() {
        let socket = Path::new("/h/tailnet.sock");
        assert_eq!(target(&Exposure::default(), socket), "unix:/h/tailnet.sock");
        let windows = Exposure { proxy_port: Some(51234), proxy_secret: Some("abc".into()), ..Exposure::default() };
        assert_eq!(target(&windows, socket), "http://127.0.0.1:51234/abc");
        let theirs = r#"{"Web":{"pc.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        assert_eq!(pick_port(theirs, "http://127.0.0.1:51234/abc"), 8443);
        let ours = r#"{"Web":{"pc.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:51234/abc"}}}}}"#;
        assert_eq!(pick_port(ours, "http://127.0.0.1:51234/abc"), 443);
    }

    #[test]
    fn reads_name_login_and_certificates() {
        let status = r#"{"BackendState":"Running","Self":{"DNSName":"mac.tail1.ts.net.","UserID":7},
            "User":{"7":{"LoginName":"me@example.com"}},"CertDomains":["mac.tail1.ts.net"]}"#;
        assert_eq!(parse_status(status).unwrap(), Me { dns_name: "mac.tail1.ts.net".into(), login: "me@example.com".into(), https: true });
        assert!(parse_status(r#"{"BackendState":"Stopped"}"#).is_err());
        let no_dns = r#"{"BackendState":"Running","Self":{"DNSName":"","UserID":7},"User":{}}"#;
        assert!(parse_status(no_dns).is_err());
    }

    #[test]
    fn publishes_on_443_unless_something_else_has_it() {
        let socket = "unix:/h/tailnet.sock";
        assert_eq!(pick_port("{}", socket), 443);
        let other = r#"{"Web":{"mac.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        assert_eq!(pick_port(other, socket), 8443);
        let ours = r#"{"Web":{"mac.ts.net:443":{"Handlers":{"/":{"Proxy":"unix:/h/tailnet.sock"}}}}}"#;
        assert_eq!(pick_port(ours, socket), 443);
        assert_eq!(pick_port(r#"{"TCP":{"443":{}}}"#, socket), 8443);
    }

    #[test]
    fn only_owners_over_the_tailnet_get_in() {
        let mut e = Exposure { mode: Mode::Tailnet, owners: vec!["Me@Example.com".into()], dns_name: Some("mac.ts.net".into()), https_port: Some(8443), ..Exposure::default() };
        assert!(e.admits("me@example.com"));
        assert!(!e.admits("someone@else.com"));
        assert!(!e.admits(""));
        assert_eq!(e.url().as_deref(), Some("https://mac.ts.net:8443"));
        e.mode = Mode::Lan;
        assert!(!e.admits("me@example.com"), "no tailnet identity is trusted outside tailnet mode");
        assert_eq!(e.url(), None);
    }
}
