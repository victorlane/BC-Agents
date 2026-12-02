//! BC Agents, native: one gpui UI for Windows and macOS.

mod assets;
mod model;
mod theme;
mod workspace;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, ThemeMode};

fn main() {
    bca::platform::ensure_home();
    // The shared core reads its home and tmux socket from the environment (as the Tauri app's `config::init` set them).
    let home = std::env::var_os("BCA_APP_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| bca::platform::home_dir().join(".bca").join("app"));
    let socket = std::env::var("BCA_APP_SOCKET").unwrap_or_else(|_| "bca-app".into());
    // SAFETY: first thing in main, before any thread starts.
    unsafe {
        std::env::set_var("BCA_HOME", &home);
        std::env::set_var("BCA_SOCKET", &socket);
    }

    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        theme::install(ThemeMode::Light, cx);
        let switcher = if cfg!(target_os = "macos") { "cmd-p" } else { "ctrl-shift-p" };
        cx.bind_keys([gpui::KeyBinding::new(switcher, workspace::ToggleSwitcher, None)]);
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions { title: Some("BC Agents".into()), ..Default::default() }),
            ..Default::default()
        };
        let home = home.clone();
        cx.open_window(options, move |window, cx| {
            let ws = cx.new(|cx| workspace::Workspace::new(home, cx));
            let focus = ws.read(cx).focus_handle();
            window.focus(&focus, cx);
            cx.new(|cx| Root::new(ws, window, cx))
        })
        .unwrap();
        cx.activate(true);
    });
}
