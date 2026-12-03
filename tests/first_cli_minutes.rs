#![cfg(unix)] // drives tmux and fake sh agents
//! A newcomer's first CLI minutes (#282): starting an agent that is not installed, and `status` right after `new`.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// `bca new <agent>` with the agent's CLI not installed: it used to create the conversation, fail with "The agent
/// window was not set up … no such pane" and leave an exited entry in `bca ls`. Now it stops first, names the
/// command and how to install it, and leaves nothing behind. Real binary; PATH lacks the agent; tmux is a stub that
/// records any call, so nothing reaches a real tmux server.
#[test]
fn new_with_an_uninstalled_agent_says_how_to_install_it_and_creates_nothing() {
    let root = std::env::temp_dir().join(format!("bca-missing-agent-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, bin, project) = (root.join("home"), root.join("bin"), root.join("project"));
    for dir in [&home, &bin, &project] {
        fs::create_dir_all(dir).unwrap();
    }
    let tmux = root.join("tmux");
    fs::write(&tmux, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$BCA_HOME/../tmux-calls\"\nexit 1\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let new = |agent: &str| {
        Command::new(env!("CARGO_BIN_EXE_bca")).args(["new", agent, project.to_str().unwrap()])
            .env("BCA_HOME", &home).env("BCA_SOCKET", "isolated-missing-agent").env("BCA_TMUX", &tmux)
            .env("HOME", &root).env("PATH", &bin).env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_INSTALL_CODEX")
            .output().unwrap()
    };

    let out = new("codex");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("codex") && err.contains("npm install -g") && err.contains("@openai/codex"), "{err}");
    let out = new("no-such-agent-xyz");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("no-such-agent-xyz"), "{err}");

    // Only looked at (whether this is the app's tmux server, the PATH a running server would give), never asked to start anything.
    let calls = fs::read_to_string(root.join("tmux-calls")).unwrap_or_default();
    assert!(calls.lines().all(|l| l.contains("show-options") || l.contains("show-environment")), "{calls}");
    let left: Vec<_> = fs::read_dir(&home).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "something was written into the home: {left:?}");
    let ls = Command::new(env!("CARGO_BIN_EXE_bca")).arg("ls").env("BCA_HOME", &home).env("BCA_SOCKET", "isolated-missing-agent")
        .env("BCA_TMUX", &tmux).env("HOME", &root).env("PATH", &bin).output().unwrap();
    let listed = String::from_utf8_lossy(&ls.stdout);
    assert!(!listed.contains("codex") && !listed.contains("no-such-agent"), "{listed}");
    fs::remove_dir_all(&root).unwrap();
}

/// #282: `bca status` reads the app's home when BCA_HOME is unset, while `bca new` outside the app starts
/// conversations in the terminal workbench's (`~/.bca`). Right after `bca new` it said "No conversations in
/// BC Agents"; now the terminal's conversations follow under their own heading. HOME is a temporary folder.
#[test]
fn status_right_after_new_shows_the_terminal_workbench_s_conversation() {
    let root = std::env::temp_dir().join(format!("bca-status-terminal-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (terminal, app) = (root.join(".bca"), root.join(".bca/app"));
    fs::create_dir_all(terminal.join("agents")).unwrap();
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("settings.json"), r#"{"language":"en"}"#).unwrap();
    fs::write(terminal.join("agents/codex-project.json"), serde_json::json!({
        "name":"codex-project", "kind":"codex", "command":"codex", "cwd":"/tmp/project", "created_at":100,
        "status":"starting", "status_since":100, "window_id":null, "pane_id":null, "session_id":null, "last_message":null
    }).to_string()).unwrap();
    let tmux = root.join("tmux");
    fs::write(&tmux, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let status = |bca_home: Option<&std::path::Path>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bca"));
        cmd.arg("status").env("HOME", &root).env("BCA_TMUX", &tmux).env_remove("BCA_HOME").env_remove("BCA_SOCKET")
            .env_remove("TMUX").env_remove("TMUX_PANE");
        if let Some(home) = bca_home { cmd.env("BCA_HOME", home); }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let text = status(None);
    assert!(text.starts_with("In the terminal workbench") && text.contains("[codex-project]"), "{text}");
    assert!(!text.contains("No conversations"), "{text}");
    // A home set on purpose (an agent inside the app) answers for itself.
    let text = status(Some(&app));
    assert!(text.contains("No conversations") && !text.contains("codex-project"), "{text}");
    fs::remove_dir_all(&root).unwrap();
}

fn executable(path: &std::path::Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// What 0.4.14 launched must still launch, and what cannot start must still say so first (review of #287): relative
/// PATH entries are the project's, Qwen's `BCA_QWEN_BIN` may be a command name, StepFun needs its runtime, and an
/// npm install into the user prefix needs that prefix on PATH. tmux is a stub that fails to start anything, so a
/// launch that went ahead ends in a tmux error, not in "not found".
#[test]
fn the_preflight_follows_what_the_launch_would_run() {
    let root = std::env::temp_dir().join(format!("bca-preflight-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, bin, project) = (root.join("home"), root.join("bin"), root.join("project"));
    fs::create_dir_all(&home).unwrap();
    executable(&project.join("bin/review-agent"), "#!/bin/sh\n");
    executable(&bin.join("qwen-private"), "#!/bin/sh\n");
    executable(&bin.join("node"), "#!/bin/sh\n");
    executable(&bin.join("npm"), "#!/bin/sh\n");
    let tmux = root.join("tmux");
    executable(&tmux, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$BCA_HOME/../tmux-calls\"\nexit 1\n");
    let new = |agent: &str, path: &str, extra: &[(&str, &str)]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bca"));
        cmd.args(["new", agent, project.to_str().unwrap()])
            .env("BCA_HOME", &home).env("BCA_SOCKET", "isolated-preflight").env("BCA_TMUX", &tmux)
            .env("HOME", &root).env("PATH", path).env_remove("TMUX").env_remove("TMUX_PANE")
            .env_remove("BCA_QWEN_BIN").env_remove("BCA_INSTALL_CODEX").env_remove("NPM_CONFIG_PREFIX").env_remove("npm_config_prefix");
        for (k, v) in extra { cmd.env(k, v); }
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "the stub tmux starts nothing");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    // Past the preflight, the launch takes the start lock and looks at the server's panes.
    let started = || fs::read_to_string(root.join("tmux-calls")).unwrap_or_default().lines().any(|l| !l.contains("show-"));
    let bin_path = bin.to_str().unwrap();

    let err = new("review-agent", "bin", &[]);
    assert!(!err.contains("was not found") && started(), "a relative PATH entry is the project's: {err}");
    let _ = fs::remove_file(root.join("tmux-calls"));
    let err = new("qwen", bin_path, &[("BCA_QWEN_BIN", "qwen-private")]);
    assert!(!err.contains("was not found") && started(), "BCA_QWEN_BIN as a command name: {err}");
    let _ = fs::remove_file(root.join("tmux-calls"));

    // An explicit override wins outright: missing, it is not replaced by the plain `qwen` the launcher would not run.
    executable(&bin.join("qwen"), "#!/bin/sh\n");
    let err = new("qwen", bin_path, &[("BCA_QWEN_BIN", "qwen-gone")]);
    assert!(err.contains("qwen-gone") && err.contains("o conversation was started"), "{err}");
    assert!(!started(), "a missing BCA_QWEN_BIN started something");

    let err = new("stepfun", bin_path, &[("BCA_STEPFUN_RUNTIME", root.join("no-runtime/cli.js").to_str().unwrap())]);
    assert!(err.contains("StepFun") && err.contains("integrations/stepfun/README.md") && err.contains("o conversation was started"), "{err}");
    assert!(!started(), "StepFun without its runtime started something");
    let err = new("codex", bin_path, &[("NPM_CONFIG_PREFIX", "/usr/bca-no-such-prefix")]);
    assert!(err.contains("npm install -g --prefix ~/.npm-global @openai/codex"), "{err}");
    assert!(err.contains("export PATH=\"$HOME/.npm-global/bin:$PATH\""), "the user prefix's bin goes on PATH: {err}");
    assert!(!started());
    let left: Vec<_> = fs::read_dir(home.join("agents")).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name())
        .filter(|n| !n.to_string_lossy().starts_with('.')).collect()).unwrap_or_default();
    assert!(left.is_empty(), "a record was left behind: {left:?}");
    fs::remove_dir_all(&root).unwrap();
}

/// The terminal workbench's list is extra: a stuck one never holds back the app's, and one that cannot be read is
/// said so (exit 0, as when the app part works), never shown as "No conversations in BC Agents" alone.
#[test]
fn status_bounds_and_names_an_unavailable_terminal_list() {
    let root = std::env::temp_dir().join(format!("bca-status-bounded-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (terminal, app) = (root.join(".bca"), root.join(".bca/app"));
    fs::create_dir_all(terminal.join("agents")).unwrap();
    fs::create_dir_all(app.join("agents")).unwrap();
    fs::write(app.join("settings.json"), r#"{"language":"en"}"#).unwrap();
    let record = |name: &str, pane: Option<&str>| serde_json::json!({
        "name":name, "kind":"codex", "command":"codex", "cwd":"/tmp/project", "created_at":100,
        "status":"idle", "status_since":100, "window_id":pane.map(|_| "@1"), "pane_id":pane, "session_id":null, "last_message":null
    }).to_string();
    fs::write(app.join("agents/codex-app.json"), record("codex-app", None)).unwrap();
    // The terminal's server answers only after 20 s; the app's at once.
    fs::write(terminal.join("agents/codex-term.json"), record("codex-term", Some("%9"))).unwrap();
    let tmux = root.join("tmux");
    executable(&tmux, "#!/bin/sh\ncase \" $* \" in *\" -L bca \"*) sleep 20 ;; esac\nexit 1\n");
    let status = || {
        let started = std::time::Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_bca")).arg("status").env("HOME", &root).env("BCA_TMUX", &tmux)
            .env_remove("BCA_HOME").env_remove("BCA_SOCKET").env_remove("TMUX").env_remove("TMUX_PANE").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        (String::from_utf8(out.stdout).unwrap(), started.elapsed())
    };
    let (text, took) = status();
    assert!(took < std::time::Duration::from_secs(5), "status waited {took:?} for the terminal workbench");
    assert!(text.contains("[codex-app]") && text.contains("could not be listed") && !text.contains("codex-term"), "{text}");

    fs::remove_dir_all(app.join("agents")).unwrap();
    fs::write(terminal.join("agents/codex-term.json"), "{not json").unwrap();
    let (text, _) = status();
    assert!(text.contains("In the terminal workbench") && text.contains("could not be read"), "{text}");

    // A records folder that cannot be read is said so; a missing one is simply empty.
    fs::set_permissions(terminal.join("agents"), fs::Permissions::from_mode(0o000)).unwrap();
    let (text, _) = status();
    fs::set_permissions(terminal.join("agents"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(text.starts_with("In the terminal workbench") && text.contains("could not be listed"), "{text}");
    assert!(!text.contains("No conversations"), "an unread list is not \"no conversations\": {text}");
    fs::remove_dir_all(terminal.join("agents")).unwrap();
    let (text, _) = status();
    // The Mac's own memory line follows when its memory is tight, which depends on the machine running the test.
    assert_eq!(text.split("\n\nMac memory").next().unwrap().trim(), "No conversations in BC Agents.");
    fs::remove_dir_all(&root).unwrap();
}

/// The pane runs with the PATH `bca new` checked, not whatever an older tmux server was started with: a command
/// only on the server's PATH is refused, and a new pane gets the caller's PATH. Real tmux on a private socket.
#[test]
fn the_pane_gets_the_path_that_was_checked() {
    let root = std::env::temp_dir().join(format!("bca-pane-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, project, old_bin, new_bin) = (root.join("home"), root.join("project"), root.join("old-bin"), root.join("new-bin"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&project).unwrap();
    let seen = root.join("seen");
    let agent = format!("#!/bin/sh\nprintf '%s\\n' \"$PATH\" > '{}/'\"$(basename \"$0\")\"\nexec sleep 30\n", seen.display());
    fs::create_dir_all(&seen).unwrap();
    executable(&old_bin.join("old-agent"), &agent);
    executable(&new_bin.join("new-agent"), &agent);
    let socket = format!("bca-pane-path-{}", std::process::id());
    let new = |name: &str, bin: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_bca")).args(["new", name, project.to_str().unwrap()])
            .env("BCA_HOME", &home).env("BCA_SOCKET", &socket).env("HOME", &root)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("SHELL", "/bin/sh")
            .env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_TMUX").output().unwrap()
    };
    let wait_for = |file: &std::path::Path| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !file.exists() {
            assert!(std::time::Instant::now() < end, "{} never ran", file.display());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        fs::read_to_string(file).unwrap()
    };
    let run = || -> Result<(), String> {
        // The server starts with old-bin on its PATH.
        let out = new("old-agent", &old_bin);
        if !out.status.success() { return Err(format!("first new: {}", String::from_utf8_lossy(&out.stderr))); }
        wait_for(&seen.join("old-agent"));
        // From a shell without old-bin, old-agent is not there for the new pane: refused before anything is made.
        let out = new("old-agent", &new_bin);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.success() || !err.contains("old-agent") || !err.contains("o conversation was started") {
            return Err(format!("only on the server's PATH, yet: {err}"));
        }
        // A command on the caller's PATH runs with exactly that PATH.
        let out = new("new-agent", &new_bin);
        if !out.status.success() { return Err(format!("new-agent: {}", String::from_utf8_lossy(&out.stderr))); }
        let path = wait_for(&seen.join("new-agent"));
        if !path.starts_with(&format!("{}:", new_bin.display())) || path.contains("old-bin") {
            return Err(format!("the pane's PATH was {path}"));
        }
        Ok(())
    };
    let result = run();
    let records = fs::read_dir(home.join("agents")).map(|d| d.filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("old-agent")).count()).unwrap_or(0);
    let _ = Command::new(bca::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
    fs::remove_dir_all(&root).unwrap();
    result.unwrap();
    assert_eq!(records, 1, "only the first old-agent has a record");
}

/// A relative `BCA_STEPFUN_RUNTIME` is the project's, as the pane starts there: checked and passed on as that one
/// absolute path. Only in the project: launched with it. Only where `bca new` was typed: refused, no record.
/// Real tmux on a private socket; `node` is a stand-in that records what it was given.
#[test]
fn a_relative_runtime_override_is_the_project_s() {
    let root = std::env::temp_dir().join(format!("bca-relative-runtime-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, project, caller, bin) = (root.join("home"), root.join("project"), root.join("caller"), root.join("bin"));
    for dir in [&home, &project, &caller] {
        fs::create_dir_all(dir).unwrap();
    }
    let given = root.join("node-was-given");
    executable(&bin.join("node"), &format!("#!/bin/sh\nprintf '%s\\n' \"$1\" > '{}'\nexec sleep 30\n", given.display()));
    fs::write(project.join("runtime.js"), "").unwrap();
    let socket = format!("bca-relative-runtime-{}", std::process::id());
    let new = |target: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_bca")).args(["new", "stepfun", target.to_str().unwrap()]).current_dir(&caller)
            .env("BCA_HOME", &home).env("BCA_SOCKET", &socket).env("HOME", &root).env("SHELL", "/bin/sh")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("BCA_STEPFUN_RUNTIME", "runtime.js").env("STEP_API_KEY", "test-only")
            .env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_TMUX").output().unwrap()
    };
    let run = || -> Result<(), String> {
        let out = new(&project);
        if !out.status.success() { return Err(format!("only in the project, refused: {}", String::from_utf8_lossy(&out.stderr))); }
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !given.exists() {
            if std::time::Instant::now() > end { return Err("node never ran".into()); }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let runtime = fs::read_to_string(&given).unwrap();
        if runtime.trim() != project.canonicalize().unwrap().join("runtime.js").to_string_lossy() { return Err(format!("node was given {runtime}")); }
        // Only in the folder `bca new` runs from: the pane, in the project, would not find it.
        fs::rename(project.join("runtime.js"), caller.join("runtime.js")).unwrap();
        let other = root.join("other-project");
        fs::create_dir_all(&other).unwrap();
        let out = new(&other);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.success() || !err.contains("StepFun") { return Err(format!("only in the caller's folder, yet: {err}")); }
        Ok(())
    };
    let result = run();
    let records = fs::read_dir(home.join("agents")).map(|d| d.filter_map(|e| e.ok()).filter(|e| !e.file_name().to_string_lossy().starts_with('.')).count()).unwrap_or(0);
    let _ = Command::new(bca::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
    fs::remove_dir_all(&root).unwrap();
    result.unwrap();
    assert_eq!(records, 1, "only the launched StepFun has a record");
}

/// An empty PATH entry is the current folder, which for the pane is the project: `PATH=''` (one empty entry) and
/// `PATH=:/usr/bin:/bin` both start an agent that sits in the project. BC Agents' own Node folders are appended without
/// losing that entry (review of #293). Real tmux on a private socket.
#[test]
fn an_empty_path_entry_still_finds_the_projects_own_agent() {
    let root = std::env::temp_dir().join(format!("bca-empty-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let ran = root.join("ran");
    fs::create_dir_all(&ran).unwrap();
    // Each case has its own project; the agent marks which one it ran in (no PATH needed for that).
    for case in ["leading", "empty"] {
        executable(&root.join(case).join("local-agent"), &format!("#!/bin/sh\n: > '{}/'\"${{PWD##*/}}\"\nexec /bin/sleep 30\n", ran.display()));
    }
    let socket = format!("bca-empty-path-{}", std::process::id());
    let new = |path: &str, case: &str| {
        Command::new(env!("CARGO_BIN_EXE_bca")).args(["new", "local-agent", root.join(case).to_str().unwrap()])
            .env("BCA_HOME", &home).env("BCA_SOCKET", &socket).env("HOME", &root).env("SHELL", "/bin/sh")
            .env("PATH", path)
            .env_remove("TMUX").env_remove("TMUX_PANE").env_remove("BCA_TMUX").output().unwrap()
    };
    let run = || -> Result<(), String> {
        for (path, case) in [(":/usr/bin:/bin", "leading"), ("", "empty")] {
            let out = new(path, case);
            if !out.status.success() {
                return Err(format!("PATH={path:?}: {}", String::from_utf8_lossy(&out.stderr)));
            }
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !ran.join(case).exists() {
                if std::time::Instant::now() > end { return Err(format!("PATH={path:?}: local-agent never ran")); }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        Ok(())
    };
    let result = run();
    let _ = Command::new(bca::tmux::find_tmux_bin()).args(["-L", &socket, "kill-server"]).output();
    fs::remove_dir_all(&root).unwrap();
    result.unwrap();
}
