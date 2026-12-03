//! The webhook endpoint: `http://127.0.0.1:<port>/hook/<token>`, where each webhook trigger has its own secret
//! token. It listens on 127.0.0.1 only, while the app runs; reaching it from elsewhere (a tailnet serve, a tunnel)
//! is the user's choice. A call (GET or POST, its body up to 64 KB) becomes an event of the automation whose token
//! it names.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

fn port_file(home: &Path) -> PathBuf {
    home.join("automations").join("webhook.json")
}

/// The port saved at the first start, so URLs stay the same across restarts.
pub fn saved_port(home: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(port_file(home)).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()?["port"].as_u64().and_then(|p| u16::try_from(p).ok())
}

/// The URL that calls the webhook with `token`, once the endpoint has a port.
pub fn url(home: &Path, token: &str) -> Option<String> {
    saved_port(home).map(|port| format!("http://127.0.0.1:{port}/hook/{token}"))
}

/// A new secret token: 32 hex digits from the system's random source.
pub fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    crate::platform::random_bytes(&mut bytes).map_err(|e| format!("No random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The token a request line `METHOD /hook/<token> HTTP/1.1` names.
pub fn token_of(request_line: &str) -> Option<&str> {
    let mut words = request_line.split_whitespace();
    let method = words.next()?;
    let path = words.next()?;
    if !matches!(method, "GET" | "POST" | "PUT") {
        return None;
    }
    let token = path.strip_prefix("/hook/")?.split(['?', '#']).next()?;
    (!token.is_empty() && token.len() <= 128 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(token)
}

/// Reads one request: its token and body. `None` for anything that is not a call of a webhook.
fn read_request(stream: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream.take((MAX_HEAD + MAX_BODY) as u64));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let token = token_of(&line)?.to_string();
    let mut length = 0usize;
    let mut head = line.len();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            break;
        }
        head += header.len();
        if head > MAX_HEAD {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; length.min(MAX_BODY)];
    reader.read_exact(&mut body).ok()?;
    Some((token, String::from_utf8_lossy(&body).into_owned()))
}

fn answer(mut stream: &TcpStream, status: &str, text: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
}

/// Binds 127.0.0.1 on the saved port (a new one the first time, or when it is taken) and saves it.
pub fn bind(home: &Path) -> Result<TcpListener, String> {
    let listener = saved_port(home)
        .and_then(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok())
        .map_or_else(|| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)), Ok)
        .map_err(|e| format!("The webhook endpoint could not listen: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    if saved_port(home) != Some(port) {
        let file = port_file(home);
        std::fs::create_dir_all(file.parent().unwrap_or(home)).map_err(|e| e.to_string())?;
        crate::app_session::write_atomic(&file, &serde_json::json!({ "port": port }).to_string())?;
    }
    Ok(listener)
}

/// Serves calls until the process ends: each call whose token `known` accepts goes to `calls` as (token, body) and is
/// answered 202; any other request gets 404.
pub fn serve(listener: TcpListener, known: impl Fn(&str) -> bool + Send + 'static, calls: Sender<(String, String)>) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            match read_request(&stream) {
                Some((token, body)) if known(&token) => {
                    let _ = calls.send((token, body));
                    answer(&stream, "202 Accepted", "queued\n");
                }
                _ => answer(&stream, "404 Not Found", "not found\n"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hook_paths_with_a_plain_token_are_calls() {
        assert_eq!(token_of("POST /hook/ab12-cd_3 HTTP/1.1\r\n"), Some("ab12-cd_3"));
        assert_eq!(token_of("GET /hook/abc?x=1 HTTP/1.1"), Some("abc"));
        assert_eq!(token_of("GET /hook/ HTTP/1.1"), None);
        assert_eq!(token_of("DELETE /hook/abc HTTP/1.1"), None);
        assert_eq!(token_of("GET /other/abc HTTP/1.1"), None);
        assert_eq!(token_of("GET /hook/a%2Fb HTTP/1.1"), None);
        let token = new_token().unwrap();
        assert!(token.len() == 32 && token != new_token().unwrap());
    }

    #[test]
    fn a_call_on_127_0_0_1_reaches_its_automation_and_others_are_refused() {
        let home = std::env::temp_dir().join(format!("bca-webhook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let listener = bind(&home).unwrap();
        let port = saved_port(&home).unwrap();
        assert_eq!(listener.local_addr().unwrap().port(), port);
        let (tx, rx) = std::sync::mpsc::channel();
        serve(listener, |t| t == "good", tx);
        let call = |path: &str, body: &str| {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            write!(s, "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut reply = String::new();
            s.read_to_string(&mut reply).unwrap();
            reply
        };
        assert!(call("/hook/good", "{\"a\":1}").starts_with("HTTP/1.1 202"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ("good".to_string(), "{\"a\":1}".to_string()));
        assert!(call("/hook/bad", "").starts_with("HTTP/1.1 404"));
        assert!(rx.try_recv().is_err());
        assert_eq!(url(&home, "good"), Some(format!("http://127.0.0.1:{port}/hook/good")));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
