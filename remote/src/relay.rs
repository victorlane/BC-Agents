use axum::{
    Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};

type Sender = mpsc::Sender<Message>;
/// Bytes queued for one viewer. A viewer that falls this far behind is dropped, never waited for: waiting
/// would stall every other viewer of the same Mac (and could lock up with that viewer's own input).
const VIEW_BYTES: usize = 4 << 20;
/// Frames queued from all viewers of one Mac towards it.
const HOST_QUEUE: usize = 256;
/// Viewers per Mac.
const VIEWS_PER_HOST: usize = 32;
/// Viewer sockets the relay holds at once, including ones that have not introduced themselves yet.
const VIEWERS: usize = 1024;

#[derive(Clone, Copy)]
struct Timing {
    /// How often the relay pings each socket.
    ping: Duration,
    /// A socket that sends nothing (not even a pong) for this long is treated as gone.
    silence: Duration,
    /// Longest one write to a socket or one hand-off to a peer's queue may take.
    send: Duration,
}
const TIMING: Timing = Timing {
    ping: Duration::from_secs(20),
    silence: Duration::from_secs(60),
    send: Duration::from_secs(10),
};

/// One connected Mac. `generation` tells a Mac's current socket apart from one it replaced.
struct Host {
    generation: u64,
    tx: Sender,
    replaced: Arc<Notify>,
}
struct View {
    generation: u64,
    tx: mpsc::UnboundedSender<Message>,
    /// Bytes handed to `tx` and not yet written to the viewer's socket.
    queued: Arc<AtomicUsize>,
    /// Ends the viewer's stream at once, without writing what is still queued.
    cut: Arc<Notify>,
}
impl View {
    /// Queues a frame without waiting; false when the viewer is too far behind to take it.
    fn offer(&self, message: Message) -> bool {
        let size = frame_size(&message);
        if self.queued.fetch_add(size, Ordering::Relaxed) + size > VIEW_BYTES {
            return false;
        }
        let _ = self.tx.send(message);
        true
    }
}
/// What a queued frame costs against `VIEW_BYTES`: its payload plus a fixed charge for the queue entry, so
/// a flood of tiny frames is bounded by count as well as by bytes.
fn frame_size(message: &Message) -> usize {
    FRAME_OVERHEAD
        + match message {
            Message::Binary(bytes) => bytes.len(),
            Message::Text(text) => text.len(),
            _ => 0,
        }
}
const FRAME_OVERHEAD: usize = 64;
struct Relay {
    key: String,
    web: PathBuf,
    hosts: Mutex<HashMap<String, Host>>,
    views: Mutex<HashMap<(String, u64), View>>,
    next: AtomicU64,
    viewers: Arc<Semaphore>,
    timing: Timing,
}
impl Relay {
    fn new(key: String, web: PathBuf, timing: Timing) -> Self {
        Self {
            key,
            web,
            hosts: Mutex::default(),
            views: Mutex::default(),
            next: AtomicU64::new(1),
            viewers: Arc::new(Semaphore::new(VIEWERS)),
            timing,
        }
    }
}
async fn index() -> Response {
    axum::response::Html("<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>BC Agents</title><body style='font:16px -apple-system,BlinkMacSystemFont,sans-serif;padding:40px'><h1 style='font-size:24px'>BC Agents</h1><p>请在远端 Mac 生成配对二维码，用配对地址连接。</p><p lang=en>Make a pairing QR code on the remote Mac and connect with its pairing address.</p>").into_response()
}
async fn hosted(State(r): State<Arc<Relay>>, Path(host): Path<String>) -> Response {
    if !super::pairing::id(&host) {
        return StatusCode::NOT_FOUND.into_response();
    }
    super::server::asset(&r.web, "index.html".into()).await
}
async fn asset(State(r): State<Arc<Relay>>, Path(path): Path<String>) -> Response {
    super::server::asset(&r.web, path).await
}
async fn host(
    State(r): State<Arc<Relay>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    if !token.is_some_and(|t| super::server::equal_key(t, &r.key)) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !super::pairing::id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    upgrade
        .max_message_size(65543)
        .on_upgrade(move |socket| host_stream(socket, r, id))
}
async fn viewer(
    State(r): State<Arc<Relay>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !viewer_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !super::pairing::id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(permit) = r.viewers.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .max_message_size(65535)
        .on_upgrade(move |socket| view_stream(socket, r, id, permit))
}

fn viewer_origin(headers: &HeaderMap) -> bool {
    // Desktop bundles use Tauri's local origin. This only permits the encrypted
    // viewer handshake; the remote Mac still requires its pairing credential.
    super::server::same_origin(headers)
        || headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).is_some_and(|origin| {
            matches!(origin, "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost")
        })
}
#[derive(Deserialize)]
struct Intro {
    credential: String,
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    #[test]
    fn accepts_local_desktop_origins_without_relaxing_the_local_management_origin() {
        for origin in ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, "relay.example".parse().unwrap());
            headers.insert(header::ORIGIN, origin.parse().unwrap());
            assert!(viewer_origin(&headers));
            assert!(!super::super::server::same_origin(&headers));
        }
        for origin in ["https://evil.example", "tauri://localhost.evil.example", "null"] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, "relay.example".parse().unwrap());
            headers.insert(header::ORIGIN, origin.parse().unwrap());
            assert!(!viewer_origin(&headers));
        }
    }
}

/// Writes one message, giving up after `limit`.
async fn write<S: futures_util::Sink<Message> + Unpin>(
    sink: &mut S,
    message: Message,
    limit: Duration,
) -> bool {
    matches!(
        tokio::time::timeout(limit, sink.send(message)).await,
        Ok(Ok(()))
    )
}

async fn view_stream(
    mut socket: WebSocket,
    r: Arc<Relay>,
    host: String,
    _permit: OwnedSemaphorePermit,
) {
    let t = r.timing;
    let intro = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await;
    let Ok(Some(Ok(Message::Text(text)))) = intro else {
        return;
    };
    let Ok(intro) = serde_json::from_str::<Intro>(&text) else {
        return;
    };
    if !super::pairing::id(&intro.credential) {
        return;
    }
    let found = r
        .hosts
        .lock()
        .unwrap()
        .get(&host)
        .map(|h| (h.generation, h.tx.clone()));
    let Some((generation, to_host)) = found else {
        let _ = write(
            &mut socket,
            Message::Text("{\"type\":\"unavailable\"}".into()),
            t.send,
        )
        .await;
        return;
    };
    let id = r.next.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let queued = Arc::new(AtomicUsize::new(0));
    let cut = Arc::new(Notify::new());
    {
        let mut views = r.views.lock().unwrap();
        // Viewers of a socket this Mac has just replaced are on their way out and do not count.
        if views.iter().filter(|((h, _), v)| h == &host && v.generation == generation).count() >= VIEWS_PER_HOST {
            return;
        }
        let view = View { generation, tx, queued: queued.clone(), cut: cut.clone() };
        views.insert((host.clone(), id), view);
    }
    let join = serde_json::json!({"op":"join","id":id,"credential":intro.credential}).to_string();
    let joined = matches!(
        tokio::time::timeout(t.send, to_host.send(Message::Text(join.into()))).await,
        Ok(Ok(()))
    );
    if joined {
        // Reading and writing run side by side: a viewer waiting for room in the Mac's queue still takes
        // what the Mac sends it, so the two directions can never wait on each other.
        let (mut sink, mut stream) = socket.split();
        let outgoing = async {
            let mut ping = tokio::time::interval(t.ping);
            ping.tick().await;
            loop {
                tokio::select! {
                    _ = ping.tick() => if !write(&mut sink, Message::Ping(Vec::new().into()), t.send).await { break },
                    _ = cut.notified() => {
                        let _ = write(&mut sink, Message::Close(None), t.send).await;
                        break;
                    }
                    message = rx.recv() => {
                        let message = message.unwrap_or(Message::Close(None));
                        queued.fetch_sub(frame_size(&message), Ordering::Relaxed);
                        let closed = matches!(message, Message::Close(_));
                        if !write(&mut sink, message, t.send).await || closed { break }
                    }
                }
            }
        };
        let incoming = async {
            loop {
                match tokio::time::timeout(t.silence, stream.next()).await {
                    Ok(Some(Ok(Message::Binary(bytes)))) => {
                        let mut packet = id.to_be_bytes().to_vec();
                        packet.extend_from_slice(&bytes);
                        let sent = tokio::time::timeout(
                            t.send,
                            to_host.send(Message::Binary(packet.into())),
                        )
                        .await;
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                    }
                    // Pongs to pings are sent by the WebSocket layer itself.
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                    _ => break,
                }
            }
        };
        tokio::select! { _ = outgoing => {}, _ = incoming => {} }
    }
    r.views.lock().unwrap().remove(&(host, id));
    if joined {
        let close = serde_json::json!({"op":"close","id":id}).to_string();
        let _ = tokio::time::timeout(t.send, to_host.send(Message::Text(close.into()))).await;
    }
}

/// Hands a frame to a viewer without waiting. A viewer too far behind is dropped: its stream closes and tells
/// the Mac the connection is gone.
fn to_view(r: &Relay, host: &str, generation: u64, connection: u64, message: Message) {
    let mut views = r.views.lock().unwrap();
    let key = (host.to_string(), connection);
    let Some(view) = views.get(&key).filter(|v| v.generation == generation) else {
        return;
    };
    if !view.offer(message) {
        view.cut.notify_one();
        views.remove(&key);
    }
}

async fn host_stream(socket: WebSocket, r: Arc<Relay>, id: String) {
    let t = r.timing;
    let (tx, mut rx) = mpsc::channel(HOST_QUEUE);
    let generation = r.next.fetch_add(1, Ordering::Relaxed);
    let replaced = Arc::new(Notify::new());
    // A Mac that reconnects takes over from its old socket, which may be half-open (the Mac slept or
    // changed networks without closing it) and would otherwise keep the Mac out until TCP gives up.
    let previous = r.hosts.lock().unwrap().insert(
        id.clone(),
        Host {
            generation,
            tx,
            replaced: replaced.clone(),
        },
    );
    if let Some(previous) = previous {
        previous.replaced.notify_one();
    }
    let (mut sink, mut stream) = socket.split();
    let outgoing = async {
        let mut ping = tokio::time::interval(t.ping);
        loop {
            tokio::select! {
                _ = ping.tick() => if !write(&mut sink, Message::Ping(Vec::new().into()), t.send).await { break },
                message = rx.recv() => {
                    let Some(message) = message else { break };
                    if !write(&mut sink, message, t.send).await { break }
                }
            }
        }
    };
    let incoming = async {
        loop {
            match tokio::time::timeout(t.silence, stream.next()).await {
                Ok(Some(Ok(Message::Binary(packet)))) if packet.len() > 8 => {
                    let connection = u64::from_be_bytes(packet[..8].try_into().unwrap());
                    to_view(
                        &r,
                        &id,
                        generation,
                        connection,
                        Message::Binary(packet.slice(8..)),
                    );
                }
                Ok(Some(Ok(Message::Text(text)))) => {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
                        && value["op"] == "close"
                        && let Some(connection) = value["id"].as_u64()
                    {
                        let mut views = r.views.lock().unwrap();
                        let key = (id.clone(), connection);
                        if views.get(&key).is_some_and(|v| v.generation == generation)
                            && let Some(view) = views.remove(&key)
                        {
                            let _ = view.tx.send(Message::Close(None));
                        }
                    }
                }
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                _ => break,
            }
        }
    };
    tokio::select! { _ = outgoing => {}, _ = incoming => {}, _ = replaced.notified() => {} }
    {
        let mut hosts = r.hosts.lock().unwrap();
        if hosts.get(&id).is_some_and(|h| h.generation == generation) {
            hosts.remove(&id);
        }
    }
    // Dropping a viewer's queue ends its stream, which closes the viewer's socket.
    r.views
        .lock()
        .unwrap()
        .retain(|(h, _), v| !(h == &id && v.generation == generation));
}

fn router(state: Arc<Relay>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/h/{host}", get(hosted))
        .route("/relay/host/{host}", get(host))
        .route("/relay/view/{host}", get(viewer))
        .route("/{*path}", get(asset))
        .layer(middleware::from_fn(super::server::secure_headers))
        .with_state(state)
}

pub async fn serve(port: u16, web: PathBuf, key: String, bind: String) -> super::Result<()> {
    let listener = tokio::net::TcpListener::bind((bind.as_str(), port))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let app = router(Arc::new(Relay::new(key, web, TIMING)));
    super::private_dir(&super::home())?;
    super::private_write(
        &super::home().join("relay-service.json"),
        &serde_json::to_vec(&super::Service {
            api: super::SERVICE_API,
            pid: std::process::id(),
            port,
        })
        .map_err(|e| e.to_string())?,
    )?;
    axum::serve(listener, app)
        .with_graceful_shutdown(super::stop_signal())
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message as Frame, client::IntoClientRequest},
    };
    type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    const LIMIT: Duration = Duration::from_secs(10);

    async fn start(timing: Timing) -> String {
        let r = Arc::new(Relay::new(KEY.into(), PathBuf::new(), timing));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, router(r)).into_future());
        format!("ws://{address}")
    }
    async fn host(base: &str, id: &str) -> Ws {
        let mut request = format!("{base}/relay/host/{id}").into_client_request().unwrap();
        request.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {KEY}").parse().unwrap());
        connect_async(request).await.unwrap().0
    }
    async fn viewer(base: &str, id: &str) -> Ws {
        let mut request = format!("{base}/relay/view/{id}").into_client_request().unwrap();
        request.headers_mut().insert(header::ORIGIN, "tauri://localhost".parse().unwrap());
        let mut socket = connect_async(request).await.unwrap().0;
        socket.send(Frame::Text(json!({"credential": "c".repeat(32)}).to_string().into())).await.unwrap();
        socket
    }
    /// The next text frame, skipping pings.
    async fn text(socket: &mut Ws) -> Value {
        tokio::time::timeout(LIMIT, async {
            loop {
                match socket.next().await {
                    Some(Ok(Frame::Text(text))) => return serde_json::from_str(&text).unwrap(),
                    Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => continue,
                    other => panic!("expected a text frame, got {other:?}"),
                }
            }
        })
        .await
        .expect("no text frame in time")
    }
    async fn joined(host: &mut Ws) -> u64 {
        let join = text(host).await;
        assert_eq!(join["op"], "join");
        join["id"].as_u64().unwrap()
    }
    fn packet(connection: u64, body: &[u8]) -> Frame {
        let mut bytes = connection.to_be_bytes().to_vec();
        bytes.extend_from_slice(body);
        Frame::Binary(bytes.into())
    }

    #[tokio::test]
    async fn a_viewer_that_stops_reading_does_not_hold_up_the_others() {
        let base = start(TIMING).await;
        let id = "a".repeat(32);
        let mut mac = host(&base, &id).await;
        let _stuck = viewer(&base, &id).await;
        let stuck = joined(&mut mac).await;
        let mut live = viewer(&base, &id).await;
        let other = joined(&mut mac).await;
        let flood = vec![7u8; 60 * 1024];
        let sent = tokio::time::timeout(LIMIT, async {
            for _ in 0..600 {
                mac.send(packet(stuck, &flood)).await.unwrap();
            }
            mac.send(packet(other, b"still here")).await.unwrap();
        })
        .await;
        assert!(sent.is_ok(), "the relay stopped reading from the Mac");
        let got = tokio::time::timeout(LIMIT, async {
            loop {
                if let Some(Ok(Frame::Binary(bytes))) = live.next().await {
                    return bytes;
                }
            }
        })
        .await
        .expect("the other viewer was held up");
        assert_eq!(&got[..], b"still here");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn traffic_both_ways_while_a_viewer_pauses_keeps_flowing() {
        let base = start(TIMING).await;
        let id = "b".repeat(32);
        let mac = host(&base, &id).await;
        let view = viewer(&base, &id).await;
        let (mut mac_out, mut mac_in) = mac.split();
        let connection = loop {
            if let Some(Ok(Frame::Text(text))) = mac_in.next().await {
                break serde_json::from_str::<Value>(&text).unwrap()["id"].as_u64().unwrap();
            }
        };
        let (mut view_out, mut view_in) = view.split();
        // The viewer stops reading for a moment (a phone switching networks) while the Mac sends it output
        // and it keeps sending input. Before, the relay's two directions then waited on each other for good.
        const OUTPUT: usize = 3000;
        const INPUT: usize = 500;
        let body = vec![1u8; 1024];
        let work = async move {
            let mac_reads = tokio::spawn(async move {
                let mut n = 0;
                while n < INPUT {
                    match mac_in.next().await {
                        Some(Ok(Frame::Binary(_))) => n += 1,
                        Some(Ok(_)) => {}
                        other => panic!("Mac lost its connection: {other:?}"),
                    }
                }
            });
            let mac_writes = tokio::spawn(async move {
                for _ in 0..OUTPUT {
                    mac_out.send(packet(connection, &body)).await.unwrap();
                }
            });
            let view_writes = tokio::spawn(async move {
                // Typed while the Mac's output is backed up behind the paused viewer.
                tokio::time::sleep(Duration::from_millis(500)).await;
                for _ in 0..INPUT {
                    view_out.send(Frame::Binary(b"key".to_vec().into())).await.unwrap();
                }
            });
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let mut n = 0;
            while n < OUTPUT {
                match view_in.next().await {
                    Some(Ok(Frame::Binary(_))) => n += 1,
                    Some(Ok(_)) => {}
                    other => panic!("viewer lost its connection: {other:?}"),
                }
            }
            for task in [mac_reads, mac_writes, view_writes] {
                task.await.unwrap();
            }
        };
        assert!(tokio::time::timeout(Duration::from_secs(20), work).await.is_ok(), "relay locked up");
    }

    #[tokio::test]
    async fn a_mac_reconnecting_over_a_half_open_socket_takes_over() {
        let base = start(TIMING).await;
        let id = "c".repeat(32);
        // The old socket stays open but the Mac behind it is gone: nothing reads or answers on it.
        let _stale = host(&base, &id).await;
        let mut fresh = host(&base, &id).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _view = viewer(&base, &id).await;
        assert!(joined(&mut fresh).await > 0);
    }

    #[test]
    fn a_flood_of_tiny_frames_is_bounded_by_count() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let view = View { generation: 1, tx, queued: Arc::new(AtomicUsize::new(0)), cut: Arc::new(Notify::new()) };
        let mut taken = 0;
        while view.offer(Message::Binary(vec![0u8].into())) {
            taken += 1;
            assert!(taken <= VIEW_BYTES, "never dropped");
        }
        assert!(taken <= VIEW_BYTES / 64, "{taken} one-byte frames queued");
    }

    #[tokio::test]
    async fn a_silent_mac_is_let_go() {
        let base = start(Timing { ping: Duration::from_millis(100), silence: Duration::from_millis(400), send: Duration::from_secs(1) }).await;
        let id = "d".repeat(32);
        let _silent = host(&base, &id).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let mut view = viewer(&base, &id).await;
        assert_eq!(text(&mut view).await, json!({"type": "unavailable"}));
    }
}
