//! One BC Agents per home. The first app to start holds an exclusive lock on `<home>/app.lock` (released by the
//! system when it exits, even after a crash) and listens on a loopback port written beside it. An app started
//! while that one runs asks it to show its window and quits.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

pub enum Instance {
    /// This is the app. Each message is a request from a later start to show the window.
    First(Receiver<()>),
    /// Another app runs for this home; it has been asked to show itself.
    Other,
}

/// Becomes the app for `home`, or hands over to the one that already is.
pub fn claim(home: &Path) -> std::io::Result<Instance> {
    std::fs::create_dir_all(home)?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join("app.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            show_running(home);
            return Ok(Instance::Other);
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    std::fs::write(home.join("app.port"), listener.local_addr()?.port().to_string())?;
    let (requests, received) = channel();
    std::thread::Builder::new().name("bca single instance".into()).spawn(move || {
        // Held for as long as the app runs.
        let _lock = lock;
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() && line.trim() == "show" && requests.send(()).is_err() {
                return;
            }
        }
    })?;
    Ok(Instance::First(received))
}

/// Asks the running app to show its window. Best effort: a running app that does not answer still keeps this one
/// from starting a second set of sessions and watchers.
fn show_running(home: &Path) {
    let Some(port) = std::fs::read_to_string(home.join("app.port")).ok().and_then(|p| p.trim().parse::<u16>().ok()) else { return };
    if let Ok(mut stream) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(1)) {
        let _ = stream.write_all(b"show\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_hands_over_to_the_first() {
        let home = std::env::temp_dir().join(format!("bca-instance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let Instance::First(requests) = claim(&home).unwrap() else { panic!("the first start is the app") };
        assert!(matches!(claim(&home).unwrap(), Instance::Other), "a second start is not");
        requests.recv_timeout(Duration::from_secs(5)).expect("the first is asked to show its window");
        let _ = std::fs::remove_dir_all(&home);
    }
}
