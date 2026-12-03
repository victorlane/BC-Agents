//! The tmux menus the sidebar pops up (`display-menu`): new agent, the agent context menu, and recent folders.

use crate::agent::{Res, bca_home};
use crate::launch::{sh_quote, tmux_dq};
use crate::tmux::new_prompt_template;

pub const RECENT_MAX: usize = 6;

/// One menu row. An empty name is a separator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub name: String,
    pub key: String,
    pub command: String,
}

/// Whether a folder can go in a menu: `'` `"` `$` `;` break the command's quoting, and tmux reads `#` `\` and line
/// breaks as formats or escapes, so folders with any of them are left out.
pub fn menu_safe(dir: &str) -> bool {
    !dir.is_empty() && !dir.contains(['\'', '"', '$', ';', '#', '\\', '\n'])
}

/// Moves the folder to the front, without duplicates, keeping at most `RECENT_MAX`.
pub fn push_recent(list: &[String], dir: &str) -> Vec<String> {
    std::iter::once(dir.to_string()).chain(list.iter().filter(|d| *d != dir).cloned()).take(RECENT_MAX).collect()
}

fn recent_path() -> std::path::PathBuf {
    bca_home().join("recent.json")
}

/// Empty when the file does not exist; malformed contents are an error, and the caller decides how to report it.
pub fn load_recent() -> Res<Vec<String>> {
    let path = recent_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is malformed: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

/// Called after `bca new` succeeds. Read, change and write happen under the lock in recent.json's folder, so two
/// conversations opened at once do not lose each other's entry; the write is atomic, so no reader sees half a file.
pub fn record_recent(dir: &str) -> Res<()> {
    let path = recent_path();
    let home = bca_home();
    std::fs::create_dir_all(&home).map_err(|e| format!("Creating {} failed: {e}", home.display()))?;
    let _lock = crate::agent::lock_in(&home)?;
    let list = push_recent(&load_recent().unwrap_or_default(), dir);
    let text = serde_json::to_string_pretty(&list).map_err(|e| format!("Could not serialize: {e}"))?;
    crate::app_session::write_atomic(&path, &text).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

fn base_name(dir: &str) -> &str {
    dir.rsplit('/').find(|p| !p.is_empty()).unwrap_or(dir)
}

/// display-menu expands the command as a format once first, so `#` is written `##` and tmux gets it unchanged.
fn item(name: String, key: &str, command: String) -> MenuItem {
    MenuItem { name, key: key.to_string(), command: no_format(&command) }
}

fn no_format(s: &str) -> String {
    s.replace('#', "##")
}

/// run-shell also expands the command as a format once, so `#` is written `##` here too.
fn run_shell(shell_command: &str) -> String {
    format!("run-shell {}", tmux_dq(&no_format(shell_command)))
}

fn new_in(bca: &str, kind: &str, dir: &str) -> String {
    run_shell(&format!("{} new {kind} {} --focus", sh_quote(bca), sh_quote(dir)))
}

/// The new-agent menu: Claude and Codex in the current folder, Claude in other recent folders, then "Other folder…".
pub fn new_menu(bca: &str, base_dir: &str, recent: &[String]) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if menu_safe(base_dir) {
        let name = base_name(base_dir);
        items.push(item(format!("Claude · {name}"), "c", new_in(bca, "claude", base_dir)));
        items.push(item(format!("Codex · {name}"), "x", new_in(bca, "codex", base_dir)));
    }
    let others = recent.iter().filter(|d| d.as_str() != base_dir && menu_safe(d));
    for (n, dir) in others.enumerate() {
        items.push(item(format!("Claude · {}", base_name(dir)), &(n + 1).to_string(), new_in(bca, "claude", dir)));
    }
    let initial = if menu_safe(base_dir) { base_dir } else { "" };
    let prompt = format!(
        "command-prompt -p {} -I {} {}",
        tmux_dq("agent:,folder:"),
        tmux_dq(&format!("claude,{initial}")),
        tmux_dq(&new_prompt_template(bca))
    );
    items.push(item("Other folder…".to_string(), "o", prompt));
    items
}

/// An agent's context menu. Resume is shown only for an exited one.
/// `page` is the sidebar's page (window id) when the menu opened: an item run through run-shell has no reliable
/// current page (in practice it lands on the home page), so the page is written into the command.
pub fn agent_menu(bca: &str, name: &str, exited: bool, page: &str) -> Vec<MenuItem> {
    // Name and page come from the record file and tmux, so they are quoted; an empty page is left out and
    // `bca act` asks for the current page itself, as before
    let page = if page.is_empty() { String::new() } else { format!(" {}", sh_quote(page)) };
    let act = |action: &str| run_shell(&format!("{} act {action} {}{page}", sh_quote(bca), sh_quote(name)));
    let mut items = vec![
        item("Jump to".to_string(), "j", act("jump")),
        item("Split right".to_string(), "v", act("right")),
        item("Split below".to_string(), "b", act("below")),
        item("Own page".to_string(), "u", act("own")),
        item("Even out".to_string(), "=", act("even")),
        item("Open in Finder".to_string(), "o", act("finder")),
    ];
    if exited {
        items.push(item("Resume session".to_string(), "R", act("resume")));
    }
    items.push(item(String::new(), "", String::new()));
    items.push(item("Close".to_string(), "X", act("close")));
    items
}

/// The full `tmux display-menu` arguments. `x` and `y` are terminal coordinates, or tmux position words like `P`
/// and `C`.
pub fn menu_args(title: &str, x: &str, y: &str, target_pane: &str, items: &[MenuItem]) -> Vec<String> {
    let head = ["display-menu", "-T", title, "-x", x, "-y", y, "-t", target_pane];
    // An empty name is a separator; tmux reads no key or command after it
    let rows = items.iter().flat_map(|i| if i.name.is_empty() { vec![String::new()] } else { vec![i.name.clone(), i.key.clone(), i.command.clone()] });
    head.iter().map(|s| s.to_string()).chain(rows).collect()
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;

    fn dirs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn names(items: &[MenuItem]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn dangerous_directories_are_not_menu_safe() {
        for bad in ["/x/it's", "/x/a\"b", "/x/$HOME", "/x/a;b", "/x/#{x}", "/x/a\\b", "/x/a\nb", ""] {
            assert!(!menu_safe(bad), "{bad:?}");
        }
        for good in ["/x/中文 目录", "/Users/e/proj-1.2_x", "/a b/c(d)"] {
            assert!(menu_safe(good), "{good:?}");
        }
    }

    #[test]
    fn recent_moves_to_front_and_dedupes() {
        assert_eq!(push_recent(&dirs(&["/a", "/b", "/c"]), "/b"), dirs(&["/b", "/a", "/c"]));
        assert_eq!(push_recent(&[], "/a"), dirs(&["/a"]));
    }

    #[test]
    fn recent_is_capped_at_six() {
        let mut list = Vec::new();
        for i in 1..=8 {
            list = push_recent(&list, &format!("/d{i}"));
        }
        assert_eq!(list, dirs(&["/d8", "/d7", "/d6", "/d5", "/d4", "/d3"]));
    }

    #[test]
    fn new_menu_lists_base_then_recent_then_other() {
        let recent = dirs(&["/w/proj", "/w/other", "/w/third"]);
        let items = new_menu("/p/bca", "/w/proj", &recent);
        assert_eq!(
            names(&items),
            ["Claude · proj", "Codex · proj", "Claude · other", "Claude · third", "Other folder…"]
        );
        assert_eq!(items[0].command, "run-shell \"'/p/bca' new claude '/w/proj' --focus\"");
        assert_eq!(items[1].command, "run-shell \"'/p/bca' new codex '/w/proj' --focus\"");
        assert_eq!(items[2].command, "run-shell \"'/p/bca' new claude '/w/other' --focus\"");
    }

    #[test]
    fn new_menu_keeps_chinese_and_space_but_drops_dangerous() {
        let recent = dirs(&["/w/中文 目录", "/w/it's", "/w/a$b", "/w/a;b", "/w/q\"r", "/w/ok"]);
        let items = new_menu("/p/bca", "/w/base", &recent);
        assert_eq!(
            names(&items),
            ["Claude · base", "Codex · base", "Claude · 中文 目录", "Claude · ok", "Other folder…"]
        );
        assert_eq!(items[2].command, "run-shell \"'/p/bca' new claude '/w/中文 目录' --focus\"");
    }

    #[test]
    fn new_menu_with_dangerous_base_has_no_base_rows() {
        let items = new_menu("/p/bca", "/w/it's", &dirs(&["/w/ok"]));
        assert_eq!(names(&items), ["Claude · ok", "Other folder…"]);
        // The prompt's initial folder leaves out a dangerous path too
        assert!(items.last().unwrap().command.contains("-I \"claude,\""));
    }

    #[test]
    fn other_directory_row_opens_the_v1_prompt() {
        let items = new_menu("/p/bca", "/w/proj", &[]);
        let last = items.last().unwrap();
        assert_eq!(last.name, "Other folder…");
        assert_eq!(
            last.command,
            "command-prompt -p \"agent:,folder:\" -I \"claude,/w/proj\" \"set -g @bca_new_agent \\\"%1%\\\" ; set -g @bca_new_dir \\\"%2%\\\" ; run-shell \\\"'/p/bca' new ##{q:@bca_new_agent} ##{q:@bca_new_dir} --focus\\\"\""
        );
    }

    #[test]
    fn agent_menu_items_and_actions() {
        let running = agent_menu("/p/bca", "claude-a", false, "@7");
        assert_eq!(
            names(&running),
            ["Jump to", "Split right", "Split below", "Own page", "Even out", "Open in Finder", "", "Close"]
        );
        assert_eq!(running[0].command, "run-shell \"'/p/bca' act jump 'claude-a' '@7'\"");
        assert_eq!(running[1].command, "run-shell \"'/p/bca' act right 'claude-a' '@7'\"");
        assert_eq!(running[2].command, "run-shell \"'/p/bca' act below 'claude-a' '@7'\"");
        assert_eq!(running[3].command, "run-shell \"'/p/bca' act own 'claude-a' '@7'\"");
        assert_eq!(running[4].command, "run-shell \"'/p/bca' act even 'claude-a' '@7'\"");
        assert_eq!(running[5].command, "run-shell \"'/p/bca' act finder 'claude-a' '@7'\"");
        assert_eq!(running.last().unwrap().command, "run-shell \"'/p/bca' act close 'claude-a' '@7'\"");
    }

    #[test]
    fn resume_only_shown_for_exited() {
        let exited = agent_menu("/p/bca", "claude-a", true, "@7");
        assert!(names(&exited).contains(&"Resume session"));
        let item = exited.iter().find(|i| i.name == "Resume session").unwrap();
        assert_eq!(item.command, "run-shell \"'/p/bca' act resume 'claude-a' '@7'\"");
        assert!(!names(&agent_menu("/p/bca", "claude-a", false, "@7")).contains(&"Resume session"));
    }

    #[test]
    fn agent_menu_quotes_name_and_page() {
        // Name and page come from the record file: with quotes, `$`, `;` or spaces each is still one argument, and `#`
        // must survive both the display-menu and the run-shell format expansion
        let items = agent_menu("/p/bca", "a'b \"c\" $x; #{d}", false, "@1; #(e)");
        assert_eq!(
            items[0].command,
            r#"run-shell "'/p/bca' act jump 'a'\\''b \"c\" \$x; ####{d}' '@1; ####(e)'""#
        );
        // Without a page none is passed, and `bca act` asks for the current page itself
        assert_eq!(agent_menu("/p/bca", "claude-a", false, "")[0].command, "run-shell \"'/p/bca' act jump 'claude-a'\"");
    }

    #[test]
    fn menu_args_shape() {
        let items = vec![MenuItem { name: "A".into(), key: "a".into(), command: "run-shell \"x\"".into() }];
        let args = menu_args("New agent", "5", "7", "%3", &items);
        assert_eq!(args, ["display-menu", "-T", "New agent", "-x", "5", "-y", "7", "-t", "%3", "A", "a", "run-shell \"x\""]);
    }

    #[test]
    fn separator_is_a_single_empty_argument() {
        // tmux takes an empty name as a separator and reads no key or command after it
        let items = vec![
            MenuItem { name: "A".into(), key: "a".into(), command: "c1".into() },
            MenuItem { name: String::new(), key: String::new(), command: String::new() },
            MenuItem { name: "B".into(), key: "b".into(), command: "c2".into() },
        ];
        let args = menu_args("t", "0", "0", "%1", &items);
        assert_eq!(args[9..], ["A", "a", "c1", "", "B", "b", "c2"]);
    }
}
