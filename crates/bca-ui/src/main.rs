// A desktop app: no console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! BC Agents, native: one gpui UI for Windows and macOS.

mod assets;
mod attention;
mod model;
mod newtask;
mod settings;
mod statusbar;
mod theme;
mod updater;
mod workspace;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, ThemeMode};

fn main() {
    // The app core reads the home and socket overrides, exports BCA_HOME / BCA_SOCKET for the shared library, settles
    // the permission choice and starts its watchers (as the Tauri app's main did).
    bca::platform::ensure_home();
    bca::platform::scrub_launcher_env();
    let core = std::sync::Arc::new(bca_app_core::AppCore::init());
    let events = core.subscribe();
    core.start();

    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        let mode = match settings::load(&core.cfg.home).appearance {
            settings::Appearance::Light => ThemeMode::Light,
            settings::Appearance::Dark => ThemeMode::Dark,
        };
        theme::install(mode, cx);
        let switcher = if cfg!(target_os = "macos") { "cmd-p" } else { "ctrl-shift-p" };
        let new_task = if cfg!(target_os = "macos") { "cmd-n" } else { "ctrl-shift-n" };
        cx.bind_keys([
            gpui::KeyBinding::new(switcher, workspace::ToggleSwitcher, None),
            gpui::KeyBinding::new(new_task, workspace::NewTask, None),
            gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-j" } else { "ctrl-shift-j" }, workspace::JumpWaiting, None),
        ]);
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions { title: Some("BC Agents".into()), ..Default::default() }),
            ..Default::default()
        };
        let (core, events) = (core.clone(), std::cell::RefCell::new(Some(events)));
        cx.open_window(options, move |window, cx| {
            let events = events.borrow_mut().take().expect("one window");
            let ws = cx.new(|cx| workspace::Workspace::new(core.clone(), events, window, cx));
            let focus = ws.read(cx).focus_handle();
            window.focus(&focus, cx);
            // Development: open a screen at start for visual checks (`BCA_UI_DEMO=new-task|switcher`).
            match std::env::var("BCA_UI_DEMO").as_deref() {
                Ok("new-task") => window.dispatch_action(Box::new(workspace::NewTask), cx),
                Ok("switcher") => window.dispatch_action(Box::new(workspace::ToggleSwitcher), cx),
                _ => {}
            }
            cx.new(|cx| Root::new(ws, window, cx))
        })
        .unwrap();
        cx.activate(true);
    });
}
