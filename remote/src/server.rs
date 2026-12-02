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
            return Err(crate::lang::tr("登录的连接太多，请稍后再试。", "Too many sign-ins at once; try again in a moment.").into());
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
        return (StatusCode::UNAUTHORIZED, crate::lang::tr("访问码不正确", "The access code is not correct")).into_response();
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
            crate::lang::tr("打开的终端太多，请先关闭一些。", "Too many terminals are open; close some first."),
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
                    json!({"type":"error","message":crate::lang::tr("无法连接原会话，请刷新对话列表。", "Cannot reach the session; refresh the conversation list.")})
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
                    _ => Err(crate::lang::tr("输入格式或长度不支持。", "This input's format or length is not supported.").into()),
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

pub async fn serve(port: u16, web: PathBuf, code: String) -> super::Result<()> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let (shutdown, mut receiver) = watch::channel(false);
    let g = Arc::new(Gateway {
        code,
        web,
        port,
        sessions: Mutex::default(),
        shutdown: shutdown.clone(),
        terminals: Arc::new(Semaphore::new(TERMINALS)),
    });
    let app = Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/network", get(network_get).post(network_update))
        .route("/api/agents", get(agents))
        .route("/api/terminal/{name}", get(terminal))
        .route("/internal/stop", post(stop))
        .route("/{*path}", get(static_asset))
        .layer(middleware::from_fn(secure_headers))
        .with_state(g.clone());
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
    let _ = std::fs::remove_file(super::home().join("service.json"));
    result.map_err(|e| e.to_string())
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
}
