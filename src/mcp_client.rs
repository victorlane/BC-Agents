//! A small MCP client: enough to start a server, list its tools and call one (`bca mcp test`, task sources).
//!
//! stdio: the server is spawned in a process group of its own, spoken to in newline-delimited JSON-RPC, and killed
//! (group and all) when the [`Session`] is dropped. Streamable HTTP: each request is a POST; the answer comes as
//! JSON or as a server-sent event stream, and a session id the server hands out is sent back on later requests.
//! Every request waits at most its timeout. Nothing of a header or env value is ever put in an error.

use crate::mcp::Transport;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a server may take to start and answer `initialize` (a first `npx` run downloads its package).
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long any later request may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

const PROTOCOL: &str = "2025-06-18";

/// A tool a server offers.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// Its arguments' JSON Schema.
    pub input_schema: Value,
}

/// What Test found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    /// The server's own name and version, as it gave them.
    pub server: String,
    pub tools: Vec<Tool>,
}

enum Conn {
    Stdio { child: Child, stdin: ChildStdin, lines: Receiver<String>, stderr: Arc<Mutex<String>> },
    Http { agent: ureq::Agent, url: String, headers: Vec<(String, String)>, session: Option<String> },
}

/// An initialized connection to one server.
pub struct Session {
    conn: Conn,
    next_id: u64,
    /// The server's name and version from `initialize`.
    pub server: String,
}

impl Session {
    /// Starts (stdio) or reaches (HTTP) the server and initializes the session. `transport` is used as given:
    /// expand `${VAR}` first (`Transport::expanded`).
    ///
    /// # Errors
    /// When it cannot be started or reached, or does not answer `initialize` in time.
    pub fn open(transport: &Transport) -> Result<Session, String> {
        let conn = match transport {
            Transport::Stdio { command, args, env } => spawn(command, args, env)?,
            Transport::Http { url, headers } => Conn::Http {
                agent: ureq::Agent::config_builder()
                    .timeout_global(Some(CALL_TIMEOUT))
                    .http_status_as_error(false)
                    .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .into(),
                url: url.clone(),
                headers: headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                session: None,
            },
        };
        let mut session = Session { conn, next_id: 1, server: String::new() };
        let params = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "bc-agents", "version": env!("CARGO_PKG_VERSION") },
        });
        let result = session.request_within("initialize", params, START_TIMEOUT)?;
        let info = &result["serverInfo"];
        session.server = match (info["name"].as_str(), info["version"].as_str()) {
            (Some(name), Some(version)) => format!("{name} {version}"),
            (Some(name), None) => name.to_string(),
            _ => "unnamed server".to_string(),
        };
        session.notify("notifications/initialized")?;
        Ok(session)
    }

    /// Every tool, following pagination.
    ///
    /// # Errors
    /// When the server does not answer in time or answers with an error.
    pub fn tools(&mut self) -> Result<Vec<Tool>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.as_ref().map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let result = self.request("tools/list", params)?;
            for tool in result["tools"].as_array().into_iter().flatten() {
                tools.push(Tool {
                    name: tool["name"].as_str().unwrap_or_default().to_string(),
                    description: tool["description"].as_str().unwrap_or_default().to_string(),
                    input_schema: tool["inputSchema"].clone(),
                });
            }
            match result["nextCursor"].as_str() {
                Some(next) if !next.is_empty() && cursor.as_deref() != Some(next) => cursor = Some(next.to_string()),
                _ => return Ok(tools),
            }
        }
    }

    /// Calls `tool` and gives back what it returned: its structured content, else its first text content parsed as
    /// JSON, else that text as a string.
    ///
    /// # Errors
    /// When the call fails or the tool reports an error (its text is the message).
    pub fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": arguments }))?;
        let text = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["type"] == "text")
            .and_then(|c| c["text"].as_str())
            .map(str::to_string);
        if result["isError"] == true {
            return Err(format!("{tool}: {}", text.unwrap_or_else(|| "the tool reported an error".into())));
        }
        if !result["structuredContent"].is_null() {
            return Ok(result["structuredContent"].clone());
        }
        Ok(match text {
            Some(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
            None => Value::Null,
        })
    }

    /// # Errors
    /// See [`Session::request_within`].
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request_within(method, params, CALL_TIMEOUT)
    }

    /// Sends request `method` and waits up to `timeout` for its answer's `result`.
    ///
    /// # Errors
    /// When nothing comes in time, the server is gone, or it answers with a JSON-RPC error.
    pub fn request_within(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = match &mut self.conn {
            Conn::Stdio { stdin, lines, stderr, child } => {
                writeln!(stdin, "{message}").and_then(|()| stdin.flush()).map_err(|e| gone(method, &e.to_string(), stderr, child))?;
                let deadline = Instant::now() + timeout;
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let line = match lines.recv_timeout(left) {
                        Ok(line) => line,
                        Err(RecvTimeoutError::Timeout) => return Err(format!("No answer to {method} within {} s", timeout.as_secs())),
                        Err(RecvTimeoutError::Disconnected) => return Err(gone(method, "it closed its output", stderr, child)),
                    };
                    // Logging, notifications and requests of its own are not the answer.
                    if let Ok(value) = serde_json::from_str::<Value>(&line)
                        && value["id"] == id
                        && value.get("method").is_none()
                    {
                        break value;
                    }
                }
            }
            Conn::Http { agent, url, headers, session } => http_exchange(agent, url, headers, session, &message, Some(id), timeout)?
                .ok_or_else(|| format!("{method}: the server sent no answer"))?,
        };
        if let Some(error) = answer.get("error") {
            let text = error["message"].as_str().unwrap_or("error");
            return Err(format!("{method}: {text}"));
        }
        Ok(answer["result"].clone())
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        match &mut self.conn {
            Conn::Stdio { stdin, stderr, child, .. } => {
                writeln!(stdin, "{message}").and_then(|()| stdin.flush()).map_err(|e| gone(method, &e.to_string(), stderr, child))
            }
            Conn::Http { agent, url, headers, session } => http_exchange(agent, url, headers, session, &message, None, CALL_TIMEOUT).map(|_| ()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Conn::Stdio { child, .. } = &mut self.conn {
            kill_tree(child);
        }
    }
}

/// Starts a stdio server: its stdout is read into lines on a thread; the end of its stderr is kept for errors.
fn spawn(command: &str, args: &[String], env: &std::collections::BTreeMap<String, String>) -> Result<Conn, String> {
    let mut cmd = Command::new(command);
    cmd.args(args).envs(env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own group, so the helpers it starts (npx's node, uv's python) are stopped with it.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Cannot start {command}: {e}"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let err = child.stderr.take().ok_or("no stderr")?;
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    let stderr = Arc::new(Mutex::new(String::new()));
    let tail = stderr.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            let mut kept = tail.lock().unwrap_or_else(|e| e.into_inner());
            kept.push_str(&line);
            kept.push('\n');
            if kept.len() > 4000 {
                let cut = kept.len() - 2000;
                let cut = (cut..kept.len()).find(|&i| kept.is_char_boundary(i)).unwrap_or(kept.len());
                kept.drain(..cut);
            }
        }
    });
    Ok(Conn::Stdio { child, stdin, lines, stderr })
}

/// Why a stdio server stopped answering: its exit and the last lines it wrote to stderr.
fn gone(method: &str, why: &str, stderr: &Arc<Mutex<String>>, child: &mut Child) -> String {
    std::thread::sleep(Duration::from_millis(50));
    let exited = child.try_wait().ok().flatten().map(|s| format!(" (it exited: {s})")).unwrap_or_default();
    let tail = stderr.lock().unwrap_or_else(|e| e.into_inner());
    let tail: Vec<&str> = tail.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect();
    let tail = if tail.is_empty() { String::new() } else { format!(":\n{}", tail.join("\n")) };
    format!("The server stopped before answering {method}: {why}{exited}{tail}")
}

fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: signals the process group this module created for the child; no memory is touched.
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: as above.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// POSTs one message; for a request (`id`), reads its answer from a JSON body or an event stream.
fn http_exchange(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(String, String)],
    session: &mut Option<String>,
    message: &Value,
    id: Option<u64>,
    timeout: Duration,
) -> Result<Option<Value>, String> {
    let mut request = agent
        .post(url)
        .config()
        .timeout_global(Some(timeout))
        .build()
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", PROTOCOL);
    for (k, v) in headers {
        request = request.header(k.as_str(), v.as_str());
    }
    if let Some(s) = session.as_deref() {
        request = request.header("Mcp-Session-Id", s);
    }
    let mut response = request.send(message.to_string()).map_err(|e| format!("Cannot reach {url}: {e}"))?;
    let status = response.status().as_u16();
    if let Some(s) = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        *session = Some(s.to_string());
    }
    if !(200..300).contains(&status) {
        let hint = match status {
            401 | 403 => " (check its headers: a missing or wrong key)",
            404 => " (check the address)",
            _ => "",
        };
        return Err(format!("{url} answered HTTP {status}{hint}"));
    }
    let Some(id) = id else { return Ok(None) };
    let event_stream = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/event-stream"));
    let reader = BufReader::new(response.body_mut().as_reader());
    if !event_stream {
        let text: String = reader.lines().map_while(Result::ok).collect::<Vec<_>>().join("\n");
        return serde_json::from_str(&text).map(Some).map_err(|_| format!("{url} did not answer with JSON-RPC"));
    }
    // Events end at a blank line; a `data:` field may span several lines.
    let mut data = String::new();
    for line in reader.lines() {
        let line = line.map_err(|e| format!("Reading {url}: {e}"))?;
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        } else if line.is_empty() && !data.is_empty() {
            if let Ok(value) = serde_json::from_str::<Value>(&data)
                && value["id"] == id
                && value.get("method").is_none()
            {
                return Ok(Some(value));
            }
            data.clear();
        }
    }
    if let Ok(value) = serde_json::from_str::<Value>(&data)
        && value["id"] == id
    {
        return Ok(Some(value));
    }
    Ok(None)
}

/// Starts the server, lists its tools and stops it.
///
/// # Errors
/// When it does not start, initialize or list its tools.
pub fn test(transport: &Transport) -> Result<Report, String> {
    let mut session = Session::open(transport)?;
    let tools = session.tools()?;
    Ok(Report { server: session.server.clone(), tools })
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::net::TcpListener;
    use std::path::PathBuf;

    /// The fake stdio server the tests, the app's tests and the smoke test share.
    pub(crate) fn fake_server() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-mcp-server.sh")
    }

    pub(crate) fn fake(env: &[(&str, &str)]) -> Transport {
        Transport::Stdio {
            command: "/bin/sh".into(),
            args: vec![fake_server().to_string_lossy().into_owned()],
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    #[test]
    fn a_stdio_server_starts_lists_its_tools_and_is_stopped() {
        let dir = std::env::temp_dir().join(format!("bca-mcp-client-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("pid");
        let report = test(&fake(&[("FAKE_MCP_PID", &pid_file.to_string_lossy())])).unwrap();
        assert_eq!(report.server, "fake-kaneo 1.0");
        let names: Vec<&str> = report.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["list_tasks", "get_task", "update_task_status", "create_task_comment"]);
        assert_eq!(report.tools[0].input_schema["required"][0], "projectId");
        let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        // SAFETY: signal 0 only asks whether the process exists.
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the server was not stopped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tool_call_gives_its_json_and_a_tool_error_is_an_error() {
        let mut session = Session::open(&fake(&[])).unwrap();
        let list = session.call("list_tasks", json!({ "projectId": "p1" })).unwrap();
        assert_eq!(list["data"][0]["title"], "Fix login");
        let err = session.call("fail", json!({})).unwrap_err();
        assert!(err.contains("no such tool"), "{err}");
    }

    #[test]
    fn a_server_that_exits_or_is_missing_says_why() {
        let missing = Transport::Stdio { command: "/no/such/mcp-server".into(), args: vec![], env: BTreeMap::new() };
        assert!(test(&missing).unwrap_err().starts_with("Cannot start /no/such/mcp-server"));
        let dies = Transport::Stdio { command: "/bin/sh".into(), args: vec!["-c".into(), "echo boom >&2; exit 3".into()], env: BTreeMap::new() };
        let err = test(&dies).unwrap_err();
        assert!(err.contains("stopped before answering initialize") && err.contains("boom"), "{err}");
    }

    /// An HTTP server answering each POST from `answers` in turn (JSON or an event stream), recording the requests.
    fn http_server(answers: Vec<(&'static str, &'static str, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for (status, kind, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                log.lock().unwrap().push(String::from_utf8_lossy(&request).to_string());
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nMcp-Session-Id: s-42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (url, seen)
    }

    #[test]
    fn an_http_server_answers_in_json_or_events_and_keeps_its_session() {
        let init = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"kaneo","version":"2"}}}"#;
        let tools = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"list_tasks","inputSchema":{"type":"object"}}]}}"#;
        let answers = vec![
            ("200 OK", "application/json", init.to_string()),
            ("202 Accepted", "application/json", String::new()),
            ("200 OK", "text/event-stream", format!("event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\n\nevent: message\ndata: {tools}\n\n")),
        ];
        let (url, seen) = http_server(answers);
        let headers = BTreeMap::from([("Authorization".to_string(), "Bearer t0k".to_string())]);
        let report = test(&Transport::Http { url, headers }).unwrap();
        assert_eq!(report.server, "kaneo 2");
        assert_eq!(report.tools[0].name, "list_tasks");
        let seen = seen.lock().unwrap();
        assert!(seen[0].contains("Bearer t0k") && seen[0].contains("\"initialize\""));
        assert!(seen[2].to_lowercase().contains("mcp-session-id: s-42"), "{}", seen[2]);
    }

    #[test]
    fn an_http_refusal_names_the_status_not_the_key() {
        let (url, _) = http_server(vec![("401 Unauthorized", "application/json", "{}".to_string())]);
        let headers = BTreeMap::from([("Authorization".to_string(), "Bearer hidden".to_string())]);
        let err = test(&Transport::Http { url: url.clone(), headers }).unwrap_err();
        assert_eq!(err, format!("{url} answered HTTP 401 (check its headers: a missing or wrong key)"));
    }
}
