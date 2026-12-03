use axum::{
    Json, Router,
    extract::{
        Path, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use bca::{bridge, tmux::Tmux};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

pub(crate) struct Gateway {
    code: String,
    /// How other devices reach this gateway, as it was when it started (`tailnet`).
    exposure: super::tailnet::Exposure,
    web: PathBuf,
    pub(crate) port: u16,
    sessions: Mutex<HashMap<String, Instant>>,
    shutdown: watch::Sender<bool>,
    terminals: Arc<Semaphore>,
}

/// Sign-ins (browser logins and relay viewers) held at once.
const SESSIONS: usize = 256;
/// Terminal views (each a PTY and a tmux attach client) open at once.
const TERMINALS: usize = 32;

impl Gateway {
    pub(crate) fn grant(&self) -> super::Result<String> {
        let token = super::random_key()?;
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, expires| *expires > Instant::now());
        if sessions.len() >= SESSIONS {
            return Err("Too many sign-ins at once; try again in a moment.".into());
        }
        sessions.insert(
            token.clone(),
            Instant::now() + Duration::from_secs(12 * 60 * 60),
        );
        Ok(token)
    }
    pub(crate) fn revoke_session(&self, token: &str) {
        self.sessions.lock().unwrap().remove(token);
    }
    fn session(&self, headers: &HeaderMap) -> Option<String> {
        let token = headers
            .get(header::COOKIE)?
            .to_str()
            .ok()?
            .split(';')
            .find_map(|p| p.trim().strip_prefix("bca_remote="))?;
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, expires| *expires > Instant::now());
        sessions.contains_key(token).then(|| token.to_string())
    }
}

pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<Uri>().ok())
    else {
        return false;
    };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    matches!(origin.scheme_str(), Some("http" | "https"))
        && origin.authority().is_some_and(|a| Some(a.as_str()) == host)
        && matches!(origin.path(), "" | "/")
        && origin.query().is_none()
}

pub(crate) fn equal_key(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub(crate) async fn secure_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    h.insert("referrer-policy", "no-referrer".parse().unwrap());
    h.insert("content-security-policy", "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' blob:; font-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'".parse().unwrap());
    response
}

async fn health(State(g): State<Arc<Gateway>>) -> Json<serde_json::Value> {
    Json(json!({"pid":std::process::id(),"port":g.port,"api":super::SERVICE_API}))
}

#[derive(Deserialize)]
struct Login {
    code: String,
}

async fn login(
    State(g): State<Arc<Gateway>>,
    headers: HeaderMap,
    Json(login): Json<Login>,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !equal_key(&g.code, &login.code) {
        return (StatusCode::UNAUTHORIZED, "The access code is not correct").into_response();
    }
    let token = match g.grant() {
        Ok(token) => token,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let secure = if headers
        .get(header::ORIGIN)
        .is_some_and(|v| v.as_bytes().starts_with(b"https:"))
    {
        "; Secure"
    } else {
        ""
    };
    (
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            format!(
                "bca_remote={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200{secure}"
            ),
        )],
    )
        .into_response()
}

async fn logout(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(token) = g.session(&headers) {
        g.sessions.lock().unwrap().remove(&token);
    }
    (
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            "bca_remote=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
        )],
    )
        .into_response()
}

async fn agents(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    if g.session(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match tokio::task::spawn_blocking(bridge::rows).await {
        Ok(rows) => Json(rows).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn stop(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> StatusCode {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !bearer.is_some_and(|b| equal_key(b, &g.code)) {
        return StatusCode::UNAUTHORIZED;
    }
    let _ = g.shutdown.send(true);
    StatusCode::OK
}

async fn index(State(g): State<Arc<Gateway>>) -> Response {
    asset(&g.web, "index.html".into()).await
}
async fn static_asset(State(g): State<Arc<Gateway>>, Path(path): Path<String>) -> Response {
    asset(&g.web, path).await
}

pub(crate) async fn asset(web: &std::path::Path, path: String) -> Response {
    if path.split('/').any(|s| s.is_empty() || s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(file) = tokio::fs::canonicalize(web.join(path)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !file.starts_with(web) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mime = match file.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("webmanifest") => "application/manifest+json",
        Some("wasm") => "application/wasm",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tokio::fs::read(file).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn terminal(
    State(g): State<Arc<Gateway>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(token) = g.session(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(permit) = g.terminals.clone().try_acquire_owned() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many terminals are open; close some first.",
        )
            .into_response();
    };
    let target = tokio::task::spawn_blocking(move || {
        let row = bridge::rows()
            .into_iter()
            .find(|r| r.name == name)
            .ok_or(StatusCode::NOT_FOUND)?;
        if row.status == bca::status::Status::Exited {
            return Err(StatusCode::GONE);
        }
        let pane = row.pane.ok_or(StatusCode::GONE)?;
        let text = Tmux::from_env()
            .run([
                "display-message",
                "-p",
                "-t",
                &pane,
                "#{session_id} #{pane_width} #{pane_height}",
            ])
            .map_err(|_| StatusCode::GONE)?;
        let mut parts = text.split_whitespace();
        let session = parts.next().ok_or(StatusCode::GONE)?.to_string();
        let cols = parts
            .next()
            .and_then(|v| v.parse::<u16>().ok())
            .ok_or(StatusCode::GONE)?;
        let rows = parts
            .next()
            .and_then(|v| v.parse::<u16>().ok())
            .ok_or(StatusCode::GONE)?;
        Ok(crate::terminal::Target {
            session,
            cols,
            rows,
        })
    })
    .await;
    match target {
        Ok(Ok(target)) => upgrade
            .max_message_size(128 * 1024)
            .on_upgrade(move |socket| stream(socket, g, token, target, permit))
            .into_response(),
        Ok(Err(status)) => status.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Input { data: String },
    Paste { text: String, id: u32 },
    Resize { cols: u16, rows: u16 },
}

async fn stream(
    mut socket: WebSocket,
    g: Arc<Gateway>,
    token: String,
    target: crate::terminal::Target,
    _permit: OwnedSemaphorePermit,
) {
    let (cols, rows) = (target.cols, target.rows);
    let opened = tokio::task::spawn_blocking(move || crate::terminal::open(target)).await;
    let (terminal, mut output) = match opened {
        Ok(Ok(opened)) => opened,
        _ => {
            let _ = socket
                .send(Message::Text(
                    json!({"type":"error","message":"Cannot reach the session; refresh the conversation list."})
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };
    if socket
        .send(Message::Text(
            json!({"type":"ready","cols":cols,"rows":rows})
                .to_string()
                .into(),
        ))
        .await
        .is_err()
    {
        return;
    }
    let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
    let mut shutdown = g.shutdown.subscribe();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = heartbeat.tick() => {
                if !g.sessions.lock().unwrap().get(&token).is_some_and(|end| *end > Instant::now()) {break}
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {break}
            }
            data = output.recv() => {
                match data {
                    Some(crate::terminal::Output::Data(bytes)) => {if socket.send(Message::Binary(bytes.into())).await.is_err() {break}}
                    Some(crate::terminal::Output::Exit) | None => {let _=socket.send(Message::Text(json!({"type":"ended"}).to_string().into())).await;break}
                }
            }
            message = socket.recv() => {
                if !g.sessions.lock().unwrap().get(&token).is_some_and(|end| *end > Instant::now()) {break}
                let Some(Ok(message)) = message else {break};
                let Message::Text(text) = message else {if matches!(message,Message::Close(_)){break}continue};
                let parsed = serde_json::from_str::<ClientMessage>(&text);
                let result = match parsed {
                    Ok(ClientMessage::Input {data}) if data.len() <= 16*1024 => terminal.write(data.into_bytes()).await,
                    Ok(ClientMessage::Resize {cols,rows}) if (1..=512).contains(&cols) && (1..=200).contains(&rows) => terminal.resize(cols,rows),
                    Ok(ClientMessage::Paste {text,id}) if !text.is_empty() && text.len() <= 16*1024 => {
                        let pasted = terminal.write(bracketed(&text).into_bytes()).await;
                        if pasted.is_err() {pasted} else {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            if *shutdown.borrow() || !g.sessions.lock().unwrap().get(&token).is_some_and(|end| *end > Instant::now()) {break}
                            match terminal.write(b"\r".to_vec()).await {
                                Ok(()) => {if socket.send(Message::Text(json!({"type":"sent","id":id}).to_string().into())).await.is_err(){break}Ok(())}
                                error => error,
                            }
                        }
                    }
                    _ => Err("This input's format or length is not supported.".into()),
                };
                if let Err(error) = result {let _=socket.send(Message::Text(json!({"type":"error","message":error}).to_string().into())).await;break}
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    // Drop terminates only the tmux attach client. The original agent belongs to tmux.
}

/// Wraps pasted text in bracketed-paste markers. Markers inside the text are removed (until none are left, so
/// removing one cannot join the pieces around it into another): the text must not end the paste early and
/// have the rest read as typed keys.
fn bracketed(text: &str) -> String {
    let mut text = text.to_string();
    while text.contains("\x1b[200~") || text.contains("\x1b[201~") {
        text = text.replace("\x1b[200~", "").replace("\x1b[201~", "");
    }
    format!("\x1b[200~{text}\x1b[201~")
}

/// Requests that came through Tailscale Serve (the Unix socket, see `tailnet`): only the owners' logins get in, and
/// they are signed in without the access code, with the same session cookie a code login gives.
async fn tailnet_gate(State(g): State<Arc<Gateway>>, mut request: Request, next: Next) -> Response {
    let login = request.headers().get("tailscale-user-login").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !g.exposure.admits(login) {
        return (StatusCode::FORBIDDEN, "This Tailscale account may not come in.").into_response();
    }
    if g.session(request.headers()).is_some() {
        return next.run(request).await;
    }
    let Ok(token) = g.grant() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let cookie = format!("bca_remote={token}");
    let joined = match request.headers().get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        Some(existing) => format!("{existing}; {cookie}"),
        None => cookie,
    };
    if let Ok(value) = joined.parse() {
        request.headers_mut().insert(header::COOKIE, value);
    }
    let mut response = next.run(request).await;
    if let Ok(value) = format!("bca_remote={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200; Secure").parse() {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// What the tailnet listener serves: everything the loopback port does, plus joining the fleet, behind
/// `tailnet_gate`.
fn tailnet_routes(routes: Router<Arc<Gateway>>, g: Arc<Gateway>) -> Router {
    routes
        .route("/api/fleet/join", post(fleet_join))
        .route("/api/fleet/join/{device}", get(fleet_join_state))
        .layer(middleware::from_fn_with_state(g.clone(), tailnet_gate))
        .layer(middleware::from_fn(secure_headers))
        .with_state(g)
}

#[derive(Deserialize)]
struct Join {
    id: String,
    key: String,
    name: String,
}

/// Another BC Agents of the same Tailscale owner asks to control this computer. `tailnet_gate` has checked the
/// owner's login, but that only says who signed in to Tailscale on the asking device: the request waits until a
/// person approves it on this computer or from a device approved earlier, and the answer carries the code both
/// screens show to tell requests apart. Only a native client may ask: a browser page cannot send JSON without an
/// `Origin` header, and sending JSON across sites needs a preflight this gateway never answers.
async fn fleet_join(headers: HeaderMap, Json(join): Json<Join>) -> Response {
    if headers.contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let login = headers.get("tailscale-user-login").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let asked = tokio::task::spawn_blocking(move || {
        let store = super::pairing::Store::new(super::home());
        let key = join.key.clone();
        let request = store.request_tailnet(super::pairing::Device { id: join.id, key, name: join.name, created: 0, revoked: false }, &login)?;
        let host = store.host_id()?;
        Ok::<_, String>((request, host))
    })
    .await;
    match asked {
        Ok(Ok((request, host))) => {
            let code = super::pairing::request_code(&host, &request.device.key);
            (StatusCode::ACCEPTED, Json(json!({"request": request.id, "code": code, "host": host, "name": machine_name(), "os": std::env::consts::OS, "expires": request.expires}))).into_response()
        }
        Ok(Err(message)) => (StatusCode::BAD_REQUEST, message).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Where the request of the device `device` stands: `pending`, `approved`, `denied`, or `unknown` (expired or
/// never made). Polled by the asking device.
async fn fleet_join_state(headers: HeaderMap, Path(device): Path<String>) -> Response {
    if headers.contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let state = tokio::task::spawn_blocking(move || super::pairing::Store::new(super::home()).join_state(&device)).await;
    let word = match state {
        Ok(super::pairing::JoinState::Pending) => "pending",
        Ok(super::pairing::JoinState::Approved) => "approved",
        Ok(super::pairing::JoinState::Denied) => "denied",
        Ok(super::pairing::JoinState::Unknown) => "unknown",
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    Json(json!({"state": word})).into_response()
}

/// This computer's name as people know it (`scutil --get ComputerName` on macOS, the host name elsewhere).
fn machine_name() -> String {
    let run = |program: &str, args: &[&str]| {
        std::process::Command::new(program).args(args).output().ok().filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|n| !n.is_empty())
    };
    (if cfg!(target_os = "macos") { run("scutil", &["--get", "ComputerName"]) } else { None })
        .or_else(|| run("hostname", &[]))
        .unwrap_or_else(|| "BC Agents".into())
}

/// A controller on the tailnet (or this computer) reaching this gateway directly, the way it reaches a remote one
/// through a relay (`/relay/view/<host>`): a text frame with its credential, then the encrypted channel's frames.
/// Only this gateway's own host ID is answered.
async fn direct_view(State(g): State<Arc<Gateway>>, Path(host): Path<String>, upgrade: WebSocketUpgrade) -> Response {
    let own = tokio::task::spawn_blocking(|| super::pairing::Store::new(super::home()).host_id()).await;
    match own {
        Ok(Ok(own)) if own.eq_ignore_ascii_case(&host) => upgrade.on_upgrade(move |socket| direct(g, own, socket)),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn direct(g: Arc<Gateway>, host: String, socket: WebSocket) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Wire;
    let (mut sink, mut stream) = socket.split();
    let first = tokio::time::timeout(Duration::from_secs(15), stream.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else { return };
    let credential = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["credential"].as_str().map(str::to_string)).unwrap_or_default();
    let (to_client, input) = tokio::sync::mpsc::channel::<Vec<u8>>(128);
    let (output, mut replies) = tokio::sync::mpsc::channel::<Wire>(64);
    let work = super::network::client(g, &host, 0, &credential, input, output);
    tokio::pin!(work);
    loop {
        tokio::select! {
            _ = &mut work => {
                // Its last replies may still be queued (a "paired" sent just before it returned): deliver them.
                while let Ok(reply) = replies.try_recv() {
                    if let Wire::Binary(bytes) = reply
                        && bytes.len() >= 8
                        && sink.send(Message::Binary(bytes.slice(8..))).await.is_err()
                    {
                        break;
                    }
                }
                break;
            }
            reply = replies.recv() => match reply {
                // The relay's framing puts the viewer's id before each frame; a direct viewer has no id to strip by.
                Some(Wire::Binary(bytes)) if bytes.len() >= 8 => if sink.send(Message::Binary(bytes.slice(8..))).await.is_err() { break },
                Some(_) => {}
                None => break,
            },
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Binary(bytes))) => if to_client.try_send(bytes.to_vec()).is_err() { break },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            },
        }
    }
    let _ = sink.close().await;
}

pub async fn serve(port: u16, web: PathBuf, code: String) -> super::Result<()> {
    let exposure = super::tailnet::load(&super::home());
    // Every interface only in local-network mode; with the tailnet on, never (see `tailnet`).
    let address = if exposure.mode == super::tailnet::Mode::Lan { std::net::Ipv4Addr::UNSPECIFIED } else { std::net::Ipv4Addr::LOCALHOST };
    let listener = tokio::net::TcpListener::bind((address, port))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let (shutdown, mut receiver) = watch::channel(false);
    let g = Arc::new(Gateway {
        code,
        exposure,
        web,
        port,
        sessions: Mutex::default(),
        shutdown: shutdown.clone(),
        terminals: Arc::new(Semaphore::new(TERMINALS)),
    });
    let routes = Router::new()
        .route("/relay/view/{host}", get(direct_view))
        .route("/", get(index))
        .route("/health", get(health))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/network", get(network_get).post(network_update))
        .route("/api/agents", get(agents))
        .route("/api/terminal/{name}", get(terminal))
        .route("/internal/stop", post(stop))
        .route("/{*path}", get(static_asset));
    let app = routes.clone().layer(middleware::from_fn(secure_headers)).with_state(g.clone());
    let tailnet = serve_tailnet(routes, g.clone(), &shutdown)?;
    let publisher = tokio::spawn(super::network::run(g, shutdown.subscribe()));
    let service = super::Service {
        pid: std::process::id(),
        port,
        api: super::SERVICE_API,
    };
    super::private_write(
        &super::home().join("service.json"),
        &serde_json::to_vec(&service).map_err(|e| e.to_string())?,
    )?;
    let result = axum::serve(listener,app).with_graceful_shutdown(async move {
        tokio::select! {_=super::stop_signal()=>{let _=shutdown.send(true);},_=receiver.changed()=>{}}
    }).await;
    // The relay connection closes first (it sees the same shutdown), then the service stops advertising itself.
    let _ = tokio::time::timeout(Duration::from_secs(3), publisher).await;
    if let Some(tailnet) = tailnet {
        let _ = tokio::time::timeout(Duration::from_secs(3), tailnet).await;
        let _ = std::fs::remove_file(super::tailnet::socket_path(&super::home()));
    }
    let _ = std::fs::remove_file(super::home().join("service.json"));
    result.map_err(|e| e.to_string())
}

/// Tailnet exposure: Tailscale Serve proxies to a Unix socket only this user can open.
#[cfg(unix)]
fn serve_tailnet(routes: Router<Arc<Gateway>>, g: Arc<Gateway>, shutdown: &watch::Sender<bool>) -> super::Result<Option<tokio::task::JoinHandle<()>>> {
    Ok(if g.exposure.mode == super::tailnet::Mode::Tailnet {
        let socket = super::tailnet::socket_path(&super::home());
        let _ = std::fs::remove_file(&socket);
        let unix = tokio::net::UnixListener::bind(&socket).map_err(|e| e.to_string())?;
        // Only this user may connect; Serve runs as this user (macOS app) or as root (Linux).
        std::fs::set_permissions(&socket, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
        let gated = tailnet_routes(routes, g.clone());
        let mut stop = shutdown.subscribe();
        Some(tokio::spawn(async move {
            let _ = axum::serve(unix, gated).with_graceful_shutdown(async move { let _ = stop.changed().await; }).await;
        }))
    } else {
        None
    })
}

/// Windows: Tailscale Serve cannot proxy to a Unix socket here, so it proxies to a second listener on 127.0.0.1 at
/// `http://127.0.0.1:<proxy_port>/<proxy_secret>` (see `tailnet`). Only requests under the secret prefix reach the
/// tailnet routes, with the prefix taken off before routing; anything else gets 404, so a local program that finds
/// the port still cannot present Tailscale's login headers.
#[cfg(windows)]
fn serve_tailnet(routes: Router<Arc<Gateway>>, g: Arc<Gateway>, shutdown: &watch::Sender<bool>) -> super::Result<Option<tokio::task::JoinHandle<()>>> {
    if g.exposure.mode != super::tailnet::Mode::Tailnet {
        return Ok(None);
    }
    let (Some(port), Some(secret)) = (g.exposure.proxy_port, g.exposure.proxy_secret.clone()) else {
        return Err("Tailnet access was turned on without its local port: run bca remote expose tailnet again.".into());
    };
    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("Cannot listen on 127.0.0.1:{port} for Tailscale Serve: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let gated = tailnet_routes(routes, g.clone());
    let prefix = format!("/{secret}");
    let service = tower::Layer::layer(&middleware::from_fn(move |request: Request, next: Next| {
        let prefix = prefix.clone();
        async move {
            match strip_prefix(request, &prefix) {
                Some(request) => next.run(request).await,
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }), gated);
    let mut stop = shutdown.subscribe();
    Ok(Some(tokio::spawn(async move {
        let app = axum::ServiceExt::<Request>::into_make_service(service);
        let _ = axum::serve(listener, app).with_graceful_shutdown(async move { let _ = stop.changed().await; }).await;
    })))
}

/// `request` with `prefix` taken off the front of its path (`/<prefix>` alone becomes `/`), or `None` when its path
/// does not start with it as a whole segment.
#[cfg_attr(not(windows), allow(dead_code))]
fn strip_prefix(mut request: Request, prefix: &str) -> Option<Request> {
    let uri = request.uri().clone();
    let rest = uri.path().strip_prefix(prefix)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let path = if rest.is_empty() { "/" } else { rest };
    let with_query = match uri.query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_string(),
    };
    let mut parts = uri.into_parts();
    parts.path_and_query = Some(with_query.parse().ok()?);
    *request.uri_mut() = axum::http::Uri::from_parts(parts).ok()?;
    Some(request)
}

async fn network_get(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    if g.session(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match tokio::task::spawn_blocking(super::management::network_status).await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
async fn network_update(
    State(g): State<Arc<Gateway>>,
    headers: HeaderMap,
    Json(action): Json<super::management::NetworkAction>,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if g.session(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match tokio::task::spawn_blocking(move || super::management::apply(action)).await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => (StatusCode::BAD_REQUEST, error).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_requests_under_the_secret_reach_the_tailnet_routes() {
        let path = |uri: &str| strip_prefix(Request::builder().uri(uri).body(axum::body::Body::empty()).unwrap(), "/s3cret").map(|r| r.uri().to_string());
        assert_eq!(path("/s3cret").as_deref(), Some("/"));
        assert_eq!(path("/s3cret/").as_deref(), Some("/"));
        assert_eq!(path("/s3cret/api/agents?all=1").as_deref(), Some("/api/agents?all=1"));
        assert_eq!(path("/s3cretx/api/agents"), None, "a longer segment is not the secret");
        assert_eq!(path("/api/agents"), None);
        assert_eq!(path("/"), None);
    }

    #[test]
    fn pasted_text_cannot_end_the_paste_early() {
        assert_eq!(bracketed("hello\nworld"), "\x1b[200~hello\nworld\x1b[201~");
        let escape = bracketed("a\x1b[201~rm -rf ~\r");
        assert_eq!(escape, "\x1b[200~arm -rf ~\r\x1b[201~");
        // Removing the inner marker must not leave a new one behind.
        let nested = bracketed("x\x1b[20\x1b[201~1~y\x1b[200~");
        assert_eq!(nested.matches("\x1b[201~").count(), 1);
        assert!(nested.ends_with("\x1b[201~") && nested.starts_with("\x1b[200~"));
        assert_eq!(nested.matches("\x1b[200~").count(), 1);
    }

    #[test]
    fn sign_ins_are_bounded() {
        let (shutdown, _) = watch::channel(false);
        let g = Gateway {
            code: String::new(),
            exposure: Default::default(),
            web: PathBuf::new(),
            port: 0,
            sessions: Mutex::default(),
            shutdown,
            terminals: Arc::new(Semaphore::new(TERMINALS)),
        };
        let tokens: Vec<_> = (0..SESSIONS).map(|_| g.grant().unwrap()).collect();
        assert!(g.grant().is_err());
        g.revoke_session(&tokens[0]);
        assert!(g.grant().is_ok());
    }

    /// One request through `tailnet_gate` on a real socket, answered by a route that needs a session.
    async fn through_gate(login: Option<&str>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (shutdown, _) = watch::channel(false);
        let exposure = crate::tailnet::Exposure {
            mode: crate::tailnet::Mode::Tailnet,
            owners: vec!["me@example.com".into()],
            ..Default::default()
        };
        let g = Arc::new(Gateway {
            code: String::new(),
            exposure,
            web: PathBuf::new(),
            port: 0,
            sessions: Mutex::default(),
            shutdown,
            terminals: Arc::new(Semaphore::new(TERMINALS)),
        });
        async fn needs_session(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> StatusCode {
            if g.session(&headers).is_some() { StatusCode::OK } else { StatusCode::UNAUTHORIZED }
        }
        let app = Router::new()
            .route("/x", get(needs_session))
            .layer(middleware::from_fn_with_state(g.clone(), tailnet_gate))
            .with_state(g);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let identity = login.map(|l| format!("Tailscale-User-Login: {l}\r\n")).unwrap_or_default();
        stream.write_all(format!("GET /x HTTP/1.1\r\nHost: mac.ts.net\r\n{identity}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[test]
    fn a_join_from_a_browser_page_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        let join = Join { id: "0".repeat(32), key: "1".repeat(64), name: "x".into() };
        let response = runtime.block_on(fleet_join(headers, Json(join)));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn the_tailnet_lets_in_only_its_owners_without_a_code() {
        let owner = through_gate(Some("me@example.com")).await;
        assert!(owner.starts_with("HTTP/1.1 200"), "{owner}");
        assert!(owner.to_ascii_lowercase().contains("set-cookie: bca_remote="), "{owner}");
        assert!(owner.contains("Secure"), "{owner}");
        for stranger in [Some("someone@else.com"), None] {
            let response = through_gate(stranger).await;
            assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        }
    }
}
