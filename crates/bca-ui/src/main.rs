// A desktop app: no console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! BC Agents, native: one gpui UI for Windows and macOS.

mod assets;
mod attention;
mod bots;
mod instance;
mod machines;
mod memory;
mod model;
mod newtask;
mod page;
mod preview;
mod progress;
mod remote;
mod settings;
mod statusbar;
mod theme;
mod updater;
mod workspace;

use gpui::{App, Bounds, Pixels, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, ThemeMode};

const WINDOW_TITLE: &str = "BC Agents";

/// On macOS the window draws its own title bar (`workspace::title_bar`): AppKit's title bar is transparent, the
/// content runs under it, and the app moves and zooms the window itself. Windows keeps its native caption.
fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    let window_bounds = Some(WindowBounds::Windowed(bounds));
    if cfg!(target_os = "macos") {
        let titlebar =
            gpui::TitlebarOptions { title: Some(WINDOW_TITLE.into()), ..gpui_component::TitleBar::title_bar_options() };
        WindowOptions { window_bounds, titlebar: Some(titlebar), ..gpui_component::TitleBar::window_options() }
    } else {
        let titlebar = gpui::TitlebarOptions { title: Some(WINDOW_TITLE.into()), ..Default::default() };
        WindowOptions { window_bounds, titlebar: Some(titlebar), ..Default::default() }
    }
}

fn main() {
    // The app core reads the home and socket overrides, exports BCA_HOME / BCA_SOCKET for the shared library, settles
    // the permission choice and starts its watchers (as the Tauri app's main did).
    bca::platform::ensure_home();
    bca::platform::scrub_launcher_env();
    let core = std::sync::Arc::new(bca_app_core::AppCore::init());
    // Before anything starts: a second app would run every watcher twice.
    let show_requests = match instance::claim(&core.cfg.home) {
        Ok(instance::Instance::First(requests)) => Some(requests),
        Ok(instance::Instance::Other) => return,
        Err(e) => {
            eprintln!("bc-agents: cannot check for a running BC Agents: {e}");
            None
        }
    };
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
            gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-o" } else { "ctrl-shift-o" }, workspace::PreviewFile, None),
        ]);
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = window_options(bounds);
        let (core, events) = (core.clone(), std::cell::RefCell::new(Some(events)));
        cx.open_window(options, move |window, cx| {
            let events = events.borrow_mut().take().expect("one window");
            let ws = cx.new(|cx| workspace::Workspace::new(core.clone(), events, window, cx));
            let focus = ws.read(cx).focus_handle();
            window.focus(&focus, cx);
            // Development: open a screen at start for visual checks
            // (`BCA_UI_DEMO=new-task|switcher|progress|bots|remote|memory|file:<path>`).
            let demo = std::env::var("BCA_UI_DEMO").unwrap_or_default();
            match demo.as_str() {
                "new-task" => window.dispatch_action(Box::new(workspace::NewTask), cx),
                "switcher" => window.dispatch_action(Box::new(workspace::ToggleSwitcher), cx),
                "progress" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Progress, window, cx)),
                "bots" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Bots, window, cx)),
                "remote" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Remote, window, cx)),
                "memory" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Memory, window, cx)),
                other => {
                    if let Some(path) = other.strip_prefix("file:") {
                        ws.update(cx, |ws, cx| ws.open_file(path, None, window, cx));
                    }
                }
            }
            cx.new(|cx| Root::new(ws, window, cx))
        })
        .unwrap();
        cx.activate(true);
        if let Some(requests) = show_requests {
            // Another start asked for the window: bring this app and its windows to the front.
            cx.spawn(async move |cx| loop {
                while requests.try_recv().is_ok() {
                    let _ = cx.update(|cx| {
                        cx.activate(true);
                        for window in cx.windows() {
                            let _ = window.update(cx, |_, window, _| window.activate_window());
                        }
                    });
                }
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            })
            .detach();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn macos_draws_its_own_title_bar_and_windows_keeps_the_native_one() {
        let options = window_options(Bounds::new(point(px(0.), px(0.)), size(px(1280.), px(820.))));
        let titlebar = options.titlebar.expect("a title bar");
        assert_eq!(titlebar.title.as_deref(), Some(WINDOW_TITLE));
        let macos = cfg!(target_os = "macos");
        assert_eq!(titlebar.appears_transparent, macos);
        assert_eq!(titlebar.traffic_light_position.is_some(), macos);
        assert_eq!(options.app_owns_titlebar_drag, macos);
        assert!(options.is_movable);
    }
}
