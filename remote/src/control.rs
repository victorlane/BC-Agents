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

pub fn help() -> &'static str {
    "Control a paired remote machine (the BC Agents window on this computer is left alone)\n\nbca remote macs                                       list the remote Macs the desktop app saved\nbca remote agents [--all] [--json]                    list remote sessions and their state (--all includes exited ones)\nbca remote new PROJECT [claude|codex]                 start a session in a project the remote already has\nbca remote tell SESSION TEXT… [--done [SECONDS]]      send text and press Enter; --done waits for it to stop, then shows the screen (- reads stdin)\nbca remote keys SESSION KEY… [--done [SECONDS]]       press keys: enter esc tab up down left right space backspace ctrl-c, or one character\nbca remote wait SESSION… [--all] [--timeout SECONDS]  wait until sessions stop (waiting for you, needing approval, or exited), then show their screens; stopped ones return at once; by default the first to stop returns\nbca remote read SESSION [--wait SECONDS]              read a remote session's current screen\nbca remote close SESSION                              make the agent in that session exit\nbca remote attach SESSION                             use a remote session in this terminal (the desktop app's terminal tabs run it)\nbca remote requests [--json]                          devices waiting to join that machine, with the code each shows\nbca remote allow REQUEST-ID / refuse REQUEST-ID       approve or turn down one of them from this already-approved device\nbca remote checkpoints [--json]                       the checkpoints on that machine (what a conversation needs to continue elsewhere)\nbca remote checkpoint-pull DIR                        copy its newer checkpoints into DIR/<conversation>/\nbca remote pair-with ADDRESS [NAME]                   ask the machine of a pairing address to approve this computer, then save it\nbca remote projects [--json]                          the projects that machine knows, with their git origin, and the agents it can start\nbca remote provision FOLDER                           that machine's copy of this folder's project: its own checkout, else cloned or copied there; prints the path\nbca remote mcp                                        offer all of the above as an MCP server (stdio)\n\nCommon: --mac NAME or --mac-id HOST-ID (both optional when only one Mac is saved; for Macs with the same name use --mac-id, the third column of bca remote macs; its first 6 or more characters are enough). A session can be given by name (claude-Workspace-7) or title."
}

/// What `frame` says when the remote does not answer in time; `settle` and `tell` tell it from other errors.
fn timed_out() -> String {
    "The remote did not answer in time".into()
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
        Err(e) => return Err(format!("Cannot read the saved remote Macs: {e}")),
    };
    let macs: Vec<Mac> = serde_json::from_slice(&bytes).map_err(|_| "The saved remote Macs are damaged")?;
    if !macs.iter().all(usable) {
        return Err("The saved remote Macs are invalid; pair again in the desktop app".into());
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
        found.map(|m| format!("{:?} ({}, --mac-id {})", m.name, m.relay, m.host)).collect::<Vec<_>>().join(", ")
    };
    let found: Vec<usize> = match (name, id) {
        (Some(_), Some(_)) => return Err("Give only one of --mac and --mac-id".into()),
        (None, None) => {
            return match macs.len() {
                1 => Ok(0),
                0 => Err("No remote Mac is saved yet; pair one under \"Remote connection\" in the desktop BC Agents first".into()),
                _ => Err(format!("Several remote Macs are saved; pick one with --mac NAME or --mac-id HOST-ID: {}", listing(&mut macs.iter()))),
            };
        }
        (Some(name), None) => {
            if name.trim().is_empty() {
                return Err("--mac is empty: give the remote Mac's name, or leave --mac out (when only one is saved)".into());
            }
            macs.iter().enumerate().filter(|(_, m)| m.name == name).map(|(i, _)| i).collect()
        }
        (None, Some(id)) => {
            let id = id.trim().to_ascii_lowercase();
            if id.len() < 6 || !hex(&id, id.len()) {
                return Err(format!("{id:?} is not a host ID: --mac-id takes the ID in the third column of bca remote macs, at least 6 characters"));
            }
            macs.iter().enumerate().filter(|(_, m)| m.host.to_ascii_lowercase().starts_with(&id)).map(|(i, _)| i).collect()
        }
    };
    let asked = name.or(id).unwrap_or_default();
    match found[..] {
        [one] => Ok(one),
        [] => Err(format!("No remote Mac matches {asked:?}. Saved: {}", listing(&mut macs.iter()))),
        _ => {
            let same_host = found.iter().all(|&i| macs[i].host.eq_ignore_ascii_case(&macs[found[0]].host));
            let hint = if same_host {
                "These connections share one host ID. Pick one with a unique --mac name; if the names are the same too, forget the old relay in the desktop app"
            } else {
                "Use the full, unique --mac-id, or a unique connection name with --mac"
            };
            Err(format!("{} remote Macs match {asked:?}. {hint}: {}", found.len(), listing(&mut found.iter().map(|&i| &macs[i]))))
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
            return Err(format!("Part of the remote session list is missing (got part {part}, expected part {})", self.next));
        }
        self.agents.extend(reply["agents"].as_array().ok_or("The remote sent an invalid session list")?.iter().cloned());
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
        let mut link = Self::connect(&mac.relay, &mac.host, &mac.credential.id, &mac.credential.key).await?;
        match link.next(Duration::from_secs(15)).await? {
            v if v["type"] == "authenticated" => Ok(link),
            v if v["type"] == "revoked" => Err(revoked()),
            v => Err(format!("The remote did not confirm this device: {}", v["type"])),
        }
    }

    /// Reaches `host` through `relay` (or the gateway itself, at its tailnet address) as `credential` with `key`
    /// (hex), and completes the encrypted channel's handshake.
    async fn connect(relay: &str, host: &str, credential: &str, key_hex: &str) -> Result<Self> {
        let url = format!("{}/relay/view/{}", relay.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1), host);
        let mut request = url.into_client_request().map_err(|e| e.to_string())?;
        // The relay admits viewers from the desktop app's origin; the remote Mac still checks the pairing credential.
        request.headers_mut().insert("origin", "tauri://localhost".parse().unwrap());
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(request)).await
            .map_err(|_| "Connecting to the relay timed out")?.map_err(|e| format!("Cannot connect to the relay: {e}"))?;
        let mut cipher = bca_channel::Channel::new(true, &key(key_hex), &format!("bca-relay-v1/{host}/{credential}"))?;
        socket.send(Message::Text(json!({"credential": credential}).to_string().into())).await.map_err(|e| e.to_string())?;
        socket.send(Message::Binary(cipher.write(&[])?.into())).await.map_err(|e| e.to_string())?;
        let mut link = Self { socket, cipher };
        let reply = link.frame(Duration::from_secs(15)).await?;
        link.cipher.read(&reply)?;
        Ok(link)
    }

    async fn frame(&mut self, limit: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.socket.next()).await {
                Err(_) => return Err(timed_out()),
                Ok(Some(Ok(Message::Binary(bytes)))) => return Ok(bytes.to_vec()),
                // The relay speaks plain text only when the remote Mac is not connected.
                Ok(Some(Ok(Message::Text(_)))) => return Err("The remote Mac is offline: check that it is online with BC Agents open".into()),
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => continue,
                Ok(Some(Ok(Message::Close(_))) | None) => return Err("The connection was closed".into()),
                Ok(Some(Err(e))) => return Err(format!("The connection broke: {e}")),
            }
        }
    }

    async fn next(&mut self, limit: Duration) -> Result<Value> {
        let bytes = self.frame(limit).await?;
        serde_json::from_slice(&self.cipher.read(&bytes)?).map_err(|_| "The remote sent a message this version does not understand".into())
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        let bytes = self.cipher.write(value.to_string().as_bytes())?;
        self.socket.send(Message::Binary(bytes.into())).await.map_err(|e| format!("Sending failed: {e}"))
    }

    async fn request(&mut self, op: Value, reply: &str) -> Result<Value> {
        self.request_within(op, reply, Duration::from_secs(30)).await
    }

    async fn request_within(&mut self, op: Value, reply: &str, limit: Duration) -> Result<Value> {
        self.send(op).await?;
        loop {
            let v = self.next(limit).await?;
            if v["id"] == 2 && v["type"] == reply { return Ok(v); }
            if v["id"] == 2 && v["type"] == "request_error" { return Err(v["message"].as_str().unwrap_or("The remote request failed").to_string()); }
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
                return Err(v["message"].as_str().unwrap_or("The remote could not list its sessions").to_string());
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
                    let bytes = STANDARD.decode(data).map_err(|_| "Invalid terminal data from the remote")?;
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
                    Some("error" | "ended") => Err(inner["message"].as_str().unwrap_or("The remote session ended").to_string()),
                    _ => Ok(Event::Other),
                }
            }
            Some("terminal_close") => Err("The connection to the remote session closed".into()),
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
    "The remote revoked this device; pair again in the desktop app".into()
}

/// Resolves a session by its stable name first, then by an exact title.
fn resolve(agents: &[Value], wanted: &str) -> Result<String> {
    if agents.iter().any(|a| a["name"] == wanted) {
        return Ok(wanted.to_string());
    }
    let titled: Vec<_> = agents.iter().filter(|a| a["title"] == wanted).collect();
    match titled.as_slice() {
        [one] => Ok(one["name"].as_str().unwrap_or_default().to_string()),
        [] => Err(format!("The remote has no session {wanted:?}. Run bca remote agents to see them")),
        _ => Err(format!("Several sessions are titled {wanted:?}; use the session name instead")),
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
    let seconds = |v: Option<&String>, max: f64, flag: &str| v.and_then(|v| v.parse().ok()).filter(|v: &f64| (0.0..=max).contains(v)).ok_or(format!("{flag} needs a number of seconds from 0 to {max}"));
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mac" => o.mac = Some(iter.next().ok_or("--mac needs a name")?.clone()),
            "--mac-id" => o.mac_id = Some(iter.next().ok_or("--mac-id needs a host ID")?.clone()),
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
        _ => return Err(format!("Unknown key {name:?}: use enter esc tab up down left right space backspace ctrl-c, or one character")),
    })
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    if command == "mcp" { return mcp(); }
    let mut o = options(args)?;
    if command == "pair-with" {
        let address = o.rest.first().ok_or("Usage: bca remote pair-with PAIRING-ADDRESS [NAME]")?.clone();
        let name = o.rest.get(1).cloned();
        let said = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(pair_with(&address, name.as_deref()))?;
        println!("{said}");
        return Ok(());
    }
    if command == "attach" {
        let wanted = o.rest.first().ok_or("Usage: bca remote attach SESSION [--mac NAME]")?.clone();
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
            return Err(format!("Still running after {limit:.0} seconds: {}", names.iter().filter(|n| !done.iter().any(|(d, _)| d == *n)).cloned().collect::<Vec<_>>().join(", ")));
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
        "needs_reply" => "waiting for you",
        "needs_approval" => "needs approval",
        "idle" => "idle",
        "exited" => "exited",
        "running" => "running",
        "starting" => "starting",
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
        return Err("Escaped, this text is over the limit of one encrypted message (about 64 KB); send it in parts".into());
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
            let unconfirmed = || "Delivery was not confirmed; check with bca remote read before sending again".to_string();
            if left.is_zero() { return Err(unconfirmed()); }
            match link.terminal(&mut screen, left).await {
                Ok(Event::Sent(1)) => break,
                Ok(_) => continue,
                Err(e) if e == timed_out() => return Err(unconfirmed()),
                Err(e) => return Err(e),
            }
        }
    }
    let mut out = format!("Sent to {name}");
    if let Some(limit) = o.done {
        let finished = wait_for(link, &[name.to_string()], before, true, limit, Duration::from_secs(20)).await?;
        out += &format!("\nState: {}\n\n{}", label(&finished[0].1), screen_of(link, name, 1.0).await?);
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
            let wanted = o.rest.first().ok_or("Usage: bca remote read SESSION [--wait SECONDS]")?;
            let name = link.session(wanted).await?;
            screen_of(link, &name, o.wait).await
        }
        "tell" => {
            let (wanted, words) = o.rest.split_first().ok_or("Usage: bca remote tell SESSION TEXT…")?;
            let message = words.join(" ").trim_end().to_string();
            if message.is_empty() { return Err("There is no text to send".into()); }
            if message.len() > 16 * 1024 { return Err("At most 16 KB can be sent at a time".into()); }
            // Same paste-then-Enter path the desktop reply box uses, so multi-line text arrives as one message.
            let paste = json!({"type": "paste", "id": 1, "text": message});
            input_op(&paste)?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            send_and_maybe_wait(link, &name, &snapshot(&agents), paste, true, o).await
        }
        "keys" => {
            let (wanted, keys) = o.rest.split_first().ok_or("Usage: bca remote keys SESSION KEY…")?;
            if keys.is_empty() { return Err("There are no keys to press".into()); }
            let data = keys.iter().map(|k| key_bytes(k)).collect::<Result<String>>()?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            send_and_maybe_wait(link, &name, &snapshot(&agents), json!({"type": "input", "data": data}), false, o).await
        }
        "wait" => {
            if o.rest.is_empty() { return Err("Usage: bca remote wait SESSION… [--all] [--timeout SECONDS]".into()); }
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
                out.push(format!("== {name}: {}\n{screen}", label(&status)));
            }
            Ok(out.join("\n\n"))
        }
        "provision" => {
            let local = o.rest.first().ok_or("Usage: bca remote provision LOCAL_FOLDER [--mac NAME]")?;
            provision(link, std::path::Path::new(local)).await
        }
        "projects" => {
            let reply = link.request(json!({"op": "catalog", "id": 2}), "catalog").await?;
            if o.json {
                return Ok(reply["catalog"].to_string());
            }
            let rows: Vec<String> = reply["catalog"]["projects"].as_array().into_iter().flatten().map(|p| {
                format!("{}\t{}\t{}", p["name"].as_str().unwrap_or_default(), p["path"].as_str().unwrap_or_default(), p["origin"].as_str().unwrap_or("-"))
            }).collect();
            Ok(if rows.is_empty() { "No projects.".into() } else { rows.join("\n") })
        }
        "checkpoints" => {
            let reply = link.request(json!({"op": "checkpoints", "id": 2}), "checkpoints").await?;
            if o.json {
                return Ok(reply["checkpoints"].to_string());
            }
            let rows: Vec<String> = reply["checkpoints"].as_array().into_iter().flatten().map(|c| {
                format!("{}\t{}\t{}\t{} bytes", c["agent"].as_str().unwrap_or_default(), c["created"], c["origin"].as_str().unwrap_or("-"), c["size"])
            }).collect();
            Ok(if rows.is_empty() { "No checkpoints.".into() } else { rows.join("\n") })
        }
        "checkpoint-pull" => {
            let into = o.rest.first().ok_or("Usage: bca remote checkpoint-pull DIR [--mac NAME]")?;
            pull_checkpoints(link, std::path::Path::new(into)).await
        }
        "requests" => {
            let reply = link.request(json!({"op": "requests", "id": 2}), "requests").await?;
            if o.json {
                return Ok(reply["requests"].to_string());
            }
            let rows: Vec<String> = reply["requests"].as_array().into_iter().flatten().map(|r| {
                format!("{}\t{}\tcode {}\t{}", r["id"].as_str().unwrap_or_default(), r["name"].as_str().unwrap_or_default(),
                    r["code"].as_str().unwrap_or("-"), r["login"].as_str().unwrap_or_default())
            }).collect();
            Ok(if rows.is_empty() { "No requests are waiting.".into() } else { rows.join("\n") })
        }
        command @ ("allow" | "refuse") => {
            let request = o.rest.first().ok_or(format!("Usage: bca remote {command} REQUEST-ID [--mac NAME]"))?;
            let op = if command == "allow" { "approve" } else { "deny" };
            link.request(json!({"op": op, "id": 2, "request": request}), "done").await?;
            Ok(if command == "allow" { "Approved.".into() } else { "Denied.".into() })
        }
        "close" => {
            let wanted = o.rest.first().ok_or("Usage: bca remote close SESSION")?;
            let agents = link.agents().await?;
            let name = resolve(&agents, wanted)?;
            let kind = agents.iter().find(|a| a["name"] == name.as_str()).and_then(|a| a["kind"].as_str().map(str::to_string)).unwrap_or_default();
            let command = match kind.as_str() { "claude" => "/exit", "codex" => "/quit", other => return Err(format!("BC Agents does not know how to make a {other:?} session exit")) };
            let before = snapshot(&agents);
            send_and_maybe_wait(link, &name, &before, json!({"type": "paste", "id": 1, "text": command}), true, &Options::default()).await?;
            let finished = wait_for(link, &[name.clone()], &before, true, 30.0, Duration::from_secs(20)).await?;
            Ok(format!("{name}: {}", label(&finished[0].1)))
        }
        "new" => {
            let (project, rest) = o.rest.split_first().ok_or("Usage: bca remote new PROJECT [claude|codex]")?;
            let kind = rest.first().map(String::as_str).unwrap_or("claude");
            let catalog = link.request(json!({"op": "catalog", "id": 2}), "catalog").await?;
            let projects = catalog["catalog"]["projects"].as_array().cloned().unwrap_or_default();
            let path = projects.iter().find(|p| p["name"] == project.as_str() || p["path"] == project.as_str())
                .and_then(|p| p["path"].as_str().map(str::to_string))
                .ok_or_else(|| format!("The remote has no project {project:?}. Available: {}", projects.iter().filter_map(|p| p["name"].as_str()).collect::<Vec<_>>().join(", ")))?;
            // A create whose reply is lost may still have happened, so never retry it automatically.
            let created = link.request(json!({"op": "create", "id": 2, "project": path, "kind": kind}), "created").await
                .map_err(|e| format!("{e} (whether it was created is not confirmed; run bca remote agents before trying again)"))?;
            Ok(created["name"].as_str().unwrap_or_default().to_string())
        }
        other => Err(format!("Unknown command {other:?}.\n\n{}", help())),
    }
}

// ---------- MCP (stdio JSON-RPC) ----------

fn tools() -> Value {
    let session = json!({"type": "string", "description": "Session name (like claude-Workspace-7) or its full title"});
    let mac = json!({"type": "string", "description": "The remote Mac's name, exactly as saved; optional when only one is saved; for Macs with the same name use mac_id"});
    let mac_id = json!({"type": "string", "description": "The remote Mac's host ID (third column of bca remote macs, or its first 6 or more characters if only one Mac has them); do not give it together with mac"});
    let done = json!({"type": "number", "description": "Longest wait, in seconds, for the session to stop (waiting for a reply, needing approval, or exited); when given, the screen comes back once it is done"});
    json!([
        {"name": "remote_agents", "description": "List the sessions on the remote Mac: name, state, task, title. Exited ones are left out by default.", "inputSchema": {"type": "object", "properties": {"include_exited": {"type": "boolean"}, "mac": mac, "mac_id": mac_id}}},
        {"name": "remote_read", "description": "Read the text on a remote session's current screen.", "inputSchema": {"type": "object", "properties": {"session": session, "mac": mac, "mac_id": mac_id}, "required": ["session"]}},
        {"name": "remote_tell", "description": "Send text to a remote session and press Enter (also how to answer its questions). With done_seconds, waits until it is done and returns the resulting screen, no polling needed.", "inputSchema": {"type": "object", "properties": {"session": session, "text": {"type": "string"}, "done_seconds": done, "mac": mac, "mac_id": mac_id}, "required": ["session", "text"]}},
        {"name": "remote_keys", "description": "Press keys in a remote session, for confirmations or choices: enter esc tab up down left right space backspace ctrl-c, or one character such as 1 or y.", "inputSchema": {"type": "object", "properties": {"session": session, "keys": {"type": "array", "items": {"type": "string"}}, "done_seconds": done, "mac": mac, "mac_id": mac_id}, "required": ["session", "keys"]}},
        {"name": "remote_wait", "description": "Wait until one or more remote sessions stop, then return their screens; stopped ones return at once. Right after sending a message, use remote_tell's done_seconds instead. Returns when the first stops, or when all have with all=true.", "inputSchema": {"type": "object", "properties": {"sessions": {"type": "array", "items": {"type": "string"}}, "all": {"type": "boolean"}, "timeout_seconds": {"type": "number"}, "mac": mac, "mac_id": mac_id}, "required": ["sessions"]}},
        {"name": "remote_new", "description": "Start a Claude or Codex session in a project the remote has registered; returns the session name.", "inputSchema": {"type": "object", "properties": {"project": {"type": "string"}, "kind": {"type": "string", "enum": ["claude", "codex"]}, "mac": mac, "mac_id": mac_id}, "required": ["project"]}},
        {"name": "remote_close", "description": "Make the agent in a remote session exit.", "inputSchema": {"type": "object", "properties": {"session": session, "mac": mac, "mac_id": mac_id}, "required": ["session"]}}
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
        Some(_) => Err(format!("Argument {k} must be a string")),
    };
    let mut o = Options { mac: text("mac")?, mac_id: text("mac_id")?, wait: 2.0, ..Default::default() };
    let need = |k: &str| s(k).ok_or(format!("Missing argument {k}"));
    let command = match name {
        "remote_agents" => { o.all = args["include_exited"].as_bool().unwrap_or(false); "agents" }
        "remote_read" => { o.rest = vec![need("session")?]; "read" }
        "remote_tell" => { o.rest = vec![need("session")?, need("text")?]; o.done = seconds("done_seconds"); o.wait = 0.0; "tell" }
        "remote_keys" => { o.rest = std::iter::once(need("session")?).chain(list("keys")).collect(); o.done = seconds("done_seconds"); o.wait = 1.0; "keys" }
        "remote_wait" => { o.rest = list("sessions"); o.all = args["all"].as_bool().unwrap_or(false); o.done = seconds("timeout_seconds"); "wait" }
        "remote_new" => { o.rest = vec![need("project")?, s("kind").unwrap_or_else(|| "claude".into())]; "new" }
        "remote_close" => { o.rest = vec![need("session")?]; "close" }
        other => return Err(format!("No tool named {other}")),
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
                writeln!(stdout, "{}", json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Not supported: {other}")}})).map_err(|e| e.to_string())?;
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
        assert_eq!(label("starting"), "starting");
        assert_eq!(label("running"), "running");
        assert_eq!(label("needs_reply"), "waiting for you");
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
        let macs = [saved("Remote Mac", 'a'), saved("Remote Mac", 'b'), saved("Office", 'c')];
        let name = |n: &str| select(&macs, Some(n), None);
        let id = |i: &str| select(&macs, None, Some(i));
        let err = name("Remote Mac").unwrap_err();
        assert!(err.contains("2 remote Macs") && err.contains(&format!("--mac-id {}", "a".repeat(32))) && err.contains(&format!("--mac-id {}", "b".repeat(32))), "{err}");
        assert_eq!(id(&"b".repeat(32)).unwrap(), 1);
        assert_eq!(id(&"B".repeat(32)).unwrap(), 1);
        assert_eq!(id("bbbbbb").unwrap(), 1);
        assert!(id("bbb").unwrap_err().contains("at least 6 characters"));
        assert!(id("Office").is_err());
        assert_eq!(name("Office").unwrap(), 2);
        assert!(select(&macs, None, None).unwrap_err().contains("--mac"));
        assert!(select(&macs, Some("Office"), Some("cccccc")).unwrap_err().contains("only one of"));
        assert!(name("California Mac").unwrap_err().contains("No remote Mac matches"));
        assert_eq!(select(&macs[2..], None, None).unwrap(), 0);
        let shared_prefix = [saved("x", 'a'), Mac { host: format!("{}{}", "a".repeat(8), "f".repeat(24)), ..saved("y", 'a') }];
        assert!(select(&shared_prefix, None, Some("aaaaaaaa")).unwrap_err().contains("2 remote Macs"));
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
        assert!(error.contains("share one host ID"), "{error}");
        assert!(error.contains("unique --mac name"), "{error}");
        for mac in &macs {
            assert!(error.contains(&mac.name) && error.contains(&mac.relay), "{error}");
        }
        assert_eq!(select(&macs, Some("Lab 2"), None).unwrap(), 1);
    }

    #[test]
    fn options_keep_text_and_flags_apart() {
        let o = options(&["claude-1".into(), "--mac".into(), "US Mac".into(), "hello".into(), "--".into(), "--json".into()]).unwrap();
        assert_eq!(o.mac.as_deref(), Some("US Mac"));
        assert!(!o.json);
        assert_eq!(o.rest, ["claude-1", "hello", "--json"]);
        assert!(options(&["--wait".into(), "99".into()]).is_err());
    }

    #[test]
    fn an_explicit_empty_mac_is_an_error_even_with_one_saved() {
        let one = [saved("Office", 'c')];
        assert!(select(&one, Some(""), None).unwrap_err().contains("--mac is empty"));
        assert!(select(&one, Some("  "), None).is_err());
        assert!(select(&one, None, Some("")).is_err());
        assert_eq!(select(&one, None, None).unwrap(), 0);
        let o = options(&["agents".into(), "--mac".into(), "".into()]).unwrap();
        assert_eq!(o.mac.as_deref(), Some(""));
        assert!(call("remote_agents", &json!({"mac": 7})).unwrap_err().contains("must be a string"));
        assert!(call("remote_agents", &json!({"mac": null})).unwrap_err().contains("must be a string"));
        assert!(call("remote_agents", &json!({"mac_id": null})).unwrap_err().contains("must be a string"));
    }

    #[test]
    fn done_flag_has_a_default_and_keys_map_to_terminal_bytes() {
        assert_eq!(options(&["s".into(), "--done".into()]).unwrap().done, Some(600.0));
        let o = options(&["s".into(), "--done".into(), "90".into(), "continue".into()]).unwrap();
        assert_eq!((o.done, o.rest.clone()), (Some(90.0), vec!["s".to_string(), "continue".to_string()]));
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
#[cfg(unix)]
fn window_size() -> Option<(u16, u16)> {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ fills `size`, which lives for the call.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_col > 0 && size.ws_row > 0).then(|| (size.ws_col.min(512), size.ws_row.min(200)))
}

/// The console window's size (its visible part, not the scroll-back buffer).
#[cfg(windows)]
fn window_size() -> Option<(u16, u16)> {
    use windows::Win32::System::Console::{CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE};
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: the handle is this process's standard output; `info` lives for the call.
    unsafe { GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE).ok()?, &mut info) }.ok()?;
    let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(0) as u16;
    let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(0) as u16;
    (cols > 0 && rows > 0).then(|| (cols.min(512), rows.min(200)))
}

/// Resolves when this terminal's size changes: SIGWINCH on Unix; Windows has no such signal, so the console's
/// size is looked at four times a second.
struct Resizes {
    #[cfg(unix)]
    signal: tokio::signal::unix::Signal,
    #[cfg(windows)]
    last: Option<(u16, u16)>,
}

impl Resizes {
    fn new() -> Result<Self> {
        #[cfg(unix)]
        return Ok(Resizes { signal: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()).map_err(|e| e.to_string())? });
        #[cfg(windows)]
        return Ok(Resizes { last: window_size() });
    }

    async fn recv(&mut self) {
        #[cfg(unix)]
        {
            self.signal.recv().await;
        }
        #[cfg(windows)]
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let now = window_size();
            if now != self.last {
                self.last = now;
                return;
            }
        }
    }
}

/// Puts the terminal this runs in into raw mode (keys go through as typed, nothing echoed) and back when dropped.
#[cfg(unix)]
struct RawMode(Option<String>);

/// Windows: the console's input and output modes as they were. Input goes raw with virtual-terminal sequences
/// (arrows and the like arrive as the escape codes tmux expects); output interprets them.
#[cfg(windows)]
struct RawMode(Option<(u32, u32)>);

#[cfg(windows)]
impl RawMode {
    fn enter() -> Self {
        use windows::Win32::System::Console::{
            CONSOLE_MODE, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
            SetConsoleMode,
        };
        // SAFETY: plain console calls on this process's own standard handles.
        unsafe {
            let (Ok(input), Ok(output)) = (GetStdHandle(STD_INPUT_HANDLE), GetStdHandle(STD_OUTPUT_HANDLE)) else { return RawMode(None) };
            let (mut was_in, mut was_out) = (CONSOLE_MODE::default(), CONSOLE_MODE::default());
            if GetConsoleMode(input, &mut was_in).is_err() || GetConsoleMode(output, &mut was_out).is_err() {
                return RawMode(None);
            }
            let _ = SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT);
            let _ = SetConsoleMode(output, ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN);
            RawMode(Some((was_in.0, was_out.0)))
        }
    }
}

#[cfg(windows)]
impl Drop for RawMode {
    fn drop(&mut self) {
        use windows::Win32::System::Console::{CONSOLE_MODE, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode};
        if let Some((was_in, was_out)) = self.0 {
            // SAFETY: as in `enter`.
            unsafe {
                if let Ok(input) = GetStdHandle(STD_INPUT_HANDLE) {
                    let _ = SetConsoleMode(input, CONSOLE_MODE(was_in));
                }
                if let Ok(output) = GetStdHandle(STD_OUTPUT_HANDLE) {
                    let _ = SetConsoleMode(output, CONSOLE_MODE(was_out));
                }
            }
        }
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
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
    let mut resized = Resizes::new()?;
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
                        let bytes = STANDARD.decode(v["binary"].as_str().unwrap_or_default()).map_err(|_| "Invalid terminal data from the remote")?;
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
            Step::Frame(_) => return Err("The connection was closed".into()),
        }
    }
    link.close().await;
    Ok(())
}

/// `origin` written the same way for any form of one address (`git@host:a/b.git`, `https://host/a/b`).
fn same_origin(a: &str, b: &str) -> bool {
    let norm = |o: &str| {
        let s = o.trim().trim_end_matches('/').trim_end_matches(".git");
        let s = s.split_once("://").map_or(s, |(_, rest)| rest);
        let s = s.split_once('@').map_or(s, |(_, rest)| rest);
        s.replacen(':', "/", 1).to_lowercase()
    };
    norm(a) == norm(b)
}

fn git_out(dir: &std::path::Path, args: &[&str]) -> Option<String> {
    std::process::Command::new("git").args(args).current_dir(dir).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
}

/// Folders never copied to another machine: rebuilt there, and large.
const NOT_COPIED: [&str; 6] = ["node_modules", "target", ".venv", "venv", "__pycache__", ".next"];

/// Every file under `dir` (relative, `/`-separated), leaving out `NOT_COPIED` folders.
fn all_files(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![std::path::PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&rel)) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = rel.join(&name);
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if !NOT_COPIED.contains(&name.as_str()) {
                        stack.push(path);
                    }
                }
                Ok(t) if t.is_file() => out.push(path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")),
                _ => {}
            }
        }
    }
    out
}

/// The folder on the linked machine for the project in `local`: its own checkout of the same repository when it has
/// one; else one made for it, cloned from the same origin with this checkout's uncommitted and untracked files on
/// top, or for a folder without a remote (or a clone that failed), a copy of the whole folder (its Git history
/// included). Prints the path there.
async fn provision(link: &mut Link, local: &std::path::Path) -> Result<String> {
    if !local.is_dir() {
        return Err(format!("{} is not a folder", local.display()));
    }
    let origin = git_out(local, &["remote", "get-url", "origin"]).filter(|o| !o.is_empty());
    let catalog = link.request(json!({"op": "catalog", "id": 2}), "catalog").await?;
    if let Some(origin) = &origin {
        let there = catalog["catalog"]["projects"].as_array().into_iter().flatten().find(|p| p["origin"].as_str().is_some_and(|o| same_origin(o, origin)));
        if let Some(path) = there.and_then(|p| p["path"].as_str()) {
            return Ok(path.to_string());
        }
    }
    let name = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
    let branch = git_out(local, &["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD");
    let prepared = link
        .request_within(json!({"op": "prepare", "id": 2, "name": name, "origin": origin, "branch": branch}), "prepared", Duration::from_secs(600))
        .await?;
    let path = prepared["path"].as_str().ok_or("The remote did not say where it put the project")?.to_string();
    let cloned = prepared["cloned"].as_bool().unwrap_or(false);
    let is_git = git_out(local, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true");
    let files: Vec<String> = if cloned {
        git_out(local, &["ls-files", "-m", "-o", "--exclude-standard"]).map(|s| s.lines().map(str::to_string).collect()).unwrap_or_default()
    } else if is_git {
        let mut f: Vec<String> = git_out(local, &["ls-files", "-c", "-o", "--exclude-standard"]).map(|s| s.lines().map(str::to_string).collect()).unwrap_or_default();
        f.push(".git".into());
        f
    } else {
        all_files(local)
    };
    let files: Vec<String> = files.into_iter().filter(|f| local.join(f).exists()).collect();
    if files.is_empty() {
        return Ok(path);
    }
    // One tar archive of the files, sent in parts the remote appends and then unpacks.
    let scratch = std::env::temp_dir().join(format!("bca-provision-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let list = scratch.join("files.txt");
    let archive = scratch.join("project.tar");
    std::fs::write(&list, files.join("\n")).map_err(|e| e.to_string())?;
    let packed = super::session_creation::tar().arg("-cf").arg(&archive).arg("-T").arg(&list).current_dir(local).output().map_err(|e| format!("Cannot run tar: {e}"));
    let bytes = packed.and_then(|out| {
        if out.status.success() { std::fs::read(&archive).map_err(|e| e.to_string()) } else { Err(format!("Packing the project failed: {}", String::from_utf8_lossy(&out.stderr).trim())) }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    let bytes = bytes?;
    const PART: usize = 45 * 1024;
    let parts: Vec<&[u8]> = bytes.chunks(PART).collect();
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.into_iter().enumerate() {
        link.request_within(json!({"op": "upload", "id": 2, "path": path, "part": i, "more": i < last, "data": STANDARD.encode(part)}), "done", Duration::from_secs(120)).await?;
    }
    Ok(path)
}

/// Copies every checkpoint of the linked machine that is newer than the copy in `into` (`into/<agent>/`), file by
/// file through the encrypted channel. Each one is written to a staging folder and swapped in whole.
async fn pull_checkpoints(link: &mut Link, into: &std::path::Path) -> Result<String> {
    let reply = link.request(json!({"op": "checkpoints", "id": 2}), "checkpoints").await?;
    let mut pulled = Vec::new();
    for meta in reply["checkpoints"].as_array().into_iter().flatten() {
        let Some(agent) = meta["agent"].as_str().filter(|a| bca::agent::is_safe_name(a)) else { continue };
        let created = meta["created"].as_u64().unwrap_or(0);
        let local = std::fs::read(into.join(agent).join("meta.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if local.as_ref().and_then(|m| m["created"].as_u64()).is_some_and(|have| have >= created) {
            continue;
        }
        let staging = into.join(format!(".pull-{agent}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        for file in ["meta.json", "repo.bundle", "transcript.jsonl"] {
            link.send(json!({"op": "checkpoint_get", "id": 3, "agent": agent, "file": file})).await?;
            let mut bytes = Vec::new();
            loop {
                let v = link.next(Duration::from_secs(60)).await?;
                if v["id"] != 3 { continue; }
                if v["type"] == "request_error" {
                    // A checkpoint without a transcript (no conversation file yet) is still a checkpoint.
                    if file == "transcript.jsonl" { bytes.clear(); break; }
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(format!("{agent}/{file}: {}", v["message"].as_str().unwrap_or_default()));
                }
                if v["type"] == "checkpoint_part" {
                    bytes.extend(STANDARD.decode(v["data"].as_str().unwrap_or_default()).map_err(|e| e.to_string())?);
                    if !v["more"].as_bool().unwrap_or(false) { break; }
                }
            }
            if file != "transcript.jsonl" || !bytes.is_empty() {
                std::fs::write(staging.join(file), &bytes).map_err(|e| e.to_string())?;
            }
        }
        let target = into.join(agent);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;
        pulled.push(agent.to_string());
    }
    Ok(if pulled.is_empty() { "Up to date.".into() } else { format!("Pulled: {}", pulled.join(", ")) })
}

/// This computer's name as people know it, shown to the machine that approves it.
fn this_computer() -> String {
    let run = |program: &str, args: &[&str]| {
        std::process::Command::new(program).args(args).output().ok().filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|n| !n.is_empty())
    };
    (if cfg!(target_os = "macos") { run("scutil", &["--get", "ComputerName"]) } else { None })
        .or_else(|| run("hostname", &[]))
        .map(|n| n.chars().take(80).collect())
        .unwrap_or_else(|| "BC Agents".into())
}

/// `relay`, `host` and the one-time credential (id, key) in a pairing address `<relay>/h/<host>#pair=<…>`.
fn parse_pairing_address(address: &str) -> Result<(String, String, String, String)> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let invalid = || "That is not a BC Agents pairing address".to_string();
    let (base, fragment) = address.trim().split_once("#pair=").ok_or_else(invalid)?;
    let (relay, host) = base.rsplit_once("/h/").ok_or_else(invalid)?;
    super::pairing::relay_address(relay)?;
    if !hex(host, 32) {
        return Err(invalid());
    }
    let pair: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(fragment).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let (id, key) = (pair["id"].as_str().unwrap_or_default(), pair["key"].as_str().unwrap_or_default());
    if !hex(id, 32) || !hex(key, 64) {
        return Err(invalid());
    }
    if pair["expires"].as_u64().is_some_and(|e| e <= super::pairing::now()) {
        return Err("This pairing address has expired; make a new one on that machine".into());
    }
    Ok((relay.to_string(), host.to_string(), id.to_string(), key.to_string()))
}

/// `bca remote pair-with ADDRESS [NAME]`: asks the machine of a pairing address to approve this computer, waits
/// for a person to approve it there (up to the address's ten minutes), and saves the machine under NAME (default:
/// its relay's host name) among the computers this one controls.
async fn pair_with(address: &str, name: Option<&str>) -> Result<String> {
    let (relay, host, pairing, pairing_key) = parse_pairing_address(address)?;
    let (device, device_key) = (super::random_key()?, super::pairing::new_key()?);
    let mut link = Link::connect(&relay, &host, &pairing, &pairing_key).await?;
    link.send(json!({"op": "pair", "device": device, "key": device_key, "name": this_computer()})).await?;
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("Nobody approved the request in time".into());
        }
        let v = link.next(left).await?;
        match v["type"].as_str() {
            Some("pair_pending") => eprintln!("Waiting: approve \"{}\" on that machine (Remote Access → Needs Approval).", this_computer()),
            Some("paired") => break,
            Some("revoked") => return Err(revoked()),
            _ => {}
        }
    }
    let name = name.map(str::to_string).unwrap_or_else(|| relay.split("://").nth(1).unwrap_or(&relay).split([':', '/']).next().unwrap_or("Remote").to_string());
    save_mac(json!({"name": name, "relay": relay, "host": host, "credential": {"id": device, "key": device_key}}))?;
    Ok(format!("Paired with {name}."))
}

/// Adds a machine to the saved list (`remote-macs.json`), replacing an entry for the same relay and host.
fn save_mac(mac: Value) -> Result<()> {
    let path = store_path();
    let mut macs: Vec<Value> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    macs.retain(|m| !(m["relay"] == mac["relay"] && m["host"] == mac["host"]));
    macs.push(mac);
    if let Some(dir) = path.parent() {
        super::private_dir(dir)?;
    }
    super::private_write(&path, &serde_json::to_vec_pretty(&macs).map_err(|e| e.to_string())?)
}
