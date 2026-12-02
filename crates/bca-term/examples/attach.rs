//! Phase 0 spike: one native terminal attached to a running conversation.
//!
//! `cargo run --example attach -- <socket> <target>`, e.g. `-- bca-app =claude-SAN`. Without arguments it starts a
//! plain shell instead (PowerShell on Windows, $SHELL elsewhere).
use bca_term::{GridSize, Session, TerminalView};
use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let args = args.clone();
        cx.open_window(options, move |window, cx| {
            let size = GridSize { cols: 120, rows: 34 };
            let session = match args.as_slice() {
                [socket, target] => Session::spawn("tmux", &["-L", socket, "attach", "-t", target], size),
                _ if cfg!(windows) => Session::spawn("powershell.exe", &["-NoLogo"], size),
                _ => Session::spawn(&std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()), &["-l"], size),
            }
            .expect("start the terminal");
            cx.new(|cx| TerminalView::new(session, window, cx))
        })
        .unwrap();
        cx.activate(true);
    });
}
