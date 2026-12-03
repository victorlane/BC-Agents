//! Whether the Hindsight server set for project memory (`bca::hindsight`) answers, for the Memory page.

use std::time::Duration;

/// What the server said to `GET /health`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// Up, its database too.
    Ready,
    /// It answered, but not ready (Hindsight answers 503 while its database is down).
    NotReady(u16),
    /// No answer: not running, wrong address, or the network.
    Unreachable(String),
}

/// Asks `server` (an address as `bca::hindsight::normalize_server` gives it) once, waiting at most three seconds.
pub fn health(server: &str) -> Health {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .http_status_as_error(false)
        .user_agent(concat!("bc-agents/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    match agent.get(format!("{server}/health")).call() {
        Ok(response) if response.status().is_success() => Health::Ready,
        Ok(response) => Health::NotReady(response.status().as_u16()),
        Err(e) => Health::Unreachable(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A one-request server answering `status`.
    fn serve(status: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        address
    }

    #[test]
    fn ready_not_ready_and_unreachable() {
        assert_eq!(health(&serve("200 OK")), Health::Ready);
        assert_eq!(health(&serve("503 Service Unavailable")), Health::NotReady(503));
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(matches!(health(&format!("http://{closed}")), Health::Unreachable(_)));
    }
}
