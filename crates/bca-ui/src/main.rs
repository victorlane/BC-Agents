// A desktop app: no console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! BC Agents, native: one gpui UI for Windows and macOS.

mod agentcards;
mod assets;
mod attention;
mod automations;
mod bots;
mod changes;
mod findprojects;
mod freememory;
mod goals;
mod lead;
mod instance;
mod keepawake;
mod machines;
mod mcppage;
mod memory;
mod menu;
mod model;
mod newtask;
mod page;
mod preferences;
mod preview;
mod progress;
mod remote;
mod runform;
mod scanlist;
mod settings;
mod sourcespage;
mod setupcheck;
mod statusbar;
mod syntax;
mod theme;
mod updater;
mod welcome;
mod workspace;

use gpui::{App, Bounds, Pixels, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::Root;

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

/// The starts that are answered without a window or a second app: `--source-version` (to check the app against `bca version`) and
/// `--power-watchdog <state file>` (launchd's lid recovery job, every 60 seconds). The exit code, or `None` for the app.
fn headless(args: &[std::ffi::OsString]) -> Option<i32> {
    match args.get(1)?.to_str()? {
        "--source-version" if args.len() == 2 => {
            println!("{}", bca::SOURCE);
            Some(0)
        }
        "--power-watchdog" => {
            let Some(file) = args.get(2) else { return Some(2) };
            match bca_app_core::lid::watchdog(std::path::Path::new(file)) {
                Ok(()) => Some(0),
                Err(e) => {
                    eprintln!("BC Agents lid-close recovery: {e}");
                    Some(1)
                }
            }
        }
        _ => None,
    }
}

fn main() {
    if let Some(code) = headless(&std::env::args_os().collect::<Vec<_>>()) {
        std::process::exit(code);
    }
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
        theme::install(settings::theme_mode(settings::load(&core.cfg.home).appearance), cx);
        // Quitting releases the keep-awake and lid holds (and the lid recovery job with them). The agents' tmux
        // server is not this process's child: the agents keep running.
        let quit_core = core.clone();
        cx.on_app_quit(move |_| {
            let core = quit_core.clone();
            async move {
                if let Err(e) = core.power.shutdown() {
                    eprintln!("BC Agents lid-close recovery: {e}");
                }
            }
        })
        .detach();
        // One window: closing it quits, as the Tauri app did.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let workspace = std::rc::Rc::new(std::cell::Cell::new(None));
        let opened = workspace.clone();
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let options = window_options(bounds);
        let (core, events) = (core.clone(), std::cell::RefCell::new(Some(events)));
        let window = cx.open_window(options, move |window, cx| {
            let events = events.borrow_mut().take().expect("one window");
            let ws = cx.new(|cx| workspace::Workspace::new(core.clone(), events, window, cx));
            opened.set(Some(ws.downgrade()));
            let focus = ws.read(cx).focus_handle();
            window.focus(&focus, cx);
            // A packaged app replaces an installed older Computer Use helper with the one it carries.
            if cfg!(target_os = "macos") {
                let cli = core.cfg.bca_bin.clone();
                window
                    .spawn(cx, async move |cx| {
                        let sync = cx.background_executor().spawn(async move { bca_app_core::update::sync_computer_helper(&cli) });
                        if let Some(notice) = sync.await {
                            let _ = cx.update(|window, cx| {
                                let _ = window.prompt(gpui::PromptLevel::Warning, "Computer Use", Some(&notice), &["OK"], cx);
                            });
                        }
                    })
                    .detach();
            }
            // A fresh home (no tasks, guide not done) opens the first-run guide; otherwise the Setup Checklist opens
            // when tmux or every agent is missing.
            if welcome::due(&core) {
                ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Welcome, window, cx));
            } else {
                let (core, ws) = (core.clone(), ws.downgrade());
                window
                    .spawn(cx, async move |cx| {
                        let report = cx.background_executor().spawn(async move { core.clis_report() }).await;
                        if !setupcheck::ready(Some(&report)) {
                            let _ = cx.update(|window, cx| {
                                ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Checklist, window, cx))
                            });
                        }
                    })
                    .detach();
            }
            // Development: open a screen at start for visual checks
            // (`BCA_UI_DEMO=new-task|switcher|progress|bots|automations|remote|memory|mcp|sources|welcome|checklist|find-projects|file:<path>`).
            let demo = std::env::var("BCA_UI_DEMO").unwrap_or_default();
            match demo.as_str() {
                "new-task" => window.dispatch_action(Box::new(workspace::NewTask), cx),
                "switcher" => window.dispatch_action(Box::new(workspace::ToggleSwitcher), cx),
                "progress" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Progress, window, cx)),
                "bots" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Bots, window, cx)),
                "automations" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Automations, window, cx)),
                "remote" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Remote, window, cx)),
                "memory" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Memory, window, cx)),
                "mcp" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Mcp, window, cx)),
                "sources" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Sources, window, cx)),
                "welcome" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Welcome, window, cx)),
                "checklist" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::Checklist, window, cx)),
                "find-projects" => ws.update(cx, |ws, cx| ws.open_page(workspace::PageKind::FindProjects, window, cx)),
                other => {
                    if let Some(path) = other.strip_prefix("file:") {
                        ws.update(cx, |ws, cx| ws.open_file(path, None, window, cx));
                    }
                }
            }
            cx.new(|cx| Root::new(ws, window, cx))
        })
        .unwrap();
        menu::install(window.into(), workspace.take().expect("the workspace is made with the window"), cx);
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
    fn the_lid_recovery_job_and_the_cli_get_an_answer_without_an_app() {
        let args = |list: &[&str]| list.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(headless(&args(&["bc-agents"])), None);
        assert_eq!(headless(&args(&["bc-agents", "-psn_0_12345"])), None);
        assert_eq!(headless(&args(&["bc-agents", "--source-version"])), Some(0));
        assert_eq!(headless(&args(&["bc-agents", "--power-watchdog"])), Some(2));
        // No state file: nothing was held, so there is nothing to restore (and no system call is made).
        let missing = std::env::temp_dir().join(format!("bca-no-lid-{}.json", std::process::id()));
        assert_eq!(headless(&args(&["bc-agents", "--power-watchdog", missing.to_str().unwrap()])), Some(0));
    }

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
