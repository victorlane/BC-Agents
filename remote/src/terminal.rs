//! A remote view attaches to an existing tmux session; it never starts an agent.

use crate::lang::{tr, trf};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::BorrowedFd,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

/// Longest a write to the PTY may take before the view gives up on it.
const WRITE_LIMIT: Duration = Duration::from_secs(10);

pub struct Target {
    pub session: String,
    pub cols: u16,
    pub rows: u16,
}
pub enum Output {
    Data(Vec<u8>),
    Exit,
}
pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<File>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

pub fn open(target: Target) -> super::Result<(Terminal, mpsc::Receiver<Output>)> {
    let pair = native_pty_system()
        .openpty(PtySize {
            cols: target.cols,
            rows: target.rows,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
    let mut command = CommandBuilder::new(bca::tmux::find_tmux_bin());
    command.args([
        "-L",
        &bca::tmux::Tmux::from_env().socket,
        "attach-session",
        "-E",
        "-f",
        "ignore-size",
        "-t",
        &target.session,
    ]);
    command.env_remove("TMUX");
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("LANG", "en_US.UTF-8");
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|e| e.to_string())?;
    drop(pair.slave);
    let opened = (|| {
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        // portable-pty's take_writer() sends EOF on Drop; that can quit the original agent.
        let fd = pair.master.as_raw_fd().ok_or(tr("PTY 缺少文件描述符", "The PTY has no file descriptor"))?;
        let writer = File::from(
            unsafe { BorrowedFd::borrow_raw(fd) }
                .try_clone_to_owned()
                .map_err(|e| e.to_string())?,
        );
        super::Result::Ok((reader, writer))
    })();
    let (mut reader, writer) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            // Only the tmux attach client is ours to stop; reap it so it does not linger.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let terminal = Terminal {
        master: pair.master,
        writer: Arc::new(Mutex::new(writer)),
        killer: child.clone_killer(),
    };
    let (tx, rx) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 16 * 1024];
        while let Ok(n) = reader.read(&mut buffer) {
            if n == 0
                || tx
                    .blocking_send(Output::Data(buffer[..n].to_vec()))
                    .is_err()
            {
                break;
            }
        }
        let _ = child.wait();
        let _ = tx.blocking_send(Output::Exit);
    });
    Ok((terminal, rx))
}

fn unconfirmed(e: impl std::fmt::Display) -> String {
    trf!("输入未确认，请查看原终端后再决定是否重发：{e}", "Input not confirmed; check the terminal before sending again: {e}")
}

impl Terminal {
    /// Writes to the PTY on the blocking pool: a terminal that stops reading (XOFF, a stuck program) must not
    /// stall an async worker. Gives up after `WRITE_LIMIT`; dropping the terminal then ends the stuck write.
    pub fn write(&self, data: Vec<u8>) -> impl Future<Output = super::Result<()>> + Send + 'static {
        let writer = self.writer.clone();
        async move {
            let written = tokio::task::spawn_blocking(move || {
                let mut writer = writer.lock().unwrap_or_else(|e| e.into_inner());
                writer.write_all(&data).and_then(|_| writer.flush())
            });
            match tokio::time::timeout(WRITE_LIMIT, written).await {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(e))) => Err(unconfirmed(e)),
                Ok(Err(e)) => Err(unconfirmed(e)),
                Err(_) => Err(tr("输入未确认（终端没有接收），请查看原终端后再决定是否重发。", "Input not confirmed (the terminal did not take it); check the terminal before sending again.").into()),
            }
        }
    }
    pub fn resize(&self, cols: u16, rows: u16) -> super::Result<()> {
        self.master
            .resize(PtySize {
                cols,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}
