//! The menu bar (macOS) and the app's keyboard shortcuts. On macOS each shortcut is ⌘ plus a key, as the menu shows
//! it; on Windows it is Ctrl+Shift plus the same key, since the terminals need Ctrl+letter for the agents.
//!
//! The app's own commands (Quit, Settings, Close Tab…) are handled here, for the whole app, so they work wherever
//! the focus is. The Edit menu's commands go to what has the focus instead: a text field handles them itself, and a
//! terminal through [`terminal_edit`].

use crate::freememory::FreeMemory;
use crate::workspace::{JumpWaiting, NewGoal, NewTask, PageKind, PreviewFile, StartLead, ToggleChanges, ToggleSwitcher, Workspace};
use bca_term::TerminalView;
use gpui::{
    AnyWindowHandle, App, Entity, InteractiveElement, KeyBinding, Menu, MenuItem, OsAction, PromptLevel, WeakEntity,
    actions,
};
use gpui_component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

actions!(bca, [About, OpenSettings, SetupChecklist, FindProjects, CheckForUpdates, HideApp, HideOthers, ShowAll, Quit, CloseTab, AddAgent, Minimize, Zoom]);

const APP_NAME: &str = "BC Agents";

/// The shortcut for this platform: `mac` on macOS, `other` elsewhere.
const fn shortcut(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

/// Every app shortcut as (keystrokes, action). Settings is Ctrl+, on Windows (no terminal key uses it).
fn bindings() -> Vec<KeyBinding> {
    let mut list = vec![
        KeyBinding::new(shortcut("cmd-p", "ctrl-shift-p"), ToggleSwitcher, None),
        KeyBinding::new(shortcut("cmd-n", "ctrl-shift-n"), NewTask, None),
        KeyBinding::new(shortcut("cmd-shift-n", "ctrl-shift-g"), NewGoal, None),
        KeyBinding::new(shortcut("cmd-t", "ctrl-shift-t"), AddAgent, None),
        KeyBinding::new(shortcut("cmd-j", "ctrl-shift-j"), JumpWaiting, None),
        KeyBinding::new(shortcut("cmd-o", "ctrl-shift-o"), PreviewFile, None),
        KeyBinding::new(shortcut("cmd-d", "ctrl-shift-d"), ToggleChanges, None),
        KeyBinding::new(shortcut("cmd-w", "ctrl-w"), CloseTab, None),
        KeyBinding::new(shortcut("cmd-q", "ctrl-shift-q"), Quit, None),
        KeyBinding::new(shortcut("cmd-,", "ctrl-,"), OpenSettings, None),
    ];
    if cfg!(target_os = "macos") {
        list.extend([
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
    }
    list
}

/// The menu bar. gpui shows each item's shortcut from the bindings above (and the text fields' own for Edit).
fn menus() -> Vec<Menu> {
    vec![
        Menu::new(APP_NAME).items([
            MenuItem::action(format!("About {APP_NAME}"), About),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Setup Checklist…", SetupChecklist),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", gpui::SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(format!("Hide {APP_NAME}"), HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action(format!("Quit {APP_NAME}"), Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Task…", NewTask),
            MenuItem::action("New Goal…", NewGoal),
            MenuItem::action("Start Lead…", StartLead),
            MenuItem::action("Add Agent to This Project…", AddAgent),
            MenuItem::action("Find Projects…", FindProjects),
            MenuItem::action("Open File…", PreviewFile),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Search…", ToggleSwitcher),
            MenuItem::action("Jump to Waiting Agent", JumpWaiting),
            MenuItem::action("Terminal or Changes", ToggleChanges),
            MenuItem::separator(),
            MenuItem::action("Free Memory…", FreeMemory),
        ]),
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]
}

/// Runs `f` on the main window's workspace.
fn on_workspace(
    window: AnyWindowHandle,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
    f: impl FnOnce(&mut Workspace, &mut gpui::Window, &mut gpui::Context<Workspace>),
) {
    let workspace = workspace.clone();
    let _ = window.update(cx, move |_, window, cx| {
        let _ = workspace.update(cx, |ws, cx| f(ws, window, cx));
    });
}

/// Runs `f` on the window in front (Minimize, Zoom).
fn on_active_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| f(window));
    }
}

/// Binds the shortcuts, sets the menu bar and handles the app's commands for the main window's `workspace`.
pub fn install(window: AnyWindowHandle, workspace: WeakEntity<Workspace>, cx: &mut App) {
    cx.bind_keys(bindings());
    cx.set_menus(menus());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| on_active_window(cx, |w| w.minimize_window()));
    cx.on_action(|_: &Zoom, cx| on_active_window(cx, |w| w.zoom_window()));
    cx.on_action(move |_: &About, cx| {
        let detail = format!("Version {}\nCoding agents in your projects, side by side.", env!("CARGO_PKG_VERSION"));
        let _ = window.update(cx, |_, window, cx| {
            let _ = window.prompt(PromptLevel::Info, APP_NAME, Some(&detail), &["OK"], cx);
        });
    });
    let ws = workspace.clone();
    cx.on_action(move |_: &OpenSettings, cx| on_workspace(window, &ws, cx, |ws, w, cx| ws.open_page(PageKind::Settings, w, cx)));
    let ws = workspace.clone();
    cx.on_action(move |_: &SetupChecklist, cx| on_workspace(window, &ws, cx, |ws, w, cx| ws.open_page(PageKind::Checklist, w, cx)));
    let ws = workspace.clone();
    cx.on_action(move |_: &FindProjects, cx| on_workspace(window, &ws, cx, |ws, w, cx| ws.open_page(PageKind::FindProjects, w, cx)));
    let ws = workspace.clone();
    cx.on_action(move |_: &FreeMemory, cx| on_workspace(window, &ws, cx, |ws, w, cx| ws.open_page(PageKind::FreeMemory, w, cx)));
    let ws = workspace.clone();
    cx.on_action(move |_: &CheckForUpdates, cx| on_workspace(window, &ws, cx, |ws, _, cx| ws.check_for_updates(cx)));
    let ws = workspace.clone();
    cx.on_action(move |_: &CloseTab, cx| on_workspace(window, &ws, cx, |ws, _, cx| ws.close_active_tab(cx)));
    cx.on_action(move |_: &AddAgent, cx| on_workspace(window, &workspace, cx, |ws, w, cx| ws.add_agent_here(w, cx)));
}

/// Lets the Edit menu reach a terminal: Copy copies its selection, Paste types the clipboard into it, Select All
/// selects its scrollback and screen. Cut, Undo and Redo do not apply to a terminal and stay greyed out.
pub fn terminal_edit<E: InteractiveElement>(element: E, terminal: &Entity<TerminalView>) -> E {
    let (copy, paste, all) = (terminal.clone(), terminal.clone(), terminal.clone());
    element
        .on_action(move |_: &Copy, _, cx| {
            copy.update(cx, |t, cx| t.copy_selection(cx));
        })
        .on_action(move |_: &Paste, _, cx| {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                paste.update(cx, |t, cx| t.paste(&text, cx));
            }
        })
        .on_action(move |_: &SelectAll, _, cx| all.update(cx, |t, cx| t.select_all(cx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_of(action: &dyn gpui::Action) -> Vec<gpui::Keystroke> {
        bindings()
            .iter()
            .filter(|b| b.action().partial_eq(action))
            .flat_map(|b| b.keystrokes().iter().map(|k| k.inner().clone()).collect::<Vec<_>>())
            .collect()
    }

    fn parse(keys: &'static str) -> gpui::Keystroke {
        gpui::Keystroke::parse(keys).unwrap()
    }

    #[test]
    fn the_app_shortcuts_are_command_keys_on_macos_and_ctrl_shift_elsewhere() {
        let mac = cfg!(target_os = "macos");
        for (action, on_mac, elsewhere) in [
            (&NewTask as &dyn gpui::Action, "cmd-n", "ctrl-shift-n"),
            (&AddAgent, "cmd-t", "ctrl-shift-t"),
            (&CloseTab, "cmd-w", "ctrl-w"),
            (&ToggleSwitcher, "cmd-p", "ctrl-shift-p"),
            (&JumpWaiting, "cmd-j", "ctrl-shift-j"),
            (&PreviewFile, "cmd-o", "ctrl-shift-o"),
            (&Quit, "cmd-q", "ctrl-shift-q"),
            (&OpenSettings, "cmd-,", "ctrl-,"),
        ] {
            assert_eq!(keys_of(action), vec![parse(if mac { on_mac } else { elsewhere })], "{}", action.name());
        }
        let mac_only = |keys: &'static str| if mac { vec![parse(keys)] } else { Vec::new() };
        assert_eq!(keys_of(&HideApp), mac_only("cmd-h"));
        assert_eq!(keys_of(&HideOthers), mac_only("cmd-alt-h"));
        assert_eq!(keys_of(&Minimize), mac_only("cmd-m"));
    }

    #[test]
    fn no_two_commands_share_a_shortcut() {
        let mut seen: Vec<gpui::Keystroke> = Vec::new();
        for binding in bindings() {
            for k in binding.keystrokes() {
                assert!(!seen.contains(k.inner()), "{:?} is bound twice", k.inner());
                seen.push(k.inner().clone());
            }
        }
    }

    #[test]
    fn the_menu_bar_has_the_standard_macos_menus() {
        let menus = menus();
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, ["BC Agents", "File", "Edit", "Go", "Window"]);
        let labels = |menu: &Menu| -> Vec<String> {
            menu.items
                .iter()
                .filter_map(|i| match i {
                    MenuItem::Action { name, .. } => Some(name.to_string()),
                    _ => None,
                })
                .collect()
        };
        let app = labels(&menus[0]);
        for want in ["About BC Agents", "Settings…", "Setup Checklist…", "Hide BC Agents", "Hide Others", "Show All", "Quit BC Agents"] {
            assert!(app.iter().any(|l| l == want), "{want} missing from {app:?}");
        }
        assert_eq!(labels(&menus[2]), ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"]);
        assert_eq!(labels(&menus[4]), ["Minimize", "Zoom"]);
        let edit_os: Vec<Option<OsAction>> = menus[2]
            .items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Action { os_action, .. } => Some(*os_action),
                _ => None,
            })
            .collect();
        assert!(edit_os.iter().all(Option::is_some), "the Edit items are the system's, so text fields get them");
    }
}
