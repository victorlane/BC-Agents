mod control;
mod lang;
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
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use lang::{tr, trf};

type Result<T> = std::result::Result<T, String>;
const SERVICE_API: u8 = 2;
fn help() -> &'static str {
    tr(
        "BC Agents 远程入口\n\nbca remote start [--port 3842] [--web-root 目录]  后台启动\nbca remote serve [--port 3842] [--web-root 目录]  前台运行\nbca remote status                              查看本机入口\nbca remote code                                在本机显示管理访问码\nbca remote stop                                停止入口，保留原会话\nbca remote link https://中继 --key-file 文件      配置内置加密连接\nbca remote expose [tailnet|lan|off]            谁能访问：你的 tailnet、本地网络或只有本机\nbca remote pair                                显示一次性配对地址\nbca remote devices                             查看待批准与已配对设备\nbca remote approve 申请ID                       批准配对\nbca remote revoke 设备ID                        撤销设备\nbca remote relay help                          中继服务器用法\n\n本机管理页只监听127.0.0.1；配置中继后，其他设备无需安装Tailscale。",
        "BC Agents remote gateway\n\nbca remote start [--port 3842] [--web-root DIR]   start in the background\nbca remote serve [--port 3842] [--web-root DIR]   run in the foreground\nbca remote status                                 show this Mac's gateway\nbca remote code                                   show the management access code on this Mac\nbca remote stop                                   stop the gateway; sessions keep running\nbca remote link https://RELAY --key-file FILE     set up the built-in encrypted connection\nbca remote expose [tailnet|lan|off]               who can reach it: your tailnet, the local network, or nobody\nbca remote pair                                   show a one-time pairing address\nbca remote devices                                list pending and paired devices\nbca remote approve REQUEST-ID                     approve a pairing\nbca remote revoke DEVICE-ID                       revoke a device\nbca remote relay help                             how to run a relay server\n\nThe management page listens on 127.0.0.1 only; with a relay set up, other devices need no Tailscale.",
    )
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
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca/remote")
        })
}

/// Resolves on Ctrl-C (SIGINT) or SIGTERM, which is how launchd (`launchctl bootout`) and Docker stop a
/// service: both get the same clean shutdown.
async fn stop_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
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

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}

fn private_write(path: &Path, content: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    file.write_all(content).map_err(|e| e.to_string())
}

fn random_key() -> Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn access_code(directory: &Path) -> Result<String> {
    let path = directory.join("access-code");
    match fs::read_to_string(&path) {
        Ok(code) if code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(code),
        Ok(_) => Err(tr("访问码文件无效；请先停止入口，再移走该文件并重新启动。", "The access code file is invalid. Stop the gateway, move the file away, and start it again.").into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = random_key()?;
            private_write(&path, key.as_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn not_running() -> String {
    tr("远程入口未运行。", "The remote gateway is not running.").into()
}

fn service() -> Result<Service> {
    let bytes =
        fs::read(home().join("service.json")).map_err(|_| not_running())?;
    serde_json::from_slice(&bytes).map_err(|e| trf!("远程入口状态无效: {e}", "The remote gateway's state is invalid: {e}"))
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
        return Err(tr("远程入口没有接受此请求。", "The remote gateway did not accept this request.").into());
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
        .map_err(|_| tr("该端口不是 BC Agents 远程入口。", "That port is not a BC Agents remote gateway.").to_string())?;
    if saved.pid != live.pid {
        return Err(tr("远程入口状态已过期。", "The remote gateway's state is out of date.").into());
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
    if home().join("service.json").exists() { return Err(tr("停止尚未完成，请稍后查看状态", "Stopping has not finished yet; check the status in a moment").into()); }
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
                    .ok_or(tr("--port 缺少端口", "--port needs a port"))?
                    .parse()
                    .map_err(|_| tr("端口应为 0–65535", "The port must be 0–65535"))?
            }
            "--web-root" => web = PathBuf::from(iter.next().ok_or(tr("--web-root 缺少目录", "--web-root needs a directory"))?),
            _ => return Err(trf!("不认识 {flag:?}", "Unknown option {flag:?}")),
        }
    }
    let web = web
        .canonicalize()
        .map_err(|_| trf!("网页尚未安装: {}", "The web pages are not installed: {}", web.display()))?;
    if !web.join("index.html").is_file() {
        return Err(tr("网页目录缺少 index.html。", "The web directory has no index.html.").into());
    }
    Ok((port, web))
}

fn run() -> Result<()> {
    bca::bridge::default_to_app();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str).unwrap_or("help") {
        "manage" => {
            let value = serde_json::from_reader(std::io::stdin()).map_err(|_| tr("远程管理请求无效", "Invalid remote management request"))?;
            println!("{}", management::control(value)?);
        }
        "relay" => {
            if args
                .get(1)
                .is_some_and(|a| matches!(a.as_str(), "help" | "--help" | "-h"))
            {
                println!("{}", tr(
                    "bca remote relay --port 3843 --key-file 接入凭证文件 --web-root 网页目录 [--bind 127.0.0.1]\n公网部署使用HTTPS反向代理。接入凭证不存在时自动生成，不打印到日志。",
                    "bca remote relay --port 3843 --key-file CREDENTIAL-FILE --web-root WEB-DIR [--bind 127.0.0.1]\nOn a public server, put it behind an HTTPS reverse proxy. A missing access credential is generated, and never printed to the log."
                ));
                return Ok(());
            }
            let mut rest = Vec::new();
            let mut key_file = None;
            let mut bind = "127.0.0.1".to_string();
            let mut iter = args[1..].iter();
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--key-file" => {
                        key_file = Some(PathBuf::from(iter.next().ok_or(tr("缺少密钥文件", "--key-file needs a file"))?))
                    }
                    "--bind" => bind = iter.next().ok_or(tr("缺少监听地址", "--bind needs an address"))?.clone(),
                    _ => rest.push(flag.clone()),
                }
            }
            let (port, web) = options(&rest)?;
            let key_file=key_file.ok_or(tr("用法: bca remote relay --port 3843 --key-file 文件 [--web-root 网页目录] [--bind 监听地址]", "Usage: bca remote relay --port 3843 --key-file FILE [--web-root WEB-DIR] [--bind ADDRESS]"))?;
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
                return Err(tr("中继接入凭证无效", "The relay access credential is invalid").into());
            }
            block_on(relay::serve(port, web, token, bind))?;
        }
        "link" => {
            let (Some(url), Some(flag), Some(file)) = (args.get(1), args.get(2), args.get(3))
            else {
                return Err(tr(
                    "用法: bca remote link https://中继地址 --key-file 接入凭证文件",
                    "Usage: bca remote link https://RELAY-ADDRESS --key-file CREDENTIAL-FILE",
                )
                .into());
            };
            if flag != "--key-file" {
                return Err(tr("接入凭证通过 --key-file 读取。", "The access credential is read with --key-file.").into());
            }
            let token = fs::read_to_string(file).map_err(|e| e.to_string())?;
            let cfg = pairing::Store::new(home()).configure(url, token.trim())?;
            // The page of the gateway actually running, found as `status` finds it; the default port may not be it.
            let page = match running() {
                Ok(s) => trf!("本机管理入口：http://127.0.0.1:{}", "Management page on this Mac: http://127.0.0.1:{}", s.port),
                Err(_) => tr("本机管理入口：远程入口启动后运行 bca remote status 查看", "Management page on this Mac: run bca remote status once the gateway is running").to_string(),
            };
            println!(
                "{}",
                trf!(
                    "中继已配置：{}\n{page}\n生成配对码：bca remote pair",
                    "Relay set up: {}\n{page}\nMake a pairing code: bca remote pair",
                    cfg.relay
                )
            );
        }
        "pair" => {
            let (_, url) = pairing::Store::new(home()).pair()?;
            println!(
                "{}",
                trf!(
                    "一次性配对地址（10分钟有效，请仅在本机显示）：\n{url}\n手机申请后，在本机网页批准或运行 bca remote approve <申请ID>。",
                    "One-time pairing address (valid for 10 minutes; show it on this Mac only):\n{url}\nOnce the phone asks to pair, approve it on the management page or run bca remote approve <REQUEST-ID>."
                )
            );
        }
        "expose" => {
            let mode = match args.get(1).map(String::as_str) {
                None => {
                    let e = tailnet::load(&home());
                    let where_ = match e.mode {
                        tailnet::Mode::Tailnet => e.url().unwrap_or_default(),
                        tailnet::Mode::Lan => tr("本地网络（需要访问码）", "the local network (access code needed)").to_string(),
                        tailnet::Mode::Off => tr("只有本机", "this computer only").to_string(),
                    };
                    println!("{}", trf!("访问方式：{where_}", "Reachable from: {where_}"));
                    return Ok(());
                }
                Some("tailnet") => tailnet::Mode::Tailnet,
                Some("lan") => tailnet::Mode::Lan,
                Some("off") => tailnet::Mode::Off,
                Some(_) => return Err(tr("用法: bca remote expose [tailnet|lan|off]", "Usage: bca remote expose [tailnet|lan|off]").into()),
            };
            let was_running = running().is_ok();
            let e = tailnet::set(&home(), mode)?;
            if was_running {
                // The gateway binds by the mode it starts with.
                lifecycle::stop(true)?;
                let status = Command::new(std::env::current_exe().map_err(|e| e.to_string())?).arg("start").status().map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err(tr("重新启动远程入口失败", "Restarting the remote gateway failed").into());
                }
            }
            match e.url() {
                Some(url) => println!("{}", trf!("tailnet 地址：{url}\n只有 {} 可以进入。", "Tailnet address: {url}\nOnly {} can come in.", e.owners.join(", "))),
                None if mode == tailnet::Mode::Lan => println!("{}", tr("已在本地网络开放，需要访问码（bca remote code）。tailnet 访问已关闭。", "Open on the local network with the access code (bca remote code). Tailnet access is off.")),
                None => println!("{}", tr("只有本机可以访问。", "Only this computer can reach it.")),
            }
        }
        "devices" => {
            let store = pairing::Store::new(home());
            let devices: Vec<_> = store
                .devices()
                .into_iter()
                .map(|d| serde_json::json!({"id":d.id,"name":d.name,"revoked":d.revoked}))
                .collect();
            let pending: Vec<_> = store
                .pending()
                .into_iter()
                .map(|p| serde_json::json!({"id":p.id,"name":p.device.name,"expires":p.expires}))
                .collect();
            println!(
                "{}",
                serde_json::json!({"devices":devices,"pending":pending})
            );
        }
        "approve" => {
            pairing::Store::new(home()).approve(args.get(1).ok_or(tr("缺少申请ID", "Give the request ID"))?)?;
            println!("{}", tr("配对已批准。", "Pairing approved."));
        }
        "revoke" => {
            pairing::Store::new(home()).revoke(args.get(1).ok_or(tr("缺少设备ID", "Give the device ID"))?)?;
            println!("{}", tr("设备已撤销。", "Device revoked."));
        }
        "help" | "--help" | "-h" => println!("{}\n\n{}", help(), control::help()),
        command @ ("macs" | "agents" | "read" | "tell" | "new" | "keys" | "wait" | "close" | "mcp" | "attach") => control::run(command, &args[1..])?,
        "code" => println!(
            "{}",
            fs::read_to_string(home().join("access-code")).map_err(|_| tr("尚未启动远程入口。", "The remote gateway has not been started yet."))?
        ),
        "status" => {
            let s = running()?;
            println!("{}", trf!("本机管理入口：http://127.0.0.1:{}", "Management page on this Mac: http://127.0.0.1:{}", s.port));
            if let Ok(cfg) = pairing::Store::new(home()).network() {
                println!(
                    "{}",
                    trf!(
                        "远程入口：{}/h/{}\n连接状态在本机管理页查看。",
                        "Remote address: {}/h/{}\nThe connection state is on the management page.",
                        cfg.relay,
                        cfg.host
                    )
                );
            } else {
                println!("{}", tr("内置中继尚未配置，请在本机管理页的“远程连接”中设置。", "No relay is set up yet. Set one up under \"Remote connection\" on the management page."));
            }
        }
        "stop" => {
            lifecycle::stop(true)?;
            println!("{}", tr("远程入口已停止，原会话继续运行。", "The remote gateway stopped; sessions keep running."));
        }
        "start" => {
            if let Ok(s) = running() {
                println!("{}", trf!("远程入口已在运行：http://127.0.0.1:{}", "The remote gateway is already running: http://127.0.0.1:{}", s.port));
                return Ok(());
            }
            let (port, web) = options(&args[1..])?;
            private_dir(&home())?;
            let log = OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(home().join("server.log"))
                .map_err(|e| e.to_string())?;
            let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
            command
                .args(["serve", "--port", &port.to_string(), "--web-root"])
                .arg(web)
                .stdin(Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?)
                .stderr(log);
            use std::os::unix::process::CommandExt;
            let mut child = command
                .process_group(0)
                .spawn()
                .map_err(|e| e.to_string())?;
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                if let Ok(s) = running() {
                    println!(
                        "{}",
                        trf!(
                            "远程入口已启动：http://127.0.0.1:{}\n在本机运行 bca remote code 查看访问码。",
                            "The remote gateway started: http://127.0.0.1:{}\nRun bca remote code on this Mac to see the access code.",
                            s.port
                        )
                    );
                    break;
                }
                if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                    return Err(trf!(
                        "启动失败，查看 {}",
                        "Starting failed; see {}",
                        home().join("server.log").display()
                    ));
                }
                if Instant::now() >= end {
                    return Err(trf!(
                        "启动尚未完成，查看 {}",
                        "Starting has not finished yet; see {}",
                        home().join("server.log").display()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "serve" => {
            if running().is_ok() {
                return Err(tr("远程入口已运行。", "The remote gateway is already running.").into());
            }
            let (port, web) = options(&args[1..])?;
            private_dir(&home())?;
            let code = access_code(&home())?;
            block_on(server::serve(port, web, code))?;
        }
        other => return Err(trf!("不认识 {other:?}。bca remote help 看用法。", "Unknown command {other:?}. See bca remote help.")),
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    // WebSocket TLS needs an explicit provider, even without other TLS clients.
    let _ = rustls::crypto::ring::default_provider().install_default();
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bca remote: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
