//! A paired controller reaches a gateway directly at `/relay/view/<host>` (how it does over the tailnet), with the
//! same credential and encrypted channel as through a relay. Runs the real binary in a temporary home on a free
//! local port with its own tmux socket; nothing touches ~/.bca or the user's sessions.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

const HOST: &str = "0123456789abcdef0123456789abcdef";
const DEVICE: &str = "fedcba9876543210fedcba9876543210";
const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct Gateway {
    child: Child,
    home: PathBuf,
    port: u16,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn start(name: &str) -> Gateway {
    start_with(name, None)
}

/// `exposure`: an `exposure.json` to start with (tailnet mode binds the Unix socket Serve would proxy to).
fn start_with(name: &str, exposure: Option<Value>) -> Gateway {
    let home = std::env::temp_dir().join(format!("bca-remote-direct-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let remote = home.join("remote");
    std::fs::create_dir_all(remote.join("devices")).unwrap();
    std::fs::create_dir_all(home.join("web")).unwrap();
    std::fs::write(home.join("web/index.html"), "<!doctype html>").unwrap();
    std::fs::write(remote.join("host.json"), format!("\"{HOST}\"")).unwrap();
    let device = json!({"id": DEVICE, "key": KEY, "name": "test controller", "created": 1, "revoked": false});
    std::fs::write(remote.join(format!("devices/{DEVICE}.json")), device.to_string()).unwrap();
    if let Some(exposure) = exposure {
        std::fs::write(remote.join("exposure.json"), exposure.to_string()).unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_bca-remote"))
        .args(["serve", "--port", "0", "--web-root", home.join("web").to_str().unwrap()])
        .env("BCA_REMOTE_HOME", &remote)
        .env("HOME", &home)
        .env("BCA_APP_SOCKET", format!("bca-direct-{name}-{}", std::process::id()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let service = remote.join("service.json");
    let end = Instant::now() + Duration::from_secs(15);
    while !service.exists() {
        if Instant::now() >= end {
            // Not left running after the test fails.
            let _ = child.kill();
            let _ = child.wait();
            panic!("the gateway did not start");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let port = serde_json::from_slice::<Value>(&std::fs::read(&service).unwrap()).unwrap()["port"].as_u64().unwrap() as u16;
    Gateway { child, home, port }
}

fn key(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
}

async fn binary(socket: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin)) -> Option<Vec<u8>> {
    loop {
        match tokio::time::timeout(Duration::from_secs(15), socket.next()).await.ok()?? {
            Ok(Message::Binary(bytes)) => return Some(bytes.to_vec()),
            Ok(Message::Ping(_) | Message::Pong(_)) => continue,
            _ => return None,
        }
    }
}

fn path(home: &Path) -> String {
    home.display().to_string()
}

#[tokio::test]
async fn a_paired_controller_connects_directly_and_lists_sessions() {
    let g = start("list");
    let url = format!("ws://127.0.0.1:{}/relay/view/{HOST}", g.port);
    let (mut socket, _) = connect_async(url).await.expect("the direct route answers");
    let mut cipher = bca_channel::Channel::new(true, &key(KEY), &format!("bca-relay-v1/{HOST}/{DEVICE}")).unwrap();
    socket.send(Message::Text(json!({"credential": DEVICE}).to_string().into())).await.unwrap();
    socket.send(Message::Binary(cipher.write(&[]).unwrap().into())).await.unwrap();
    let reply = binary(&mut socket).await.expect("handshake reply");
    cipher.read(&reply).unwrap();
    let hello: Value = serde_json::from_slice(&cipher.read(&binary(&mut socket).await.unwrap()).unwrap()).unwrap();
    assert_eq!(hello["type"], "authenticated", "in {}", path(&g.home));
    socket.send(Message::Binary(cipher.write(json!({"op": "list", "id": 1, "parts": true}).to_string().as_bytes()).unwrap().into())).await.unwrap();
    let list: Value = serde_json::from_slice(&cipher.read(&binary(&mut socket).await.unwrap()).unwrap()).unwrap();
    assert_eq!((list["type"].as_str(), list["id"].as_u64()), (Some("agents"), Some(1)), "{list}");
}

#[tokio::test]
async fn another_host_id_or_an_unknown_device_gets_nothing() {
    let g = start("refuse");
    let other = format!("ws://127.0.0.1:{}/relay/view/{}", g.port, "a".repeat(32));
    assert!(connect_async(other).await.is_err(), "only the gateway's own host ID is answered");
    let url = format!("ws://127.0.0.1:{}/relay/view/{HOST}", g.port);
    let (mut socket, _) = connect_async(url).await.unwrap();
    let stranger = "b".repeat(32);
    let mut cipher = bca_channel::Channel::new(true, &key(KEY), &format!("bca-relay-v1/{HOST}/{stranger}")).unwrap();
    socket.send(Message::Text(json!({"credential": stranger}).to_string().into())).await.unwrap();
    socket.send(Message::Binary(cipher.write(&[]).unwrap().into())).await.unwrap();
    assert_eq!(binary(&mut socket).await, None, "an unpaired device is closed on");
}

/// Where Tailscale Serve reaches the gateway in tailnet mode: the Unix socket in its home, or on Windows the
/// loopback port with the secret path prefix (`tailnet` module docs).
struct Serve {
    #[cfg(unix)]
    socket: PathBuf,
    #[cfg(windows)]
    port: u16,
    #[cfg(windows)]
    prefix: String,
}

/// The exposure a tailnet-mode test gateway starts with; on Windows with its own free proxy port and secret.
fn tailnet_exposure() -> Value {
    let mut exposure = json!({"mode": "tailnet", "owners": ["me@example.com"], "dns_name": "mac.ts.net", "https_port": 443});
    if cfg!(windows) {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        exposure["proxy_port"] = json!(port);
        exposure["proxy_secret"] = json!("f00d".repeat(12));
    }
    exposure
}

impl Serve {
    /// Waits until the gateway in `home` (started with `exposure`) listens for Serve.
    fn of(home: &Path, exposure: &Value) -> Serve {
        let end = Instant::now() + Duration::from_secs(10);
        #[cfg(unix)]
        {
            let _ = exposure;
            let socket = home.join("remote/tailnet.sock");
            while !socket.exists() {
                assert!(Instant::now() < end, "no tailnet socket");
                std::thread::sleep(Duration::from_millis(50));
            }
            Serve { socket }
        }
        #[cfg(windows)]
        {
            let _ = home;
            let port = exposure["proxy_port"].as_u64().unwrap() as u16;
            while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                assert!(Instant::now() < end, "no tailnet listener");
                std::thread::sleep(Duration::from_millis(50));
            }
            Serve { port, prefix: format!("/{}", exposure["proxy_secret"].as_str().unwrap()) }
        }
    }

    /// Sends `request` (its path without any prefix) as Serve would, and returns the raw response.
    fn send(&self, request: &str) -> String {
        use std::io::{Read, Write};
        #[cfg(unix)]
        let mut stream = std::os::unix::net::UnixStream::connect(&self.socket).unwrap();
        #[cfg(windows)]
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        #[cfg(windows)]
        let request = request.replacen(" /", &format!(" {}/", self.prefix), 1);
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }
}

/// One HTTP request to the tailnet listener, as Tailscale Serve would send it.
fn through_serve(serve: &Serve, login: &str, body: &Value) -> (u16, String) {
    let body = body.to_string();
    let response = serve.send(&format!(
        "POST /api/fleet/join HTTP/1.1\r\nHost: mac.ts.net\r\nTailscale-User-Login: {login}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    let status = response[9..12].parse().unwrap();
    (status, response.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default())
}

/// One GET to the tailnet listener, as Tailscale Serve would send it.
fn state_through_serve(serve: &Serve, login: &str, device: &str) -> String {
    let response = serve.send(&format!("GET /api/fleet/join/{device} HTTP/1.1\r\nHost: mac.ts.net\r\nTailscale-User-Login: {login}\r\nConnection: close\r\n\r\n"));
    let body = response.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    serde_json::from_str::<Value>(&body).map(|v| v["state"].as_str().unwrap_or_default().to_string()).unwrap_or(body)
}

/// Opens the encrypted channel as `device` with `key_hex`; the first message the gateway sends after the handshake.
async fn channel(port: u16, device: &str, key_hex: &str) -> Option<(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, bca_channel::Channel, Value)> {
    let url = format!("ws://127.0.0.1:{port}/relay/view/{HOST}");
    let (mut ws, _) = connect_async(url).await.ok()?;
    let mut cipher = bca_channel::Channel::new(true, &key(key_hex), &format!("bca-relay-v1/{HOST}/{device}")).unwrap();
    ws.send(Message::Text(json!({"credential": device}).to_string().into())).await.ok()?;
    ws.send(Message::Binary(cipher.write(&[]).unwrap().into())).await.ok()?;
    cipher.read(&binary(&mut ws).await?).ok()?;
    let hello: Value = serde_json::from_slice(&cipher.read(&binary(&mut ws).await?).ok()?).ok()?;
    Some((ws, cipher, hello))
}

async fn ask(ws: &mut (impl SinkExt<Message> + StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin), cipher: &mut bca_channel::Channel, op: Value) -> Value {
    let _ = ws.send(Message::Binary(cipher.write(op.to_string().as_bytes()).unwrap().into())).await;
    serde_json::from_slice(&cipher.read(&binary(ws).await.unwrap()).unwrap()).unwrap()
}

#[tokio::test]
async fn a_tailnet_request_waits_for_a_person_on_an_approved_device() {
    let exposure = tailnet_exposure();
    let g = start_with("join", Some(exposure.clone()));
    let socket = Serve::of(&g.home, &exposure);
    // Windows: the listener is a loopback port any local program can reach; without the secret path nothing gets in.
    #[cfg(windows)]
    {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", socket.port)).unwrap();
        write!(stream, "GET /api/fleet/join/x HTTP/1.1\r\nHost: mac.ts.net\r\nTailscale-User-Login: me@example.com\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert_eq!(&response[9..12], "404", "{response}");
    }
    let joiner = "c".repeat(32);
    let key_hex = "2".repeat(64);
    let request = json!({"id": joiner, "key": key_hex, "name": "Mac mini"});
    assert_eq!(through_serve(&socket, "someone@else.com", &request).0, 403, "only the owner's login may even ask");

    // Signed in to the right Tailscale account is not enough: the device only gets a request.
    let (status, body) = through_serve(&socket, "me@example.com", &request);
    assert_eq!(status, 202, "{body}");
    let asked: Value = serde_json::from_str(&body).unwrap();
    let code = asked["code"].as_str().unwrap().to_string();
    assert!(code.len() == 7 && code.as_bytes()[3] == b'-', "{code}");
    assert_eq!(state_through_serve(&socket, "me@example.com", &joiner), "pending");
    assert!(channel(g.port, &joiner, &key_hex).await.is_none(), "no access before a person approves");
    assert_eq!(through_serve(&socket, "me@example.com", &request).0, 400, "one request per device at a time");

    // An approved device sees the request with the same code, and approves it.
    let (mut ws, mut cipher, hello) = channel(g.port, DEVICE, KEY).await.expect("the approved device connects");
    assert!(hello["capabilities"].as_array().unwrap().iter().any(|c| c == "join_requests"));
    let listed = ask(&mut ws, &mut cipher, json!({"op": "requests", "id": 2})).await;
    let waiting = listed["requests"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{listed}");
    assert_eq!(waiting[0]["code"], code.as_str(), "both screens show the same code");
    assert_eq!(waiting[0]["login"], "me@example.com");
    let done = ask(&mut ws, &mut cipher, json!({"op": "approve", "id": 2, "request": waiting[0]["id"]})).await;
    assert_eq!(done["type"], "done", "{done}");
    assert_eq!(state_through_serve(&socket, "me@example.com", &joiner), "approved");
    let (_, _, hello) = channel(g.port, &joiner, &key_hex).await.expect("approved: it connects");
    assert_eq!(hello["type"], "authenticated");

    // Another device is turned down and learns so.
    let other = "d".repeat(32);
    let (status, _) = through_serve(&socket, "me@example.com", &json!({"id": other, "key": "3".repeat(64), "name": "Unknown laptop"}));
    assert_eq!(status, 202);
    let listed = ask(&mut ws, &mut cipher, json!({"op": "requests", "id": 2})).await;
    let request_id = listed["requests"][0]["id"].clone();
    assert_eq!(ask(&mut ws, &mut cipher, json!({"op": "deny", "id": 2, "request": request_id})).await["type"], "done");
    assert_eq!(state_through_serve(&socket, "me@example.com", &other), "denied");
    assert!(channel(g.port, &other, &"3".repeat(64)).await.is_none());
}

#[tokio::test]
async fn checkpoints_are_listed_sent_in_parts_and_pulled_whole() {
    let g = start("checkpoints");
    let saved = g.home.join(".bca/app/checkpoints/claude-proj");
    std::fs::create_dir_all(&saved).unwrap();
    let meta = json!({"agent": "claude-proj", "kind": "claude", "session_id": "s-1", "model": null, "effort": null, "cwd": "/p",
        "origin": "git@example.com:o/p.git", "branch": "main", "head": "h", "commit": "c", "base": null, "created": 1_800_000_000u64});
    std::fs::write(saved.join("meta.json"), meta.to_string()).unwrap();
    let bundle: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(saved.join("repo.bundle"), &bundle).unwrap();
    std::fs::write(saved.join("transcript.jsonl"), "{\"cwd\":\"/p\"}\n").unwrap();

    let (mut ws, mut cipher, hello) = channel(g.port, DEVICE, KEY).await.unwrap();
    assert!(hello["capabilities"].as_array().unwrap().iter().any(|c| c == "checkpoints"));
    let listed = ask(&mut ws, &mut cipher, json!({"op": "checkpoints", "id": 2})).await;
    assert_eq!(listed["checkpoints"][0]["agent"], "claude-proj", "{listed}");
    assert!(listed["checkpoints"][0]["size"].as_u64().unwrap() > 150_000);
    let mut part = ask(&mut ws, &mut cipher, json!({"op": "checkpoint_get", "id": 3, "agent": "claude-proj", "file": "repo.bundle"})).await;
    assert_eq!((part["type"].as_str(), part["more"].as_bool()), (Some("checkpoint_part"), Some(true)), "150 kB comes in parts");
    use base64::Engine;
    let mut got = base64::engine::general_purpose::STANDARD.decode(part["data"].as_str().unwrap()).unwrap();
    while part["more"].as_bool() == Some(true) {
        part = serde_json::from_slice(&cipher.read(&binary(&mut ws).await.unwrap()).unwrap()).unwrap();
        got.extend(base64::engine::general_purpose::STANDARD.decode(part["data"].as_str().unwrap()).unwrap());
    }
    assert_eq!(got, bundle);
    let refused = ask(&mut ws, &mut cipher, json!({"op": "checkpoint_get", "id": 4, "agent": "claude-proj", "file": "../../settings.json"})).await;
    assert_eq!(refused["type"], "request_error", "only the checkpoint's own files");
    drop(ws);

    // A controller pulls it into its own folder, then finds nothing newer.
    let ctl = g.home.join("ctl");
    std::fs::create_dir_all(&ctl).unwrap();
    let macs = json!([{"name": "test", "relay": format!("http://127.0.0.1:{}", g.port), "host": HOST, "credential": {"id": DEVICE, "key": KEY}}]);
    std::fs::write(ctl.join("remote-macs.json"), macs.to_string()).unwrap();
    let into = g.home.join("pulled");
    let pull = || Command::new(env!("CARGO_BIN_EXE_bca-remote")).args(["checkpoint-pull", into.to_str().unwrap()]).env("BCA_HOME", &ctl).output().unwrap();
    let out = pull();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read(into.join("claude-proj/repo.bundle")).unwrap(), bundle);
    assert_eq!(std::fs::read_to_string(into.join("claude-proj/transcript.jsonl")).unwrap(), "{\"cwd\":\"/p\"}\n");
    assert!(String::from_utf8_lossy(&pull().stdout).contains("Up to date"));
}

#[test]
fn pairing_by_address_waits_for_approval_then_saves_the_machine() {
    let g = start_with("pairwith", Some(tailnet_exposure()));
    let remote = g.home.join("remote");
    let cli = |home: &Path, args: &[&str]| Command::new(env!("CARGO_BIN_EXE_bca-remote")).args(args).env("BCA_REMOTE_HOME", home).env("HOME", &g.home).output().unwrap();
    let made = cli(&remote, &["pair"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let text = String::from_utf8_lossy(&made.stdout).to_string();
    let address = text.split_whitespace().find(|w| w.contains("#pair=")).unwrap().to_string();
    // The address names the tailnet; this test reaches the same gateway on its local port.
    let local = address.replacen("https://mac.ts.net", &format!("http://127.0.0.1:{}", g.port), 1);

    let ctl = g.home.join("ctl");
    std::fs::create_dir_all(&ctl).unwrap();
    let mut asking = Command::new(env!("CARGO_BIN_EXE_bca-remote"))
        .args(["pair-with", &local, "Test Mac"])
        .env("BCA_HOME", &ctl)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A person approves the waiting request on the gateway.
    let end = Instant::now() + Duration::from_secs(15);
    let request = loop {
        let listed: Value = serde_json::from_slice(&cli(&remote, &["devices"]).stdout).unwrap();
        if let Some(id) = listed["pending"][0]["id"].as_str() {
            break id.to_string();
        }
        assert!(Instant::now() < end, "no pending request");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(cli(&remote, &["approve", &request]).status.success());
    let out = asking.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let saved: Value = serde_json::from_slice(&std::fs::read(ctl.join("remote-macs.json")).unwrap()).unwrap();
    assert_eq!((saved[0]["name"].as_str(), saved[0]["host"].as_str()), (Some("Test Mac"), Some(HOST)));
    let listed = Command::new(env!("CARGO_BIN_EXE_bca-remote")).args(["agents", "--json", "--mac", "Test Mac"]).env("BCA_HOME", &ctl).output().unwrap();
    assert!(listed.status.success(), "the saved machine works: {}", String::from_utf8_lossy(&listed.stderr));
}
