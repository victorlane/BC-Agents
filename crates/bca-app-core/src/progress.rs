//! The Progress page's reading of its sources (the Tauri app's `progress.ts`): each task's Goal / Focus / Checklist / Notes file
//! (`taskgoals.rs`), GOALS.md checklists in project folders, the Workspace to-do table and WorkBuddy's task lists
//! (`goals.rs`). Plain functions over the texts and rows; the native page draws what they return.

use crate::agents::AgentView;
use crate::goals::{Goals, TodoRow};
use crate::workbuddy::{WbSession, WbTask};

/// The template a task's file starts from.
pub const GOAL_TEMPLATE: &str = "# Goal\n\n\n# Focus\n\n\n# Checklist\n\n\n# Notes\n\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalItem {
    pub done: bool,
    pub text: String,
    /// Task files only: the conversation this line was given to (` @name` at its end).
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalList {
    pub title: String,
    pub items: Vec<GoalItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedTaskGoal {
    /// What done looks like.
    pub end: String,
    /// The one thing to push now.
    pub focus: String,
    pub items: Vec<GoalItem>,
    /// What the task's conversations wrote down for each other. Oldest first.
    pub notes: Vec<String>,
}

impl ParsedTaskGoal {
    /// The file says something beyond its empty headings.
    pub fn written(&self) -> bool {
        !self.end.is_empty() || !self.focus.is_empty() || !self.items.is_empty() || !self.notes.is_empty()
    }
}

/// The step a row marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Doing,
    Next,
    StoppedHere,
    Blocked,
}

impl Tag {
    pub fn label(self) -> &'static str {
        match self {
            Tag::Doing => "In progress",
            Tag::Next => "Next",
            Tag::StoppedHere => "Stopped here",
            Tag::Blocked => "Blocked",
        }
    }
}

/// A checklist row as the page draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub done: bool,
    pub text: String,
    pub owner: Option<String>,
    pub tag: Option<Tag>,
}

/// `- [ ] text` / `* [x] text` (indented or not): done and the text.
fn item(line: &str) -> Option<(bool, &str)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let rest = line.trim_start();
    let rest = rest.strip_prefix(['-', '*', '+'])?.strip_prefix(" [")?;
    let mut chars = rest.chars();
    let mark = chars.next()?;
    if !matches!(mark, ' ' | 'x' | 'X') {
        return None;
    }
    let rest = chars.as_str().strip_prefix(']')?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let text = rest.trim_start();
    (!text.is_empty()).then_some((mark != ' ', text))
}

fn is_item(line: &str) -> bool {
    item(line).is_some()
}

fn heading(line: &str) -> Option<&str> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let rest = line.strip_prefix('#')?.trim_start_matches('#').trim();
    (!rest.is_empty()).then_some(rest)
}

/// The section a task file's heading names. Files written before the headings were English say 终点／重点／清单／记录;
/// they read the same.
fn section(heading: &str) -> &str {
    match heading {
        "终点" => "Goal",
        "重点" => "Focus",
        "清单" => "Checklist",
        "记录" => "Notes",
        other => other,
    }
}

/// A goal as a short summary for a card: its whitespace folded to single spaces, cut after the last whole sentence
/// that fits in `max` characters, else at the last word that fits, with an ellipsis when anything was left out.
pub fn summary(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let head: String = flat.chars().take(max).collect();
    let sentence = head.rfind(['.', '!', '?']).filter(|&i| i >= max / 2).map(|i| head[..=i].to_string());
    sentence.unwrap_or_else(|| {
        let cut = head.rfind(' ').filter(|&i| i >= max / 2).unwrap_or(head.len());
        format!("{}…", head[..cut].trim_end_matches([',', ';', ':', ' ']))
    })
}

/// The folder's last component (both separators), as the sidebar names a project.
pub fn project_name(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_string()
}

/// Title from the first `# ` heading (else the folder name); items from checkbox lines anywhere.
pub fn parse_goals(text: &str, dir: &str) -> GoalList {
    let title = text
        .split('\n')
        .find_map(|l| l.strip_prefix("# ").map(|t| t.trim().to_string()))
        .unwrap_or_else(|| project_name(dir));
    let items = text
        .split('\n')
        .filter_map(item)
        .map(|(done, t)| GoalItem { done, text: t.replace("**", "").replace('`', "").trim().to_string(), owner: None })
        .collect();
    GoalList { title, items }
}

/// ` @name` at the end of a checklist line: the line without it and the name.
fn split_owner(text: &str) -> Option<(&str, &str)> {
    let at = text.rfind('@')?;
    let name = &text[at + 1..];
    let before = &text[..at];
    if name.is_empty() || name.contains(char::is_whitespace) || !before.ends_with(char::is_whitespace) {
        return None;
    }
    let rest = before.trim();
    (!rest.is_empty()).then_some((rest, name))
}

/// Text under `# Goal` and `# Focus`; one note per line under `# Notes`; checklist lines from anywhere, each without the
/// owner it may end in.
pub fn parse_task_goal(text: &str) -> ParsedTaskGoal {
    let mut sections: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut current = String::new();
    for line in text.split('\n') {
        if let Some(h) = heading(line) {
            current = section(h).to_string();
        } else if !line.trim().is_empty() && !is_item(line) {
            sections.entry(current.clone()).or_default().push(line.trim().to_string());
        }
    }
    let joined = |key: &str| sections.get(key).map(|v| v.join(" ")).unwrap_or_default();
    let items = parse_goals(text, "")
        .items
        .into_iter()
        .map(|i| match split_owner(&i.text) {
            Some((rest, owner)) => GoalItem { done: i.done, text: rest.to_string(), owner: Some(owner.to_string()) },
            None => i,
        })
        .collect();
    let notes = sections
        .get("Notes")
        .map(|lines| {
            lines
                .iter()
                .map(|l| {
                    let l = match l.strip_prefix(['-', '*', '+']) {
                        Some(r) if r.starts_with(char::is_whitespace) => r.trim_start(),
                        _ => l.as_str(),
                    };
                    l.replace("**", "").replace("__", "").replace('`', "").trim().to_string()
                })
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default();
    ParsedTaskGoal { end: joined("Goal"), focus: joined("Focus"), items, notes }
}

/// Only complete notes appended to the shared file while the editor kept the original notes section: what a save
/// that lost the compare can add to the editor's text and try once more. `None` for any other change.
pub fn appended_task_notes(base: &str, disk: &str, drafts: &[&str]) -> Option<String> {
    if !base.ends_with('\n') || !disk.starts_with(base) {
        return None;
    }
    let original = base.replace("\r\n", "\n");
    let mut offset = 0;
    let mut last = None;
    for line in original.split('\n') {
        if line.starts_with('#') {
            last = Some((offset, line));
        }
        offset += line.len() + 1;
    }
    let (index, line) = last?;
    if section(line.trim_start_matches('#').trim_matches([' ', '\t'])) != "Notes" {
        return None;
    }
    let section = format!("\n{}", &original[index..]);
    if drafts.iter().any(|d| !format!("\n{d}").ends_with(&section)) {
        return None;
    }
    let extra = disk[base.len()..].replace("\r\n", "\n");
    let lines: Vec<&str> = extra.split('\n').filter(|l| !l.trim().is_empty()).collect();
    let note = |l: &str| {
        l.strip_prefix(['-', '*', '+']).is_some_and(|r| r.starts_with(char::is_whitespace) && !r.trim().is_empty())
    };
    if !extra.ends_with('\n') || lines.is_empty() || lines.iter().any(|l| !note(l) || is_item(l)) {
        return None;
    }
    Some(extra)
}

/// GOALS.md and task files: the first unchecked item is the next step.
pub fn goal_rows(items: &[GoalItem]) -> Vec<Row> {
    let next = items.iter().position(|i| !i.done);
    items
        .iter()
        .enumerate()
        .map(|(n, i)| Row { done: i.done, text: i.text.clone(), owner: i.owner.clone(), tag: (Some(n) == next).then_some(Tag::Next) })
        .collect()
}

/// WorkBuddy: tasks in progress are Doing; with none, the first pending one is Next. An ended conversation only
/// marks where it stopped.
pub fn wb_rows(tasks: &[WbTask], ended: bool) -> Vec<Row> {
    let row = |t: &WbTask, done: bool, tag: Option<Tag>| Row { done, text: t.subject.clone(), owner: None, tag };
    if ended {
        let stop = tasks.iter().position(|t| t.status != "completed");
        return tasks
            .iter()
            .enumerate()
            .map(|(n, t)| if Some(n) == stop { row(t, false, Some(Tag::StoppedHere)) } else { row(t, t.status == "completed", None) })
            .collect();
    }
    let doing = tasks.iter().any(|t| t.status == "in_progress");
    let next = if doing { None } else { tasks.iter().position(|t| t.status != "completed") };
    tasks
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let tag = if t.status == "in_progress" {
                Some(Tag::Doing)
            } else if Some(n) == next {
                Some(Tag::Next)
            } else {
                None
            };
            row(t, t.status == "completed", tag)
        })
        .collect()
}

/// How many WorkBuddy conversations the page shows.
pub const WB_SHOWN: usize = 5;

/// Conversations worth showing: with a task list or still working, newest first (as read).
pub fn wb_shown(sessions: &[WbSession]) -> Vec<WbSession> {
    sessions.iter().filter(|s| !s.tasks.is_empty() || s.status == "working").take(WB_SHOWN).cloned().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoProject {
    pub project: String,
    pub done: usize,
    pub total: usize,
    /// Earliest due date (YYYY-MM-DD) among the open tasks.
    pub next_due: Option<String>,
    /// Open tasks only: doing, then blocked, then todo; within each, earliest due first.
    pub rows: Vec<Row>,
}

fn open_order(status: &str) -> Option<u8> {
    match status {
        "doing" => Some(0),
        "blocked" => Some(1),
        "todo" => Some(2),
        _ => None,
    }
}

fn by_due(a: &Option<String>, b: &Option<String>) -> std::cmp::Ordering {
    a.as_deref().unwrap_or("9999").cmp(b.as_deref().unwrap_or("9999"))
}

/// "2026-11-20" -> "11-20".
pub fn short_date(d: &str) -> &str {
    d.get(5..10).unwrap_or(d)
}

/// tasks.db rows grouped by project; nearest deadline first, undated ones by name after.
pub fn todo_projects(rows: &[TodoRow]) -> Vec<TodoProject> {
    let mut groups: Vec<(String, Vec<&TodoRow>)> = Vec::new();
    for r in rows {
        match groups.iter_mut().find(|(p, _)| *p == r.project) {
            Some((_, v)) => v.push(r),
            None => groups.push((r.project.clone(), vec![r])),
        }
    }
    let mut out: Vec<TodoProject> = groups
        .into_iter()
        .map(|(project, tasks)| {
            let mut open: Vec<&TodoRow> = tasks.iter().copied().filter(|t| open_order(&t.status).is_some()).collect();
            open.sort_by(|a, b| open_order(&a.status).cmp(&open_order(&b.status)).then_with(|| by_due(&a.due, &b.due)));
            let next_due = open.iter().filter_map(|t| t.due.clone()).min();
            TodoProject {
                done: tasks.iter().filter(|t| t.status == "done").count(),
                total: tasks.len(),
                next_due,
                rows: open
                    .iter()
                    .map(|t| Row {
                        done: false,
                        text: match &t.due {
                            Some(d) => format!("{}  due {}", t.title, short_date(d)),
                            None => t.title.clone(),
                        },
                        owner: None,
                        tag: match t.status.as_str() {
                            "doing" => Some(Tag::Doing),
                            "blocked" => Some(Tag::Blocked),
                            _ => None,
                        },
                    })
                    .collect(),
                project,
            }
        })
        .collect();
    out.sort_by(|a, b| by_due(&a.next_due, &b.next_due).then_with(|| a.project.cmp(&b.project)));
    out
}

#[derive(Clone, Debug)]
pub struct ProjectProgress {
    pub dir: String,
    pub list: GoalList,
    pub done: usize,
    pub total: usize,
    /// Agents placed in this project that have not exited.
    pub agents: Vec<AgentView>,
}

/// Projects with at least one checkbox; the ones with agents at work first, then by folder.
pub fn project_progress(goals: &Goals, agents: &[AgentView]) -> Vec<ProjectProgress> {
    let mut out: Vec<ProjectProgress> = goals
        .files
        .iter()
        .map(|f| {
            let list = parse_goals(&f.text, &f.dir);
            let here: Vec<AgentView> = agents
                .iter()
                .filter(|a| !a.exited && a.status != bca::status::Status::Exited && goals.agents.get(&a.name) == Some(&f.dir))
                .cloned()
                .collect();
            let done = list.items.iter().filter(|i| i.done).count();
            ProjectProgress { dir: f.dir.clone(), total: list.items.len(), done, list, agents: here }
        })
        .filter(|p| p.total > 0)
        .collect();
    out.sort_by(|a, b| b.agents.len().cmp(&a.agents.len()).then_with(|| a.dir.cmp(&b.dir)));
    out
}

pub fn percent(done: usize, total: usize) -> u32 {
    if total == 0 { 0 } else { ((done as f64 / total as f64) * 100.0).round() as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_goal_becomes_a_short_summary() {
        assert_eq!(summary("  Ship
 the  importer ", 180), "Ship the importer");
        let long = format!("Find the cheapest flights for two people. {}", "Both fly out on the 17th and come back on the 22nd ".repeat(10));
        assert!(summary(&long, 180).starts_with("Find the cheapest flights for two people. Both"));
        let got = summary(&long, 180);
        assert!(got.chars().count() <= 181 && got.ends_with('…'), "{got}");
        let one = "word ".repeat(60);
        let got = summary(&one, 50);
        assert!(got.ends_with("word…") && got.chars().count() <= 51, "{got}");
    }

    #[test]
    fn checklists_parse_with_titles_and_owners() {
        let g = parse_goals("intro\n# Ship it\n- [ ] **one**\n  * [x] `two`\n- [] no\n-[ ] no\n", "/p/app");
        assert_eq!(g.title, "Ship it");
        assert_eq!(g.items.len(), 2);
        assert_eq!((g.items[0].done, g.items[0].text.as_str()), (false, "one"));
        assert_eq!((g.items[1].done, g.items[1].text.as_str()), (true, "two"));
        assert_eq!(parse_goals("- [X] a", r"C:\p\svc\").title, "svc");
    }

    #[test]
    fn task_goal_sections_items_owners_and_notes() {
        let text = "# Goal\nShip it\nsecond line\n\n# Focus\nFix sign-in first\n\n# Checklist\n- [x] Write tests @codex-1\n- [ ] Update docs @claude-2\n- [ ] Mail me@host\n\n# Notes\n- **Found**: clear the cache\n* `x` pitfall\n";
        let p = parse_task_goal(text);
        assert_eq!(p.end, "Ship it second line");
        assert_eq!(p.focus, "Fix sign-in first");
        assert_eq!(p.items[0], GoalItem { done: true, text: "Write tests".into(), owner: Some("codex-1".into()) });
        assert_eq!(p.items[1].owner.as_deref(), Some("claude-2"));
        assert_eq!(p.items[2], GoalItem { done: false, text: "Mail me@host".into(), owner: None });
        assert_eq!(p.notes, vec!["Found: clear the cache".to_string(), "x pitfall".to_string()]);
        assert!(p.written());
        assert!(!parse_task_goal(GOAL_TEMPLATE).written());
    }

    #[test]
    fn task_files_with_the_earlier_headings_read_the_same() {
        let p = parse_task_goal("# 终点\nShip it\n\n# 重点\nSign-in\n\n# 清单\n- [ ] a\n\n# 记录\n- found\n");
        assert_eq!((p.end.as_str(), p.focus.as_str(), p.notes.as_slice()), ("Ship it", "Sign-in", ["found".to_string()].as_slice()));
        let base = "# 记录\n- a\n";
        assert_eq!(appended_task_notes(base, &format!("{base}- b\n"), &[base]).as_deref(), Some("- b\n"));
    }

    #[test]
    fn rows_mark_the_next_step() {
        let items = parse_goals("- [x] a\n- [ ] b\n- [ ] c", "").items;
        let rows = goal_rows(&items);
        assert_eq!(rows.iter().map(|r| r.tag).collect::<Vec<_>>(), vec![None, Some(Tag::Next), None]);
    }

    fn wb(subject: &str, status: &str) -> WbTask {
        WbTask { subject: subject.into(), status: status.into() }
    }

    #[test]
    fn workbuddy_rows_doing_next_and_stopped() {
        let live = wb_rows(&[wb("a", "completed"), wb("b", "in_progress"), wb("c", "pending")], false);
        assert_eq!(live.iter().map(|r| r.tag).collect::<Vec<_>>(), vec![None, Some(Tag::Doing), None]);
        let idle = wb_rows(&[wb("a", "completed"), wb("b", "pending")], false);
        assert_eq!(idle[1].tag, Some(Tag::Next));
        let ended = wb_rows(&[wb("a", "completed"), wb("b", "in_progress"), wb("c", "pending")], true);
        assert_eq!(ended.iter().map(|r| r.tag).collect::<Vec<_>>(), vec![None, Some(Tag::StoppedHere), None]);
        assert!(ended[0].done && !ended[1].done);
    }

    #[test]
    fn todos_group_by_project_and_sort_by_deadline() {
        let row = |p: &str, t: &str, s: &str, d: Option<&str>| TodoRow { project: p.into(), title: t.into(), status: s.into(), due: d.map(Into::into) };
        let projects = todo_projects(&[
            row("B", "x", "todo", None),
            row("A", "late", "todo", Some("2026-12-20")),
            row("A", "soon", "blocked", Some("2026-12-01")),
            row("A", "now", "doing", None),
            row("A", "old", "done", None),
        ]);
        assert_eq!(projects.iter().map(|p| p.project.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        let a = &projects[0];
        assert_eq!((a.done, a.total, a.next_due.as_deref()), (1, 4, Some("2026-12-01")));
        assert_eq!(a.rows.iter().map(|r| r.tag).collect::<Vec<_>>(), vec![Some(Tag::Doing), Some(Tag::Blocked), None]);
        assert!(a.rows[1].text.contains("12-01"));
    }

    #[test]
    fn appended_notes_are_taken_only_when_whole_lines_were_added_under_the_notes() {
        let base = "# Goal\nx\n\n# Notes\n- a\n";
        let disk = format!("{base}- b\n");
        assert_eq!(appended_task_notes(base, &disk, &[base]).as_deref(), Some("- b\n"));
        // An edited notes section, a checklist line, an unfinished line, or a different file: no.
        assert_eq!(appended_task_notes(base, &disk, &["# Goal\ny\n\n# Notes\n- changed\n"]), None);
        assert_eq!(appended_task_notes(base, &format!("{base}- [ ] task\n"), &[base]), None);
        assert_eq!(appended_task_notes(base, &format!("{base}- b"), &[base]), None);
        assert_eq!(appended_task_notes(base, "other", &[base]), None);
        assert_eq!(appended_task_notes("# Checklist\n- [ ] a\n", "# Checklist\n- [ ] a\n- b\n", &["# Checklist\n- [ ] a\n"]), None);
    }

    #[test]
    fn percent_rounds() {
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(2, 2), 100);
    }
}
