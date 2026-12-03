//! Computer Use on Windows, in this process (the macOS helper's protocol and JSON shapes, no helper app): windows
//! and processes from the window manager, the element tree and its actions from UI Automation, screenshots from
//! `PrintWindow`, background input as posted window messages, and foreground input with `SendInput` only for
//! requests the foreground gate admitted (`--restore-window`, `paste-text`).
//!
//! Each CLI call is its own process, so element indexes are checked against the last read of the same window in
//! the same session (`<home>/win-snapshots/`): an action on an index whose element changed is refused, never
//! guessed. Windows needs no permission grant for any of this.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDC, GetDIBits, HGDIOBJ, ReleaseDC, ScreenToClient, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, PWSTR};

const PROVIDER: &str = "bca-computer-use-windows";
/// The same tree limits as the macOS helper.
const MAX_NODES: usize = 1200;
const MAX_DEPTH: usize = 64;
const CF_UNICODETEXT: u32 = 13;
const PW_RENDERFULLCONTENT: u32 = 2;

/// A failed request: the protocol's `error.code` and message.
struct Fail(&'static str, String);
type Res<T> = Result<T, Fail>;

fn fail<T>(code: &'static str, message: impl Into<String>) -> Res<T> {
    Err(Fail(code, message.into()))
}

impl From<windows::core::Error> for Fail {
    fn from(e: windows::core::Error) -> Self {
        Fail("accessibility_error", e.message())
    }
}

pub(super) fn home() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("BCA_COMPUTER_HOME") {
        return Ok(path.into());
    }
    Ok(crate::platform::home_dir().join(".bca").join("computer"))
}

/// What `bca computer doctor` reports: nothing to install and no permission to grant on Windows.
pub fn doctor() -> Value {
    json!({"ok":true,"result":{"installed":true,"platform":"win32","provider":PROVIDER,
        "permissions":{"accessibility":"granted","screenshots":"granted"},
        "nextStep":"Ready; list apps and windows first, then choose a target"}})
}

/// One request, answered in the macOS helper's envelope (`{"id","ok","result"}` or `{"id","ok":false,"error"}`).
pub fn call(request: Value) -> Result<Value, String> {
    init();
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap_or("");
    let params = &request["params"];
    Ok(match dispatch(method, params) {
        Ok(result) => json!({"id":id,"ok":true,"result":result}),
        Err(Fail(code, message)) => json!({"id":id,"ok":false,"error":{"code":code,"message":message}}),
    })
}

fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        // Physical pixels everywhere: window rectangles, screenshots and input then agree on every monitor.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    });
}

fn dispatch(method: &str, params: &Value) -> Res<Value> {
    match method {
        "handshake" => Ok(handshake()),
        "listApps" => Ok(json!({"apps": list_apps().iter().map(App::render).collect::<Vec<_>>()})),
        "listWindows" => list_windows(params),
        "getAppState" => {
            let target = target(params)?;
            observe(&target, params)
        }
        "stop" => Ok(json!({"stopped":true})),
        "click" | "setValue" | "typeText" | "pasteText" | "pressKey" | "hotkey" | "scroll" | "drag" | "performSecondaryAction" => {
            act(method, params)
        }
        _ => fail("invalid_argument", format!("unknown method '{method}'")),
    }
}

fn handshake() -> Value {
    json!({
        "platform": "win32",
        "provider": PROVIDER,
        "providerVersion": env!("CARGO_PKG_VERSION"),
        "protocolVersion": 1,
        "supports": {
            "apps": {"list": true, "bundleIds": false, "pids": true},
            "windows": {"list": true, "targetById": true, "targetByIndex": true, "offscreenDiscovery": true, "focus": false, "moveResize": false},
            "observation": {"screenshot": true, "screenshotOptions": true, "enabledElements": true, "annotatedScreenshot": false,
                "elementFrames": false, "treeDiff": false, "ocr": false},
            "actions": {"click": true, "typeText": true, "typeTextElement": false, "pressKey": true, "hotkey": true, "pasteText": true,
                "scroll": true, "drag": true, "setValue": true, "performAction": true},
            "surfaces": {"menus": false, "dialogs": false, "dock": false, "menubar": false},
            "input": {"background": true, "backgroundOnly": true,
                "backgroundOnlyMethods": ["handshake", "listApps", "listWindows", "getAppState", "setValue"], "foregroundRestore": true}
        }
    })
}

// ---- Apps and windows ------------------------------------------------------------------------------------------

#[derive(Clone)]
struct App {
    pid: u32,
    /// The executable's name without `.exe` ("notepad").
    name: String,
    path: String,
}

impl App {
    fn render(&self) -> Value {
        json!({"name":self.name,"bundleId":null,"pid":self.pid,"path":self.path,"isRunning":true,"lastUsedAt":null,"useCount":null})
    }
    fn short(&self) -> Value {
        json!({"name":self.name,"bundleId":null,"pid":self.pid})
    }
}

/// Top-level windows a person can see or restore, front to back.
fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        unsafe { (*(out.0 as *mut Vec<HWND>)).push(hwnd) };
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut Vec<HWND> as isize));
    }
    all.into_iter().filter(|&h| listed(h)).collect()
}

/// A window the taskbar would show: visible, not a tool window, not cloaked (a suspended Store app's frame).
fn listed(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
        if cloaked != 0 {
            return false;
        }
        !title(hwnd).is_empty()
    }
}

fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(process);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn app_of(pid: u32) -> App {
    let path = exe_path(pid).unwrap_or_default();
    App { pid, name: exe_name(&path).unwrap_or_else(|| format!("pid {pid}")), path }
}

/// `C:\Windows\notepad.exe` → `notepad`.
fn exe_name(path: &str) -> Option<String> {
    let file = path.rsplit(['\\', '/']).next().filter(|f| !f.is_empty())?;
    Some(file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string())
}

/// Every process with a listed window, in the order of its frontmost window.
fn list_apps() -> Vec<App> {
    let mut seen = Vec::new();
    let mut apps = Vec::new();
    for hwnd in top_windows() {
        let pid = pid_of(hwnd);
        if !seen.contains(&pid) {
            seen.push(pid);
            apps.push(app_of(pid));
        }
    }
    apps
}

/// Whether `query` names `app`: `pid:N`, the executable's name with or without `.exe`, or its full path.
fn names(query: &str, app: &App) -> bool {
    let q = query.trim();
    if let Some(pid) = q.strip_prefix("pid:") {
        return pid.trim().parse::<u32>().ok() == Some(app.pid);
    }
    let q = q.to_lowercase();
    let name = app.name.to_lowercase();
    q == name || q == format!("{name}.exe") || (!app.path.is_empty() && q == app.path.to_lowercase())
}

fn resolve_app(query: &str) -> Res<App> {
    if let Some(pid) = query.trim().strip_prefix("pid:") {
        let pid: u32 = pid.trim().parse().map_err(|_| Fail("invalid_argument", format!("{query} is not pid:<number>")))?;
        if exe_path(pid).is_none() && !top_windows().iter().any(|&h| pid_of(h) == pid) {
            return fail("app_not_found", format!("no running process {pid}"));
        }
        return Ok(app_of(pid));
    }
    list_apps().into_iter().find(|a| names(query, a)).ok_or_else(|| {
        Fail("app_not_found", format!("no running app '{query}' with a window; list-apps shows the names (the program's file name, e.g. notepad) and pids"))
    })
}

struct Win {
    hwnd: HWND,
    rect: RECT,
    title: String,
    minimized: bool,
}

impl Win {
    fn of(hwnd: HWND) -> Win {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        Win { hwnd, rect, title: title(hwnd), minimized: unsafe { IsIconic(hwnd).as_bool() } }
    }

    fn id(&self) -> i64 {
        self.hwnd.0 as isize as i64
    }

    fn visibility(&self) -> &'static str {
        if self.minimized {
            return "minimized";
        }
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        let (sx, sy) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
        let r = &self.rect;
        let on = r.right > sx && r.bottom > sy && r.left < sx + sw && r.top < sy + sh;
        if on { "on_screen" } else { "offscreen" }
    }

    fn render(&self, index: Option<usize>, app: &App) -> Value {
        let mut out = json!({
            "app": app.short(), "id": self.id(), "title": self.title,
            "x": self.rect.left, "y": self.rect.top, "width": self.rect.right - self.rect.left, "height": self.rect.bottom - self.rect.top,
            "isMinimized": self.minimized, "isOffscreen": self.visibility() != "on_screen", "visibility": self.visibility(),
            "screenIndex": null, "isMain": null, "platform": {"layer": 0},
        });
        if let Some(i) = index {
            out["index"] = json!(i);
        }
        out
    }
}

fn windows_of(pid: u32) -> Vec<Win> {
    top_windows().into_iter().filter(|&h| pid_of(h) == pid).map(Win::of).collect()
}

fn list_windows(params: &Value) -> Res<Value> {
    let app = resolve_app(params["app"].as_str().unwrap_or(""))?;
    let windows: Vec<Value> = windows_of(app.pid).iter().enumerate().map(|(i, w)| w.render(Some(i), &app)).collect();
    Ok(json!({"app": app.render(), "windows": windows}))
}

struct Target {
    app: App,
    win: Win,
}

/// The window a request names (`windowId`, `windowIndex`), else the app's frontmost window that is on screen.
fn target(params: &Value) -> Res<Target> {
    let app = resolve_app(params["app"].as_str().unwrap_or(""))?;
    let windows = windows_of(app.pid);
    let win = if let Some(id) = params["windowId"].as_i64() {
        let hwnd = HWND(id as isize as *mut _);
        if unsafe { !IsWindow(Some(hwnd)).as_bool() } || pid_of(hwnd) != app.pid {
            return fail("window_not_found", format!("window {id} is not one of {}'s windows; list windows again", app.name));
        }
        Win::of(hwnd)
    } else if let Some(index) = params["windowIndex"].as_u64() {
        let Some(w) = windows.into_iter().nth(index as usize) else { return fail("window_not_found", "requested window index is not available") };
        w
    } else {
        let mut windows = windows;
        let at = windows.iter().position(|w| w.visibility() == "on_screen").unwrap_or(0);
        if windows.is_empty() {
            return fail("window_not_found", format!("{} has no window to read", app.name));
        }
        windows.swap_remove(at)
    };
    Ok(Target { app, win })
}

// ---- The element tree ------------------------------------------------------------------------------------------

fn automation() -> Res<IUIAutomation> {
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| Fail("accessibility_error", format!("UI Automation is not available: {}", e.message())))
}

/// One element as the tree shows it, and what identifies it again in a later call.
struct Node {
    element: IUIAutomationElement,
    depth: usize,
    role: String,
    name: String,
    rect: RECT,
    enabled: bool,
    focused: bool,
}

struct Tree {
    nodes: Vec<Node>,
    truncated: bool,
    max_depth_reached: bool,
}

/// The window's control view, depth first, at most `MAX_NODES` elements `MAX_DEPTH` deep.
fn walk(win: &Win) -> Res<Tree> {
    let uia = automation()?;
    let root = unsafe { uia.ElementFromHandle(win.hwnd) }.map_err(|e| Fail("window_not_found", e.message()))?;
    let walker = unsafe { uia.ControlViewWalker() }?;
    let mut tree = Tree { nodes: Vec::new(), truncated: false, max_depth_reached: false };
    visit(&walker, root, 0, &mut tree);
    Ok(tree)
}

fn visit(walker: &IUIAutomationTreeWalker, element: IUIAutomationElement, depth: usize, tree: &mut Tree) {
    if tree.nodes.len() >= MAX_NODES {
        tree.truncated = true;
        return;
    }
    let node = unsafe {
        let control = element.CurrentControlType().unwrap_or(UIA_CustomControlTypeId);
        Node {
            role: role_text(control).to_string(),
            name: element.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
            rect: element.CurrentBoundingRectangle().unwrap_or_default(),
            enabled: element.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
            focused: element.CurrentHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
            element: element.clone(),
            depth,
        }
    };
    tree.nodes.push(node);
    if depth + 1 >= MAX_DEPTH {
        tree.max_depth_reached = true;
        return;
    }
    let mut child = unsafe { walker.GetFirstChildElement(&element) }.ok();
    while let Some(c) = child {
        if tree.nodes.len() >= MAX_NODES {
            tree.truncated = true;
            return;
        }
        let next = unsafe { walker.GetNextSiblingElement(&c) }.ok();
        visit(walker, c, depth + 1, tree);
        child = next;
    }
}

#[allow(non_upper_case_globals)]
/// UI Automation's control types in the words the macOS tree uses ("button", "text field", "standard window").
pub(super) fn role_text(control: UIA_CONTROLTYPE_ID) -> &'static str {
    match control {
        UIA_ButtonControlTypeId => "button",
        UIA_SplitButtonControlTypeId => "menu button",
        UIA_CheckBoxControlTypeId => "check box",
        UIA_RadioButtonControlTypeId => "radio button",
        UIA_ComboBoxControlTypeId => "combo box",
        UIA_EditControlTypeId => "text field",
        UIA_DocumentControlTypeId => "text entry area",
        UIA_TextControlTypeId => "text",
        UIA_HyperlinkControlTypeId => "link",
        UIA_ImageControlTypeId => "image",
        UIA_ListControlTypeId => "list",
        UIA_ListItemControlTypeId => "list item",
        UIA_MenuControlTypeId => "menu",
        UIA_MenuBarControlTypeId => "menu bar",
        UIA_MenuItemControlTypeId => "menu item",
        UIA_TabControlTypeId => "tab group",
        UIA_TabItemControlTypeId => "tab",
        UIA_TreeControlTypeId => "outline",
        UIA_TreeItemControlTypeId => "outline row",
        UIA_TableControlTypeId | UIA_DataGridControlTypeId => "table",
        UIA_DataItemControlTypeId => "row",
        UIA_HeaderControlTypeId => "header",
        UIA_HeaderItemControlTypeId => "column header",
        UIA_ScrollBarControlTypeId => "scroll bar",
        UIA_SliderControlTypeId => "slider",
        UIA_SpinnerControlTypeId => "stepper",
        UIA_ProgressBarControlTypeId => "progress indicator",
        UIA_StatusBarControlTypeId => "status bar",
        UIA_ToolBarControlTypeId => "toolbar",
        UIA_ToolTipControlTypeId => "help tag",
        UIA_TitleBarControlTypeId => "title bar",
        UIA_WindowControlTypeId => "standard window",
        UIA_CalendarControlTypeId => "calendar",
        UIA_SeparatorControlTypeId => "separator",
        UIA_ThumbControlTypeId => "value indicator",
        UIA_AppBarControlTypeId => "toolbar",
        UIA_SemanticZoomControlTypeId => "list",
        _ => "container", // Pane, Group, Custom
    }
}

/// One line of text as the tree shows it: no line breaks or tabs, at most 300 characters.
pub(super) fn clean(text: &str) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 300 { format!("{}…", flat.chars().take(300).collect::<String>()) } else { flat }
}

/// What an element offers besides its main action, in the macOS tree's words.
fn secondary_actions(e: &IUIAutomationElement) -> Vec<&'static str> {
    let mut out = Vec::new();
    unsafe {
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            && let Ok(state) = p.CurrentExpandCollapseState()
            && state != ExpandCollapseState_LeafNode
        {
            out.push(if state == ExpandCollapseState_Collapsed { "expand" } else { "collapse" });
        }
        if e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId).is_ok() {
            out.extend(["scroll up", "scroll down"]);
        }
    }
    out
}

/// The tree line for `node` at `index`, as the macOS helper writes it.
fn line(index: usize, node: &Node) -> String {
    let e = &node.element;
    let mut traits: Vec<&str> = Vec::new();
    let mut value: Option<String> = None;
    unsafe {
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            && p.CurrentIsSelected().is_ok_and(|b| b.as_bool())
        {
            traits.push("selected");
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            && p.CurrentToggleState().is_ok_and(|s| s == ToggleState_On)
        {
            traits.push("checked");
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            && p.CurrentExpandCollapseState().is_ok_and(|s| s == ExpandCollapseState_Expanded)
        {
            traits.push("expanded");
        }
        if !node.enabled {
            traits.push("disabled");
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            let password = e.CurrentIsPassword().is_ok_and(|b| b.as_bool());
            if p.CurrentIsReadOnly().is_ok_and(|b| !b.as_bool()) {
                traits.push("settable");
            }
            if !password {
                value = p.CurrentValue().ok().map(|b| b.to_string());
            }
        }
    }
    format_line(index, node.depth, &node.role, &traits, &node.name, value.as_deref(), &secondary_actions(e))
}

pub(super) fn format_line(index: usize, depth: usize, role: &str, traits: &[&str], name: &str, value: Option<&str>, actions: &[&str]) -> String {
    let mut line = format!("{}{index} {role}", "\t".repeat(depth));
    if !traits.is_empty() {
        line += &format!(" ({})", traits.join(", "));
    }
    let name = clean(name);
    if !name.is_empty() {
        line += &format!(" {name}");
    }
    if let Some(value) = value.map(clean).filter(|v| !v.is_empty() && *v != name) {
        if matches!(role, "text" | "text entry area" | "scroll bar" | "value indicator") {
            line += &format!(" {value}");
        } else {
            line += &format!(", Value: {value}");
        }
    }
    if !actions.is_empty() {
        line += &format!(", Secondary Actions: {}", actions.join(", "));
    }
    line
}

// ---- Reading a window ------------------------------------------------------------------------------------------

/// What identifies element `index` of a window's last read in this session.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug, Clone)]
struct Seen {
    role: String,
    name: String,
}

fn snapshot_file(session: &str, hwnd: i64) -> Result<PathBuf, String> {
    let safe: String = session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    Ok(home()?.join("win-snapshots").join(format!("{safe}-{hwnd}.json")))
}

fn remember(session: &str, win: &Win, tree: &Tree) {
    let seen: Vec<Seen> = tree.nodes.iter().map(|n| Seen { role: n.role.clone(), name: n.name.clone() }).collect();
    if let Ok(path) = snapshot_file(session, win.id()) {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::write(path, serde_json::to_vec(&seen).unwrap_or_default());
    }
}

fn observe(t: &Target, params: &Value) -> Res<Value> {
    let tree = walk(&t.win)?;
    let session = params["session"].as_str().unwrap_or("default");
    remember(session, &t.win, &tree);
    let lines: Vec<String> = tree.nodes.iter().enumerate().map(|(i, n)| line(i, n)).collect();
    let focused = tree.nodes.iter().position(|n| n.focused);
    let front = unsafe { GetForegroundWindow() };
    let front_pid = (!front.is_invalid()).then(|| pid_of(front));
    let mut snapshot = json!({
        "id": format!("{}-{}", t.win.id(), now_nanos()),
        "app": t.app.short(),
        "foreground": {"state": match front_pid { Some(p) if p == t.app.pid => "target_app", Some(_) => "other_app", None => "unknown" },
            "targetAppPid": t.app.pid, "frontmostAppPid": front_pid},
        "window": t.win.render(None, &t.app),
        "coordinateSpace": "window",
        "treeText": lines.join("\n"),
        "elementCount": tree.nodes.len(),
        "focusedElementId": focused,
        "focusedInputWindowId": null,
        "truncation": {"truncated": tree.truncated, "maxNodes": MAX_NODES, "maxDepth": MAX_DEPTH, "maxDepthReached": tree.max_depth_reached},
    });
    if params["includeEnabledElements"] == true {
        snapshot["enabledElementIndices"] = json!(tree.nodes.iter().enumerate().filter(|(_, n)| n.enabled).map(|(i, _)| i).collect::<Vec<_>>());
    }
    let (screenshot, status) = if params["noScreenshot"] == true {
        (Value::Null, json!({"state":"skipped","reason":"no_screenshot_flag"}))
    } else {
        match screenshot(&t.win, params) {
            Ok(shot) => (shot, json!({"state":"captured","metadata":{"engine":"PrintWindow","windowId":t.win.id()}})),
            Err(message) => (Value::Null, json!({"state":"failed","code":"screenshot_failed","message":message,"metadata":{"engine":"PrintWindow","windowId":t.win.id()}})),
        }
    };
    Ok(json!({"snapshot": snapshot, "screenshot": screenshot, "screenshotStatus": status}))
}

fn now_nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

// ---- Screenshots -----------------------------------------------------------------------------------------------

/// The window drawn by itself (also when covered), scaled down by `screenshotScale` / `screenshotMaxEdge`, saved as
/// a private PNG under `<home>/screenshots`.
fn screenshot(win: &Win, params: &Value) -> Result<Value, String> {
    if params["screenshotFormat"].as_str() == Some("jpeg") {
        return Err("JPEG screenshots are not available on Windows; use png".into());
    }
    if win.minimized {
        return Err("the window is minimized, so there is nothing to capture; restore it or read without a screenshot".into());
    }
    let (w, h) = (win.rect.right - win.rect.left, win.rect.bottom - win.rect.top);
    if w <= 0 || h <= 0 {
        return Err("the window has no size".into());
    }
    let pixels = capture(win.hwnd, w, h)?;
    let factor = scale_factor(w as u32, h as u32, params["screenshotScale"].as_f64(), params["screenshotMaxEdge"].as_u64());
    let (out_w, out_h, rgb) = downscale(&pixels, w as u32, h as u32, factor);
    let png = encode_png(out_w, out_h, &rgb)?;
    let dir = home()?.join("screenshots");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}-{}.png", now_nanos(), std::process::id()));
    std::fs::write(&path, png).map_err(|e| e.to_string())?;
    let sx = out_w as f64 / w as f64;
    let sy = out_h as f64 / h as f64;
    Ok(json!({"path":path,"format":"png","width":out_w,"height":out_h,"scale":sx,"scaleX":sx,"scaleY":sy}))
}

/// BGRA pixels of the window, top row first.
fn capture(hwnd: HWND, w: i32, h: i32) -> Result<Vec<u8>, String> {
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, HGDIOBJ(bitmap.0));
        let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        SelectObject(dc, old);
        let rows = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        if !printed || rows == 0 {
            return Err("PrintWindow could not draw the window".into());
        }
        Ok(pixels)
    }
}

/// How much smaller the screenshot is than the window (at most 1).
pub(super) fn scale_factor(w: u32, h: u32, scale: Option<f64>, max_edge: Option<u64>) -> f64 {
    let mut f = scale.unwrap_or(1.0).min(1.0);
    if let Some(edge) = max_edge {
        f = f.min(edge as f64 / w.max(h) as f64);
    }
    f.clamp(0.01, 1.0)
}

/// BGRA → RGB at `factor` (each output pixel the average of the input pixels it covers).
pub(super) fn downscale(bgra: &[u8], w: u32, h: u32, factor: f64) -> (u32, u32, Vec<u8>) {
    let ow = ((w as f64 * factor).round() as u32).max(1);
    let oh = ((h as f64 * factor).round() as u32).max(1);
    let mut out = Vec::with_capacity((ow * oh * 3) as usize);
    for oy in 0..oh {
        let (y0, y1) = (oy * h / oh, ((oy + 1) * h / oh).max(oy * h / oh + 1));
        for ox in 0..ow {
            let (x0, x1) = (ox * w / ow, ((ox + 1) * w / ow).max(ox * w / ow + 1));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let i = ((y * w + x) * 4) as usize;
                    b += bgra[i] as u32;
                    g += bgra[i + 1] as u32;
                    r += bgra[i + 2] as u32;
                    n += 1;
                }
            }
            let n = n.max(1);
            out.extend([(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    (ow, oh, out)
}

/// An 8-bit RGB PNG.
pub(super) fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut raw = Vec::with_capacity(rgb.len() + h as usize);
    for row in rgb.chunks((w * 3) as usize) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw).map_err(|e| e.to_string())?;
    let data = z.finish().map_err(|e| e.to_string())?;
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(w.to_be_bytes());
    header.extend(h.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    for (kind, body) in [(b"IHDR", &header[..]), (b"IDAT", &data[..]), (b"IEND", &[][..])] {
        png.extend((body.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend(kind);
        png.extend(body);
        png.extend(crc32(&png[start..]).to_be_bytes());
    }
    Ok(png)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

// ---- Actions ---------------------------------------------------------------------------------------------------

/// Element `index` of the window, checked against the session's last read of it.
fn element(t: &Target, params: &Value, index: u64) -> Res<(Tree, usize)> {
    let session = params["session"].as_str().unwrap_or("default");
    let path = snapshot_file(session, t.win.id()).map_err(|e| Fail("element_not_found", e))?;
    let Some(seen) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Vec<Seen>>(&b).ok()) else {
        return fail("element_not_found", "element indexes require a fresh get-app-state snapshot for this app/window");
    };
    let tree = walk(&t.win)?;
    let i = index as usize;
    let (Some(then), Some(now)) = (seen.get(i), tree.nodes.get(i)) else {
        return fail("element_not_found", format!("element {index} is stale; run get-app-state again and use a fresh element index"));
    };
    if then.role != now.role || then.name != now.name {
        return fail("element_not_found", format!("element {index} changed since the last snapshot; run get-app-state again and use a fresh element index"));
    }
    Ok((tree, i))
}

/// Takes the foreground for a request the gate admitted, and gives the previous window and pointer back after.
struct Foreground {
    previous: HWND,
    cursor: POINT,
    keep: bool,
}

impl Foreground {
    fn take(target: HWND, keep: bool) -> Res<Foreground> {
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
        let previous = unsafe { GetForegroundWindow() };
        unsafe {
            if IsIconic(target).as_bool() {
                let _ = ShowWindow(target, SW_RESTORE);
            }
        }
        if !bring_forward(target) {
            return fail("foreground_failed", "Windows did not let the window come to the front; nothing was sent");
        }
        Ok(Foreground { previous, cursor, keep })
    }

    fn restore(self) -> Value {
        unsafe {
            let _ = SetCursorPos(self.cursor.x, self.cursor.y);
        }
        let restored = self.keep || self.previous.is_invalid() || bring_forward(self.previous);
        json!({"restored": restored, "keptForeground": self.keep, "pointerRestored": true})
    }
}

/// `SetForegroundWindow`, after a lone Alt tap: Windows lets the process that sent the last input take the foreground.
fn bring_forward(hwnd: HWND) -> bool {
    unsafe {
        if GetForegroundWindow() == hwnd {
            return true;
        }
        send(&[key_input(VK_MENU, false), key_input(VK_MENU, true)]);
        let _ = SetForegroundWindow(hwnd);
        for _ in 0..20 {
            if GetForegroundWindow() == hwnd {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

fn act(method: &str, params: &Value) -> Res<Value> {
    let t = target(params)?;
    let foreground = params["restoreWindow"] == true || method == "pasteText";
    let index = params["elementIndex"].as_u64();
    let resolved = match index {
        Some(i) => Some(element(&t, params, i)?),
        None => None,
    };
    let node = resolved.as_ref().map(|(tree, i)| &tree.nodes[*i]);
    let fg = if foreground { Some(Foreground::take(t.win.hwnd, params["keepForeground"] == true)?) } else { None };
    let result = run(method, params, &t, node, fg.is_some());
    let restore = fg.map(Foreground::restore);
    let mut action = result?;
    action["targetWindowId"] = json!(t.win.id());
    action["delivery"] = json!(if foreground { "foreground" } else { "background" });
    if params["backgroundOnly"] == true {
        action["backgroundOnly"] = json!(true);
    }
    // The app draws the result: let it settle, then read the window the input went to.
    std::thread::sleep(Duration::from_millis(150));
    let mut result = if unsafe { IsWindow(Some(t.win.hwnd)).as_bool() } {
        let after = Target { app: t.app.clone(), win: Win::of(t.win.hwnd) };
        observe(&after, params).unwrap_or_else(|Fail(code, message)| json!({"observationError":{"code":code,"message":message}}))
    } else {
        json!({"observationError":{"code":"window_not_found","message":"the window closed after the action"}})
    };
    result["action"] = action;
    if let Some(r) = restore {
        result["foregroundRestore"] = r;
    }
    Ok(result)
}

fn run(method: &str, params: &Value, t: &Target, node: Option<&Node>, in_front: bool) -> Res<Value> {
    match method {
        "click" => click(params, t, node, in_front),
        "setValue" => {
            let node = node.ok_or_else(|| Fail("invalid_argument", "set-value needs --element-index".into()))?;
            let value = params["value"].as_str().unwrap_or("");
            let pattern = unsafe { node.element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
                .map_err(|_| Fail("action_unsupported", "this element has no settable value (UI Automation ValuePattern)".into()))?;
            unsafe { pattern.SetValue(&BSTR::from(value)) }?;
            Ok(json!({"method":"setValue","path":"accessibility"}))
        }
        "typeText" => {
            let text = params["text"].as_str().unwrap_or("");
            if in_front {
                send(&text.encode_utf16().flat_map(|u| [unicode_input(u, false), unicode_input(u, true)]).collect::<Vec<_>>());
                return Ok(json!({"method":"typeText","path":"synthetic_input"}));
            }
            let to = focus_of(t.win.hwnd);
            for unit in text.replace("\r\n", "\n").encode_utf16() {
                let unit = if unit == b'\n' as u16 { b'\r' as u16 } else { unit };
                unsafe { PostMessageW(Some(to), WM_CHAR, WPARAM(unit as usize), LPARAM(1)) }?;
            }
            Ok(json!({"method":"typeText","path":"posted_messages"}))
        }
        "pressKey" | "hotkey" => {
            let (mods, key) = parse_key(params["key"].as_str().unwrap_or(""))?;
            if in_front {
                let mut inputs: Vec<INPUT> = mods.iter().map(|&m| key_input(m, false)).collect();
                inputs.extend([key_input(key, false), key_input(key, true)]);
                inputs.extend(mods.iter().rev().map(|&m| key_input(m, true)));
                send(&inputs);
                return Ok(json!({"method":method,"path":"synthetic_input"}));
            }
            if !mods.is_empty() {
                return fail("foreground_required", "on Windows a key with modifiers needs the foreground: add --restore-window (it waits until the person is idle)");
            }
            let to = focus_of(t.win.hwnd);
            let scan = unsafe { MapVirtualKeyW(key.0 as u32, MAPVK_VK_TO_VSC) } as isize;
            unsafe {
                PostMessageW(Some(to), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(1 | (scan << 16)))?;
                PostMessageW(Some(to), WM_KEYUP, WPARAM(key.0 as usize), LPARAM(1 | (scan << 16) | (0b11 << 30)))?;
            }
            Ok(json!({"method":method,"path":"posted_messages"}))
        }
        "pasteText" => {
            let text = params["text"].as_str().unwrap_or("");
            let before = clipboard_text();
            set_clipboard_text(text)?;
            send(&[key_input(VK_CONTROL, false), key_input(VIRTUAL_KEY(b'V' as u16), false), key_input(VIRTUAL_KEY(b'V' as u16), true), key_input(VK_CONTROL, true)]);
            std::thread::sleep(Duration::from_millis(200));
            if let Some(before) = before {
                let _ = set_clipboard_text(&before);
            }
            Ok(json!({"method":"pasteText","path":"clipboard","clipboardRestored":true}))
        }
        "scroll" => {
            let node = node.ok_or_else(|| Fail("invalid_argument", "scroll needs --element-index".into()))?;
            let direction = params["direction"].as_str().unwrap_or("down");
            let pages = params["pages"].as_f64().unwrap_or(1.0).round().clamp(1.0, 50.0) as usize;
            let pattern = scroll_pattern(&node.element)?;
            let (h, v) = match direction {
                "up" => (ScrollAmount_NoAmount, ScrollAmount_LargeDecrement),
                "down" => (ScrollAmount_NoAmount, ScrollAmount_LargeIncrement),
                "left" => (ScrollAmount_LargeDecrement, ScrollAmount_NoAmount),
                "right" => (ScrollAmount_LargeIncrement, ScrollAmount_NoAmount),
                other => return fail("invalid_argument", format!("direction must be up, down, left or right, not {other}")),
            };
            for _ in 0..pages {
                unsafe { pattern.Scroll(h, v) }?;
            }
            Ok(json!({"method":"scroll","path":"accessibility","direction":direction,"pages":pages}))
        }
        "drag" => {
            if !in_front {
                return fail("foreground_required", "on Windows dragging moves the real pointer: add --restore-window (it waits until the person is idle)");
            }
            let from = point_of(params, t, "fromElementIndex", "fromX", "fromY")?;
            let to = point_of(params, t, "toElementIndex", "toX", "toY")?;
            mouse_to(from);
            send(&[mouse_button(MOUSEEVENTF_LEFTDOWN)]);
            for step in 1..=12 {
                let p = POINT { x: from.x + (to.x - from.x) * step / 12, y: from.y + (to.y - from.y) * step / 12 };
                mouse_to(p);
                std::thread::sleep(Duration::from_millis(15));
            }
            send(&[mouse_button(MOUSEEVENTF_LEFTUP)]);
            Ok(json!({"method":"drag","path":"synthetic_input"}))
        }
        "performSecondaryAction" => {
            let node = node.ok_or_else(|| Fail("invalid_argument", "perform-secondary-action needs --element-index".into()))?;
            let name = params["action"].as_str().unwrap_or("").trim().to_lowercase();
            secondary(&node.element, &name)?;
            Ok(json!({"method":"performSecondaryAction","path":"accessibility","name":name}))
        }
        _ => fail("invalid_argument", format!("unknown method '{method}'")),
    }
}

fn click(params: &Value, t: &Target, node: Option<&Node>, in_front: bool) -> Res<Value> {
    let button = params["mouseButton"].as_str().unwrap_or("left");
    let count = params["clickCount"].as_u64().unwrap_or(1).clamp(1, 3) as usize;
    if let Some(node) = node
        && button == "left"
        && count == 1
        && let Some(how) = press(&node.element)?
    {
        return Ok(json!({"method":"click","path":"accessibility","pattern":how}));
    }
    let at = point_of(params, t, "elementIndex", "x", "y")?;
    if in_front {
        mouse_to(at);
        let (down, up) = match button {
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        };
        for _ in 0..count {
            send(&[mouse_button(down), mouse_button(up)]);
        }
        return Ok(json!({"method":"click","path":"synthetic_input","screenX":at.x,"screenY":at.y}));
    }
    // In the background: the button messages go to the child window under the point, in its client coordinates.
    let (child, local) = child_at(t.win.hwnd, at);
    let lparam = LPARAM(((local.y as u16 as u32) << 16 | (local.x as u16 as u32)) as isize);
    let (down, up, dbl, flag) = match button {
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, 0x2usize),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, 0x10),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, 0x1),
    };
    unsafe {
        PostMessageW(Some(child), WM_MOUSEMOVE, WPARAM(0), lparam)?;
        for i in 0..count {
            PostMessageW(Some(child), if i == 0 { down } else { dbl }, WPARAM(flag), lparam)?;
            PostMessageW(Some(child), up, WPARAM(0), lparam)?;
        }
    }
    Ok(json!({"method":"click","path":"posted_messages","screenX":at.x,"screenY":at.y}))
}

#[allow(non_upper_case_globals)]
/// The element's own action, the way a click would do it: Invoke, Toggle, Select, or Expand/Collapse.
fn press(e: &IUIAutomationElement) -> Res<Option<&'static str>> {
    unsafe {
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            p.Invoke()?;
            return Ok(Some("invoke"));
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
            p.Toggle()?;
            return Ok(Some("toggle"));
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
            p.Select()?;
            return Ok(Some("select"));
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
            match p.CurrentExpandCollapseState()? {
                ExpandCollapseState_Collapsed => p.Expand()?,
                ExpandCollapseState_LeafNode => return Ok(None),
                _ => p.Collapse()?,
            }
            return Ok(Some("expand_collapse"));
        }
    }
    Ok(None)
}

fn secondary(e: &IUIAutomationElement, name: &str) -> Res<()> {
    unsafe {
        match name {
            "expand" | "axexpand" | "collapse" | "axcollapse" => {
                let p = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .map_err(|_| Fail("action_unsupported", "this element cannot expand or collapse".into()))?;
                if name.contains("expand") { p.Expand()? } else { p.Collapse()? }
            }
            "scroll up" | "scroll down" | "scroll left" | "scroll right" => {
                let p = scroll_pattern(e)?;
                let (h, v) = match name {
                    "scroll up" => (ScrollAmount_NoAmount, ScrollAmount_LargeDecrement),
                    "scroll down" => (ScrollAmount_NoAmount, ScrollAmount_LargeIncrement),
                    "scroll left" => (ScrollAmount_LargeDecrement, ScrollAmount_NoAmount),
                    _ => (ScrollAmount_LargeIncrement, ScrollAmount_NoAmount),
                };
                p.Scroll(h, v)?
            }
            "toggle" => e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .map_err(|_| Fail("action_unsupported", "this element cannot toggle".into()))?.Toggle()?,
            "select" => e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .map_err(|_| Fail("action_unsupported", "this element cannot be selected".into()))?.Select()?,
            "press" | "invoke" | "axpress" => e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .map_err(|_| Fail("action_unsupported", "this element has no invoke action".into()))?.Invoke()?,
            "show menu" | "axshowmenu" => return fail("action_unsupported", "context menus: click the element with --mouse-button right"),
            other => return fail("invalid_argument", format!("unknown secondary action '{other}'; use one the element's tree line lists")),
        }
    }
    Ok(())
}

/// The scroll pattern of the element or the nearest ancestor that scrolls.
fn scroll_pattern(e: &IUIAutomationElement) -> Res<IUIAutomationScrollPattern> {
    let uia = automation()?;
    let walker = unsafe { uia.ControlViewWalker() }?;
    let mut at = Some(e.clone());
    while let Some(el) = at {
        if let Ok(p) = unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
            return Ok(p);
        }
        at = unsafe { walker.GetParentElement(&el) }.ok();
    }
    fail("action_unsupported", "neither this element nor anything around it scrolls")
}

/// The screen point of an element's centre, or of window-local `x`/`y`.
fn point_of(params: &Value, t: &Target, index_key: &str, x_key: &str, y_key: &str) -> Res<POINT> {
    if let Some(index) = params[index_key].as_u64() {
        let (tree, i) = element(t, params, index)?;
        let r = tree.nodes[i].rect;
        if r.right <= r.left || r.bottom <= r.top {
            return fail("action_unsupported", format!("element {index} has no area on screen to click"));
        }
        return Ok(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
    }
    match (params[x_key].as_f64(), params[y_key].as_f64()) {
        (Some(x), Some(y)) => Ok(POINT { x: t.win.rect.left + x.round() as i32, y: t.win.rect.top + y.round() as i32 }),
        _ => fail("invalid_argument", "name an element (--element-index) or a point (--x and --y)"),
    }
}

/// The deepest visible child window of `top` under screen point `at`, and `at` in its client coordinates.
fn child_at(top: HWND, at: POINT) -> (HWND, POINT) {
    let mut hwnd = top;
    loop {
        let mut local = at;
        unsafe {
            let _ = ScreenToClient(hwnd, &mut local);
        }
        let child = unsafe { ChildWindowFromPointEx(hwnd, local, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT) };
        if child.is_invalid() || child == hwnd {
            return (hwnd, local);
        }
        hwnd = child;
    }
}

/// The control with keyboard focus in the window's thread, else the window.
fn focus_of(hwnd: HWND) -> HWND {
    let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() && !info.hwndFocus.is_invalid() {
        return info.hwndFocus;
    }
    hwnd
}

/// `Return`, `a`, `CmdOrCtrl+Shift+T`: the modifiers' and the key's virtual-key codes (Cmd is Ctrl on Windows).
fn parse_key(spec: &str) -> Res<(Vec<VIRTUAL_KEY>, VIRTUAL_KEY)> {
    let parts: Vec<&str> = spec.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let Some((last, mods)) = parts.split_last() else { return fail("invalid_argument", "name a key, e.g. Return or CmdOrCtrl+A") };
    let mut out = Vec::new();
    for m in mods {
        out.push(match m.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "cmdorctrl" | "commandorcontrol" | "ctrl" | "control" => VK_CONTROL,
            "win" | "windows" => VK_LWIN,
            "alt" | "option" => VK_MENU,
            "shift" => VK_SHIFT,
            other => return fail("invalid_argument", format!("unknown modifier '{other}'")),
        });
    }
    let key = match last.to_lowercase().as_str() {
        "return" | "enter" => VK_RETURN,
        "tab" => VK_TAB,
        "escape" | "esc" => VK_ESCAPE,
        "space" => VK_SPACE,
        "backspace" | "delete" => VK_BACK,
        "forwarddelete" | "del" => VK_DELETE,
        "up" | "uparrow" | "arrowup" => VK_UP,
        "down" | "downarrow" | "arrowdown" => VK_DOWN,
        "left" | "leftarrow" | "arrowleft" => VK_LEFT,
        "right" | "rightarrow" | "arrowright" => VK_RIGHT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        k if k.len() > 1 && k.starts_with('f') && k[1..].parse::<u16>().is_ok_and(|n| (1..=24).contains(&n)) => {
            VIRTUAL_KEY(VK_F1.0 + k[1..].parse::<u16>().unwrap() - 1)
        }
        k if k.chars().count() == 1 => {
            let c = k.chars().next().unwrap().to_ascii_uppercase();
            if c.is_ascii_alphanumeric() {
                VIRTUAL_KEY(c as u16)
            } else {
                let scan = unsafe { VkKeyScanW(c as u16) };
                if scan == -1 {
                    return fail("invalid_argument", format!("no key for '{c}' on this keyboard layout"));
                }
                VIRTUAL_KEY((scan & 0xff) as u16)
            }
        }
        other => return fail("invalid_argument", format!("unknown key '{other}'")),
    };
    Ok((out, key))
}

fn key_input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 } },
    }
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
}

fn mouse_button(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
}

fn mouse_to(p: POINT) {
    unsafe {
        let _ = SetCursorPos(p.x, p.y);
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn clipboard_text() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let global = HGLOBAL(h.0);
            let ptr = GlobalLock(global) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(global);
            Some(s)
        });
        let _ = CloseClipboard();
        text
    }
}

fn set_clipboard_text(text: &str) -> Res<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(None).map_err(|e| Fail("clipboard_error", e.message()))?;
        let done = (|| -> windows::core::Result<()> {
            EmptyClipboard()?;
            let global = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2)?;
            let ptr = GlobalLock(global) as *mut u16;
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            let _ = GlobalUnlock(global);
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(global.0)))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        done.map_err(|e| Fail("clipboard_error", e.message()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_lines_read_like_the_macos_helpers() {
        assert_eq!(format_line(3, 2, "button", &[], "Save", None, &[]), "\t\t3 button Save");
        assert_eq!(format_line(0, 0, "standard window", &[], "Untitled - Notepad", None, &[]), "0 standard window Untitled - Notepad");
        assert_eq!(format_line(5, 1, "text field", &["settable"], "Name", Some("Ada\nLovelace"), &[]), "\t5 text field (settable) Name, Value: Ada Lovelace");
        assert_eq!(format_line(6, 1, "text", &[], "", Some("Hello"), &[]), "\t6 text Hello");
        assert_eq!(format_line(7, 1, "outline row", &["expanded"], "src", None, &["collapse"]), "\t7 outline row (expanded) src, Secondary Actions: collapse");
        assert_eq!(format_line(8, 0, "text field", &[], "Same", Some("Same"), &[]), "8 text field Same");
    }

    #[test]
    fn roles_use_the_macos_words_the_filters_know() {
        assert_eq!(role_text(UIA_ButtonControlTypeId), "button");
        assert_eq!(role_text(UIA_EditControlTypeId), "text field");
        assert_eq!(role_text(UIA_HyperlinkControlTypeId), "link");
        assert_eq!(role_text(UIA_PaneControlTypeId), "container");
    }

    #[test]
    fn apps_are_named_by_their_program() {
        let app = App { pid: 42, name: "notepad".into(), path: r"C:\Windows\notepad.exe".into() };
        for q in ["notepad", "Notepad.exe", "pid:42", r"c:\windows\notepad.exe"] {
            assert!(names(q, &app), "{q}");
        }
        assert!(!names("note", &app));
        assert_eq!(exe_name(r"C:\Program Files\App\My App.exe").as_deref(), Some("My App"));
    }

    #[test]
    fn keys_parse_with_cmd_as_ctrl() {
        let (mods, key) = parse_key("CmdOrCtrl+Shift+T").ok().unwrap();
        assert_eq!((mods, key), (vec![VK_CONTROL, VK_SHIFT], VIRTUAL_KEY(b'T' as u16)));
        assert_eq!(parse_key("Return").ok().unwrap().1, VK_RETURN);
        assert_eq!(parse_key("F5").ok().unwrap().1, VK_F5);
        assert!(parse_key("Hyper+A").is_err());
        assert!(parse_key("").is_err());
    }

    #[test]
    fn screenshots_scale_down_only() {
        assert_eq!(scale_factor(2000, 1000, None, None), 1.0);
        assert_eq!(scale_factor(2000, 1000, Some(0.5), None), 0.5);
        assert_eq!(scale_factor(2000, 1000, None, Some(1000)), 0.5);
        assert_eq!(scale_factor(2000, 1000, Some(2.0), None), 1.0);
        let bgra = [0u8, 0, 255, 255, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255];
        let (w, h, rgb) = downscale(&bgra, 2, 2, 0.5);
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgb, vec![127, 0, 127]);
    }

    #[test]
    fn png_has_valid_chunks() {
        let png = encode_png(2, 1, &[255, 0, 0, 0, 255, 0]).ok().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
        assert!(png.ends_with(&[0xae, 0x42, 0x60, 0x82]));
    }
}
