mod control;
mod network;
mod management;
mod lifecycle;
mod pairing;
mod relay;
mod server;
mod terminal;
mod session_creation;
mod tailnet;

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;
const SERVICE_API: u8 = 2;
fn help() -> &'static str {
    "BC Agents remote gateway\n\nbca remote start [--port 3842] [--web-root DIR]   start in the background\nbca remote serve [--port 3842] [--web-root DIR]   run in the foreground\nbca remote status                                 show this Mac's gateway\nbca remote code                                   show the management access code on this Mac\nbca remote stop                                   stop the gateway; sessions keep running\nbca remote link https://RELAY --key-file FILE     set up the built-in encrypted connection\nbca remote expose [tailnet|lan|off]               who can reach it: your tailnet, the local network, or nobody\nbca remote pair                                   show a one-time pairing address\nbca remote devices                                list pending and paired devices\nbca remote approve REQUEST-ID                     approve a pairing\nbca remote deny REQUEST-ID                        turn a pairing request down\nbca remote revoke DEVICE-ID                       revoke a device\nbca remote relay help                             how to run a relay server\n\nThe management page listens on 127.0.0.1 only; with a relay set up, other devices need no Tailscale."
}

#[derive(Serialize, Deserialize)]
struct Service {
    pid: u32,
    port: u16,
    #[serde(default)]
    api: u8,
}

fn home() -> PathBuf {
    std::env::var_os("BCA_REMOTE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            bca::platform::home_dir().join(".bca/remote")
        })
}

/// Resolves on Ctrl-C (SIGINT) or SIGTERM, which is how launchd (`launchctl bootout`) and Docker stop a
/// service: both get the same clean shutdown.
async fn stop_signal() {
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    // Windows has no SIGTERM: `bca remote stop` goes through /internal/stop, and a console sends Ctrl-Break.
    #[cfg(windows)]
    let terminate = async {
        match tokio::signal::windows::ctrl_break() {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate => {}
    }
}

/// Runs a service to completion, then gives blocking work still in flight (a PTY write that will not finish)
/// a moment instead of waiting on it forever.
fn block_on(service: impl std::future::Future<Output = Result<()>>) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let result = runtime.block_on(service);
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

/// Unix: owner-only (0700). Windows: it lives in the user's profile, whose ACL already keeps other users out.
fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `OpenOptions` for a file only its owner may read: 0600 on Unix; on Windows the profile's ACL does that.
fn private_options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn private_write(path: &Path, content: &[u8]) -> Result<()> {
    let mut file = private_options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    file.write_all(content).map_err(|e| e.to_string())
}

fn random_key() -> Result<String> {
    let mut bytes = [0; 16];
    bca::platform::random_bytes(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn access_code(directory: &Path) -> Result<String> {
    let path = directory.join("access-code");
    match fs::read_to_string(&path) {
        Ok(code) if code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(code),
        Ok(_) => Err("The access code file is invalid. Stop the gateway, move the file away, and start it again.".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = random_key()?;
            private_write(&path, key.as_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn not_running() -> String {
    "The remote gateway is not running.".into()
}

fn service() -> Result<Service> {
    let bytes =
        fs::read(home().join("service.json")).map_err(|_| not_running())?;
    serde_json::from_slice(&bytes).map_err(|e| format!("The remote gateway's state is invalid: {e}"))
}

fn request(service: &Service, method: &str, path: &str, code: Option<&str>) -> Result<String> {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, service.port);
    let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_secs(1))
        .map_err(|_| not_running())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    let auth = code
        .map(|c| format!("Authorization: Bearer {c}\r\n"))
        .unwrap_or_default();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{auth}Content-Length: 0\r\nConnection: close\r\n\r\n", service.port).map_err(|e| e.to_string())?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    if !response.starts_with("HTTP/1.1 200") {
        return Err("The remote gateway did not accept this request.".into());
    }
    Ok(response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or("")
        .to_string())
}

fn running() -> Result<Service> {
    let saved = service()?;
    let live: Service = serde_json::from_str(&request(&saved, "GET", "/health", None)?)
        .map_err(|_| "That port is not a BC Agents remote gateway.".to_string())?;
    if saved.pid != live.pid {
        return Err("The remote gateway's state is out of date.".into());
    }
    Ok(live)
}

fn stop_service() -> Result<()> {
    let s = running()?;
    let code = fs::read_to_string(home().join("access-code")).map_err(|e| e.to_string())?;
    request(&s, "POST", "/internal/stop", Some(&code))?;
    let end = Instant::now() + Duration::from_secs(5);
    while home().join("service.json").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    if home().join("service.json").exists() { return Err("Stopping has not finished yet; check the status in a moment".into()); }
    Ok(())
}

fn options(args: &[String]) -> Result<(u16, PathBuf)> {
    let mut port = 3842;
    let mut web = home().join("web");
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--port" => {
                port = iter
                    .next()
                    .ok_or("--port needs a port")?
                    .parse()
                    .map_err(|_| "The port must be 0–65535")?
            }
            "--web-root" => web = PathBuf::from(iter.next().ok_or("--web-root needs a directory")?),
            _ => return Err(format!("Unknown option {flag:?}")),
        }
    }
    let web = web
        .canonicalize()
        .map_err(|_| format!("The web pages are not installed: {}", web.display()))?;
    if !web.join("index.html").is_file() {
        return Err("The web directory has no index.html.".into());
    }
    Ok((port, web))
}

fn run() -> Result<()> {
    bca::bridge::default_to_app();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str).unwrap_or("help") {
        "manage" => {
            let value = serde_json::from_reader(std::io::stdin()).map_err(|_| "Invalid remote management request")?;
            println!("{}", management::control(value)?);
        }
        "relay" => {
            if args
                .get(1)
                .is_some_and(|a| matches!(a.as_str(), "help" | "--help" | "-h"))
            {
                println!("bca remote relay --port 3843 --key-file CREDENTIAL-FILE --web-root WEB-DIR [--bind 127.0.0.1]\nOn a public server, put it behind an HTTPS reverse proxy. A missing access credential is generated, and never printed to the log.");
                return Ok(());
            }
            let mut rest = Vec::new();
            let mut key_file = None;
            let mut bind = "127.0.0.1".to_string();
            let mut iter = args[1..].iter();
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--key-file" => {
                        key_file = Some(PathBuf::from(iter.next().ok_or("--key-file needs a file")?))
                    }
                    "--bind" => bind = iter.next().ok_or("--bind needs an address")?.clone(),
                    _ => rest.push(flag.clone()),
                }
            }
            let (port, web) = options(&rest)?;
            let key_file=key_file.ok_or("Usage: bca remote relay --port 3843 --key-file FILE [--web-root WEB-DIR] [--bind ADDRESS]")?;
            let token = match fs::read_to_string(&key_file) {
                Ok(key) => key.trim().to_string(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let key = pairing::new_key()?;
                    if let Some(parent) = key_file.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    private_write(&key_file, key.as_bytes())?;
                    key
                }
                Err(e) => return Err(e.to_string()),
            };
            if token.len() < 32 || token.bytes().any(|b| b.is_ascii_whitespace()) {
                return Err("The relay access credential is invalid".into());
            }
            block_on(relay::serve(port, web, token, bind))?;
        }
        "link" => {
            let (Some(url), Some(flag), Some(file)) = (args.get(1), args.get(2), args.get(3))
            else {
                return Err("Usage: bca remote link https://RELAY-ADDRESS --key-file CREDENTIAL-FILE".into());
            };
            if flag != "--key-file" {
                return Err("The access credential is read with --key-file.".into());
            }
            let token = fs::read_to_string(file).map_err(|e| e.to_string())?;
            let cfg = pairing::Store::new(home()).configure(url, token.trim())?;
            // The page of the gateway actually running, found as `status` finds it; the default port may not be it.
            let page = match running() {
                Ok(s) => format!("Management page on this computer: http://127.0.0.1:{}", s.port),
                Err(_) => "Management page on this computer: run bca remote status once the gateway is running".to_string(),
            };
            println!("Relay set up: {}\n{page}\nMake a pairing code: bca remote pair", cfg.relay);
        }
        "pair" => {
            let (_, url) = pairing::Store::new(home()).pair()?;
            println!("One-time pairing address (valid for 10 minutes; show it on this computer only):\n{url}\nOnce the phone asks to pair, approve it on the management page or run bca remote approve <REQUEST-ID>.");
        }
        "expose" => {
            let mode = match args.get(1).map(String::as_str) {
                None => {
                    let e = tailnet::load(&home());
                    let where_ = match e.mode {
                        tailnet::Mode::Tailnet => e.url().unwrap_or_default(),
                        tailnet::Mode::Lan => "the local network (access code needed)".to_string(),
                        tailnet::Mode::Off => "this computer only".to_string(),
                    };
                    println!("Reachable from: {where_}");
                    return Ok(());
                }
                Some("tailnet") => tailnet::Mode::Tailnet,
                Some("lan") => tailnet::Mode::Lan,
                Some("off") => tailnet::Mode::Off,
                Some(_) => return Err("Usage: bca remote expose [tailnet|lan|off]".into()),
            };
            let was_running = running().is_ok();
            let managed = was_running && lifecycle::loaded().unwrap_or(false);
            let e = tailnet::set(&home(), mode)?;
            if managed {
                // The gateway binds by the mode it starts with. The app's (managed) one comes back the same way,
                // with its port, web pages and start at login.
                lifecycle::start()?;
            } else if was_running {
                lifecycle::stop(false)?;
                let status = Command::new(std::env::current_exe().map_err(|e| e.to_string())?).arg("start").status().map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err("Restarting the remote gateway failed".into());
                }
            }
            match e.url() {
                Some(url) => println!("Tailnet address: {url}\nOnly {} can come in.", e.owners.join(", ")),
                None if mode == tailnet::Mode::Lan => println!("Open on the local network with the access code (bca remote code). Tailnet access is off."),
                None => println!("Only this computer can reach it."),
            }
        }
        "devices" => {
            let store = pairing::Store::new(home());
            let devices: Vec<_> = store
                .devices()
                .into_iter()
                .map(|d| serde_json::json!({"id":d.id,"name":d.name,"revoked":d.revoked,"back":d.back}))
                .collect();
            let pending: Vec<_> = store
                .pending()
                .into_iter()
                .map(|p| {
                    let tailnet = p.pairing == pairing::TAILNET;
                    let code = store.host_id().ok().filter(|_| tailnet).map(|h| pairing::request_code(&h, &p.device.key));
                    serde_json::json!({"id":p.id,"name":p.device.name,"back":p.device.back,"expires":p.expires,"via":if tailnet {"tailnet"} else {"pairing"},"login":p.login,"code":code})
                })
                .collect();
            println!(
                "{}",
                serde_json::json!({"devices":devices,"pending":pending})
            );
        }
        "approve" => {
            pairing::Store::new(home()).approve(args.get(1).ok_or("Give the request ID")?)?;
            println!("Pairing approved.");
        }
        "deny" => {
            pairing::Store::new(home()).deny(args.get(1).ok_or("Give the request ID")?)?;
            println!("Request denied.");
        }
        "revoke" => {
            pairing::Store::new(home()).revoke(args.get(1).ok_or("Give the device ID")?)?;
            println!("Device revoked.");
        }
        "help" | "--help" | "-h" => println!("{}\n\n{}", help(), control::help()),
        command @ ("macs" | "agents" | "read" | "tell" | "new" | "keys" | "wait" | "close" | "mcp" | "attach" | "requests" | "allow" | "refuse" | "checkpoints" | "checkpoint-pull" | "pair-with" | "projects" | "provision") => control::run(command, &args[1..])?,
        "code" => println!(
            "{}",
            fs::read_to_string(home().join("access-code")).map_err(|_| "The remote gateway has not been started yet.")?
        ),
        "status" => {
            let s = running()?;
            println!("Management page on this computer: http://127.0.0.1:{}", s.port);
            if let Ok(cfg) = pairing::Store::new(home()).network() {
                println!("Remote address: {}/h/{}\nThe connection state is on the management page.", cfg.relay, cfg.host);
            } else {
                println!("No relay is set up yet. Set one up under \"Remote connection\" on the management page.");
            }
        }
        // Windows: the managed gateway's keeper (lifecycle::windows), started by the app and at login; not for people.
        #[cfg(windows)]
        "launch" => {
            let job = args.get(1).ok_or("Usage: bca-remote launch <launch.json>")?;
            lifecycle::windows::launch(std::path::Path::new(job))?;
        }
        "stop" => {
            lifecycle::stop(true)?;
            println!("The remote gateway stopped; sessions keep running.");
        }
        "start" => {
            if let Ok(s) = running() {
                println!("The remote gateway is already running: http://127.0.0.1:{}", s.port);
                return Ok(());
            }
            let (port, web) = options(&args[1..])?;
            private_dir(&home())?;
            let log = private_options()
                .append(true)
                .create(true)
                .open(home().join("server.log"))
                .map_err(|e| e.to_string())?;
            let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
            command
                .args(["serve", "--port", &port.to_string(), "--web-root"])
                .arg(web)
                .stdin(Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?)
                .stderr(log);
            // Its own process group (Unix), or detached from this console (Windows), so closing the terminal
            // that started it does not stop it.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
                lifecycle::windows::keep_std_handles();
            }
            let mut child = command
                .spawn()
                .map_err(|e| e.to_string())?;
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                if let Ok(s) = running() {
                    println!("The remote gateway started: http://127.0.0.1:{}\nRun bca remote code on this computer to see the access code.", s.port);
                    break;
                }
                if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                    return Err(format!("Starting failed; see {}",
                        home().join("server.log").display()
                    ));
                }
                if Instant::now() >= end {
                    return Err(format!("Starting has not finished yet; see {}",
                        home().join("server.log").display()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "serve" => {
            if running().is_ok() {
                return Err("The remote gateway is already running.".into());
            }
            let (port, web) = options(&args[1..])?;
            private_dir(&home())?;
            let code = access_code(&home())?;
            block_on(server::serve(port, web, code))?;
        }
        other => return Err(format!("Unknown command {other:?}. See bca remote help.")),
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    // WebSocket TLS needs an explicit provider, even without other TLS clients.
    let _ = rustls::crypto::ring::default_provider().install_default();
    bca::platform::ensure_home();
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bca remote: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
