//! BC Agents, native: one gpui UI for Windows and macOS.

mod assets;
mod model;
mod theme;
mod workspace;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::{Root, ThemeMode};

fn main() {
    // The app core reads the home and socket overrides, exports BCA_HOME / BCA_SOCKET for the shared library, settles
    // the permission choice and starts its watchers (as the Tauri app's main did).
    bca::platform::ensure_home();
    let core = std::sync::Arc::new(bca_app_core::AppCore::init());
    let events = core.subscribe();
    core.start();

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
        let (core, events) = (core.clone(), std::cell::RefCell::new(Some(events)));
        cx.open_window(options, move |window, cx| {
            let events = events.borrow_mut().take().expect("one window");
            let ws = cx.new(|cx| workspace::Workspace::new(core.clone(), events, cx));
            let focus = ws.read(cx).focus_handle();
            window.focus(&focus, cx);
            cx.new(|cx| Root::new(ws, window, cx))
        })
        .unwrap();
        cx.activate(true);
    });
}
