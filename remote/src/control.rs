//! Controller side from the command line: reach a paired remote Mac's sessions with the
//! credential the desktop app already saved, so agents can list, read and reply without
//! touching the BC Agents window on screen. Same relay route and Noise channel as the app.

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

type Result<T> = super::Result<T>;
type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
use super::lang::{tr, trf};

pub fn help() -> &'static str {
    tr(
        "控制已配对的远端 Mac（不改动本机 BC Agents 窗口）\n\nbca remote macs                                   列出桌面 App 已保存的远端 Mac\nbca remote agents [--all] [--json]                列出远端会话及状态（--all 含已退出的）\nbca remote new 项目 [claude|codex]                在远端已有项目里新开一个会话\nbca remote tell 会话 文字… [--done [秒]]          发文字并回车；--done 等它停下再返回屏幕（- 表示从标准输入读）\nbca remote keys 会话 键… [--done [秒]]            按键：enter esc tab up down left right space backspace ctrl-c，或单个字符\nbca remote wait 会话… [--all] [--timeout 秒]      等会话停下（等你回复、待批准或退出）再返回屏幕；已停着的立即返回；默认任一个停下就返回\nbca remote read 会话 [--wait 秒]                  读取远端会话当前屏幕\nbca remote close 会话                             让该会话里的 Agent 退出\nbca remote attach 会话                            在这个终端里操作远端会话（桌面 App 的终端标签用它）\nbca remote mcp                                    以 MCP 服务（stdio）提供以上能力\n\n通用：--mac 名称 或 --mac-id 主机ID（只保存一台时都可省略；同名的几台用 --mac-id，ID 见 bca remote macs 第三列，写前 6 位以上即可）。会话可写名字（claude-Workspace-7）或标题。",
        "Control a paired remote Mac (the BC Agents window on this Mac is left alone)\n\nbca remote macs                                       list the remote Macs the desktop app saved\nbca remote agents [--all] [--json]                    list remote sessions and their state (--all includes exited ones)\nbca remote new PROJECT [claude|codex]                 start a session in a project the remote already has\nbca remote tell SESSION TEXT… [--done [SECONDS]]      send text and press Enter; --done waits for it to stop, then shows the screen (- reads stdin)\nbca remote keys SESSION KEY… [--done [SECONDS]]       press keys: enter esc tab up down left right space backspace ctrl-c, or one character\nbca remote wait SESSION… [--all] [--timeout SECONDS]  wait until sessions stop (waiting for you, needing approval, or exited), then show their screens; stopped ones return at once; by default the first to stop returns\nbca remote read SESSION [--wait SECONDS]              read a remote session's current screen\nbca remote close SESSION                              make the agent in that session exit\nbca remote attach SESSION                             use a remote session in this terminal (the desktop app's terminal tabs run it)\nbca remote mcp                                        offer all of the above as an MCP server (stdio)\n\nCommon: --mac NAME or --mac-id HOST-ID (both optional when only one Mac is saved; for Macs with the same name use --mac-id, the third column of bca remote macs; its first 6 or more characters are enough). A session can be given by name (claude-Workspace-7) or title.",
    )
}

/// What `frame` says when the remote does not answer in time; `settle` and `tell` tell it from other errors.
fn timed_out() -> String {
    tr("远端响应超时", "The remote did not answer in time").into()
}

#[derive(Deserialize)]
struct Credential {
    id: String,
    key: String,
}

#[derive(Deserialize)]
struct Mac {
    name: String,
    relay: String,
    host: String,
    credential: Credential,
}

fn store_path() -> PathBuf {
    std::env::var_os("BCA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".bca/app"))
        .join("remote-macs.json")
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn load() -> Result<Vec<Mac>> {
    let path = store_path();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(trf!("无法读取已保存的远端 Mac：{e}", "Cannot read the saved remote Macs: {e}")),
    };
    let macs: Vec<Mac> = serde_json::from_slice(&bytes).map_err(|_| tr("已保存的远端 Mac 资料损坏", "The saved remote Macs are damaged"))?;
    if !macs.iter().all(usable) {
        return Err(tr("已保存的远端 Mac 资料无效，请在桌面 App 里重新配对", "The saved remote Macs are invalid; pair again in the desktop app").into());
    }
    Ok(macs)
}

/// A saved Mac is used only with well-formed ids and key, and a relay address that passes the same check as
/// `bca remote link` (so `http://localhost.example` is not taken for this machine).
fn usable(m: &Mac) -> bool {
    hex(&m.host, 32) && hex(&m.credential.id, 32) && hex(&m.credential.key, 64) && super::pairing::relay_address(&m.relay).is_ok()
}

fn pick(name: Option<&str>, id: Option<&str>) -> Result<Mac> {
    let mut macs = load()?;
    let index = select(&macs, name, id)?;
    Ok(macs.swap_remove(index))
}

/// Which saved Mac the command means. `--mac` (MCP `mac`) is a name, exactly as saved, and must belong to one
/// Mac only; `--mac-id` (`mac_id`) is a host id as `bca remote macs` prints it, or a prefix of at least 6
/// characters that only one has. Separate options, so a name can never be read as an id or the other way round.
/// Given neither, the only saved Mac; given an empty value, an error (an unset shell variable is not "default").
fn select(macs: &[Mac], name: Option<&str>, id: Option<&str>) -> Result<usize> {
    let listing = |found: &mut dyn Iterator<Item = &Mac>| {
        found.map(|m| trf!("{:?}（{}，--mac-id {}）", "{:?} ({}, --mac-id {})", m.name, m.relay, m.host)).collect::<Vec<_>>().join(tr("、", ", "))
    };
    let found: Vec<usize> = match (name, id) {
        (Some(_), Some(_)) => return Err(tr("--mac 和 --mac-id 只能给一个", "Give only one of --mac and --mac-id").into()),
        (None, None) => {
            return match macs.len() {
                1 => Ok(0),
                0 => Err(tr("还没有保存远端 Mac，请先在桌面 BC Agents 的「远程连接」里配对", "No remote Mac is saved yet; pair one under \"Remote connection\" in the desktop BC Agents first").into()),
                _ => Err(trf!("保存了多台远端 Mac，请用 --mac 名称 或 --mac-id 主机ID 指定：{}", "Several remote Macs are saved; pick one with --mac NAME or --mac-id HOST-ID: {}", listing(&mut macs.iter()))),
            };
        }
        (Some(name), None) => {
            if name.trim().is_empty() {
                return Err(tr("--mac 是空的：写远端 Mac 的名称，或不给 --mac（只保存一台时）", "--mac is empty: give the remote Mac's name, or leave --mac out (when only one is saved)").into());
            }
            macs.iter().enumerate().filter(|(_, m)| m.name == name).map(|(i, _)| i).collect()
        }
        (None, Some(id)) => {
            let id = id.trim().to_ascii_lowercase();
            if id.len() < 6 || !hex(&id, id.len()) {
                return Err(trf!("{id:?} 不是主机 ID：--mac-id 写 bca remote macs 第三列的 ID，至少 6 位", "{id:?} is not a host ID: --mac-id takes the ID in the third column of bca remote macs, at least 6 characters"));
            }
            macs.iter().enumerate().filter(|(_, m)| m.host.to_ascii_lowercase().starts_with(&id)).map(|(i, _)| i).collect()
        }
    };
    let asked = name.or(id).unwrap_or_default();
    match found[..] {
        [one] => Ok(one),
        [] => Err(trf!("没有对得上 {asked:?} 的远端 Mac。已保存：{}", "No remote Mac matches {asked:?}. Saved: {}", listing(&mut macs.iter()))),
        _ => {
            let same_host = found.iter().all(|&i| macs[i].host.eq_ignore_ascii_case(&macs[found[0]].host));
            let hint = if same_host {
                tr("这些连接使用同一个主机 ID。请用 --mac 指定唯一的连接名称；若名称也相同，可在桌面 App 忘记旧中继", "These connections share one host ID. Pick one with a unique --mac name; if the names are the same too, forget the old relay in the desktop app")
            } else {
                tr("请用唯一的完整 --mac-id，或用 --mac 指定唯一的连接名称", "Use the full, unique --mac-id, or a unique connection name with --mac")
            };
            Err(trf!("有 {} 台远端 Mac 都对得上 {asked:?}。{hint}：{}", "{} remote Macs match {asked:?}. {hint}: {}", found.len(), listing(&mut found.iter().map(|&i| &macs[i]))))
        }
    }
}

/// Joins the parts of one `agents` reply (see `agent_parts` on the remote side). A remote that predates parts
/// sends a single reply with no `more`, which is the whole list.
#[derive(Default)]
struct AgentList {
    agents: Vec<Value>,
    next: u64,
}

impl AgentList {
    fn take(&mut self, reply: &Value) -> Result<Option<Vec<Value>>> {
        let part = reply["part"].as_u64().unwrap_or(0);
        if part != self.next {
            return Err(trf!("远端会话列表缺了一段（收到第 {part} 段，应为第 {} 段）", "Part of the remote session list is missing (got part {part}, expected part {})", self.next));
        }
        self.agents.extend(reply["agents"].as_array().ok_or(tr("远端返回了无效的会话列表", "The remote sent an invalid session list"))?.iter().cloned());
        self.next += 1;
        Ok((!reply["more"].as_bool().unwrap_or(false)).then(|| std::mem::take(&mut self.agents)))
    }
}

fn key(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0)).collect()
}

struct Link {
    socket: Socket,
    cipher: bca_channel::Channel,
}

impl Link {
    async fn open(mac: &Mac) -> Result<Self> {
        let url = format!("{}/relay/view/{}", mac.relay.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1), mac.host);
        let mut request = url.into_client_request().map_err(|e| e.to_string())?;
        // The relay admits viewers from the desktop app's origin; the remote Mac still checks the pairing credential.
        request.headers_mut().insert("origin", "tauri://localhost".parse().unwrap());
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(request)).await
            .map_err(|_| tr("连接中继超时", "Connecting to the relay timed out"))?.map_err(|e| trf!("无法连接中继：{e}", "Cannot connect to the relay: {e}"))?;
        let mut cipher = bca_channel::Channel::new(true, &key(&mac.credential.key), &format!("bca-relay-v1/{}/{}", mac.host, mac.credential.id))?;
        socket.send(Message::Text(json!({"credential": mac.credential.id}).to_string().into())).await.map_err(|e| e.to_string())?;
        socket.send(Message::Binary(cipher.write(&[])?.into())).await.map_err(|e| e.to_string())?;
        let mut link = Self { socket, cipher };
        let reply = link.frame(Duration::from_secs(15)).await?;
        link.cipher.read(&reply)?;
        match link.next(Duration::from_secs(15)).await? {
            v if v["type"] == "authenticated" => Ok(link),
            v if v["type"] == "revoked" => Err(revoked()),
            v => Err(trf!("远端没有确认身份：{}", "The remote did not confirm this device: {}", v["type"])),
        }
    }

    async fn frame(&mut self, limit: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.socket.next()).await {
                Err(_) => return Err(timed_out()),
                Ok(Some(Ok(Message::Binary(bytes)))) => return Ok(bytes.to_vec()),
                // The relay speaks plain text only when the remote Mac is not connected.
                Ok(Some(Ok(Message::Text(_)))) => return Err(tr("远端 Mac 当前不在线：请确认它已联网并开着 BC Agents", "The remote Mac is offline: check that it is online with BC Agents open").into()),
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => continue,
                Ok(Some(Ok(Message::Close(_))) | None) => return Err(tr("连接已被关闭", "The connection was closed").into()),
                Ok(Some(Err(e))) => return Err(trf!("连接中断：{e}", "The connection broke: {e}")),
            }
        }
    }

    async fn next(&mut self, limit: Duration) -> Result<Value> {
        let bytes = self.frame(limit).await?;
        serde_json::from_slice(&self.cipher.read(&bytes)?).map_err(|_| tr("远端返回了无法识别的消息", "The remote sent a message this version does not understand").into())
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        let bytes = self.cipher.write(value.to_string().as_bytes())?;
        self.socket.send(Message::Binary(bytes.into())).await.map_err(|e| trf!("发送失败：{e}", "Sending failed: {e}"))
    }

    async fn request(&mut self, op: Value, reply: &str) -> Result<Value> {
        self.send(op).await?;
        loop {
            let v = self.next(Duration::from_secs(30)).await?;
            if v["id"] == 2 && v["type"] == reply { return Ok(v); }
            if v["id"] == 2 && v["type"] == "request_error" { return Err(v["message"].as_str().unwrap_or(tr("远端请求失败", "The remote request failed")).to_string()); }
        }
    }

    async fn agents(&mut self) -> Result<Vec<Value>> {
        self.send(json!({"op": "list", "id": 1, "parts": true})).await?;
        let mut list = AgentList::default();
        loop {
            let v = self.next(Duration::from_secs(15)).await?;
            if v["type"] == "agents" && v["id"] == 1 && let Some(agents) = list.take(&v)? {
                return Ok(agents);
            }
            if v["type"] == "request_error" && v["id"] == 1 {
                return Err(v["message"].as_str().unwrap_or(tr("远端没能给出会话列表", "The remote could not list its sessions")).to_string());
            }
        }
    }

    async fn session(&mut self, wanted: &str) -> Result<String> {
        resolve(&self.agents().await?, wanted)
    }

    /// Opens the terminal and returns its size once the remote side reports it ready.
    async fn attach(&mut self, name: &str, screen: &mut Option<vt100::Parser>) -> Result<()> {
        self.send(json!({"op": "open", "name": name})).await?;
        loop {
            if let Event::Ready = self.terminal(screen, Duration::from_secs(15)).await? {
                return Ok(());
            }
        }
    }

    async fn terminal(&mut self, screen: &mut Option<vt100::Parser>, limit: Duration) -> Result<Event> {
        let v = self.next(limit).await?;
        match v["type"].as_str() {
            Some("terminal") => {
                if let Some(data) = v["binary"].as_str() {
                    let bytes = STANDARD.decode(data).map_err(|_| tr("远端终端数据无效", "Invalid terminal data from the remote"))?;
                    if let Some(screen) = screen { screen.process(&bytes); }
                    return Ok(Event::Output);
                }
                let inner: Value = serde_json::from_str(v["text"].as_str().unwrap_or("")).unwrap_or(Value::Null);
                match inner["type"].as_str() {
                    Some("ready") => {
                        let rows = inner["rows"].as_u64().unwrap_or(40).clamp(1, 200) as u16;
                        let cols = inner["cols"].as_u64().unwrap_or(120).clamp(1, 512) as u16;
                        *screen = Some(vt100::Parser::new(rows, cols, 0));
                        Ok(Event::Ready)
                    }
                    Some("sent") => Ok(Event::Sent(inner["id"].as_u64().unwrap_or(0))),
                    Some("error" | "ended") => Err(inner["message"].as_str().unwrap_or(tr("远端会话已结束", "The remote session ended")).to_string()),
                    _ => Ok(Event::Other),
                }
            }
            Some("terminal_close") => Err(tr("远端会话连接已关闭", "The connection to the remote session closed").into()),
            Some("revoked") => Err(revoked()),
            _ => Ok(Event::Other),
        }
    }

    /// Feeds terminal output into the screen until nothing new arrives for `quiet`, or `limit` passes.
    async fn settle(&mut self, screen: &mut Option<vt100::Parser>, quiet: Duration, limit: Duration) -> Result<()> {
        // The first redraw after attaching can take a moment; quiet only counts once it has arrived.
        let deadline = Instant::now() + limit.max(Duration::from_secs(5));
        let mut drawn = false;
        while Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.terminal(screen, if drawn { left.min(quiet) } else { left }).await {
                Ok(Event::Output) => drawn = true,
                Ok(_) => continue,
                Err(e) if e == timed_out() => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    async fn close(mut self) {
        let _ = self.send(json!({"op": "close"})).await;
        let _ = self.socket.close(None).await;
    }
}

fn revoked() -> String {
    tr("此设备已被远端撤销，请在桌面 App 里重新配对", "The remote revoked this device; pair again in the desktop app").into()
}

/// Resolves a session by its stable name first, then by an exact title.
fn resolve(agents: &[Value], wanted: &str) -> Result<String> {
    if agents.iter().any(|a| a["name"] == wanted) {
        return Ok(wanted.to_string());
    }
    let titled: Vec<_> = agents.iter().filter(|a| a["title"] == wanted).collect();
    match titled.as_slice() {
        [one] => Ok(one["name"].as_str().unwrap_or_default().to_string()),
        [] => Err(trf!("远端没有会话 {wanted:?}。运行 bca remote agents 查看", "The remote has no session {wanted:?}. Run bca remote agents to see them")),
        _ => Err(trf!("有多个会话标题叫 {wanted:?}，请改用会话名", "Several sessions are titled {wanted:?}; use the session name instead")),
    }
}

enum Event {
    Ready,
    Output,
    Other,
    Sent(u64),
}

fn text(screen: &Option<vt100::Parser>) -> String {
    let Some(screen) = screen else { return String::new() };
    let rows: Vec<String> = screen.screen().rows(0, screen.screen().size().1).map(|r| r.trim_end().to_string()).collect();
    let end = rows.iter().rposition(|r| !r.is_empty()).map_or(0, |i| i + 1);
    rows[..end].join("\n")
}

#[derive(Default)]
struct Options {
    mac: Option<String>,
    mac_id: Option<String>,
    json: bool,
    wait: f64,
    done: Option<f64>,
    all: bool,
    rest: Vec<String>,
}

const DONE_LIMIT: f64 = 3600.0;
const STOPPED: [&str; 4] = ["idle", "needs_reply", "needs_approval", "exited"];

fn options(args: &[String]) -> Result<Options> {
    let mut o = Options { wait: 2.0, ..Default::default() };
    let mut iter = args.iter().peekable();
    let seconds = |v: Option<&String>, max: f64, flag: &str| v.and_then(|v| v.parse().ok()).filter(|v: &f64| (0.0..=max).contains(v)).ok_or(trf!("{flag} 需要 0 到 {max} 之间的秒数", "{flag} needs a number of seconds from 0 to {max}"));
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mac" => o.mac = Some(iter.next().ok_or(tr("--mac 缺少名称", "--mac needs a name"))?.clone()),
            "--mac-id" => o.mac_id = Some(iter.next().ok_or(tr("--mac-id 缺少主机 ID", "--mac-id needs a host ID"))?.clone()),
            "--json" => o.json = true,
            "--all" => o.all = true,
            "--wait" => o.wait = seconds(iter.next(), 60.0, "--wait")?,
            "--done" | "--timeout" => {
                let given = iter.peek().is_some_and(|v| v.parse::<f64>().is_ok());
                o.done = Some(if given { seconds(iter.next(), DONE_LIMIT, arg)? } else { 600.0 });
            }
            "--" => { o.rest.extend(iter.by_ref().cloned()); break; }
            _ => o.rest.push(arg.clone()),
        }
    }
    Ok(o)
}

fn key_bytes(name: &str) -> Result<String> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => "\r".into(),
        "esc" | "escape" => "\x1b".into(),
        "tab" => "\t".into(),
        "up" => "\x1b[A".into(),
        "down" => "\x1b[B".into(),
        "right" => "\x1b[C".into(),
        "left" => "\x1b[D".into(),
        "space" => " ".into(),
        "backspace" => "\x7f".into(),
        "ctrl-c" => "\x03".into(),
        _ if name.chars().count() == 1 => name.into(),
        _ => return Err(trf!("不认识的键 {name:?}：可用 enter esc tab up down left right space backspace ctrl-c 或单个字符", "Unknown key {name:?}: use enter esc tab up down left right space backspace ctrl-c, or one character")),
    })
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    if command == "mcp" { return mcp(); }
    let mut o = options(args)?;
    if command == "attach" {
        let wanted = o.rest.first().ok_or(tr("用法: bca remote attach 会话 [--mac 名称]", "Usage: bca remote attach SESSION [--mac NAME]"))?.clone();
        let mac = pick(o.mac.as_deref(), o.mac_id.as_deref())?;
        return tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(async move {
            let mut link = Link::open(&mac).await?;
            let name = link.session(&wanted).await?;
            attach(link, &name).await
        });
    }
    if command == "tell" && o.rest.len() == 2 && o.rest[1] == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| e.to_string())?;
        o.rest[1] = s;
    }
    println!("{}", execute(command, &o)?);
    Ok(())
}

fn execute(command: &str, o: &Options) -> Result<String> {
    if command == "macs" {
        return Ok(load()?.iter().map(|m| format!("{}\t{}\t{}", m.name, m.relay, m.host)).collect::<Vec<_>>().join("\n"));
    }
    let mac = pick(o.mac.as_deref(), o.mac_id.as_deref())?;
    tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(async move {
        let mut link = Link::open(&mac).await?;
        let result = act(&mut link, command, o).await;
        link.close().await;
        result
    })
}

/// Status and the time it last changed, keyed by session name.
async fn states(link: &mut Link) -> Result<std::collections::HashMap<String, (String, i64)>> {
    Ok(snapshot(&link.agents().await?))
}

fn snapshot(agents: &[Value]) -> std::collections::HashMap<String, (String, i64)> {
    agents.iter().map(|a| (
        a["name"].as_str().unwrap_or_default().to_string(),
        (a["status"].as_str().unwrap_or_default().to_string(), a["since"].as_i64().unwrap_or(0)),
    )).collect()
}

/// Waits until the named sessions have stopped after `before` (their status-change time when the
/// request began). A session still showing its old stopped state is given a short grace period to
/// start working, then counted as already stopped. Status comes from the remote Mac's own hooks,
/// so this checks a small list every two seconds instead of streaming screens.
async fn wait_for(link: &mut Link, names: &[String], before: &std::collections::HashMap<String, (String, i64)>, all: bool, limit: f64, grace: Duration) -> Result<Vec<(String, String)>> {
    let started = Instant::now();
    loop {
        let now = states(link).await?;
        let mut done = Vec::new();
        for name in names {
            let Some((status, since)) = now.get(name) else { done.push((name.clone(), "exited".to_string())); continue };
            let changed = before.get(name).is_none_or(|(_, old)| old != since);
            if STOPPED.contains(&status.as_str()) && (changed || started.elapsed() >= grace) {
                done.push((name.clone(), status.clone()));
            }
        }
        if (all && done.len() == names.len()) || (!all && !done.is_empty()) { return Ok(done); }
        if started.elapsed().as_secs_f64() >= limit {
            return Err(trf!("等了 {limit:.0} 秒仍在运行：{}", "Still running after {limit:.0} seconds: {}", names.iter().filter(|n| !done.iter().any(|(d, _)| d == *n)).cloned().collect::<Vec<_>>().join(tr("、", ", "))));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn screen_of(link: &mut Link, name: &str, settle: f64) -> Result<String> {
    let mut screen = None;
    link.attach(name, &mut screen).await?;
    link.settle(&mut screen, Duration::from_millis(800), Duration::from_secs_f64(settle.max(0.5))).await?;
    Ok(text(&screen))
}

fn label(status: &str) -> &str {
    match status {
        "needs_reply" => tr("等你回复", "waiting for you"),
        "needs_approval" => tr("待批准", "needs approval"),
        "idle" => tr("空闲", "idle"),
        "exited" => tr("已退出", "exited"),
        "running" => tr("运行中", "running"),
        "starting" => tr("启动中", "starting"),
        other => other,
    }
}

/// Largest plaintext one encrypted frame carries (`bca_channel::Channel::write`).
const FRAME_PLAINTEXT: usize = 65519;

/// The `input` request carrying `data` to the remote terminal. The terminal message is JSON inside JSON, so
/// quotes, backslashes and control characters grow with each layer: 16 KB of text can come out larger than one
/// encrypted frame. Such text is refused here, with a reason, before anything is sent.
fn input_op(data: &Value) -> Result<Value> {
    let op = json!({"op": "input", "data": data.to_string()});
    if op.to_string().len() > FRAME_PLAINTEXT {
        return Err(tr("这段文字转义后超过单条加密消息的上限（约 64 KB），请分几次发送", "Escaped, this text is over the limit of one encrypted message (about 64 KB); send it in parts").into());
    }
    Ok(op)
}

async fn send_and_maybe_wait(link: &mut Link, name: &str, before: &std::collections::HashMap<String, (String, i64)>, data: Value, ack: bool, o: &Options) -> Result<String> {
    let mut screen = None;
    link.attach(name, &mut screen).await?;
    link.send(input_op(&data)?).await?;
    if ack {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let unconfirmed = || tr("发送结果未确认，请先用 bca remote read 查看再决定是否重发", "Delivery was not confirmed; check with bca remote read before sending again").to_string();
            if left.is_zero() { return Err(unconfirmed()); }
            match link.terminal(&mut screen, left).await {
                Ok(Event::Sent(1)) => break,
                Ok(_) => continue,
                Err(e) if e == timed_out() => return Err(unconfirmed()),
                Err(e) => return Err(e),
            }
        }
    }
    let mut out = trf!("已发送到 {name}", "Sent to {name}");
    if let Some(limit) = o.done {
        let finished = wait_for(link, &[name.to_string()], before, true, limit, Duration::from_secs(20)).await?;
        out += &trf!("\n状态：{}\n\n{}", "\nState: {}\n\n{}", label(&finished[0].1), screen_of(link, name, 1.0).await?);
    } else if o.wait > 0.0 {
        link.settle(&mut screen, Duration::from_millis(800), Duration::from_secs_f64(o.wait)).await?;
        out += &format!("\n\n{}", text(&screen));
    }
    Ok(out)
}

async fn act(link: &mut Link, command: &str, o: &Options) -> Result<String> {
    match command {
        "agents" => {
            let agents: Vec<Value> = link.agents().await?.into_iter().filter(|a| o.all || a["status"] != "exited").collect();
            if o.json { return Ok(Value::Array(agents).to_string()); }
            Ok(agents.iter().map(|a| {
                let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
                format!("{}\t{}\t{}\t{}", s("name"), label(&s("status")), s("task_title"), s("title"))
            }).collect::<Vec<_>>().join("\n"))
        }
        "read" => {
            let wanted = o.rest.first().ok_or(tr("用法：bca remote read 会话 [--wait 秒]", "Usage: bca remote read SESSION [--wait SECONDS]"))?;
            let name = link.session(wanted).await?;
            screen_of(link, &name, o.wait).await
        }
        "tell" => {
            let (wanted, words) = o.rest.split_first().ok_or(tr("用法：bca remote tell 会话 文字…", "Usage: bca remote tell SESSION TEXT…"))?;
            let message = words.join(" ").trim_end().to_string();
            if message.is_empty() { return Err(tr("没有要发送的文字", "There is no text to send").into()); }
            if message.len() > 16 * 1024 { return Err(tr("每次最多发送 16 KB", "At most 16 KB can be sent at a time").into()); }
            // Same paste-then-Enter path the desktop reply box uses, so multi-line text arrives as one message.
            let paste = json!({"type": "paste", "id": 1, "text": message});
            input_op(&paste)?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            send_and_maybe_wait(link, &name, &snapshot(&agents), paste, true, o).await
        }
        "keys" => {
            let (wanted, keys) = o.rest.split_first().ok_or(tr("用法：bca remote keys 会话 键…", "Usage: bca remote keys SESSION KEY…"))?;
            if keys.is_empty() { return Err(tr("没有要按的键", "There are no keys to press").into()); }
            let data = keys.iter().map(|k| key_bytes(k)).collect::<Result<String>>()?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            send_and_maybe_wait(link, &name, &snapshot(&agents), json!({"type": "input", "data": data}), false, o).await
        }
        "wait" => {
            if o.rest.is_empty() { return Err(tr("用法：bca remote wait 会话… [--all] [--timeout 秒]", "Usage: bca remote wait SESSION… [--all] [--timeout SECONDS]").into()); }
            let agents = link.agents().await?;
            let names = o.rest.iter().map(|w| resolve(&agents, w)).collect::<Result<Vec<_>>>()?;
            let before = snapshot(&agents);
            // Nothing was just sent here, so a session that is already stopped is already done.
            let stopped: Vec<(String, String)> = names.iter().filter_map(|n| match before.get(n) {
                Some((status, _)) if STOPPED.contains(&status.as_str()) => Some((n.clone(), status.clone())),
                None => Some((n.clone(), "exited".to_string())),
                _ => None,
            }).collect();
            let finished = if (o.all && stopped.len() == names.len()) || (!o.all && !stopped.is_empty()) { stopped }
                else { wait_for(link, &names, &before, o.all, o.done.unwrap_or(600.0), Duration::ZERO).await? };
            let mut out = Vec::new();
            for (name, status) in finished {
                let screen = if status == "exited" { String::new() } else { screen_of(link, &name, 1.0).await? };
                out.push(trf!("== {name}：{}\n{screen}", "== {name}: {}\n{screen}", label(&status)));
            }
            Ok(out.join("\n\n"))
        }
        "close" => {
            let wanted = o.rest.first().ok_or(tr("用法：bca remote close 会话", "Usage: bca remote close SESSION"))?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            let kind = agents.iter().find(|a| a["name"] == name.as_str()).and_then(|a| a["kind"].as_str().map(str::to_string)).unwrap_or_default();
            let command = match kind.as_str() { "claude" => "/exit", "codex" => "/quit", other => return Err(trf!("不知道怎么让 {other:?} 类会话退出", "BC Agents does not know how to make a {other:?} session exit")) };
            let before = snapshot(&agents);
            send_and_maybe_wait(link, &name, &before, json!({"type": "paste", "id": 1, "text": command}), true, &Options::default()).await?;
            let finished = wait_for(link, &[name.clone()], &before, true, 30.0, Duration::from_secs(20)).await?;
            Ok(trf!("{name}：{}", "{name}: {}", label(&finished[0].1)))
        }
        "new" => {
            let (project, rest) = o.rest.split_first().ok_or(tr("用法：bca remote new 项目 [claude|codex]", "Usage: bca remote new PROJECT [claude|codex]"))?;
            let kind = rest.first().map(String::as_str).unwrap_or("claude");
            let catalog = link.request(json!({"op": "catalog", "id": 2}), "catalog").await?;
            let projects = catalog["catalog"]["projects"].as_array().cloned().unwrap_or_default();
            let path = projects.iter().find(|p| p["name"] == project.as_str() || p["path"] == project.as_str())
                .and_then(|p| p["path"].as_str().map(str::to_string))
                .ok_or_else(|| trf!("远端没有项目 {project:?}。可用：{}", "The remote has no project {project:?}. Available: {}", projects.iter().filter_map(|p| p["name"].as_str()).collect::<Vec<_>>().join(tr("、", ", "))))?;
            // A create whose reply is lost may still have happened, so never retry it automatically.
            let created = link.request(json!({"op": "create", "id": 2, "project": path, "kind": kind}), "created").await
                .map_err(|e| trf!("{e}（是否已创建未确认，请先运行 bca remote agents 查看）", "{e} (whether it was created is not confirmed; run bca remote agents before trying again)"))?;
            Ok(created["name"].as_str().unwrap_or_default().to_string())
        }
        other => Err(trf!("不认识 {other:?}。\n\n{}", "Unknown command {other:?}.\n\n{}", help())),
    }
}

// ---------- MCP (stdio JSON-RPC) ----------

fn tools() -> Value {
    let session = json!({"type": "string", "description": tr("会话名（如 claude-Workspace-7）或完整标题", "Session name (like claude-Workspace-7) or its full title")});
    let mac = json!({"type": "string", "description": tr("远端 Mac 名称（与保存的完全一致）；只保存一台时可省略；同名的几台改用 mac_id", "The remote Mac's name, exactly as saved; optional when only one is saved; for Macs with the same name use mac_id")});
    let mac_id = json!({"type": "string", "description": tr("远端 Mac 的主机 ID（bca remote macs 第三列，或其中只属于一台的前 6 位以上）；不要和 mac 同时给", "The remote Mac's host ID (third column of bca remote macs, or its first 6 or more characters if only one Mac has them); do not give it together with mac")});
    let done = json!({"type": "number", "description": tr("等会话停下（等回复、待批准或退出）的最长秒数；给了就等它做完再返回屏幕", "Longest wait, in seconds, for the session to stop (waiting for a reply, needing approval, or exited); when given, the screen comes back once it is done")});
    json!([
        {"name": "remote_agents", "description": tr("列出远端 Mac 上的会话：名字、状态、任务、标题。默认不含已退出的。", "List the sessions on the remote Mac: name, state, task, title. Exited ones are left out by default."), "inputSchema": {"type": "object", "properties": {"include_exited": {"type": "boolean"}, "mac": mac, "mac_id": mac_id}}},
        {"name": "remote_read", "description": tr("读取远端会话当前一屏的文字。", "Read the text on a remote session's current screen."), "inputSchema": {"type": "object", "properties": {"session": session, "mac": mac, "mac_id": mac_id}, "required": ["session"]}},
        {"name": "remote_tell", "description": tr("给远端会话发一段文字并回车（回答它的追问也用这个）。给 done_seconds 时，等它做完停下再返回结果屏幕，无需轮询。", "Send text to a remote session and press Enter (also how to answer its questions). With done_seconds, waits until it is done and returns the resulting screen, no polling needed."), "inputSchema": {"type": "object", "properties": {"session": session, "text": {"type": "string"}, "done_seconds": done, "mac": mac, "mac_id": mac_id}, "required": ["session", "text"]}},
        {"name": "remote_keys", "description": tr("在远端会话里按键，用于确认框或选项：enter esc tab up down left right space backspace ctrl-c，或单个字符如 1、y。", "Press keys in a remote session, for confirmations or choices: enter esc tab up down left right space backspace ctrl-c, or one character such as 1 or y."), "inputSchema": {"type": "object", "properties": {"session": session, "keys": {"type": "array", "items": {"type": "string"}}, "done_seconds": done, "mac": mac, "mac_id": mac_id}, "required": ["session", "keys"]}},
        {"name": "remote_wait", "description": tr("等一个或多个远端会话停下再返回它们的屏幕；已停着的立即返回。刚发完消息请改用 remote_tell 的 done_seconds。默认任一个停下就返回，all=true 时等全部。", "Wait until one or more remote sessions stop, then return their screens; stopped ones return at once. Right after sending a message, use remote_tell's done_seconds instead. Returns when the first stops, or when all have with all=true."), "inputSchema": {"type": "object", "properties": {"sessions": {"type": "array", "items": {"type": "string"}}, "all": {"type": "boolean"}, "timeout_seconds": {"type": "number"}, "mac": mac, "mac_id": mac_id}, "required": ["sessions"]}},
        {"name": "remote_new", "description": tr("在远端已登记的项目里新开一个 Claude 或 Codex 会话，返回会话名。", "Start a Claude or Codex session in a project the remote has registered; returns the session name."), "inputSchema": {"type": "object", "properties": {"project": {"type": "string"}, "kind": {"type": "string", "enum": ["claude", "codex"]}, "mac": mac, "mac_id": mac_id}, "required": ["project"]}},
        {"name": "remote_close", "description": tr("让远端会话里的 Agent 退出。", "Make the agent in a remote session exit."), "inputSchema": {"type": "object", "properties": {"session": session, "mac": mac, "mac_id": mac_id}, "required": ["session"]}}
    ])
}

fn call(name: &str, args: &Value) -> Result<String> {
    let s = |k: &str| args[k].as_str().map(str::to_string);
    let list = |k: &str| args[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
    let seconds = |k: &str| args[k].as_f64().map(|v| v.clamp(1.0, DONE_LIMIT));
    // Left out means "no Mac given"; present but not a string (null included) is a mistake.
    let text = |k: &str| match args.get(k) {
        None => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.clone())),
        Some(_) => Err(trf!("参数 {k} 要是字符串", "Argument {k} must be a string")),
    };
    let mut o = Options { mac: text("mac")?, mac_id: text("mac_id")?, wait: 2.0, ..Default::default() };
    let need = |k: &str| s(k).ok_or(trf!("缺少参数 {k}", "Missing argument {k}"));
    let command = match name {
        "remote_agents" => { o.all = args["include_exited"].as_bool().unwrap_or(false); "agents" }
        "remote_read" => { o.rest = vec![need("session")?]; "read" }
        "remote_tell" => { o.rest = vec![need("session")?, need("text")?]; o.done = seconds("done_seconds"); o.wait = 0.0; "tell" }
        "remote_keys" => { o.rest = std::iter::once(need("session")?).chain(list("keys")).collect(); o.done = seconds("done_seconds"); o.wait = 1.0; "keys" }
        "remote_wait" => { o.rest = list("sessions"); o.all = args["all"].as_bool().unwrap_or(false); o.done = seconds("timeout_seconds"); "wait" }
        "remote_new" => { o.rest = vec![need("project")?, s("kind").unwrap_or_else(|| "claude".into())]; "new" }
        "remote_close" => { o.rest = vec![need("session")?]; "close" }
        other => return Err(trf!("没有工具 {other}", "No tool named {other}")),
    };
    execute(command, &o)
}

fn mcp() -> Result<()> {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = request.get("id").cloned() else { continue }; // notifications need no reply
        let params = &request["params"];
        let reply = match request["method"].as_str().unwrap_or("") {
            "initialize" => json!({"protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"), "capabilities": {"tools": {}}, "serverInfo": {"name": "bca-remote", "version": env!("CARGO_PKG_VERSION")}}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => match call(params["name"].as_str().unwrap_or(""), &params["arguments"]) {
                Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            },
            "ping" => json!({}),
            other => {
                writeln!(stdout, "{}", json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": trf!("不支持 {other}", "Not supported: {other}")}})).map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                continue;
            }
        };
        writeln!(stdout, "{}", json!({"jsonrpc": "2.0", "id": id, "result": reply})).map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_state_has_a_label_and_unknown_ones_pass_through() {
        assert_eq!(label("starting"), "启动中");
        assert_eq!(label("running"), "运行中");
        assert_eq!(label("needs_reply"), "等你回复");
        assert_eq!(label("something_new"), "something_new");
    }

    fn saved(name: &str, host: char) -> Mac {
        Mac { name: name.into(), relay: "https://relay.example".into(), host: host.to_string().repeat(32),
            credential: Credential { id: "2".repeat(32), key: "3".repeat(64) } }
    }

    #[test]
    fn a_session_list_in_parts_is_joined_and_an_old_single_reply_still_reads() {
        let mut list = AgentList::default();
        assert_eq!(list.take(&json!({"type":"agents","id":1,"part":0,"more":true,"agents":[{"name":"a"}]})).unwrap(), None);
        assert_eq!(list.take(&json!({"type":"agents","id":1,"part":1,"more":false,"agents":[{"name":"b"}]})).unwrap(),
            Some(vec![json!({"name":"a"}), json!({"name":"b"})]));
        assert_eq!(AgentList::default().take(&json!({"type":"agents","id":1,"agents":[{"name":"c"}]})).unwrap(), Some(vec![json!({"name":"c"})]));
        let mut gap = AgentList::default();
        gap.take(&json!({"part":0,"more":true,"agents":[]})).unwrap();
        assert!(gap.take(&json!({"part":2,"more":false,"agents":[]})).is_err());
    }

    #[test]
    fn two_macs_with_the_default_name_are_told_apart_by_host_id() {
        let macs = [saved("远程 Mac", 'a'), saved("远程 Mac", 'b'), saved("Office", 'c')];
        let name = |n: &str| select(&macs, Some(n), None);
        let id = |i: &str| select(&macs, None, Some(i));
        let err = name("远程 Mac").unwrap_err();
        assert!(err.contains("2 台") && err.contains(&format!("--mac-id {}", "a".repeat(32))) && err.contains(&format!("--mac-id {}", "b".repeat(32))), "{err}");
        assert_eq!(id(&"b".repeat(32)).unwrap(), 1);
        assert_eq!(id(&"B".repeat(32)).unwrap(), 1);
        assert_eq!(id("bbbbbb").unwrap(), 1);
        assert!(id("bbb").unwrap_err().contains("至少 6 位"));
        assert!(id("Office").is_err());
        assert_eq!(name("Office").unwrap(), 2);
        assert!(select(&macs, None, None).unwrap_err().contains("--mac"));
        assert!(select(&macs, Some("Office"), Some("cccccc")).unwrap_err().contains("只能给一个"));
        assert!(name("加州 Mac").unwrap_err().contains("没有对得上"));
        assert_eq!(select(&macs[2..], None, None).unwrap(), 0);
        let shared_prefix = [saved("x", 'a'), Mac { host: format!("{}{}", "a".repeat(8), "f".repeat(24)), ..saved("y", 'a') }];
        assert!(select(&shared_prefix, None, Some("aaaaaaaa")).unwrap_err().contains("2 台"));
    }

    #[test]
    fn names_and_host_ids_never_stand_for_each_other() {
        // A is named with B's full id, C with B's prefix, D with the old `id:` spelling of it.
        let b = saved("Lab", 'b');
        let macs = [saved(&b.host, 'a'), b, saved("bbbbbb", 'c'), saved("id:bbbbbb", 'd')];
        assert_eq!(select(&macs, Some(&"b".repeat(32)), None).unwrap(), 0);
        assert_eq!(select(&macs, None, Some(&"b".repeat(32))).unwrap(), 1);
        assert_eq!(select(&macs, Some("bbbbbb"), None).unwrap(), 2);
        assert_eq!(select(&macs, None, Some("bbbbbb")).unwrap(), 1);
        assert_eq!(select(&macs, Some("id:bbbbbb"), None).unwrap(), 3, "a saved name that starts with id: is still a name");
    }

    #[test]
    fn a_host_saved_on_two_relays_can_be_selected_by_connection_name() {
        let old = saved("Lab", 'a');
        let current = Mac { relay: "https://new-relay.example".into(), ..saved("Lab 2", 'a') };
        let macs = [old, current];
        let error = select(&macs, None, Some(&macs[0].host)).unwrap_err();
        assert!(error.contains("使用同一个主机 ID"), "{error}");
        assert!(error.contains("--mac 指定唯一的连接名称"), "{error}");
        for mac in &macs {
            assert!(error.contains(&mac.name) && error.contains(&mac.relay), "{error}");
        }
        assert_eq!(select(&macs, Some("Lab 2"), None).unwrap(), 1);
    }

    #[test]
    fn options_keep_text_and_flags_apart() {
        let o = options(&["claude-1".into(), "--mac".into(), "美国 Mac".into(), "你好".into(), "--".into(), "--json".into()]).unwrap();
        assert_eq!(o.mac.as_deref(), Some("美国 Mac"));
        assert!(!o.json);
        assert_eq!(o.rest, ["claude-1", "你好", "--json"]);
        assert!(options(&["--wait".into(), "99".into()]).is_err());
    }

    #[test]
    fn an_explicit_empty_mac_is_an_error_even_with_one_saved() {
        let one = [saved("Office", 'c')];
        assert!(select(&one, Some(""), None).unwrap_err().contains("空"));
        assert!(select(&one, Some("  "), None).is_err());
        assert!(select(&one, None, Some("")).is_err());
        assert_eq!(select(&one, None, None).unwrap(), 0);
        let o = options(&["agents".into(), "--mac".into(), "".into()]).unwrap();
        assert_eq!(o.mac.as_deref(), Some(""));
        assert!(call("remote_agents", &json!({"mac": 7})).unwrap_err().contains("字符串"));
        assert!(call("remote_agents", &json!({"mac": null})).unwrap_err().contains("字符串"));
        assert!(call("remote_agents", &json!({"mac_id": null})).unwrap_err().contains("字符串"));
    }

    #[test]
    fn done_flag_has_a_default_and_keys_map_to_terminal_bytes() {
        assert_eq!(options(&["s".into(), "--done".into()]).unwrap().done, Some(600.0));
        let o = options(&["s".into(), "--done".into(), "90".into(), "继续".into()]).unwrap();
        assert_eq!((o.done, o.rest.clone()), (Some(90.0), vec!["s".to_string(), "继续".to_string()]));
        assert_eq!(key_bytes("Down").unwrap(), "\x1b[B");
        assert_eq!(key_bytes("ctrl-c").unwrap(), "\x03");
        assert_eq!(key_bytes("1").unwrap(), "1");
        assert!(key_bytes("f13").is_err());
    }

    #[test]
    fn mcp_tools_match_the_commands_they_call() {
        let names: Vec<_> = tools().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["remote_agents", "remote_read", "remote_tell", "remote_keys", "remote_wait", "remote_new", "remote_close"]);
        assert!(call("remote_tell", &json!({"text": "hi"})).unwrap_err().contains("session"));
        assert!(call("nope", &json!({})).is_err());
    }

    #[test]
    fn screen_text_drops_trailing_blank_rows() {
        let mut parser = vt100::Parser::new(5, 20, 0);
        parser.process("第一行\r\n  second  \r\n".as_bytes());
        assert_eq!(text(&Some(parser)), "第一行\n  second");
        assert_eq!(text(&None), "");
    }

    #[test]
    fn a_saved_relay_is_checked_by_host_not_by_prefix() {
        let mac = |relay: &str| Mac { relay: relay.into(), ..saved("m", 'a') };
        for good in ["https://relay.example", "http://127.0.0.1:3843", "http://localhost:3843", "http://[::1]:3843"] {
            assert!(usable(&mac(good)), "{good}");
        }
        for bad in ["http://localhost.attacker.example", "http://127.0.0.1.attacker.example", "http://localhost@attacker.example", "https://relay.example/?q", "http://relay.example"] {
            assert!(!usable(&mac(bad)), "{bad}");
        }
    }

    #[test]
    fn a_paste_too_large_once_escaped_is_refused_before_sending() {
        let plain = json!({"type": "paste", "id": 1, "text": "a".repeat(16 * 1024)});
        assert!(input_op(&plain).is_ok());
        // 16 KB of control characters: each becomes \u0001 inside the inner JSON and \\u0001 in the outer.
        let escaped = json!({"type": "paste", "id": 1, "text": "\u{1}".repeat(16 * 1024)});
        let refused = input_op(&escaped).unwrap_err();
        assert!(refused.contains("64 KB"), "{refused}");
        // What is accepted always fits one encrypted frame.
        let binding = "bca-relay-v1/test";
        let mut controller = bca_channel::Channel::new(true, &[1u8; 32], binding).unwrap();
        let mut host = bca_channel::Channel::new(false, &[1u8; 32], binding).unwrap();
        host.read(&controller.write(&[]).unwrap()).unwrap();
        controller.read(&host.write(&[]).unwrap()).unwrap();
        let quotes = json!({"type": "paste", "id": 1, "text": "\"".repeat(16 * 1024 - 64)});
        assert!(controller.write(input_op(&quotes).unwrap().to_string().as_bytes()).is_ok());
    }

    #[test]
    fn talks_to_a_host_over_the_same_noise_binding() {
        let binding = format!("bca-relay-v1/{}/{}", "a".repeat(32), "b".repeat(32));
        let secret = key(&"c".repeat(64));
        let mut controller = bca_channel::Channel::new(true, &secret, &binding).unwrap();
        let mut host = bca_channel::Channel::new(false, &secret, &binding).unwrap();
        host.read(&controller.write(&[]).unwrap()).unwrap();
        controller.read(&host.write(&[]).unwrap()).unwrap();
        let wire = controller.write(br#"{"op":"list","id":1}"#).unwrap();
        assert_eq!(host.read(&wire).unwrap(), br#"{"op":"list","id":1}"#);
    }
}

/// The terminal's size, from the terminal this runs in.
fn window_size() -> Option<(u16, u16)> {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ fills `size`, which lives for the call.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_col > 0 && size.ws_row > 0).then(|| (size.ws_col.min(512), size.ws_row.min(200)))
}

/// Puts the terminal this runs in into raw mode (keys go through as typed, nothing echoed) and back when dropped.
struct RawMode(Option<String>);

impl RawMode {
    fn enter() -> Self {
        let stty = |args: &[&str]| std::process::Command::new("stty").args(args).stdin(std::process::Stdio::inherit()).output().ok();
        let saved = stty(&["-g"]).filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        if saved.is_some() {
            stty(&["raw", "-echo"]);
        }
        RawMode(saved)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(saved) = &self.0 {
            let _ = std::process::Command::new("stty").arg(saved).stdin(std::process::Stdio::inherit()).status();
        }
    }
}

/// `bca remote attach`: a remote session's terminal on this one, until it ends or the connection closes. Keys go
/// to it as typed, its output comes back as sent, and this terminal's size follows along. The desktop app runs it
/// in a terminal tab to show another machine's conversation.
async fn attach(mut link: Link, name: &str) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _raw = RawMode::enter();
    link.send(json!({"op": "open", "name": name})).await?;
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut resized = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()).map_err(|e| e.to_string())?;
    let mut keys = vec![0u8; 8192];
    let resize = |cols: u16, rows: u16| json!({"op": "input", "data": json!({"type": "resize", "cols": cols, "rows": rows}).to_string()});
    loop {
        enum Step { Keys(usize), Resized, Frame(Option<std::result::Result<Message, tokio_tungstenite::tungstenite::Error>>) }
        let step = tokio::select! {
            read = stdin.read(&mut keys) => Step::Keys(read.unwrap_or(0)),
            _ = resized.recv() => Step::Resized,
            frame = link.socket.next() => Step::Frame(frame),
        };
        match step {
            Step::Keys(0) => break,
            Step::Keys(n) => {
                let data = String::from_utf8_lossy(&keys[..n]).into_owned();
                link.send(json!({"op": "input", "data": json!({"type": "input", "data": data}).to_string()})).await?;
            }
            Step::Resized => {
                if let Some((cols, rows)) = window_size() {
                    link.send(resize(cols, rows)).await?;
                }
            }
            Step::Frame(Some(Ok(Message::Binary(bytes)))) => {
                let v: Value = serde_json::from_slice(&link.cipher.read(&bytes)?).unwrap_or(Value::Null);
                match v["type"].as_str() {
                    Some("terminal") if v["binary"].is_string() => {
                        let bytes = STANDARD.decode(v["binary"].as_str().unwrap_or_default()).map_err(|_| tr("远端终端数据无效", "Invalid terminal data from the remote"))?;
                        stdout.write_all(&bytes).await.map_err(|e| e.to_string())?;
                        stdout.flush().await.map_err(|e| e.to_string())?;
                    }
                    Some("terminal") => {
                        let inner: Value = serde_json::from_str(v["text"].as_str().unwrap_or("")).unwrap_or(Value::Null);
                        match inner["type"].as_str() {
                            Some("ready") => {
                                if let Some((cols, rows)) = window_size() {
                                    link.send(resize(cols, rows)).await?;
                                }
                            }
                            Some("ended") => return Ok(()),
                            Some("error") => return Err(inner["message"].as_str().unwrap_or_default().to_string()),
                            _ => {}
                        }
                    }
                    Some("terminal_close") => return Ok(()),
                    Some("revoked") => return Err(revoked()),
                    _ => {}
                }
            }
            Step::Frame(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => {}
            Step::Frame(_) => return Err(tr("连接已被关闭", "The connection was closed").into()),
        }
    }
    link.close().await;
    Ok(())
}
