//! The Project Manager: the resident Claude pinned at the top of the sidebar. It opens in its own folder
//! (`<home>/pm`), whose CLAUDE.md (AGENTS.md for Codex and Kimi) holds its duties and its two commands
//! (`bca status`, `bca tell`), so it still knows them after a reopen, a resume or /clear.

use bca::platform::Canonical;
use crate::config::Config;
use std::path::Path;

pub const TASK_NAME: &str = "Project Manager";

fn brief(bca: &str) -> String {
    let bca = bca::launch::sh_word(bca);
    format!(
        "# You are the user's project manager

You live in BC Agents. The user runs many agent conversations at once (Claude, Codex, CodeBuddy, Kimi); you keep track of the whole picture for them, answer \"how is it going\", \"what is waiting for me\" and \"how far along is X\", and pass a message to a conversation when asked. Be plain and lead with the answer.

## The overview

- Before answering, run `{bca} status`. It lists every conversation by state (waiting for approval, waiting for a reply, working, starting, idle, ended): display name, task, vendor, time in that state, the internal name in square brackets, and the last line.
- To see how far a conversation has got: `{bca} status --json` has each conversation's working directory (cwd); read the HANDOFF.md, CHANGELOG.md or recent git log there.
- Report first what needs the user now (waiting for approval or a reply), one sentence each on what it is and where it is stuck; then what is working; idle and ended ones only when asked. Use display names, not internal names.

## Passing messages

- Only send when the user explicitly asks you to: `{bca} tell <conversation> --from \"Project Manager\" <message>`. The internal name in square brackets is the safest <conversation>.
- Before sending, confirm the recipient and the exact wording; if they say \"just send it\", no need to confirm.
- Messages only go to conversations that are stopped (waiting for a reply, idle). One that is working or waiting for approval refuses; tell the user to send later, do not work around it.

## Operating windows on this Mac

- To look at or operate a window on this Mac, first read `{bca} computer guide` and follow its rules on choosing targets, reading back, recovering from errors and permissions.
- To read or operate a web page, first read `{bca} browser guide`; prefer DOM snapshots and element references, keep sessions isolated and check the result.

## Do not

- Do not end, start or change other conversations, and do not approve anything on the user's behalf.
- Do not change any project's code or files unless the user explicitly asks you to.
"
    )
}

/// What the user is told when no `bca` CLI can be run at all (sidebar notice, and why the Project Manager does not start).
pub const NO_CLI: &str = "The bca command line was not found: conversation status will not update, there will be no alerts, and the Project Manager cannot open. Drag BC Agents.app from the package into Applications again (the app carries its own command line), then reopen BC Agents.";

/// The Project Manager starts only with a `bca` it can run: its instructions begin with `bca status`.
pub fn require_cli(cfg: &Config) -> Result<(), String> {
    if bca::clis::bca_usable(&cfg.bca_bin) { Ok(()) } else { Err(NO_CLI.into()) }
}

/// The folder exists and its instructions are current (rewritten when the text or the `bca` path changed).
/// Returns the folder as tasks store it (canonical).
pub fn ensure_dir(cfg: &Config) -> Result<String, String> {
    ensure_role_dir(cfg, "pm", &brief(&cfg.bca_bin))
}

/// BC Agents' own text as of the last start, kept beside the instructions so an edited file can be told apart.
const SHIPPED: &str = ".bca-default";

/// A pinned role's own folder `<home>/<folder>` with its instructions (CLAUDE.md for Claude, AGENTS.md for Codex
/// and Kimi). Shared by the Project Manager and Daily Analysis rows. A file the user has edited is theirs and stays as it is;
/// one that is missing, or still what BC Agents last wrote, follows the current text.
pub fn ensure_role_dir(cfg: &Config, folder: &str, text: &str) -> Result<String, String> {
    let dir = cfg.home.join(folder);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {} failed: {e}", dir.display()))?;
    let shipped = std::fs::read_to_string(dir.join(SHIPPED)).ok();
    for name in ["CLAUDE.md", "AGENTS.md"] {
        let path = dir.join(name);
        let current = std::fs::read_to_string(&path).ok();
        if current.is_none() || current == shipped {
            write_if_changed(&path, text)?;
        }
    }
    write_if_changed(&dir.join(SHIPPED), text)?;
    let real = dir.canonical().map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(real.to_string_lossy().into_owned())
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    std::fs::write(path, text).map_err(|e| format!("write {} failed: {e}", path.display()))
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;

    #[test]
    fn brief_names_the_installed_bca_for_both_commands() {
        let b = brief("/Users/e/.cargo/bin/bca");
        assert!(b.contains("`/Users/e/.cargo/bin/bca status`"));
        assert!(b.contains("`/Users/e/.cargo/bin/bca tell <conversation> --from \"Project Manager\""));
    }
    #[test]
    fn brief_exposes_computer_guide_without_replacing_existing_duties() {
        let b = brief("/Users/e/.cargo/bin/bca");
        assert!(b.contains("/Users/e/.cargo/bin/bca computer guide"));
        assert!(!b.contains(" waimai"));
        assert!(b.contains("/Users/e/.cargo/bin/bca status"));
    }

    #[test]
    fn a_path_with_spaces_is_quoted_so_the_commands_still_run() {
        assert!(brief("/Users/e/My Apps/BC Agents.app/Contents/Resources/bin/bca").contains("`'/Users/e/My Apps/BC Agents.app/Contents/Resources/bin/bca' status`"));
    }

    #[test]
    fn the_project_manager_starts_only_with_a_bca_cli_that_runs() {
        use std::os::unix::fs::PermissionsExt;
        let mut cfg = role_home("gate");
        cfg.bca_bin = cfg.home.join("bin/bca").to_string_lossy().into_owned();
        assert_eq!(require_cli(&cfg), Err(NO_CLI.to_string()));
        assert!(NO_CLI.contains("Project Manager") && NO_CLI.contains("conversation status") && NO_CLI.contains("alerts"));
        std::fs::create_dir_all(cfg.home.join("bin")).unwrap();
        std::fs::write(&cfg.bca_bin, "#!/bin/sh\n").unwrap();
        assert!(require_cli(&cfg).is_err(), "not executable yet");
        std::fs::set_permissions(&cfg.bca_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(require_cli(&cfg), Ok(()));
        std::fs::remove_dir_all(&cfg.home).unwrap();
    }

    fn role_home(tag: &str) -> Config {
        let home = std::env::temp_dir().join(format!("bca-role-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Config { home, socket: "s".into(), bca_bin: "bca".into(), user_statusline: None }
    }

    #[test]
    fn instructions_the_user_edited_survive_a_restart_and_a_new_default() {
        let cfg = role_home("edited");
        let dir = ensure_role_dir(&cfg, "pm", "first default").unwrap();
        let claude = Path::new(&dir).join("CLAUDE.md");
        std::fs::write(&claude, "my own duties").unwrap();
        ensure_role_dir(&cfg, "pm", "first default").unwrap();
        ensure_role_dir(&cfg, "pm", "second default").unwrap();
        assert_eq!(std::fs::read_to_string(&claude).unwrap(), "my own duties");
        // The one left alone keeps following BC Agents.
        assert_eq!(std::fs::read_to_string(Path::new(&dir).join("AGENTS.md")).unwrap(), "second default");
        std::fs::remove_dir_all(&cfg.home).unwrap();
    }

    #[test]
    fn instructions_from_before_bca_kept_track_are_treated_as_the_users() {
        let cfg = role_home("legacy");
        let dir = cfg.home.join("pm");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "written by an older build or by hand").unwrap();
        ensure_role_dir(&cfg, "pm", "current default").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("CLAUDE.md")).unwrap(), "written by an older build or by hand");
        assert_eq!(std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(), "current default");
        std::fs::remove_dir_all(&cfg.home).unwrap();
    }
}
