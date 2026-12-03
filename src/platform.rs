//! What differs between Unix (macOS, Linux) and Windows, in one place: file modes, replacing the current process,
//! process groups, calendar time and executable lookup. Callers use these instead of `std::os::unix` and `libc`
//! directly, so the rest of the crate builds on both.

use std::fs::{Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

/// The separator between folders in `PATH`.
#[cfg(unix)]
pub const PATH_SEP: char = ':';
#[cfg(windows)]
pub const PATH_SEP: char = ';';

/// The folders of a `PATH`-style list, empty entries skipped.
pub fn split_paths(path: &str) -> impl Iterator<Item = &str> {
    path.split(PATH_SEP).filter(|d| !d.is_empty())
}

/// Joins folders into a `PATH`-style list.
pub fn join_paths<I: IntoIterator<Item = S>, S: AsRef<str>>(dirs: I) -> String {
    let parts: Vec<String> = dirs.into_iter().map(|d| d.as_ref().to_string()).collect();
    parts.join(&PATH_SEP.to_string())
}

/// Whether `s` names a path (rather than a bare program name looked up in `PATH`).
pub fn looks_like_path(s: &str) -> bool {
    s.contains('/') || (cfg!(windows) && (s.contains('\\') || s.contains(':')))
}

/// The `tailscale` command: on the PATH, else where the macOS app, the usual packages and the Windows installer
/// (`%ProgramFiles%\Tailscale\tailscale.exe`) put it.
pub fn tailscale_bin() -> Option<PathBuf> {
    let exe = format!("tailscale{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(&exe)).collect::<Vec<_>>()).unwrap_or_default();
    let program_files = ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join("Tailscale").join("tailscale.exe"))
        .collect::<Vec<_>>();
    on_path
        .into_iter()
        .chain(
            ["/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", "/usr/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]
                .map(PathBuf::from),
        )
        .chain(program_files)
        .find(|p| p.is_file())
}

/// This computer's name as people know it: the Computer Name on macOS (`scutil`), `COMPUTERNAME` on Windows, else
/// the host name; at most 80 characters.
pub fn computer_name() -> Option<String> {
    let run = |program: &str, args: &[&str]| {
        command(program).args(args).output().ok().filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|n| !n.is_empty())
    };
    let named = if cfg!(target_os = "macos") {
        run("scutil", &["--get", "ComputerName"])
    } else if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok().filter(|n| !n.is_empty())
    } else {
        None
    };
    named.or_else(|| run("hostname", &[])).map(|n| n.chars().take(80).collect())
}

/// The user's home folder: `HOME`, else (Windows) `USERPROFILE`.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| if cfg!(windows) { std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()) } else { None })
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Windows: sets `HOME` to `USERPROFILE` when it is missing (a program started from Explorer has none), so every
/// `HOME` lookup in BC Agents finds the profile. Call first thing in `main`, before any thread starts.
pub fn ensure_home() {
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none_or(|h| h.is_empty()) {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|p| !p.is_empty()) {
            // SAFETY: called at the start of `main`, while this process has a single thread.
            unsafe { std::env::set_var("HOME", profile) };
        }
    }
}

/// For the desktop apps, first thing in `main`: drops a launcher's `NO_COLOR` from this process, so neither the
/// terminals' attach clients nor the agents it starts draw without colour. (A terminal or script that started the app
/// may have set it for itself.)
pub fn scrub_launcher_env() {
    if std::env::var_os("NO_COLOR").is_some() {
        // SAFETY: called at the start of `main`, while this process has a single thread.
        unsafe { std::env::remove_var("NO_COLOR") };
    }
}

/// The usual per-user install folders on Windows that `PATH` may lack (npm, pnpm, scoop, winget links, bun…).
#[cfg(windows)]
pub fn windows_fallback_dirs(home: &str) -> Vec<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let appdata = var("APPDATA").unwrap_or_else(|| format!("{home}\\AppData\\Roaming"));
    let local = var("LOCALAPPDATA").unwrap_or_else(|| format!("{home}\\AppData\\Local"));
    vec![
        format!("{home}\\.local\\bin"),
        format!("{home}\\.cargo\\bin"),
        format!("{home}\\.bun\\bin"),
        format!("{home}\\scoop\\shims"),
        format!("{appdata}\\npm"),
        format!("{local}\\pnpm"),
        format!("{local}\\Microsoft\\WinGet\\Links"),
        format!("{local}\\Microsoft\\WindowsApps"),
        format!("{local}\\Programs\\Microsoft VS Code\\bin"),
    ]
}

/// `std::fs::canonicalize`, without Windows' verbatim `\\?\` prefix (kept only where the path needs it: longer than
/// MAX_PATH), so canonical paths read, display and compare like the ones people and other programs write.
pub fn canonicalize<P: AsRef<Path>>(path: P) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(simplify)
}

/// `path` without the verbatim prefix (`\\?\C:\x` → `C:\x`, `\\?\UNC\h\s` → `\\h\s`) when that is safe.
pub fn simplify(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if s.len() < 260 {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                if rest.as_bytes().get(1) == Some(&b':') {
                    return PathBuf::from(rest);
                }
            }
        }
    }
    path
}

/// `.canonical()` on a path: [`canonicalize`] in method position.
pub trait Canonical {
    fn canonical(&self) -> io::Result<PathBuf>;
}

impl<T: AsRef<Path> + ?Sized> Canonical for T {
    fn canonical(&self) -> io::Result<PathBuf> {
        canonicalize(self.as_ref())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// File modes. Windows has no Unix permission bits: modes read as 0o644 (0o755 for programs) and setting one is a
// no-op. Private files rely on the user profile's ACLs there.

#[cfg(unix)]
pub fn mode_of(meta: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}
#[cfg(windows)]
pub fn mode_of(meta: &Metadata) -> u32 {
    let _ = meta;
    0o644
}

#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}
#[cfg(windows)]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    let _ = (path, mode);
    Ok(())
}

#[cfg(unix)]
pub fn set_file_mode(file: &std::fs::File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}
#[cfg(windows)]
pub fn set_file_mode(file: &std::fs::File, mode: u32) -> io::Result<()> {
    let _ = (file, mode);
    Ok(())
}

/// Creates the file `options` opens with `mode` (Unix only).
#[cfg(unix)]
pub fn open_mode(options: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(mode)
}
#[cfg(windows)]
pub fn open_mode(options: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    let _ = mode;
    options
}

/// Opens without waiting for a FIFO writer (Unix `O_NONBLOCK`; Windows has no FIFOs in the file system).
#[cfg(unix)]
pub fn open_nonblocking(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NONBLOCK)
}
#[cfg(windows)]
pub fn open_nonblocking(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Creates `dir` and its parents, the last with `mode` (Unix only).
pub fn create_dir_mode(dir: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(mode).create(dir)
    }
    #[cfg(windows)]
    {
        let _ = mode;
        std::fs::create_dir_all(dir)
    }
}

/// Identity and times of a file, to notice a change: (device, inode, modified (s, ns), changed (s, ns)). Windows has
/// no inode through std: device and inode are 0 there and "changed" is the creation time, so a replaced file is
/// noticed by its times and size.
pub fn file_identity(m: &Metadata) -> (u64, u64, (i64, i64), (i64, i64)) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino(), (m.mtime(), m.mtime_nsec()), (m.ctime(), m.ctime_nsec()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILETIME: 100 ns ticks since 1601-01-01.
        const EPOCH_DIFF: i64 = 11_644_473_600;
        let split = |ft: u64| {
            let ft = ft as i64;
            (ft / 10_000_000 - EPOCH_DIFF, (ft % 10_000_000) * 100)
        };
        (0, 0, split(m.last_write_time()), split(m.creation_time()))
    }
}

/// `path` is a file this user may run (symlinks followed). On Windows: a file whose extension is in `PATHEXT`.
pub fn is_executable(path: &Path) -> bool {
    let Ok(m) = std::fs::metadata(path) else { return false };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        mode_of(&m) & 0o111 != 0
    }
    #[cfg(windows)]
    {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
        pathext().iter().any(|p| p.trim_start_matches('.').eq_ignore_ascii_case(ext))
    }
}

/// Extensions Windows runs without naming them (`PATHEXT`).
#[cfg(windows)]
fn pathext() -> Vec<String> {
    std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The names `name` may have on disk: itself, and on Windows `name.exe`, `name.cmd`… (`PATHEXT`) when it has no
/// extension.
pub fn program_names(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let mut names = vec![name.to_string()];
        if Path::new(name).extension().is_none() {
            names.extend(pathext().iter().map(|e| format!("{name}{}", e.to_ascii_lowercase())));
        }
        names
    }
    #[cfg(unix)]
    {
        vec![name.to_string()]
    }
}

/// This user may create files in `dir`, or (when it is not there yet) in the nearest folder above it that is.
pub fn dir_writable(dir: &Path) -> bool {
    let Some(existing) = dir.ancestors().find(|d| d.exists()) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(existing.as_os_str().as_bytes()) else { return false };
        // SAFETY: `c` is a valid NUL-terminated path for the duration of the call.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(windows)]
    {
        // ACLs decide on Windows; trying is the only reliable check.
        let probe = existing.join(format!(".bca-write-probe-{}", std::process::id()));
        let ok = std::fs::File::create(&probe).is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    }
}

/// Bytes this user may still write on the disk holding `dir` (or its nearest existing parent). `None` when unknown.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let existing = dir.ancestors().find(|d| d.exists())?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
        // SAFETY: `c` is a valid NUL-terminated path and `stat` a zeroed struct the call fills in.
        unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &mut stat) == 0).then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut avail = 0u64;
        // SAFETY: `wide` is NUL-terminated; the out pointers are ours or null, which the API allows.
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(avail)
    }
}

/// A link at `link` to the folder `target` (relative to the link's folder).
pub fn symlink_dir(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link)
    }
}

/// Fills `buf` from the system's secure random source (`/dev/urandom`; Windows `BCryptGenRandom`).
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(buf)
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(alg: *mut core::ffi::c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
        // SAFETY: `buf` is ours for its whole length; a null algorithm handle is allowed with this flag.
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if status == 0 { Ok(()) } else { Err(io::Error::other(format!("BCryptGenRandom failed: {status:#x}"))) }
    }
}

/// The path an open handle refers to, from the handle itself (Windows: `GetFinalPathNameByHandleW`, with the
/// `\\?\` prefix dropped so it compares with ordinary paths).
#[cfg(windows)]
pub fn handle_path(file: &std::fs::File) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(file: *mut core::ffi::c_void, buf: *mut u16, len: u32, flags: u32) -> u32;
    }
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the handle is open for the call; `buf` is ours for its length.
        let n = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            buf.truncate(n);
            break;
        }
        buf.resize(n + 1, 0);
    }
    let s = std::ffi::OsString::from_wide(&buf).to_string_lossy().into_owned();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s),
    };
    Some(PathBuf::from(s))
}

/// Opens the folder `dir` as a handle (Windows needs `FILE_FLAG_BACKUP_SEMANTICS` for that; a reparse point is
/// opened as itself, not followed).
#[cfg(windows)]
pub fn open_dir_handle(dir: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(dir)
}

// ---------------------------------------------------------------------------------------------------------------
// Desktop: clipboard, opening and revealing files.

/// Puts `text` on the system clipboard (macOS `pbcopy`; Windows `CF_UNICODETEXT` through the Win32 clipboard).
pub fn set_clipboard(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::set_clipboard(text)
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        let program = if cfg!(target_os = "macos") { "pbcopy" } else { "wl-copy" };
        let mut child = Command::new(program)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("{program} failed to start: {e}"))?;
        let mut stdin = child.stdin.take().ok_or(format!("{program} has no stdin"))?;
        stdin.write_all(text.as_bytes()).map_err(|e| format!("{program} write failed: {e}"))?;
        drop(stdin);
        let status = child.wait().map_err(|e| format!("{program} failed: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("{program} exited with {status}")) }
    }
}

/// Opens `target` (a URL, file or folder) in its default app: macOS `open`, Windows `ShellExecuteW`.
pub fn open_target(target: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::shell_open(target, None)
    }
    #[cfg(unix)]
    {
        let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        run_quiet(Command::new(program).arg(target))
    }
}

/// Shows `path` selected in the file manager (Finder `open -R`, Windows Explorer `/select,`).
pub fn reveal(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        // Explorer's exit code is 1 even when it opened the window, so only a failure to start counts.
        let path = path.replace('/', "\\");
        Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(unix)]
    {
        if cfg!(target_os = "macos") {
            run_quiet(Command::new("open").args(["-R", path]))
        } else {
            let dir = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(path));
            run_quiet(Command::new("xdg-open").arg(dir))
        }
    }
}

/// Opens `path` in the default text editor (macOS `open -t`; Windows Notepad).
pub fn open_as_text(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("notepad.exe").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(unix)]
    {
        if cfg!(target_os = "macos") { run_quiet(Command::new("open").args(["-t", path])) } else { open_target(path) }
    }
}

/// How `editor` (`$VISUAL`/`$EDITOR`) opens `path` at `line`, for the editors that open a window of their own;
/// `None` for terminal editors (vim, nano, …), which need a terminal.
pub fn editor_command(editor: &str, path: &str, line: Option<u32>) -> Option<(String, Vec<String>)> {
    let mut words = editor.split_whitespace();
    let program = words.next()?.to_string();
    let mut args: Vec<String> = words.map(str::to_string).collect();
    let name = Path::new(&program).file_stem()?.to_string_lossy().to_ascii_lowercase();
    let at = |l: u32| format!("{path}:{l}");
    match (name.as_str(), line) {
        ("code" | "code-insiders" | "cursor" | "windsurf" | "codium" | "vscodium", Some(l)) => args.extend(["-g".into(), at(l)]),
        ("zed" | "subl" | "sublime_text" | "idea" | "pycharm" | "webstorm" | "rustrover" | "fleet", Some(l)) => args.push(at(l)),
        ("mate", Some(l)) => args.extend(["-l".into(), l.to_string(), path.into()]),
        ("code" | "code-insiders" | "cursor" | "windsurf" | "codium" | "vscodium" | "zed" | "subl" | "sublime_text" | "idea" | "pycharm"
        | "webstorm" | "rustrover" | "fleet" | "mate" | "bbedit" | "notepad" | "notepad++" | "gedit" | "kate", _) => args.push(path.into()),
        _ => return None,
    }
    Some((program, args))
}

/// Opens `path` at `line` in the user's editor: `$VISUAL` or `$EDITOR` when it is one that opens a window (VS Code,
/// Cursor, Zed, Sublime Text, …), else the default text editor (macOS `open -t`), or the file's default app on
/// Windows.
pub fn open_in_editor(path: &str, line: Option<u32>) -> Result<(), String> {
    let configured = ["VISUAL", "EDITOR"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.trim().is_empty());
    if let Some((program, args)) = configured.and_then(|e| editor_command(&e, path, line)) {
        let mut child = command(&program).args(&args).stdin(std::process::Stdio::null()).spawn().map_err(|e| format!("Could not start {program}: {e}"))?;
        // `code -g` and the like return at once; reaped here so the app leaves no zombie.
        std::thread::spawn(move || child.wait());
        return Ok(());
    }
    if cfg!(windows) { open_target(path) } else { open_as_text(path) }
}

#[cfg(unix)]
fn run_quiet(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
        fn GlobalFree(mem: *mut c_void) -> *mut c_void;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(hwnd: *mut c_void, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn set_clipboard(text: &str) -> Result<(), String> {
        const CF_UNICODETEXT: u32 = 13;
        const GMEM_MOVEABLE: u32 = 0x0002;
        // Windows line ends, so pasting into Notepad and the like keeps the lines.
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let data = wide(&text);
        let bytes = data.len() * 2;
        // The clipboard may be held for a moment by another program: try a few times.
        let mut opened = false;
        for _ in 0..10 {
            // SAFETY: a null owner is allowed.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            return Err("the clipboard is in use by another program".into());
        }
        // SAFETY: the clipboard is open by this thread for the block; the memory is handed to the system on success
        // and freed by us on failure.
        let result = unsafe {
            EmptyClipboard();
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if mem.is_null() {
                Err("out of memory for the clipboard".to_string())
            } else {
                let ptr = GlobalLock(mem) as *mut u16;
                if ptr.is_null() {
                    GlobalFree(mem);
                    Err("could not lock clipboard memory".to_string())
                } else {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                    GlobalUnlock(mem);
                    if SetClipboardData(CF_UNICODETEXT, mem).is_null() {
                        GlobalFree(mem);
                        Err("could not set the clipboard".to_string())
                    } else {
                        Ok(())
                    }
                }
            }
        };
        // SAFETY: opened above.
        unsafe { CloseClipboard() };
        result
    }

    /// ShellExecute on a thread of its own, set up as the shell wants it (COM single-threaded, OLE1 DDE off). On the
    /// app's UI thread it pumps window messages while the default app starts, which re-enters the window's handler
    /// in the middle of a frame and brought the app down (a panic, 0xc0000409); a shell extension that needs COM can
    /// also fail or hang there. The UI waits for the answer, which comes as soon as the app is launched.
    pub fn shell_open(target: &str, verb: Option<&str>) -> Result<(), String> {
        let (target, verb) = (target.to_string(), verb.map(str::to_string));
        std::thread::Builder::new()
            .name("shell-open".into())
            .spawn(move || shell_open_here(&target, verb.as_deref()))
            .map_err(|e| e.to_string())?
            .join()
            .unwrap_or_else(|_| Err("opening it failed".into()))
    }

    fn shell_open_here(target: &str, verb: Option<&str>) -> Result<(), String> {
        const SW_SHOWNORMAL: i32 = 1;
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
        // Explorer's own form: backslashes (a forward-slash path is refused by some handlers).
        let local = !target.contains("://");
        let target = if local { target.replace('/', "\\") } else { target.to_string() };
        let file = wide(&target);
        let op = verb.map(wide);
        // SAFETY: a fresh thread; balanced by CoUninitialize below when it succeeded (S_OK or S_FALSE).
        let com = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) } >= 0;
        // SAFETY: all strings are NUL-terminated and live for the call.
        let code = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if com {
            // SAFETY: paired with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        // Values above 32 mean success; 31 is "no app is associated with this file type".
        match code {
            c if c > 32 => Ok(()),
            31 => Err(format!("no app is set to open {target}")),
            2 | 3 => Err(format!("not found: {target}")),
            c => Err(format!("could not open {target} (ShellExecute {c})")),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Processes.

/// Windows: `CREATE_NO_WINDOW`. A console program started by a process without a console (the desktop apps, psmux's
/// server) otherwise gets a visible console window of its own, one per call: a stream of empty windows while the
/// app polls tmux and the CLI.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A `Command` for a background helper (tmux, git, the CLI, probes): on Windows it never opens a console window.
/// Interactive programs that need the caller's console (`tmux attach` in a terminal) use `Command::new` instead.
pub fn command<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    hide_console(&mut cmd);
    cmd
}

/// Marks `cmd` as windowless on Windows (see [`command`]); nothing elsewhere.
pub fn hide_console(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs `cmd` in place of this process. Unix replaces the process image; Windows has no `exec`, so the child runs
/// with this process's console and this process exits with its code. Returns only on failure.
pub fn exec(cmd: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.exec()
    }
    #[cfg(windows)]
    {
        match cmd.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(e) => e,
        }
    }
}

/// Starts `cmd` in a process group of its own, so [`kill_tree`] can end its descendants too.
pub fn own_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// [`own_process_group`] in builder position: `Command::new(x).arg(y).with_own_group().spawn()`.
pub trait OwnGroup {
    fn with_own_group(&mut self) -> &mut Self;
}

impl OwnGroup for Command {
    fn with_own_group(&mut self) -> &mut Self {
        own_process_group(self);
        self
    }
}

/// Kills `child` and, when it leads a group ([`own_process_group`]), every process under it.
pub fn kill_tree(child: &mut Child, group: bool) {
    if group {
        #[cfg(unix)]
        // SAFETY: plain kill(2). The child is not reaped yet, so its pid (and the group it leads) is still ours.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = command("taskkill")
                .args(["/T", "/F", "/PID", &child.id().to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
}

/// A pipe read without ever blocking: `read` gives `WouldBlock` while nothing has arrived and `Ok(0)` once the
/// writer closed. A thread does the blocking reads, so this works on Windows pipes, which have no `O_NONBLOCK`; the
/// thread ends when the pipe closes (the child is killed and reaped by the caller).
pub struct NonBlocking {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    at: usize,
}

pub fn nonblocking<R: io::Read + Send + 'static>(mut pipe: R) -> NonBlocking {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    NonBlocking { rx, pending: Vec::new(), at: 0 }
}

impl io::Read for NonBlocking {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.pending.len() {
            match self.rx.try_recv() {
                Ok(chunk) => {
                    self.pending = chunk;
                    self.at = 0;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return Err(io::ErrorKind::WouldBlock.into()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.pending.len() - self.at);
        out[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// One process in a [`process_table`]: its id, its parent's, its executable's file name, its memory in bytes
/// (Windows: private bytes, which like macOS's footprint keeps counting what was paged out and leaves shared pages
/// to their owner) and the CPU time it has used (kernel and user, in 100 ns ticks); `None` when not ours to read.
#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub memory: Option<u64>,
    pub cpu_time: Option<u64>,
}

/// Every process on the machine, from one Toolhelp snapshot (Windows). Other platforms read `ps` where they need it,
/// so this is empty there.
pub fn process_table() -> Vec<ProcInfo> {
    #[cfg(windows)]
    {
        win_procs::table()
    }
    #[cfg(unix)]
    {
        Vec::new()
    }
}

#[cfg(windows)]
mod win_procs {
    use super::ProcInfo;
    use std::ffi::c_void;

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        ppid: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        /// PROCESS_MEMORY_COUNTERS_EX's private bytes.
        private: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snap: *mut c_void, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut ProcessMemoryCounters, size: u32) -> i32;
        fn GetProcessTimes(process: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const INVALID: isize = -1;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    /// Private bytes and CPU time (100 ns ticks), each `None` when it cannot be read.
    fn usage(pid: u32) -> (Option<u64>, Option<u64>) {
        // SAFETY: the handle is checked and closed; the counters and FILETIMEs (read as u64) are ours.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return (None, None);
            }
            let mut c = ProcessMemoryCounters { size: std::mem::size_of::<ProcessMemoryCounters>() as u32, ..Default::default() };
            let memory = (K32GetProcessMemoryInfo(h, &mut c, c.size) != 0).then_some(c.private as u64);
            let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
            let cpu = (GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) != 0).then(|| kernel + user);
            CloseHandle(h);
            (memory, cpu)
        }
    }

    pub fn table() -> Vec<ProcInfo> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed; the entry is ours with its size set.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == INVALID {
                return out;
            }
            let mut e: ProcessEntry32W = std::mem::zeroed();
            e.size = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e) != 0;
            while more {
                let len = e.exe.iter().position(|&c| c == 0).unwrap_or(e.exe.len());
                out.push(ProcInfo { pid: e.pid, ppid: e.ppid, name: String::from_utf16_lossy(&e.exe[..len]), memory: None, cpu_time: None });
                more = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        for p in &mut out {
            (p.memory, p.cpu_time) = usage(p.pid);
        }
        out
    }
}

/// Whether the shell `pid` is at its prompt: it has started nothing that still runs. Windows has no terminal
/// foreground process group to ask, so a running child (other than its console host) means it is busy.
pub fn shell_idle_by_children(pid: u32, table: &[ProcInfo]) -> bool {
    !table.iter().any(|p| p.ppid == pid && p.pid != pid && !p.name.eq_ignore_ascii_case("conhost.exe"))
}

/// A command running `script` in the platform shell: `sh -c` on Unix, PowerShell (`-NoProfile -Command`) on
/// Windows, where agents and BC Agents' own terminals run PowerShell too.
pub fn shell(script: &str) -> Command {
    if cfg!(windows) {
        let mut cmd = command("powershell.exe");
        cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script]);
        cmd
    } else {
        let mut cmd = command("sh");
        cmd.args(["-c", script]);
        cmd
    }
}

/// Ends the process `pid` (SIGKILL / TerminateProcess). Whether it went.
pub fn kill_pid(pid: u32) -> bool {
    #[cfg(unix)]
    // SAFETY: plain kill(2).
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL) == 0
    }
    #[cfg(windows)]
    {
        command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// Kills the process group `pgid` leads (Unix `kill(-pgid, SIGKILL)`; Windows: the process and its descendants).
pub fn kill_group_pid(pgid: u32) {
    #[cfg(unix)]
    // SAFETY: plain kill(2) on a group this process started.
    unsafe {
        libc::kill(-(pgid as libc::pid_t), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = command("taskkill")
            .args(["/T", "/F", "/PID", &pgid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Asks `pid` to end (SIGTERM; Windows has no such request for console-less helpers, so it ends it).
pub fn terminate_pid(pid: u32) {
    #[cfg(unix)]
    // SAFETY: plain kill(2).
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(windows)]
    {
        let _ = kill_pid(pid);
    }
}

/// Whether process `pid` exists (it may belong to another user).
pub fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    // SAFETY: signal 0 only checks.
    unsafe {
        libc::kill(pid as libc::pid_t, 0) == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
            fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
            fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: i32 = 5;
        // SAFETY: the handle is checked and closed; `code` is ours.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }
}

/// Each running process's parent, by process id: `ps` on Unix (a clean environment, bounded in time and size), one
/// Toolhelp snapshot on Windows.
pub fn parent_pids() -> Result<std::collections::HashMap<u32, u32>, String> {
    #[cfg(unix)]
    {
        let mut ps = Command::new("/bin/ps");
        ps.env_clear().args(["-axo", "pid=,ppid="]);
        let limits = crate::subprocess::Limits { timeout: std::time::Duration::from_secs(3), max_bytes: 8 * 1024 * 1024, own_group: true };
        let out = crate::subprocess::run(&mut ps, &limits).map_err(|e| format!("Could not run ps: {e}"))?;
        if !out.status.is_some_and(|s| s.success()) || out.stdout_truncated {
            return Err("ps could not list the processes".into());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let mut it = line.split_whitespace().map(str::parse::<u32>);
                Some((it.next()?.ok()?, it.next()?.ok()?))
            })
            .collect())
    }
    #[cfg(windows)]
    {
        Ok(process_table().into_iter().map(|p| (p.pid, p.ppid)).collect())
    }
}

/// The environment process `pid` started with (`NAME=value` entries separated by NUL), not what it changed since:
/// macOS `KERN_PROCARGS2`, Linux `/proc/<pid>/environ`. `None` when it cannot be read, and always on Windows, which
/// keeps it in the other process's memory only.
pub fn initial_environment(pid: u32) -> Option<Vec<u8>> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read(format!("/proc/{pid}/environ")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, i32::try_from(pid).ok()?];
        let mut length = 0;
        // SAFETY: a size query; `mib` and `length` are ours.
        if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut length, std::ptr::null_mut(), 0) } != 0
            || length > 4 * 1024 * 1024
        {
            return None;
        }
        let mut buf = vec![0u8; length];
        // SAFETY: `buf` holds `length` bytes, and sysctl writes at most that many and updates `length`.
        if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut length, std::ptr::null_mut(), 0) } != 0 {
            return None;
        }
        buf.truncate(length);
        // argc, the executable path, NUL padding, argc arguments, then the environment.
        let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
        let after_path = &buf[4..];
        let mut rest = &after_path[after_path.iter().position(|b| *b == 0)?..];
        rest = &rest[rest.iter().position(|b| *b != 0)?..];
        for _ in 0..usize::try_from(argc).ok()? {
            rest = &rest[rest.iter().position(|b| *b == 0)? + 1..];
        }
        Some(rest.to_vec())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Flushes a folder's entries (a file just created or renamed in it) to disk. Windows has no folder handle to flush
/// this way; there it does nothing.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)?.sync_all()
    }
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
}

/// Asks the person at this computer to prove they are its owner, showing `reason`: macOS LocalAuthentication (Touch
/// ID or the account password), Windows Hello (face, fingerprint or PIN). Other systems have no such prompt and
/// refuse. `Err` says why nothing was confirmed.
pub fn confirm_device_owner(reason: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn bca_confirm_device_owner(reason: *const std::ffi::c_char) -> bool;
        }
        let reason = std::ffi::CString::new(reason).map_err(|e| e.to_string())?;
        // SAFETY: `reason` outlives the synchronous call, which returns one C bool.
        if unsafe { bca_confirm_device_owner(reason.as_ptr()) } {
            Ok(())
        } else {
            Err("Device-owner authentication was not confirmed.".into())
        }
    }
    #[cfg(windows)]
    {
        windows_hello::confirm(reason)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = reason;
        Err("This system has no device-owner authentication BC Agents can use (it needs macOS or Windows Hello).".into())
    }
}

#[cfg(windows)]
mod windows_hello {
    use windows_future::IAsyncOperation;
    use windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability};
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::core::{HSTRING, factory};

    pub fn confirm(reason: &str) -> Result<(), String> {
        let failed = |e: windows::core::Error| format!("Windows Hello failed: {}", e.message());
        let availability = UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.join()).map_err(failed)?;
        if availability != UserConsentVerifierAvailability::Available {
            return Err("Windows Hello is not available on this PC (set up a PIN, face or fingerprint in Settings > Accounts > Sign-in options).".into());
        }
        let message = HSTRING::from(reason);
        // SAFETY: no preconditions; a null window means this process has no console.
        let console = unsafe { GetConsoleWindow() };
        // A console program's prompt belongs to its console window, so it opens in front of it.
        let request: IAsyncOperation<UserConsentVerificationResult> = if console.is_invalid() {
            UserConsentVerifier::RequestVerificationAsync(&message).map_err(failed)?
        } else {
            let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(failed)?;
            // SAFETY: `console` is this process's live console window; `message` outlives the call.
            unsafe { interop.RequestVerificationForWindowAsync(console, &message) }.map_err(failed)?
        };
        match request.join().map_err(failed)? {
            UserConsentVerificationResult::Verified => Ok(()),
            _ => Err("Windows Hello did not confirm the device owner.".into()),
        }
    }
}

/// Who a live process is, so a later process given the same pid is not taken for it: its process group and when it
/// started. Windows has no process groups; the group is the pid itself there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub group: u32,
    /// Start time in the platform's own unit (macOS: microseconds; Linux: clock ticks; Windows: FILETIME ticks).
    pub started: u64,
}

/// The identity of live process `pid`; `None` when there is none (or it cannot be read).
pub fn process_identity(pid: u32) -> Option<ProcessIdentity> {
    let (group, started) = process_group_and_start(pid)?;
    Some(ProcessIdentity { pid, group, started })
}

#[cfg(target_os = "macos")]
fn process_group_and_start(pid: u32) -> Option<(u32, u64)> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: a zeroed proc_bsdinfo is a valid value of the plain C struct.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a proc_bsdinfo of `size` bytes, what PROC_PIDTBSDINFO fills.
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (n == size).then(|| (info.pbi_pgid, info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec))
}

/// From `/proc/<pid>/stat`: the process group (field 5) and the start time in clock ticks (field 22).
#[cfg(all(unix, not(target_os = "macos")))]
fn process_group_and_start(pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some((fields.get(2)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

/// The creation time from `GetProcessTimes`, while the process still runs.
#[cfg(windows)]
fn process_group_and_start(pid: u32) -> Option<(u32, u64)> {
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetProcessTimes(
            process: *mut core::ffi::c_void,
            creation: *mut u64,
            exit: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: the handle is checked and closed; the out values are ours.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut creation, mut exit, mut kernel, mut user, mut code) = (0u64, 0u64, 0u64, 0u64, 0u32);
        let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) != 0
            && GetExitCodeProcess(h, &mut code) != 0
            && code == STILL_ACTIVE;
        CloseHandle(h);
        ok.then_some((pid, creation))
    }
}

/// Ends `target` as closing its terminal would, or outright when `force`. Unix: SIGHUP, or SIGKILL when forced, to
/// its process group when it leads one (as a pane's process does), else to it alone. Windows has no hang-up for a
/// console program: both end the process and everything under it (`taskkill /T /F`). The caller checks that
/// `target` is still the very process it means just before.
pub fn end_process(target: &ProcessIdentity, force: bool) {
    #[cfg(unix)]
    {
        let (Ok(pid), Ok(group)) = (libc::pid_t::try_from(target.pid), libc::pid_t::try_from(target.group)) else {
            return;
        };
        let to = if group == pid { -pid } else { pid };
        // SAFETY: a plain kill(2) on the process the caller just confirmed.
        unsafe { libc::kill(to, if force { libc::SIGKILL } else { libc::SIGHUP }) };
    }
    #[cfg(windows)]
    {
        let _ = force;
        kill_group_pid(target.pid);
    }
}

/// Seconds east of UTC that local time is now.
pub fn local_utc_offset() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (Some(l), Some(u)) = (broken_down(now, true), broken_down(now, false)) else { return 0 };
    let days = |t: &Tm| (t.year as i64) * 366 + t.yday as i64;
    let secs = |t: &Tm| t.hour as i64 * 3600 + t.min as i64 * 60 + t.sec as i64;
    let day_diff = (days(&l) - days(&u)).clamp(-1, 1);
    day_diff * 86_400 + secs(&l) - secs(&u)
}


/// Windows: registers `id` as an AppUserModelID for the current user (`HKCU\Software\Classes\AppUserModelId\<id>`:
/// its name and icon). Toasts sent under an id Windows does not know are dropped without an error; registered this
/// way they show with the app's name and icon. The process keeps its own id: changing it after its window is up would
/// split its taskbar button from the pinned shortcut. Elsewhere it does nothing.
pub fn register_app_id(id: &str, name: &str, icon: Option<&Path>) -> Result<(), String> {
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegSetKeyValueW(key: isize, sub_key: *const u16, value: *const u16, kind: u32, data: *const u16, bytes: u32) -> i32;
        }
        const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
        const REG_SZ: u32 = 1;
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let key = wide(&format!(r"Software\Classes\AppUserModelId\{id}"));
        let mut values = vec![("DisplayName", name.to_string())];
        if let Some(icon) = icon {
            values.push(("IconUri", icon.to_string_lossy().into_owned()));
        }
        for (value, data) in values {
            let (value, data) = (wide(value), wide(&data));
            // SAFETY: every string is NUL-terminated and outlives the call; the size counts the NUL, in bytes.
            let err = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, data.as_ptr(), (data.len() * 2) as u32) };
            if err != 0 {
                return Err(format!("Could not register {id} for notifications (error {err})"));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (id, name, icon);
        Ok(())
    }
}

/// A number naming this user, for per-user folders (Unix uid; Windows has none, so 0).
pub fn user_id() -> u32 {
    #[cfg(unix)]
    // SAFETY: getuid has no preconditions.
    unsafe {
        libc::getuid()
    }
    #[cfg(windows)]
    {
        0
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Calendar time.

/// Calendar fields of a moment, as C's `struct tm` has them (`year` since 1900, `mon` 0-11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tm {
    pub sec: i32,
    pub min: i32,
    pub hour: i32,
    pub mday: i32,
    pub mon: i32,
    pub year: i32,
    pub wday: i32,
    pub yday: i32,
}

impl Tm {
    fn from_c(tm: &libc::tm) -> Tm {
        Tm {
            sec: tm.tm_sec,
            min: tm.tm_min,
            hour: tm.tm_hour,
            mday: tm.tm_mday,
            mon: tm.tm_mon,
            year: tm.tm_year,
            wday: tm.tm_wday,
            yday: tm.tm_yday,
        }
    }
}

#[cfg(windows)]
unsafe extern "C" {
    fn _mktime64(tm: *mut libc::tm) -> i64;
}

/// `t` (seconds since the epoch) split into calendar fields, in local time or UTC. `None` when the C library cannot.
pub fn broken_down(t: i64, local: bool) -> Option<Tm> {
    let secs = t as libc::time_t;
    // SAFETY: both functions fill the struct we own from a value we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    let ok = unsafe { !(if local { libc::localtime_r(&secs, &mut tm) } else { libc::gmtime_r(&secs, &mut tm) }).is_null() };
    #[cfg(windows)]
    let ok = unsafe { (if local { libc::localtime_s(&mut tm, &secs) } else { libc::gmtime_s(&mut tm, &secs) }) == 0 };
    ok.then(|| Tm::from_c(&tm))
}

/// Seconds since the epoch at local midnight starting `y-m-d` (`m` 1-12). `None` when out of range.
pub fn local_midnight(y: i32, m: i32, d: i32) -> Option<i64> {
    // SAFETY: mktime only reads and normalises the struct we own.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = m - 1;
    tm.tm_mday = d;
    tm.tm_isdst = -1;
    #[cfg(unix)]
    let t = unsafe { libc::mktime(&mut tm) } as i64;
    #[cfg(windows)]
    let t = unsafe { _mktime64(&mut tm) };
    (t != -1).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn an_app_id_is_registered_for_this_user() {
        let id = format!("eu.bmlabs.bcagents.test{}", std::process::id());
        register_app_id(&id, "BC Agents test", Some(Path::new(r"C:\x\icon.ico"))).unwrap();
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{id}");
        let out = command("reg.exe").args(["query", &key]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let _ = command("reg.exe").args(["delete", &key, "/f"]).output();
        assert!(text.contains("DisplayName") && text.contains("BC Agents test"), "{text}");
        assert!(text.contains(r"C:\x\icon.ico"), "{text}");
    }

    #[test]
    fn window_editors_open_at_the_line_and_terminal_editors_are_skipped() {
        let args = |e: &str, line| editor_command(e, "/p/a.rs", line).map(|(p, a)| (p, a.join(" ")));
        assert_eq!(args("code --wait", Some(7)), Some(("code".into(), "--wait -g /p/a.rs:7".into())));
        assert_eq!(args("/usr/local/bin/zed", Some(3)), Some(("/usr/local/bin/zed".into(), "/p/a.rs:3".into())));
        assert_eq!(args("mate", Some(2)), Some(("mate".into(), "-l 2 /p/a.rs".into())));
        assert_eq!(args("subl", None), Some(("subl".into(), "/p/a.rs".into())));
        assert_eq!(args("nvim", Some(1)), None);
        assert_eq!(args("  ", Some(1)), None);
    }

    #[test]
    fn utc_fields() {
        let tm = broken_down(86_400 + 3_661, false).unwrap();
        assert_eq!((tm.year, tm.mon, tm.mday, tm.hour, tm.min, tm.sec), (70, 0, 2, 1, 1, 1));
    }

    #[test]
    fn midnight_round_trips() {
        let t = local_midnight(2026, 3, 15).unwrap();
        let tm = broken_down(t, true).unwrap();
        assert_eq!((tm.year, tm.mon, tm.mday, tm.hour), (126, 2, 15, 0));
    }

    #[test]
    fn path_list() {
        let joined = join_paths(["a", "b"]);
        assert_eq!(split_paths(&joined).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    #[cfg(unix)]
    fn a_process_identity_is_one_exact_process() {
        let me = std::process::id();
        let identity = process_identity(me).expect("this process has an identity");
        assert_eq!(process_identity(me), Some(identity), "the same process reads the same each time");
        // SAFETY: getpgrp only reads this process's group.
        assert_eq!(identity.group as libc::pid_t, unsafe { libc::getpgrp() });
        assert!(identity.started > 0);
        assert_eq!(process_identity(u32::MAX), None);
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let other = process_identity(child.id()).unwrap();
        assert!(other.started >= identity.started);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(process_identity(other.pid), None, "a reaped process has no identity left");
    }
}

