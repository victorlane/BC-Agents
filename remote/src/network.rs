use super::pairing::{Device, Network, Store};
use axum::http::{StatusCode, header};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

enum RelayFailure {
    CredentialsRejected,
    Unavailable,
}

fn store() -> Store {
    Store::new(super::home())
}
fn status(state: &str, error: Option<&str>) {
    let value = json!({"state":state,"error":error});
    if let Err(e) = super::private_write(
        &super::home().join("network-status.json"),
        value.to_string().as_bytes(),
    ) {
        eprintln!("Cannot save the remote connection state: {e}");
    }
}

pub async fn run(g: Arc<super::server::Gateway>, shutdown: watch::Receiver<bool>) {
    run_with(shutdown, |connection_shutdown| {
        let cfg = store().network().ok()?;
        status("connecting", None);
        Some(connected(g.clone(), cfg, connection_shutdown))
    })
    .await
}

/// Keeps a relay connection up until shutdown. `attempt` returns `None` while no relay is configured. An attempt
/// is awaited to its end, never dropped: it watches the shutdown itself, so an established connection always
/// stops its viewers and sends the relay a Close frame.
async fn run_with<F, A>(mut shutdown: watch::Receiver<bool>, mut attempt: F)
where
    F: FnMut(watch::Receiver<bool>) -> Option<A>,
    A: std::future::Future<Output = Result<(), RelayFailure>>,
{
    loop {
        if *shutdown.borrow() {
            return;
        }
        if let Some(connection) = attempt(shutdown.clone())
            && let Err(error) = connection.await
        {
            let message = match error {
                RelayFailure::CredentialsRejected => "The relay refused the access credential; check it and save it again.",
                RelayFailure::Unavailable => "Cannot reach the relay; retrying.",
            };
            status("offline", Some(message));
        }
        tokio::select! {_=shutdown.changed()=>return,_=tokio::time::sleep(Duration::from_secs(2))=>{}}
    }
}

async fn connected(
    g: Arc<super::server::Gateway>,
    cfg: Network,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), RelayFailure> {
    let url = format!(
        "{}/relay/host/{}",
        cfg.relay
            .replace("https://", "wss://")
            .replace("http://", "ws://"),
        cfg.host
    );
    let mut request = url
        .into_client_request()
        .map_err(|_| RelayFailure::Unavailable)?;
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {}", cfg.token)
            .parse()
            .map_err(|_| RelayFailure::Unavailable)?,
    );
    // Only the dial is cut short by a shutdown; once connected, `multiplex` sees the shutdown and closes cleanly.
    let dial = tokio::time::timeout(Duration::from_secs(15), connect_async(request));
    let dialed = tokio::select! {
        _ = shutdown.changed() => return Ok(()),
        dialed = dial => dialed,
    };
    let (socket, _) = dialed
        .map_err(|_| RelayFailure::Unavailable)?
        .map_err(|error| match error {
            Error::Http(response) if response.status() == StatusCode::UNAUTHORIZED => {
                RelayFailure::CredentialsRejected
            }
            _ => RelayFailure::Unavailable,
        })?;
    status("online", None);
    let gateway = g.clone();
    let network = cfg.clone();
    let spawn: Spawn = Arc::new(move |id, credential, input, output| {
        let (g, network) = (gateway.clone(), network.clone());
        Box::pin(async move {
            let _ = client(g, &network.host, id, &credential, input, output).await;
        })
    });
    // Stops when the service shuts down or the relay settings change.
    let stop = async move {
        let mut check = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = check.tick() => {
                    let cfg = cfg.clone();
                    let same = tokio::task::spawn_blocking(move || store().network().ok().as_ref() == Some(&cfg)).await;
                    if !same.unwrap_or(false) { return }
                }
            }
        }
    };
    multiplex(socket, spawn, stop, SILENCE).await
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
/// Starts the work for one viewer: its id, credential, the frames it sends, and where replies go.
type Spawn = Arc<
    dyn Fn(
            u64,
            String,
            mpsc::Receiver<Vec<u8>>,
            mpsc::Sender<Message>,
        ) -> futures_util::future::BoxFuture<'static, ()>
        + Send
        + Sync,
>;
/// Viewers served at once over one relay connection.
const CLIENTS: usize = 32;
/// Frames from one viewer waiting for it to take them. A viewer that falls this far behind is dropped.
const CLIENT_QUEUE: usize = 128;
/// The relay pings every 20 seconds; this long without hearing from it means the connection is gone.
const SILENCE: Duration = Duration::from_secs(60);
/// Longest one write to the relay may take.
const SEND: Duration = Duration::from_secs(10);

/// Serves viewers over one relay connection until `stop` resolves or the connection ends. Frames for a viewer
/// are handed over without waiting (a full queue drops that viewer), so one slow viewer cannot hold up the
/// others or lock up with them. A viewer's slot is freed as soon as its work ends.
async fn multiplex(
    mut socket: Socket,
    spawn: Spawn,
    stop: impl std::future::Future<Output = ()>,
    silence: Duration,
) -> Result<(), RelayFailure> {
    let (tx, mut rx) = mpsc::channel::<Message>(64);
    let mut clients = HashMap::<u64, mpsc::Sender<Vec<u8>>>::new();
    let mut tasks = HashMap::<tokio::task::Id, u64>::new();
    let mut jobs = tokio::task::JoinSet::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
    let mut heard = tokio::time::Instant::now();
    let close = |id: u64| Message::Text(json!({"op":"close","id":id}).to_string().into());
    tokio::pin!(stop);
    let result = loop {
        tokio::select! {
            _ = &mut stop => break Ok(()),
            _ = heartbeat.tick() => if heard.elapsed() > silence { break Err(RelayFailure::Unavailable) },
            Some(done) = jobs.join_next_with_id(), if !jobs.is_empty() => {
                let task = match done { Ok((task, ())) => task, Err(error) => error.id() };
                // One task per id at a time (a join for an id still running is ignored), so this entry is its own.
                if let Some(id) = tasks.remove(&task) { clients.remove(&id); }
            },
            message = rx.recv() => if let Some(message) = message && !send(&mut socket, message).await { break Err(RelayFailure::Unavailable) },
            incoming = socket.next() => {
                heard = tokio::time::Instant::now();
                match incoming {
                    Some(Ok(Message::Binary(packet))) if packet.len() > 8 => {
                        let id = u64::from_be_bytes(packet[..8].try_into().unwrap());
                        if let Some(client) = clients.get(&id)
                            && client.try_send(packet[8..].to_vec()).is_err() {
                            // Gone or too far behind: its work sees the queue close, ends and reports `close`.
                            clients.remove(&id);
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { break Err(RelayFailure::Unavailable) };
                        let Some(id) = value["id"].as_u64() else { continue };
                        if value["op"] == "close" {
                            clients.remove(&id);
                        } else if value["op"] == "join" && !tasks.values().any(|&running| running == id) {
                            // Counted by running work, not open queues: a viewer whose queue was closed may
                            // still be finishing (a session lookup, a pairing read).
                            if tasks.len() >= CLIENTS {
                                // Turned away, not left waiting.
                                if !send(&mut socket, close(id)).await { break Err(RelayFailure::Unavailable) }
                                continue;
                            }
                            let credential = value["credential"].as_str().unwrap_or("").to_string();
                            let (to_client, input) = mpsc::channel(CLIENT_QUEUE);
                            clients.insert(id, to_client);
                            let (output, work) = (tx.clone(), spawn(id, credential, input, tx.clone()));
                            let task = jobs.spawn(async move {
                                work.await;
                                let _ = output.send(close(id)).await;
                            });
                            tasks.insert(task.id(), id);
                        }
                    }
                    Some(Ok(Message::Ping(bytes))) => if !send(&mut socket, Message::Pong(bytes)).await { break Err(RelayFailure::Unavailable) },
                    Some(Ok(Message::Pong(_))) => {}
                    _ => break Ok(()),
                }
            }
        }
    };
    clients.clear();
    jobs.shutdown().await;
    let _ = tokio::time::timeout(SEND, socket.close(None)).await;
    result
}

/// Writes one message to the relay, giving up after `SEND`.
async fn send(socket: &mut Socket, message: Message) -> bool {
    matches!(
        tokio::time::timeout(SEND, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn receive(input: &mut mpsc::Receiver<Vec<u8>>) -> super::Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(20), input.recv())
        .await
        .map_err(|_| "Verifying the connection timed out")?
        .ok_or_else(|| "The connection closed".into())
}
async fn packet(output: &mpsc::Sender<Message>, id: u64, bytes: Vec<u8>) -> super::Result<()> {
    let mut data = id.to_be_bytes().to_vec();
    data.extend(bytes);
    output
        .send(Message::Binary(data.into()))
        .await
        .map_err(|_| "The relay disconnected".into())
}
/// Largest plaintext one encrypted frame carries (`bca_channel::Channel::write`).
const FRAME_PLAINTEXT: usize = 65519;
/// Room left in each part for the envelope (`type`, `id`, `part`, `more`) and the brackets.
const PART_BUDGET: usize = FRAME_PLAINTEXT - 256;

/// What answers a `list` request. A controller that asked for `parts` gets `agent_parts`. One that did not
/// (older BC Agents) reads exactly one `agents` reply as the whole list and would take a further part for the answer
/// to its next request, so it gets the list in one reply as before, or, when that does not fit one frame, a
/// `request_error`: the old browser client shows it, the old CLI waits for an `agents` reply until it times out.
/// Never a partial list that could look whole (a title unique in the first part may not be unique at all).
fn list_replies(request: u32, parts: bool, rows: &[Value]) -> Vec<Value> {
    if parts {
        return agent_parts(request, rows);
    }
    let whole = json!({"type":"agents","id":request,"agents":rows});
    if whole.to_string().len() <= FRAME_PLAINTEXT {
        return vec![whole];
    }
    vec![json!({"type":"request_error","id":request,
        "message":"The remote has more sessions than this version of BC Agents can receive at once; update BC Agents here."})]
}

/// The session list as one or more `agents` replies to request `request`, each small enough for one frame: every
/// part but the last says `"more": true`, and the controller joins them (only for a controller that asked, see
/// `list_replies`). A row that cannot fit even alone is cut down to what identifies it.
fn agent_parts(request: u32, rows: &[Value]) -> Vec<Value> {
    let mut parts: Vec<Vec<Value>> = vec![Vec::new()];
    let mut used = 0;
    for row in rows {
        let mut row = row.clone();
        let mut size = row.to_string().len() + 1;
        if size > PART_BUDGET {
            row = brief_row(&row);
            size = row.to_string().len() + 1;
        }
        if used + size > PART_BUDGET && !parts.last().is_some_and(Vec::is_empty) {
            parts.push(Vec::new());
            used = 0;
        }
        parts.last_mut().expect("one part at least").push(row);
        used += size;
    }
    let last = parts.len() - 1;
    parts.into_iter().enumerate().map(|(i, agents)| json!({"type":"agents","id":request,"part":i,"more":i < last,"agents":agents})).collect()
}

fn brief_row(row: &Value) -> Value {
    let short = |key: &str| Value::String(row[key].as_str().unwrap_or_default().chars().take(512).collect());
    json!({"name": short("name"), "kind": short("kind"), "title": short("title"), "status": row["status"].clone(),
        "since": row["since"].clone(), "cwd": short("cwd"), "task": Value::Null, "task_id": Value::Null, "task_title": Value::Null,
        "last_message": Value::Null, "progress": Value::Null, "progress_error": Value::Null})
}

async fn encrypted(
    output: &mpsc::Sender<Message>,
    id: u64,
    cipher: &mut bca_channel::Channel,
    value: Value,
) -> super::Result<()> {
    packet(
        output,
        id,
        cipher.write(&serde_json::to_vec(&value).map_err(|e| e.to_string())?)?,
    )
    .await
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    List {
        id: u32,
        /// The controller joins a list sent in parts (`agent_parts`). Older controllers do not send it.
        #[serde(default)]
        parts: bool,
    },
    Catalog {
        id: u32,
    },
    Create {
        id: u32,
        project: String,
        kind: String,
    },
    Open {
        name: String,
    },
    Input {
        data: String,
    },
    Close,
    Pair {
        device: String,
        key: String,
        name: String,
    },
    /// Requests to join this machine that wait for a person (an approved device may approve or deny them).
    Requests {
        id: u32,
    },
    Approve {
        id: u32,
        request: String,
    },
    Deny {
        id: u32,
        request: String,
    },
    /// The checkpoints on this machine (`bca::checkpoint`), newest state of each conversation.
    Checkpoints {
        id: u32,
    },
    /// One file of one checkpoint (`meta.json`, `repo.bundle`, `transcript.jsonl`), sent in parts.
    CheckpointGet {
        id: u32,
        agent: String,
        file: String,
    },
    /// A project another machine has and this one does not: a folder for it here, cloned from `origin` when given
    /// (`session_creation::prepare`).
    Prepare {
        id: u32,
        name: String,
        #[serde(default)]
        origin: Option<String>,
        #[serde(default)]
        branch: Option<String>,
    },
    /// Files for a prepared folder: a tar archive in parts, unpacked into it after the last.
    Upload {
        id: u32,
        path: String,
        part: u32,
        more: bool,
        data: String,
    },
}

/// Raw bytes per `checkpoint_part`: base64 makes it 4/3 larger, and the envelope must still fit one frame.
const CHECKPOINT_PART: usize = 45 * 1024;
const CHECKPOINT_FILES: [&str; 3] = ["meta.json", "repo.bundle", "transcript.jsonl"];

/// The metadata of every checkpoint on this machine, each with the size of its files.
fn checkpoint_list() -> Vec<Value> {
    let root = bca::agent::bca_home().join("checkpoints");
    let Ok(entries) = std::fs::read_dir(&root) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| {
            let mut meta: Value = serde_json::from_slice(&std::fs::read(e.path().join("meta.json")).ok()?).ok()?;
            let size: u64 = CHECKPOINT_FILES.iter().filter_map(|f| std::fs::metadata(e.path().join(f)).ok()).map(|m| m.len()).sum();
            meta["size"] = json!(size);
            Some(meta)
        })
        .collect()
}

/// After authenticating, a viewer has this long to send its first request.
const FIRST_REQUEST: Duration = Duration::from_secs(60);
/// A viewer that sends nothing for this long is let go. The app asks for the session list every few seconds.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// Runs file or process work on the blocking pool, off the async workers.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> super::Result<T> + Send + 'static,
) -> super::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Whether `credential` is still paired (read from disk, off the async workers).
async fn valid(credential: &str) -> bool {
    let credential = credential.to_string();
    blocking(move || store().credential(&credential))
        .await
        .is_ok()
}

pub(crate) async fn client(
    g: Arc<super::server::Gateway>,
    host: &str,
    id: u64,
    credential: &str,
    mut input: mpsc::Receiver<Vec<u8>>,
    output: mpsc::Sender<Message>,
) -> super::Result<()> {
    let (key, temporary) = {
        let credential = credential.to_string();
        blocking(move || store().credential(&credential)).await?
    };
    let mut cipher = bca_channel::Channel::new(
        false,
        &super::pairing::key(&key)?,
        &format!("bca-relay-v1/{host}/{credential}"),
    )?;
    if !cipher.read(&receive(&mut input).await?)?.is_empty() {
        return Err("Invalid handshake payload".into());
    }
    packet(&output, id, cipher.write(&[])?).await?;
    if temporary {
        let value = cipher.read(&receive(&mut input).await?)?;
        let Operation::Pair { device, key, name } =
            serde_json::from_slice(&value).map_err(|e| e.to_string())?
        else {
            return Err("This device needs to ask to pair".into());
        };
        let pending = credential.to_string();
        let request = blocking(move || {
            store().request(
                &pending,
                Device {
                    id: device,
                    key,
                    name,
                    created: 0,
                    revoked: false,
                    back: None,
                },
            )
        })
        .await?;
        encrypted(&output, id, &mut cipher, json!({"type":"pair_pending"})).await?;
        loop {
            let device = request.device.id.clone();
            if let Ok(Ok(d)) = tokio::task::spawn_blocking(move || store().device(&device)).await
                && !d.revoked
                && d.key == request.device.key
            {
                encrypted(&output, id, &mut cipher, json!({"type":"paired"})).await?;
                return Ok(());
            }
            if request.expires <= super::pairing::now() {
                return Err("The pairing request expired".into());
            }
            tokio::select! {message=input.recv()=>{if message.is_none(){return Ok(())}},_=tokio::time::sleep(Duration::from_millis(300))=>{}}
        }
    }
    encrypted(&output, id, &mut cipher, json!({"type":"authenticated","capabilities":["session_create","join_requests","checkpoints","prepare"]})).await?;
    let mut local: Option<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > = None;
    let mut cookie: Option<String> = None;
    let mut check = tokio::time::interval(Duration::from_secs(2));
    // A viewer that never sends a request (a replayed handshake cannot) or goes quiet gives its slot back.
    let mut idle = Box::pin(tokio::time::sleep(FIRST_REQUEST));
    let result:super::Result<()>=async {loop {tokio::select!{
        _=&mut idle=>return Ok(()),
        _=check.tick()=>{if !valid(credential).await{encrypted(&output,id,&mut cipher,json!({"type":"revoked"})).await?;return Ok(())}},
        wire=input.recv()=>{
            let Some(wire)=wire else{return Ok(())};
            // Active requests can arrive before the periodic check; notify before closing.
            if !valid(credential).await{encrypted(&output,id,&mut cipher,json!({"type":"revoked"})).await?;return Ok(())}
            let clear=cipher.read(&wire)?;
            idle.as_mut().reset(tokio::time::Instant::now()+IDLE);
            let command:Operation=serde_json::from_slice(&clear).map_err(|e|e.to_string())?;
            match command {
                Operation::List{id:request,parts}=>{
                    let rows=tokio::task::spawn_blocking(||bca::bridge::rows().into_iter().map(|mut row|{row.last_message=None;row}).collect::<Vec<_>>()).await.map_err(|e|e.to_string())?;
                    let rows=serde_json::to_value(rows).map_err(|e|e.to_string())?;
                    let rows=rows.as_array().map(Vec::as_slice).unwrap_or_default();
                    for reply in list_replies(request,parts,rows){encrypted(&output,id,&mut cipher,reply).await?;}
                },
                Operation::Catalog{id:request}=>{
                    let result=tokio::task::spawn_blocking(super::session_creation::catalog).await.map_err(|e|e.to_string())?;
                    let reply=match result {
                        Ok(catalog)=>json!({"type":"catalog","id":request,"catalog":catalog}),
                        Err(message)=>json!({"type":"request_error","id":request,"message":message}),
                    };
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Create{id:request,project,kind}=>{
                    let result=tokio::task::spawn_blocking(move||super::session_creation::create(&project,&kind)).await.map_err(|e|e.to_string())?;
                    let reply=match result {
                        Ok(name)=>json!({"type":"created","id":request,"name":name}),
                        Err(message)=>json!({"type":"request_error","id":request,"message":message}),
                    };
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Open{name}=>{
                    if let Some(mut old)=local.take(){let _=old.close(None).await;}
                    if let Some(old)=cookie.take(){g.revoke_session(&old);}
                    let wanted=name.clone();
                    if !tokio::task::spawn_blocking(move||bca::bridge::rows().iter().any(|r|r.name==wanted)).await.map_err(|e|e.to_string())?{return Err("No such session".into())}
                    let token=g.grant()?;
                    let encoded:String=name.bytes().map(|b|if b.is_ascii_alphanumeric()||b==b'-'||b==b'_' {(b as char).to_string()}else{format!("%{b:02X}")}).collect();
                    let mut request=format!("ws://127.0.0.1:{}/api/terminal/{encoded}",g.port).into_client_request().map_err(|e|e.to_string())?;
                    request.headers_mut().insert(header::ORIGIN,format!("http://127.0.0.1:{}",g.port).parse().unwrap());
                    request.headers_mut().insert(header::COOKIE,format!("bca_remote={token}").parse().unwrap());cookie=Some(token);
                    local=Some(connect_async(request).await.map_err(|e|e.to_string())?.0);
                },
                Operation::Input{data} if data.len()<=128*1024=>{if let Some(local)=&mut local{local.send(Message::Text(data.into())).await.map_err(|e|e.to_string())?;}},
                Operation::Close=>{
                    if let Some(mut old)=local.take(){let _=old.close(None).await;}
                    if let Some(old)=cookie.take(){g.revoke_session(&old);}
                },
                Operation::Requests{id:request}=>{
                    let listed=tokio::task::spawn_blocking(super::management::network_status).await.map_err(|e|e.to_string())?;
                    let reply=match listed {
                        Ok(status)=>json!({"type":"requests","id":request,"requests":status["pending"]}),
                        Err(message)=>json!({"type":"request_error","id":request,"message":message}),
                    };
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Approve{id:request,request:pending}=>{
                    let done=tokio::task::spawn_blocking(move||store().approve(&pending)).await.map_err(|e|e.to_string())?;
                    let reply=match done {Ok(())=>json!({"type":"done","id":request}),Err(message)=>json!({"type":"request_error","id":request,"message":message})};
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Deny{id:request,request:pending}=>{
                    let done=tokio::task::spawn_blocking(move||store().deny(&pending)).await.map_err(|e|e.to_string())?;
                    let reply=match done {Ok(())=>json!({"type":"done","id":request}),Err(message)=>json!({"type":"request_error","id":request,"message":message})};
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Checkpoints{id:request}=>{
                    let list=tokio::task::spawn_blocking(checkpoint_list).await.map_err(|e|e.to_string())?;
                    encrypted(&output,id,&mut cipher,json!({"type":"checkpoints","id":request,"checkpoints":list})).await?;
                },
                Operation::CheckpointGet{id:request,agent,file}=>{
                    let path=(bca::agent::is_safe_name(&agent)&&CHECKPOINT_FILES.contains(&file.as_str()))
                        .then(||bca::checkpoint::dir(&bca::agent::bca_home(),&agent).join(&file));
                    let bytes=match path {Some(p)=>tokio::fs::read(p).await.map_err(|e|e.to_string()),None=>Err("No such checkpoint file".to_string())};
                    match bytes {
                        Err(message)=>encrypted(&output,id,&mut cipher,json!({"type":"request_error","id":request,"message":message})).await?,
                        Ok(bytes)=>{
                            let parts:Vec<&[u8]>=if bytes.is_empty(){vec![&[][..]]}else{bytes.chunks(CHECKPOINT_PART).collect()};
                            let last=parts.len()-1;
                            for (i,part) in parts.into_iter().enumerate(){
                                encrypted(&output,id,&mut cipher,json!({"type":"checkpoint_part","id":request,"part":i,"more":i<last,"data":STANDARD.encode(part)})).await?;
                            }
                        }
                    }
                },
                Operation::Prepare{id:request,name,origin,branch}=>{
                    let result=tokio::task::spawn_blocking(move||super::session_creation::prepare(&name,origin.as_deref(),branch.as_deref())).await.map_err(|e|e.to_string())?;
                    let reply=match result {
                        Ok((path,cloned))=>json!({"type":"prepared","id":request,"path":path,"cloned":cloned}),
                        Err(message)=>json!({"type":"request_error","id":request,"message":message}),
                    };
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                Operation::Upload{id:request,path,part,more,data}=>{
                    let result=match STANDARD.decode(data.as_bytes()) {
                        Ok(bytes)=>tokio::task::spawn_blocking(move||super::session_creation::upload(&path,part,more,&bytes)).await.map_err(|e|e.to_string())?,
                        Err(_)=>Err("The upload part is not base64".to_string()),
                    };
                    let reply=match result {Ok(())=>json!({"type":"done","id":request}),Err(message)=>json!({"type":"request_error","id":request,"message":message})};
                    encrypted(&output,id,&mut cipher,reply).await?;
                },
                _=>return Err("Unsupported request".into()),
            }
        },
        event=async{if let Some(local)=&mut local{local.next().await}else{std::future::pending().await}}=>{
            match event {
                Some(Ok(Message::Binary(bytes)))=>encrypted(&output,id,&mut cipher,json!({"type":"terminal","binary":STANDARD.encode(bytes)})).await?,
                Some(Ok(Message::Text(text)))=>encrypted(&output,id,&mut cipher,json!({"type":"terminal","text":text.as_str()})).await?,
                Some(Ok(Message::Ping(bytes)))=>{if let Some(local)=&mut local{local.send(Message::Pong(bytes)).await.map_err(|e|e.to_string())?;}},
                Some(Ok(Message::Pong(_)))=>{},
                _=>{local=None;encrypted(&output,id,&mut cipher,json!({"type":"terminal_close"})).await?;},
            }
        }
    }}}.await;
    if let Some(mut local) = local {
        let _ = local.close(None).await;
    }
    if let Some(token) = cookie {
        g.revoke_session(&token);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows shaped like `bca::bridge::Row` after `last_message` is dropped, most of them exited.
    fn history(count: usize) -> Vec<Value> {
        (0..count).map(|i| json!({
            "name": format!("claude-Workspace-{i}"), "kind": "claude",
            "title": format!("Review the relay pagination change and its tests, round {i}"),
            "task": "t-1795161330040", "task_id": "t-1795161330040", "task_title": "Nalu Lab",
            "status": if i % 5 == 0 { "idle" } else { "exited" }, "since": 1795949839u64 + i as u64,
            "last_message": null, "cwd": format!("/Users/someone/Desktop/Workspace/project-{i}/subfolder"),
            "progress": null, "progress_error": null,
        })).collect()
    }

    #[test]
    fn a_long_history_is_sent_in_parts_that_each_fit_one_frame() {
        let rows = history(250);
        let whole = json!({"type":"agents","id":7,"agents":rows}).to_string();
        assert!(whole.len() > FRAME_PLAINTEXT, "fixture no longer exceeds a frame: {}", whole.len());
        let parts = agent_parts(7, &rows);
        assert!(parts.len() >= 2);
        let (mut host, mut viewer) = pair();
        let mut joined = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let clear = part.to_string();
            assert!(clear.len() <= FRAME_PLAINTEXT, "part {i}: {}", clear.len());
            let received: Value = serde_json::from_slice(&viewer.read(&host.write(clear.as_bytes()).unwrap()).unwrap()).unwrap();
            assert_eq!((received["id"].as_u64(), received["part"].as_u64(), received["more"].as_bool()), (Some(7), Some(i as u64), Some(i + 1 < parts.len())));
            joined.extend(received["agents"].as_array().unwrap().iter().cloned());
        }
        assert_eq!(joined, rows);
    }

    #[test]
    fn an_older_controller_gets_the_whole_list_in_one_reply_or_an_error_never_a_part() {
        // 65,480 bytes in the old shape: fits one frame, but would be split into parts.
        let size = |rows: &[Value]| json!({"type":"agents","id":1,"agents":rows}).to_string().len();
        let mut rows = history(250);
        while size(&rows) > 65480 {
            rows.pop();
        }
        while size(&rows) < 65480 {
            rows[0]["title"] = json!(format!("{}x", rows[0]["title"].as_str().unwrap()));
        }
        assert_eq!(size(&rows), 65480);
        let fits = list_replies(1, false, &rows);
        assert_eq!(fits, vec![json!({"type":"agents","id":1,"agents":rows})]);
        assert!(fits[0].to_string().len() <= FRAME_PLAINTEXT);
        assert!(list_replies(1, true, &rows).len() >= 2);
        // Too long for one frame: an error, with no `agents` reply an old controller could read as the list.
        let too_long = list_replies(1, false, &history(250));
        assert_eq!(too_long.len(), 1);
        assert_eq!((too_long[0]["type"].as_str(), too_long[0]["id"].as_u64()), (Some("request_error"), Some(1)));
        assert!(too_long[0].to_string().len() <= FRAME_PLAINTEXT);
    }

    #[test]
    fn a_list_request_without_parts_reads_as_before() {
        let old: Operation = serde_json::from_str(r#"{"op":"list","id":1}"#).unwrap();
        assert!(matches!(old, Operation::List { id: 1, parts: false }));
        let new: Operation = serde_json::from_str(r#"{"op":"list","id":4,"parts":true}"#).unwrap();
        assert!(matches!(new, Operation::List { id: 4, parts: true }));
    }

    #[test]
    fn an_empty_or_short_list_is_one_final_part() {
        assert_eq!(agent_parts(1, &[]), vec![json!({"type":"agents","id":1,"part":0,"more":false,"agents":[]})]);
        let parts = agent_parts(2, &history(3));
        assert_eq!((parts.len(), parts[0]["more"].as_bool(), parts[0]["agents"].as_array().unwrap().len()), (1, Some(false), 3));
    }

    #[test]
    fn a_row_too_large_alone_is_cut_down_not_dropped() {
        let mut rows = history(2);
        rows[1]["waiting_for"] = json!("x".repeat(FRAME_PLAINTEXT));
        let parts = agent_parts(3, &rows);
        assert!(parts.iter().all(|p| p.to_string().len() <= FRAME_PLAINTEXT));
        let names: Vec<_> = parts.iter().flat_map(|p| p["agents"].as_array().unwrap().iter().map(|a| a["name"].clone())).collect();
        assert_eq!(names, [json!("claude-Workspace-0"), json!("claude-Workspace-1")]);
    }

    /// A stand-in relay on a local port, and the Mac's end of the connection to it.
    async fn relay_pair() -> (tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, Socket) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (accepted, connected) = tokio::join!(
            async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap() },
            async { connect_async(url).await.unwrap().0 },
        );
        (accepted, connected)
    }
    fn join(id: u64) -> Message {
        Message::Text(json!({"op":"join","id":id,"credential":"c".repeat(32)}).to_string().into())
    }
    /// The next `close` the Mac sends, as its viewer id.
    async fn closed(relay: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, limit: Duration) -> Option<u64> {
        tokio::time::timeout(limit, async {
            loop {
                match relay.next().await {
                    Some(Ok(Message::Text(text))) => {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        if value["op"] == "close" { return value["id"].as_u64(); }
                    }
                    Some(Ok(_)) => {}
                    _ => return None,
                }
            }
        }).await.ok().flatten()
    }
    fn serve(socket: Socket, spawn: Spawn) {
        tokio::spawn(multiplex(socket, spawn, std::future::pending(), SILENCE));
    }

    #[tokio::test]
    async fn a_viewer_that_fails_to_sign_in_gives_its_slot_back() {
        let (mut relay, mac) = relay_pair().await;
        // Every viewer is answered once and then fails, as with a wrong credential. The relay here never
        // echoes `close` back, so only the Mac itself can free the slots.
        serve(mac, Arc::new(|id, _, _, output| Box::pin(async move { let _ = packet(&output, id, b"tried".to_vec()).await; })));
        for id in 1..=(CLIENTS as u64 * 2) {
            relay.send(join(id)).await.unwrap();
            let answered = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match relay.next().await {
                        Some(Ok(Message::Binary(bytes))) => return bytes[..8] == id.to_be_bytes(),
                        Some(Ok(Message::Text(_))) => return false,
                        _ => {}
                    }
                }
            }).await;
            assert_eq!(answered, Ok(true), "viewer {id} was turned away");
            assert_eq!(closed(&mut relay, Duration::from_secs(5)).await, Some(id));
        }
    }

    #[tokio::test]
    async fn a_viewer_turned_away_when_full_is_told_so() {
        let (mut relay, mac) = relay_pair().await;
        // Viewers that stay: each holds its slot.
        serve(mac, Arc::new(|_, _, input, _| Box::pin(async move { let _input = input; std::future::pending::<()>().await })));
        for id in 1..=CLIENTS as u64 {
            relay.send(join(id)).await.unwrap();
        }
        relay.send(join(99)).await.unwrap();
        assert_eq!(closed(&mut relay, Duration::from_secs(5)).await, Some(99));
    }

    #[tokio::test]
    async fn a_viewer_that_stops_reading_does_not_hold_up_the_others() {
        let (mut relay, mac) = relay_pair().await;
        serve(mac, Arc::new(|id, _, mut input: mpsc::Receiver<Vec<u8>>, output: mpsc::Sender<Message>| Box::pin(async move {
            if id == 1 {
                // Never reads what it is sent.
                std::future::pending::<()>().await;
            }
            while let Some(bytes) = input.recv().await {
                let _ = packet(&output, id, bytes).await;
            }
        })));
        relay.send(join(1)).await.unwrap();
        relay.send(join(2)).await.unwrap();
        for _ in 0..CLIENT_QUEUE * 2 {
            relay.send(Message::Binary([1u64.to_be_bytes().as_slice(), b"key"].concat().into())).await.unwrap();
        }
        relay.send(Message::Binary([2u64.to_be_bytes().as_slice(), b"echo"].concat().into())).await.unwrap();
        let echoed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(Ok(Message::Binary(bytes))) = relay.next().await { return bytes; }
            }
        }).await.expect("the other viewer was held up");
        assert_eq!(&echoed[..], [2u64.to_be_bytes().as_slice(), b"echo"].concat().as_slice());
    }

    #[tokio::test]
    async fn viewers_still_finishing_count_against_the_limit() {
        let (mut relay, mac) = relay_pair().await;
        let running = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = running.clone();
        // Work that keeps going after its queue is closed, like a session lookup still in flight.
        serve(mac, Arc::new(move |_, _, input, _| {
            let running = counted.clone();
            Box::pin(async move {
                running.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(input);
                std::future::pending::<()>().await
            })
        }));
        for id in 1..=CLIENTS as u64 {
            relay.send(join(id)).await.unwrap();
            relay.send(Message::Text(json!({"op":"close","id":id}).to_string().into())).await.unwrap();
        }
        relay.send(join(99)).await.unwrap();
        assert_eq!(closed(&mut relay, Duration::from_secs(5)).await, Some(99), "a 33rd viewer was let in");
        assert_eq!(running.load(std::sync::atomic::Ordering::SeqCst), CLIENTS);
    }

    #[tokio::test]
    async fn shutting_down_closes_the_relay_connection_cleanly() {
        let (mut relay, mac) = relay_pair().await;
        let (stop, shutdown) = watch::channel(false);
        let mut socket = Some(mac);
        tokio::spawn(run_with(shutdown, move |mut shutdown| {
            let socket = socket.take()?;
            // A viewer whose work is still running when the shutdown comes.
            let spawn: Spawn = Arc::new(|_, _, input, _| Box::pin(async move { let _input = input; std::future::pending::<()>().await }));
            Some(multiplex(socket, spawn, async move { let _ = shutdown.changed().await; }, SILENCE))
        }));
        relay.send(join(1)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.send(true).unwrap();
        let end = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match relay.next().await {
                    Some(Ok(Message::Close(_))) => return true,
                    Some(Ok(_)) => continue,
                    _ => return false,
                }
            }
        }).await;
        assert_eq!(end, Ok(true), "the relay saw no Close frame");
    }

    fn pair() -> (bca_channel::Channel, bca_channel::Channel) {
        let key = [3u8; 32];
        let mut viewer = bca_channel::Channel::new(true, &key, "bca-relay-v1/test").unwrap();
        let mut host = bca_channel::Channel::new(false, &key, "bca-relay-v1/test").unwrap();
        host.read(&viewer.write(&[]).unwrap()).unwrap();
        viewer.read(&host.write(&[]).unwrap()).unwrap();
        (host, viewer)
    }
}
