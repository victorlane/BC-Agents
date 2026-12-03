//! How this computer's gateway is reached from other devices: not at all, over the tailnet, or on the local network.
//! One mode at a time (`exposure.json` in the gateway's home); the tailnet and the local network are never both on.
//!
//! - **Tailnet:** Tailscale Serve publishes `https://<machine>.<tailnet>.ts.net` (port 443, or 8443 when 443 already
//!   serves something else) and proxies it to a Unix socket in the gateway's home that only this user can open. Serve
//!   adds the visitor's Tailscale login to each request; the gateway admits only the logins in `owners` (the account
//!   that turned it on, unless more are added), and lets them in without the access code. The loopback port stays
//!   bound to 127.0.0.1 and never trusts Tailscale's headers: a local program could set them there, not on the socket.
//! - **Local network:** the port is bound to every interface and the access code is needed, as before.
//! - **Off:** loopback only.

use crate::lang::{tr, trf};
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

/// The `tailscale` command: on the PATH, else where the macOS app and the usual packages put it.
pub fn tailscale() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join("tailscale")).collect::<Vec<_>>())
        .unwrap_or_default();
    on_path
        .into_iter()
        .chain(
            ["/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", "/usr/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]
                .map(PathBuf::from),
        )
        .find(|p| p.is_file())
}

fn run(tailscale: &Path, args: &[&str]) -> crate::Result<String> {
    let out = Command::new(tailscale).args(args).output().map_err(|e| trf!("无法运行 tailscale：{e}", "Cannot run tailscale: {e}"))?;
    if !out.status.success() {
        return Err(trf!("tailscale {}：{}", "tailscale {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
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
        return Err(tr("Tailscale 没有连接：请先登录并连上 Tailscale。", "Tailscale is not connected: sign in and connect it first.").into());
    }
    let me = &v["Self"];
    let dns_name = me["DNSName"].as_str().unwrap_or_default().trim_end_matches('.').to_string();
    if dns_name.is_empty() {
        return Err(tr("这台电脑没有 tailnet 名称：请在 Tailscale 后台打开 MagicDNS。", "This computer has no tailnet name: turn on MagicDNS in the Tailscale admin console.").into());
    }
    let login = v["User"][me["UserID"].to_string()]["LoginName"].as_str().unwrap_or_default().to_string();
    let https = v["CertDomains"].as_array().is_some_and(|d| d.iter().any(|d| d.as_str() == Some(dns_name.as_str())));
    Ok(Me { dns_name, login, https })
}

/// The HTTPS port to publish on: 443 unless Serve already uses it for something that is not this gateway.
pub fn pick_port(serve_status: &str, socket: &Path) -> u16 {
    let v: serde_json::Value = serde_json::from_str(serve_status).unwrap_or_default();
    let ours = format!("unix:{}", socket.display());
    let taken = |port: u16| {
        v["Web"].as_object().is_some_and(|web| {
            web.iter().any(|(host, handlers)| {
                host.ends_with(&format!(":{port}")) && !handlers.to_string().contains(&ours)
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
            let tailscale = tailscale().ok_or(tr("找不到 tailscale 命令：请先安装 Tailscale。", "The tailscale command was not found: install Tailscale first."))?;
            let me = parse_status(&run(&tailscale, &["status", "--json"])?)?;
            if !me.https {
                return Err(tr(
                    "这个 tailnet 没有开启 HTTPS 证书：在 Tailscale 后台 DNS 页面打开 HTTPS Certificates。",
                    "HTTPS certificates are off for this tailnet: turn on HTTPS Certificates on the DNS page of the Tailscale admin console.",
                )
                .into());
            }
            let port = old.https_port.filter(|_| old.mode == Mode::Tailnet).unwrap_or_else(|| {
                pick_port(&run(&tailscale, &["serve", "status", "--json"]).unwrap_or_default(), &socket)
            });
            run(&tailscale, &["serve", "--bg", &format!("--https={port}"), &format!("unix:{}", socket.display())])?;
            let mut owners = old.owners.clone();
            if !owners.iter().any(|o| o.eq_ignore_ascii_case(&me.login)) {
                owners.push(me.login);
            }
            Exposure { mode, https_port: Some(port), owners, dns_name: Some(me.dns_name) }
        }
        Mode::Lan | Mode::Off => Exposure { mode, https_port: None, ..old },
    };
    save(home, &exposure)?;
    Ok(exposure)
}

/// Takes the tailnet address down.
fn withdraw(old: &Exposure, socket: &Path) -> crate::Result<()> {
    let tailscale = tailscale().ok_or(tr("找不到 tailscale 命令。", "The tailscale command was not found."))?;
    let port = old.https_port.unwrap_or(443);
    // `off` names the same target, so another service Serve publishes is left alone.
    run(&tailscale, &["serve", &format!("--https={port}"), &format!("unix:{}", socket.display()), "off"]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let socket = Path::new("/h/tailnet.sock");
        assert_eq!(pick_port("{}", socket), 443);
        let other = r#"{"Web":{"mac.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        assert_eq!(pick_port(other, socket), 8443);
        let ours = r#"{"Web":{"mac.ts.net:443":{"Handlers":{"/":{"Proxy":"unix:/h/tailnet.sock"}}}}}"#;
        assert_eq!(pick_port(ours, socket), 443);
        assert_eq!(pick_port(r#"{"TCP":{"443":{}}}"#, socket), 8443);
    }

    #[test]
    fn only_owners_over_the_tailnet_get_in() {
        let mut e = Exposure { mode: Mode::Tailnet, owners: vec!["Me@Example.com".into()], dns_name: Some("mac.ts.net".into()), https_port: Some(8443) };
        assert!(e.admits("me@example.com"));
        assert!(!e.admits("someone@else.com"));
        assert!(!e.admits(""));
        assert_eq!(e.url().as_deref(), Some("https://mac.ts.net:8443"));
        e.mode = Mode::Lan;
        assert!(!e.admits("me@example.com"), "no tailnet identity is trusted outside tailnet mode");
        assert_eq!(e.url(), None);
    }
}
