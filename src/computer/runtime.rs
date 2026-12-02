use crate::platform::Canonical;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(45);
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
// A supported 1 MiB stdin payload may expand sixfold as JSON \uXXXX escapes.
const MAX_REQUEST: u64 = 6 * 1024 * 1024 + 64 * 1024;

pub(super) fn home() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("BCA_COMPUTER_HOME") { return Ok(path.into()); }
    let user = std::env::var_os("HOME").ok_or(crate::lang::tr("找不到用户目录", "Cannot find the home folder"))?;
    Ok(PathBuf::from(user).join(".bca/computer"))
}

/// The helper, installed on first need from the copy BC Agents ships (`install`).
fn helper() -> Result<PathBuf, String> {
    let path = helper_path();
    if !path.is_file() {
        if bundled_helper().is_none() {
            return Err(missing().into());
        }
        let installed = install()?;
        let helper = installed["result"]["helper"].as_str().unwrap_or_default();
        eprintln!("{}", crate::trf!("已安装 BC Agents Computer Use：{helper}；首次使用还需本人授权：bca computer permissions", "Installed BC Agents Computer Use: {helper}; on first use the person still needs to grant access: bca computer permissions"));
    }
    Ok(path)
}

const HELPER_APP: &str = "BC Agents Computer Use.app";
const MISSING: &str = "还没安装 BC Agents Computer Use 辅助程序，这份 BC Agents 也没带它；从下载包的 helpers/ 拖到 ~/Applications，或在 BC Agents 仓库运行 bash scripts/install-computer.sh";
const MISSING_EN: &str = "The BC Agents Computer Use helper is not installed, and this copy of BC Agents does not include it; drag it from helpers/ in the download into ~/Applications, or run bash scripts/install-computer.sh in the BC Agents repository";

fn missing() -> &'static str { crate::lang::tr(MISSING, MISSING_EN) }

/// The helper BC Agents ships: `BC Agents.app/Contents/Resources/helpers` beside the bundled CLI (or the app itself), the
/// download package's `helpers/` beside its `bin/bca`, else an installed BC Agents.app's.
fn bundled_helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok().and_then(|e| e.canonical().ok());
    let dir = exe.as_deref().and_then(Path::parent);
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut candidates: Vec<PathBuf> = dir.map(|d| vec![d.join("../helpers"), d.join("../Resources/helpers")]).unwrap_or_default();
    candidates.push(PathBuf::from("/Applications/BC Agents.app/Contents/Resources/helpers"));
    candidates.push(home.join("Applications/BC Agents.app/Contents/Resources/helpers"));
    candidates.into_iter().map(|d| d.join(HELPER_APP)).find(|app| app.join("Contents/MacOS/bca-computer-use-macos").is_file())
}

/// Copies the shipped helper to where `bca computer` looks for it (`~/Applications`, or `BCA_COMPUTER_HELPER`'s
/// app), checking its signature first. Does nothing when one is installed already: an in-app update keeps that one
/// in step. Permissions are the person's to grant afterwards (`permissions`).
pub fn install() -> Result<Value, String> {
    let path = helper_path();
    let app = path.parent().and_then(Path::parent).and_then(Path::parent).ok_or(crate::lang::tr("辅助程序路径不在 .app 中", "The helper path is not inside an .app"))?.to_path_buf();
    if path.is_file() {
        return Ok(json!({"ok":true,"result":{"helper":path,"application":app,"installed":"already","nextStep":"bca computer doctor"}}));
    }
    let source = bundled_helper().ok_or(missing())?;
    let parent = app.parent().ok_or(crate::lang::tr("没有安装目录", "No install folder"))?;
    fs::create_dir_all(parent).map_err(|e| crate::trf!("创建 {} 失败：{e}", "Could not create {}: {e}", parent.display()))?;
    let stage = parent.join(format!(".bca-computer-install.{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let staged = stage.join(HELPER_APP);
    let result = (|| -> Result<(), String> {
        let copied = crate::platform::command("/usr/bin/ditto").arg(&source).arg(&staged).stdin(Stdio::null()).status().map_err(|e| e.to_string())?;
        if !copied.success() { return Err(crate::lang::tr("复制辅助程序失败", "Copying the helper failed").into()); }
        let signed = crate::platform::command("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&staged)
            .stdin(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| e.to_string())?;
        if !signed.success() { return Err(crate::trf!("{} 的签名无效，未安装", "{} has an invalid signature; not installed", source.display())); }
        fs::rename(&staged, &app).map_err(|e| crate::trf!("放到 {} 失败：{e}", "Could not move it to {}: {e}", app.display()))
    })();
    let _ = fs::remove_dir_all(&stage);
    result?;
    Ok(json!({"ok":true,"result":{"helper":path,"application":app,"installed":"now","source":source,
        "nextStep":crate::lang::tr("运行 bca computer permissions，由本人在系统设置里授权", "Run bca computer permissions, and the person grants access in System Settings")}}))
}

fn helper_path() -> PathBuf {
    std::env::var_os("BCA_COMPUTER_HELPER").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Applications/BC Agents Computer Use.app/Contents/MacOS/bca-computer-use-macos")
    })
}

/// A read-only probe: never opens System Settings or requests either permission.
pub fn doctor() -> Result<Value, String> {
    let path = helper_path();
    if !path.is_file() {
        let next = if bundled_helper().is_some() {
            crate::lang::tr("运行 bca computer install（任何 bca computer 操作也会自动安装）；之后运行 bca computer permissions，由本人授权", "Run bca computer install (any bca computer action also installs it); then run bca computer permissions, and the person grants access")
        } else {
            crate::lang::tr("在 BC Agents 仓库运行 bash scripts/install-computer.sh；之后运行 bca computer permissions，由本人授权", "Run bash scripts/install-computer.sh in the BC Agents repository; then run bca computer permissions, and the person grants access")
        };
        return Ok(json!({"ok":false,"result":{"installed":false,"helper":path,"nextStep":next}}));
    }
    let app = path.parent().and_then(Path::parent).and_then(Path::parent).ok_or(crate::lang::tr("辅助程序不在 .app 中", "The helper is not inside an .app"))?;
    let signature = crate::platform::command("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(app)
        .output().map_err(|e| e.to_string())?;
    if !signature.status.success() {
        return Ok(json!({"ok":false,"result":{"installed":true,"signatureValid":false,"helper":path,"nextStep":crate::lang::tr("重新运行 scripts/install-computer.sh 修复辅助程序签名", "Run scripts/install-computer.sh again to repair the helper's signature")}}));
    }
    let permissions = permission_status(app)?;
    let ready = permissions["accessibility"] == "granted" && permissions["screenshots"] == "granted";
    Ok(json!({"ok":ready,"result":{"installed":true,"signatureValid":true,"helper":path,"application":app,"permissions":permissions,
        "nextStep":if ready { crate::lang::tr("已就绪；先列应用和窗口，再选择目标", "Ready; list apps and windows first, then choose a target") } else { crate::lang::tr("运行 bca computer permissions；在系统设置中亲自授权 application 指定的 BC Agents Computer Use.app，而非 BC Agents 主程序或旧副本。若已勾选仍未就绪，可用＋重新添加该路径并启用", "Run bca computer permissions; in System Settings the person grants access to the BC Agents Computer Use.app named by application, not the main BC Agents app or an old copy. If it is already checked but still not ready, add that path again with + and turn it on") }}}))
}

/// macOS attributes a child process's Accessibility and Screen Recording to whoever launched it:
/// spawned from a terminal, that is the terminal (BC Agents.app), not BC Agents Computer Use. Launching
/// through LaunchServices makes the helper its own responsible app, so the switch the user turns on
/// in System Settings is the one that is checked.
fn open_helper(app: &Path, args: &[&std::ffi::OsStr]) -> Command {
    let mut command = crate::platform::command("/usr/bin/open");
    command.args(["-n", "-g", "-W"]).arg(app).arg("--args").args(args);
    command
}

fn permission_status(app: &Path) -> Result<Value, String> {
    let home = home()?;
    private_dir(&home)?;
    let path = home.join(format!("permission-status-{}.json", std::process::id()));
    let _ = fs::remove_file(&path);
    let status = open_helper(app, &[std::ffi::OsStr::new("--permission-status-file"), path.as_os_str()])
        .stdin(Stdio::null()).stdout(Stdio::null()).status().map_err(|e| e.to_string())?;
    let text = fs::read_to_string(&path);
    let _ = fs::remove_file(&path);
    if !status.success() { return Err(crate::lang::tr("辅助程序没能报告权限状态", "The helper could not report its permission status").into()); }
    serde_json::from_str(&text.map_err(|e| crate::trf!("无法读取辅助程序权限状态：{e}", "Cannot read the helper's permission status: {e}"))?).map_err(|e| crate::trf!("无法读取辅助程序权限状态：{e}", "Cannot read the helper's permission status: {e}"))
}

fn private_dir(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path).map_err(|e| e.to_string())?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}

fn private_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

pub fn permissions() -> Result<(), String> {
    let binary = helper()?;
    let app = binary.parent().and_then(Path::parent).and_then(Path::parent).ok_or(crate::lang::tr("辅助程序不在 .app 中", "The helper is not inside an .app"))?;
    let status = crate::platform::command("/usr/bin/open").arg("-n").arg(app).args(["--args", "--permissions"])
        .status().map_err(|e| e.to_string())?;
    if !status.success() { return Err(crate::lang::tr("打不开 BC Agents Computer Use 权限窗口", "Cannot open the BC Agents Computer Use permissions window").into()); }
    println!("{}", crate::lang::tr("已打开 BC Agents Computer Use 权限窗口；请在系统设置中亲自授权辅助功能和屏幕录制。", "Opened the BC Agents Computer Use permissions window; the person grants Accessibility and Screen Recording in System Settings."));
    Ok(())
}

pub fn call(request: Value) -> Result<Value, String> {
    if request.to_string().len() as u64 + 1 > MAX_REQUEST {
        return Err(crate::lang::tr("请求超过传输上限，未执行任何操作", "The request is over the transfer limit; nothing was done").into());
    }
    let home = home()?;
    private_dir(&home)?;
    let socket = home.join("bridge.sock");
    let mut stream = match UnixStream::connect(&socket) {
        Ok(s) => s,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
            if request["method"] == "stop" { return Ok(json!({"ok":true,"result":{"stopped":true}})); }
            helper()?;
            let log = OpenOptions::new().create(true).append(true).mode(0o600).open(home.join("runtime.log")).map_err(|e| e.to_string())?;
            crate::platform::command(std::env::current_exe().map_err(|e| e.to_string())?)
                .args(["computer", "_serve"]).stdin(Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log)
                // Agent command runners terminate the completed command's process group.
                // The broker must survive that command so the next action keeps its snapshot.
                .process_group(0)
                .spawn().map_err(|e| e.to_string())?;
            let until = Instant::now() + Duration::from_secs(12);
            loop {
                match UnixStream::connect(&socket) {
                    Ok(s) => break s,
                    Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => return Err(crate::trf!("辅助程序没能启动：{e}；见 {}", "The helper did not start: {e}; see {}", home.join("runtime.log").display())),
                }
            }
        }
        Err(e) => return Err(e.to_string()),
    };
    exchange(&mut stream, &request)
}

pub fn persist_screenshot(response: &mut Value) {
    if response["result"]["screenshot"]["data"].is_null() { return; }
    if let Err(e) = home().and_then(|home| save_screenshot(response, &home)) {
        response["result"]["screenshot"] = Value::Null;
        response["result"]["screenshotStatus"] = json!({"state":"failed","reason":e});
    }
}

/// A small local broker keeps the native connection alive between CLI calls. Only this
/// parent process may connect to the signed helper; agents use a user-private socket.
pub fn serve() -> Result<(), String> {
    let home = home()?;
    private_dir(&home)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600)
        .open(home.join("runtime.lock")).map_err(|e| e.to_string())?;
    match lock.try_lock() {
        Ok(()) => {},
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(e) => return Err(e.to_string()),
    }
    let socket = home.join("bridge.sock");
    if let Ok(meta) = fs::symlink_metadata(&socket) {
        if !meta.file_type().is_socket() { return Err(crate::lang::tr("bridge.sock 不是 socket，未覆盖该文件", "bridge.sock is not a socket; the file was left alone").into()); }
        fs::remove_file(&socket).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut native = Native::start(&home)?;
    let mut last = Instant::now();
    let result = loop {
        let mut client = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if last.elapsed() > Duration::from_secs(300) { break Ok(()); }
                if let Some(status) = native.child.try_wait().map_err(|e| e.to_string())? {
                    break Err(crate::trf!("原生辅助程序已退出：{status}", "The native helper exited: {status}"));
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => break Err(e.to_string()),
        };
        last = Instant::now();
        // macOS inherits the listener's nonblocking flag on accepted sockets. A screenshot
        // exceeds the socket buffer, so blocking writes are needed to send the complete JSON.
        client.set_nonblocking(false).map_err(|e| e.to_string())?;
        client.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
        client.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
        let mut request = match read_request(&client) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(client, "{}", json!({"ok":false,"error":{"code":"invalid_request","message":e}}));
                continue;
            }
        };
        if request["method"] == "stop" {
            let _ = writeln!(client, "{}", json!({"ok":true,"result":{"stopped":true}}));
            break Ok(());
        }
        request["token"] = json!(native.token);
        match exchange(&mut native.stream, &request) {
            Ok(response) => { let _ = writeln!(client, "{response}"); }
            Err(e) => {
                // A timeout may follow an action: report it and stop, never replay it.
                let _ = writeln!(client, "{}", json!({"ok":false,"error":{"code":"transport_error","message":e}}));
                break Err(e);
            }
        }
    };
    drop(native);
    let _ = fs::remove_file(&socket);
    result
}

struct Native {
    stream: UnixStream,
    child: Child,
    token: String,
    directory: PathBuf,
}

fn read_request(reader: impl Read) -> Result<Value, String> {
    let mut line = String::new();
    BufReader::new(reader).take(MAX_REQUEST + 1).read_line(&mut line).map_err(|e| e.to_string())?;
    if line.len() as u64 > MAX_REQUEST { return Err(crate::lang::tr("请求超过传输上限，未执行任何操作", "The request is over the transfer limit; nothing was done").into()); }
    let request: Value = serde_json::from_str(&line).map_err(|e| crate::trf!("请求 JSON 无效，未执行任何操作：{e}", "Invalid request JSON; nothing was done: {e}"))?;
    if !request.is_object() || !request["method"].is_string() {
        return Err(crate::lang::tr("请求缺少 method，未执行任何操作", "The request has no method; nothing was done").into());
    }
    Ok(request)
}

impl Native {
    fn start(home: &Path) -> Result<Self, String> {
        let directory = home.join(format!("run-{}", std::process::id()));
        private_dir(&directory)?;
        let mut random = [0u8; 32];
        File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut random)).map_err(|e| e.to_string())?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let token_path = directory.join("token");
        private_file(&token_path).and_then(|mut f| f.write_all(token.as_bytes())).map_err(|e| e.to_string())?;
        let socket = directory.join("provider.sock");
        let binary = helper()?;
        let app = binary.parent().and_then(Path::parent).and_then(Path::parent).ok_or(crate::lang::tr("辅助程序不在 .app 中", "The helper is not inside an .app"))?;
        let owner = std::process::id().to_string();
        // `open -W` stays alive while the helper runs, so `child` still tracks the helper's lifetime.
        let mut child = open_helper(app, &[std::ffi::OsStr::new("--agent"), socket.as_os_str(), std::ffi::OsStr::new("--token-file"),
            token_path.as_os_str(), std::ffi::OsStr::new("--owner-pid"), std::ffi::OsStr::new(&owner)])
            .stdin(Stdio::null()).stdout(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        let until = Instant::now() + Duration::from_secs(10);
        let connected = loop {
            match UnixStream::connect(&socket) {
                Ok(s) => break Ok(s),
                Err(_) if Instant::now() < until && child.try_wait().map_err(|e| e.to_string())?.is_none() => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => break Err(crate::trf!("连接原生辅助程序失败：{e}", "Could not connect to the native helper: {e}")),
            }
        };
        let _ = fs::remove_file(&token_path);
        match connected {
            Ok(stream) => Ok(Self { stream, child, token, directory }),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&directory);
                Err(e)
            }
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // Closing the owner's connection makes the helper exit and cancels pending input.
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        for _ in 0..10 {
            if matches!(self.child.try_wait(), Ok(Some(_))) { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        if matches!(self.child.try_wait(), Ok(None)) { let _ = self.child.kill(); }
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn exchange(stream: &mut UnixStream, request: &Value) -> Result<Value, String> {
    stream.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    writeln!(stream, "{request}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).take(MAX_RESPONSE + 1).read_line(&mut line).map_err(|e| crate::trf!("读取操作结果失败，操作可能已发生，请先重新观察：{e}", "Could not read the result; the action may have happened, observe again first: {e}"))?;
    if line.len() as u64 > MAX_RESPONSE { return Err(crate::lang::tr("操作结果超过 64 MB，请使用 --no-screenshot", "The result is over 64 MB; use --no-screenshot").into()); }
    if line.is_empty() { return Err(crate::lang::tr("辅助程序断开，操作结果未知；请先重新观察", "The helper disconnected and the result is unknown; observe again first").into()); }
    let response: Value = serde_json::from_str(&line).map_err(|e| crate::trf!("操作结果不完整或格式错误，请先重新观察窗口：{e}", "The result is incomplete or malformed; observe the window again first: {e}"))?;
    if response["ok"].as_bool().is_none() { return Err(crate::lang::tr("辅助程序返回的结果缺少状态", "The helper's result has no status").into()); }
    if !response["id"].is_null() && response["id"] != request["id"] { return Err(crate::lang::tr("操作结果编号不匹配", "The result ID does not match the request").into()); }
    Ok(response)
}

fn save_screenshot(response: &mut Value, home: &Path) -> Result<(), String> {
    let Some(encoded) = response["result"]["screenshot"]["data"].as_str() else { return Ok(()); };
    let extension = match response["result"]["screenshot"]["format"].as_str() {
        None | Some("png") => "png",
        Some("jpeg") => "jpg",
        Some(_) => return Err(crate::lang::tr("截图格式无法识别", "Unknown screenshot format").into()),
    };
    let directory = home.join("screenshots");
    private_dir(&directory)?;
    // Decoded here, not by a `base64` child: nothing to deadlock on, and no file at all for bad data.
    let bytes = decode_base64(encoded).ok_or_else(|| crate::lang::tr("截图解码失败", "Decoding the screenshot failed"))?;
    let (path, mut file) = unique_file(&directory, extension)?;
    if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
    }
    let shot = response["result"]["screenshot"].as_object_mut().unwrap();
    shot.remove("data");
    shot.insert("path".into(), json!(path));
    Ok(())
}

/// A new private file in `directory`. The name carries the time, this process and a counter, so two
/// screenshots saved in the same clock tick (macOS gives microseconds) never collide.
fn unique_file(directory: &Path, extension: &str) -> Result<(PathBuf, File), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = directory.join(format!("{stamp}-{}-{n}.{extension}", std::process::id()));
        match private_file(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Standard base64 (`+/`, `=` padding), whitespace ignored, as `base64 -D` reads it. `None` for anything else.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits, mut padding) = (0u32, 0u32, 0usize);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        if c == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 { return None; }
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // Leftover bits must be zero padding of a 2- or 3-byte tail; `=` only fills that tail to four characters.
    let ok = acc == 0 && match bits { 0 => padding == 0, 2 => padding <= 1, 4 => padding == 0 || padding == 2, _ => false };
    ok.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn screenshot_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("bca-shots-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        home
    }

    fn shots(home: &Path) -> Vec<PathBuf> {
        fs::read_dir(home.join("screenshots")).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default()
    }

    #[test]
    fn base64_decodes_like_the_system_tool() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("aGk=\n").unwrap(), b"hi");
        assert_eq!(decode_base64("aA==").unwrap(), b"h");
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("YWJj").unwrap(), b"abc");
        for bad in ["a", "aGk=x", "a===", "aGVsbG8!", "aB=="] {
            assert_eq!(decode_base64(bad), None, "{bad}");
        }
        let all: Vec<u8> = (0..=255).collect();
        let encoded = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmqq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/w==";
        assert_eq!(decode_base64(encoded).unwrap(), all);
    }

    #[test]
    fn screenshots_saved_at_once_each_get_their_own_file() {
        let home = screenshot_home("concurrent");
        let saved: Vec<(Value, String)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..16).map(|i| {
                let home = &home;
                scope.spawn(move || {
                    let data = format!("shot number {i}");
                    let encoded = json!({"result":{"screenshot":{"format":"png","data":b64(data.as_bytes())}}});
                    let mut response = encoded;
                    save_screenshot(&mut response, home).unwrap();
                    (response, data)
                })
            }).collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        let mut paths: Vec<String> = Vec::new();
        for (response, data) in saved {
            let shot = &response["result"]["screenshot"];
            assert!(shot["data"].is_null());
            let path = shot["path"].as_str().unwrap().to_string();
            assert_eq!(fs::read(&path).unwrap(), data.as_bytes());
            paths.push(path);
        }
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 16);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn an_undecodable_screenshot_leaves_no_file_behind() {
        let home = screenshot_home("bad");
        let mut response = json!({"result":{"screenshot":{"format":"png","data":"not base64 at all!"}}});
        assert!(save_screenshot(&mut response, &home).is_err());
        assert!(shots(&home).is_empty(), "{:?}", shots(&home));
        let _ = fs::remove_dir_all(&home);
    }

    fn b64(bytes: &[u8]) -> String {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
            for i in 0..4 {
                out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    #[test]
    fn accepted_stdin_survives_json_escaping() {
        let text = "\u{0001}".repeat(1024 * 1024);
        let encoded = format!("{}\n", json!({"id":1,"method":"setValue","params":{"value":text}}));
        let request = read_request(encoded.as_bytes()).unwrap();
        assert_eq!(request["params"]["value"].as_str().unwrap().len(), 1024 * 1024);
    }

    #[test]
    fn oversized_request_is_explicitly_rejected_before_dispatch() {
        let bytes = vec![b' '; MAX_REQUEST as usize + 1];
        assert_eq!(read_request(bytes.as_slice()).unwrap_err(), "请求超过传输上限，未执行任何操作");
    }

    #[test]
    fn round_trip_keeps_native_action_verification() {
        let (mut client, mut helper) = UnixStream::pair().unwrap();
        let peer = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(helper.try_clone().unwrap()).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["params"]["text"], "两行\n文字");
            helper.write_all(b"{\"id\":7,\"ok\":true,\"result\":{\"action\":{\"verification\":{\"state\":\"unverified\"}}}}\n").unwrap();
        });
        let result = exchange(&mut client, &json!({"id":7,"method":"typeText","params":{"text":"两行\n文字"}}));
        drop(client);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(result.unwrap()["result"]["action"]["verification"]["state"], "unverified");
        peer.join().unwrap();
    }

    #[test]
    fn closed_transport_is_an_error_not_an_empty_success() {
        let (mut client, helper) = UnixStream::pair().unwrap();
        drop(helper);
        assert!(exchange(&mut client, &json!({"id":1})).is_err());
    }
}
