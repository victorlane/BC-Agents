//! One native terminal attached to a running conversation.
//!
//! `cargo run -p bca-term --example attach -- <socket> <target>`, e.g. `-- bca-app =claude-SAN`. Without arguments it
//! starts a plain shell instead (PowerShell on Windows, $SHELL elsewhere).
//!
//! `BCA_TERM_BACKGROUND=1` opens the window without activating it (for automated screenshots).
use bca_term::{GridSize, Session, TerminalEvent, TerminalView};
use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let background = std::env::var_os("BCA_TERM_BACKGROUND").is_some();
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: !background,
            ..Default::default()
        };
        let args = args.clone();
        cx.open_window(options, move |window, cx| {
            let size = GridSize { cols: 120, rows: 34 };
            let session = match args.as_slice() {
                [socket, target] => Session::spawn("tmux", &["-L", socket, "attach", "-t", target], size),
                _ if cfg!(windows) => Session::spawn("powershell.exe", &["-NoLogo"], size),
                _ => Session::spawn(&std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()), &["-l"], size),
            }
            .expect("start the terminal");
            let view = cx.new(|cx| {
                let mut view = TerminalView::new(session, window, cx);
                view.set_on_open(|target| println!("open: {target}"));
                view
            });
            cx.subscribe(&view, |_, event: &TerminalEvent, cx| {
                println!("event: {event:?}");
                if *event == TerminalEvent::Exited {
                    cx.quit();
                }
            })
            .detach();
            view
        })
        .unwrap();
        if !background {
            cx.activate(true);
        }
    });
}
