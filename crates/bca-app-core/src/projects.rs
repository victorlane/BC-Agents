//! The project list's own data, kept in `<home>/projects.json` (home = `Config.home`, `~/.bca/app`): per project
//! folder an alias, a star and its place among the stars, a color, whether it is hidden, and when it was opened.
//! The projects themselves come from the tasks (`tasks.json`) and from folders the person picked; this file only
//! adds what the person said about them.
//!
//! The sidebar shows them in [`Sections`]: starred (in the person's order), frequent (by frecency), recent (last
//! opened), and all the rest alphabetically.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const FILE: &str = "projects.json";
/// Opens kept per project: enough for frecency, small enough to keep the file short.
pub const OPENS_KEPT: usize = 30;
/// Projects in the frequent and the recent section, each.
pub const SECTION_SIZE: usize = 5;
/// The frecency a project needs to count as frequent: more than a single open today (1.0), e.g. two opens within
/// the last day or three within the last few days. A project opened once is recent, not frequent.
pub const FREQUENT_MIN: f64 = 1.5;

const DAY: f64 = 86_400.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectEntry {
    /// The name the person gave it; `None` shows the folder's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub starred: bool,
    /// Its place among the starred projects (lowest first); `None` for an unstarred one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub star_order: Option<u32>,
    /// A color token or `#rrggbb`, as the UI chose it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Where new tasks here run by default (New Task's Run in starts with it).
    #[serde(skip_serializing_if = "bca::sandbox::Sandbox::is_host")]
    pub sandbox: bca::sandbox::Sandbox,
    /// When it was opened (unix seconds), oldest first; the last [`OPENS_KEPT`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opens: Vec<u64>,
}

/// Every project the person said something about, by folder path.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Projects {
    pub entries: BTreeMap<String, ProjectEntry>,
}

/// One row of the project list.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProjectRow {
    pub path: String,
    pub name: String,
    pub color: Option<String>,
    pub starred: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Sections {
    pub starred: Vec<ProjectRow>,
    pub frequent: Vec<ProjectRow>,
    pub recent: Vec<ProjectRow>,
    pub all: Vec<ProjectRow>,
}

pub fn path_in(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// Reads `<home>/projects.json`. A missing file is an empty list; an unreadable one too, with a note on stderr
/// (the next save replaces it).
pub fn load(home: &Path) -> Projects {
    let path = path_in(home);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("bca-app: {} unreadable, starting empty: {e}", path.display());
            Projects::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Projects::default(),
        Err(e) => {
            eprintln!("bca-app: reading {} failed: {e}", path.display());
            Projects::default()
        }
    }
}

/// Writes `<home>/projects.json` whole and renames it into place. Entries left with nothing to say are dropped.
pub fn save(home: &Path, projects: &Projects) -> Result<(), String> {
    let mut kept = projects.clone();
    kept.entries.retain(|_, e| *e != ProjectEntry::default());
    let text = serde_json::to_string_pretty(&kept).map_err(|e| e.to_string())?;
    bca::app_session::write_atomic(&path_in(home), &text)
}

impl Projects {
    pub fn entry(&self, path: &str) -> Option<&ProjectEntry> {
        self.entries.get(path)
    }

    fn entry_mut(&mut self, path: &str) -> &mut ProjectEntry {
        self.entries.entry(path.to_string()).or_default()
    }

    /// Stars `path` at the end of the starred ones, or unstars it.
    pub fn star(&mut self, path: &str, on: bool) {
        let next = self.entries.values().filter_map(|e| e.star_order).max().map_or(0, |m| m + 1);
        let entry = self.entry_mut(path);
        if on {
            if !entry.starred || entry.star_order.is_none() {
                entry.star_order = Some(next);
            }
            entry.starred = true;
        } else {
            entry.starred = false;
            entry.star_order = None;
        }
    }

    /// Puts the starred projects in the order of `paths`; starred ones not named there keep their order after them.
    /// Paths that are not starred are ignored.
    pub fn reorder_starred(&mut self, paths: &[String]) {
        let mut rest: Vec<(String, Option<u32>)> = self
            .entries
            .iter()
            .filter(|(p, e)| e.starred && !paths.contains(p))
            .map(|(p, e)| (p.clone(), e.star_order))
            .collect();
        rest.sort_by_key(|(p, order)| (order.is_none(), *order, p.clone()));
        let named = paths.iter().filter(|p| self.entries.get(*p).is_some_and(|e| e.starred)).cloned();
        let mut seen = HashSet::new();
        let order: Vec<String> = named.chain(rest.into_iter().map(|(p, _)| p)).filter(|p| seen.insert(p.clone())).collect();
        for (i, path) in order.iter().enumerate() {
            self.entry_mut(path).star_order = Some(i as u32);
        }
    }

    /// Names the project; `None` (or only whitespace) goes back to the folder's name.
    pub fn rename(&mut self, path: &str, alias: Option<&str>) {
        self.entry_mut(path).alias = alias.map(str::trim).filter(|a| !a.is_empty()).map(String::from);
    }

    pub fn set_color(&mut self, path: &str, color: Option<&str>) {
        self.entry_mut(path).color = color.map(str::trim).filter(|c| !c.is_empty()).map(String::from);
    }

    /// Where new tasks in `path` run by default.
    pub fn set_sandbox(&mut self, path: &str, sandbox: bca::sandbox::Sandbox) {
        self.entry_mut(path).sandbox = sandbox;
    }

    /// The default for new tasks in `path`.
    pub fn sandbox(&self, path: &str) -> bca::sandbox::Sandbox {
        self.entry(path).map(|e| e.sandbox).unwrap_or_default()
    }

    /// Hides the project from every section, or shows it again.
    pub fn hide(&mut self, path: &str, on: bool) {
        self.entry_mut(path).hidden = on;
    }

    /// Notes that the project was opened at `now` (unix seconds), keeping the last [`OPENS_KEPT`].
    pub fn record_open(&mut self, path: &str, now: u64) {
        let opens = &mut self.entry_mut(path).opens;
        opens.push(now);
        opens.sort_unstable();
        if opens.len() > OPENS_KEPT {
            let extra = opens.len() - OPENS_KEPT;
            opens.drain(..extra);
        }
    }

    /// The project list's sections. The projects are those of the tasks, those `picked` (folders chosen or opened
    /// outside a task) and the starred ones; hidden ones are left out everywhere. Starred first in the person's
    /// order; then the [`SECTION_SIZE`] most frecent ones at or above [`FREQUENT_MIN`]; then the [`SECTION_SIZE`]
    /// last opened of the rest; then all others by name.
    pub fn sections(&self, projects_from_tasks: &[String], picked: &[String], now: u64) -> Sections {
        let mut seen = HashSet::new();
        let starred_paths = self.entries.iter().filter(|(_, e)| e.starred).map(|(p, _)| p.clone());
        let paths: Vec<String> = projects_from_tasks
            .iter()
            .chain(picked)
            .cloned()
            .chain(starred_paths)
            .filter(|p| !p.is_empty() && seen.insert(p.clone()))
            .filter(|p| !self.entries.get(p).is_some_and(|e| e.hidden))
            .collect();
        let empty = ProjectEntry::default();
        let entry = |p: &str| self.entries.get(p).unwrap_or(&empty);
        let row = |p: &str| {
            let e = entry(p);
            ProjectRow { path: p.to_string(), name: display_name(p, Some(e)), color: e.color.clone(), starred: e.starred }
        };

        let (mut starred, mut rest): (Vec<&String>, Vec<&String>) = paths.iter().partition(|p| entry(p).starred);
        starred.sort_by_key(|p| (entry(p).star_order.is_none(), entry(p).star_order, display_name(p, Some(entry(p))).to_lowercase()));

        let mut by_score: Vec<(&String, f64)> =
            rest.iter().map(|p| (*p, frecency(entry(p), now))).filter(|(_, s)| *s >= FREQUENT_MIN).collect();
        by_score.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let frequent: Vec<&String> = by_score.into_iter().take(SECTION_SIZE).map(|(p, _)| p).collect();
        rest.retain(|p| !frequent.contains(p));

        let mut opened: Vec<(&String, u64)> = rest.iter().filter_map(|p| Some((*p, *entry(p).opens.iter().max()?))).collect();
        opened.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let recent: Vec<&String> = opened.into_iter().take(SECTION_SIZE).map(|(p, _)| p).collect();
        rest.retain(|p| !recent.contains(p));

        let mut all: Vec<ProjectRow> = rest.iter().map(|p| row(p)).collect();
        all.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
        Sections {
            starred: starred.iter().map(|p| row(p)).collect(),
            frequent: frequent.iter().map(|p| row(p)).collect(),
            recent: recent.iter().map(|p| row(p)).collect(),
            all,
        }
    }
}

/// The project's alias, else its top-level folder's name: the last part of `path`, split on both `/` and `\` so a
/// Windows path reads the same on any machine, ignoring a trailing separator. A path with no name part (`/`)
/// shows as it is.
pub fn display_name(path: &str, entry: Option<&ProjectEntry>) -> String {
    if let Some(alias) = entry.and_then(|e| e.alias.as_deref()).map(str::trim).filter(|a| !a.is_empty()) {
        return alias.to_string();
    }
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()) {
        Some(name) => name.to_string(),
        None => path.to_string(),
    }
}

/// How often and how lately the project was opened: Σ 1 / (1 + age in days) over its opens. An open now counts 1,
/// a day ago ½, a week ago ⅛. An open "in the future" (a clock that moved back) counts as now.
pub fn frecency(entry: &ProjectEntry, now: u64) -> f64 {
    entry.opens.iter().map(|&at| 1.0 / (1.0 + now.saturating_sub(at) as f64 / DAY)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const D: u64 = 86_400;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|p| p.to_string()).collect()
    }

    fn paths(rows: &[ProjectRow]) -> Vec<&str> {
        rows.iter().map(|r| r.path.as_str()).collect()
    }

    #[test]
    fn names_come_from_the_top_level_folder_on_mac_and_windows() {
        assert_eq!(display_name("/Users/e/Projects/shifu", None), "shifu");
        assert_eq!(display_name("/Users/e/Projects/shifu/", None), "shifu");
        assert_eq!(display_name(r"C:\Users\victo\Projects\shifu", None), "shifu");
        assert_eq!(display_name(r"C:\Users\victo\Projects\shifu\", None), "shifu");
        assert_eq!(display_name(r"C:\Users\victo/Projects/mixed", None), "mixed");
        assert_eq!(display_name(r"\\server\share\repo", None), "repo");
        assert_eq!(display_name("/", None), "/");
        assert_eq!(display_name("shifu", None), "shifu");
    }

    #[test]
    fn an_alias_wins_and_clearing_it_goes_back_to_the_folder() {
        let mut p = Projects::default();
        p.rename("/a/repo", Some("  My App "));
        assert_eq!(display_name("/a/repo", p.entry("/a/repo")), "My App");
        p.rename("/a/repo", Some("   "));
        assert_eq!(display_name("/a/repo", p.entry("/a/repo")), "repo");
        p.rename("/a/repo", Some("X"));
        p.rename("/a/repo", None);
        assert_eq!(p.entry("/a/repo").unwrap().alias, None);
    }

    #[test]
    fn frecency_favours_many_and_recent_opens() {
        let entry = |opens: &[u64]| ProjectEntry { opens: opens.to_vec(), ..Default::default() };
        assert_eq!(frecency(&entry(&[]), NOW), 0.0);
        assert!((frecency(&entry(&[NOW]), NOW) - 1.0).abs() < 1e-9);
        assert!((frecency(&entry(&[NOW - D]), NOW) - 0.5).abs() < 1e-9);
        assert!((frecency(&entry(&[NOW + 100]), NOW) - 1.0).abs() < 1e-9);
        let lately = frecency(&entry(&[NOW - D, NOW]), NOW);
        let long_ago_often = frecency(&entry(&[NOW - 30 * D, NOW - 31 * D, NOW - 32 * D, NOW - 33 * D]), NOW);
        let once_now = frecency(&entry(&[NOW]), NOW);
        assert!(lately > once_now && once_now > long_ago_often, "{lately} {once_now} {long_ago_often}");
    }

    #[test]
    fn only_the_last_opens_are_kept() {
        let mut p = Projects::default();
        for i in 0..40 {
            p.record_open("/r", NOW + i);
        }
        let opens = &p.entry("/r").unwrap().opens;
        assert_eq!(opens.len(), OPENS_KEPT);
        assert_eq!(opens[0], NOW + 10);
        assert_eq!(*opens.last().unwrap(), NOW + 39);
    }

    #[test]
    fn stars_keep_their_order_and_can_be_reordered() {
        let mut p = Projects::default();
        p.star("/a", true);
        p.star("/b", true);
        p.star("/c", true);
        let sections = p.sections(&[], &[], NOW);
        assert_eq!(paths(&sections.starred), ["/a", "/b", "/c"]);
        p.reorder_starred(&s(&["/c", "/a", "/not-starred"]));
        assert_eq!(paths(&p.sections(&[], &[], NOW).starred), ["/c", "/a", "/b"]);
        p.star("/a", false);
        assert_eq!(paths(&p.sections(&[], &[], NOW).starred), ["/c", "/b"]);
        assert_eq!(p.entry("/a").unwrap().star_order, None);
        p.star("/a", true);
        assert_eq!(paths(&p.sections(&[], &[], NOW).starred), ["/c", "/b", "/a"]);
    }

    #[test]
    fn sections_partition_the_projects_without_overlap() {
        let mut p = Projects::default();
        let tasks = s(&["/w/zeta", "/w/alpha", "/w/star", "/w/often", "/w/once", "/w/hidden", "/w/Beta"]);
        p.star("/w/star", true);
        p.record_open("/w/star", NOW);
        p.record_open("/w/star", NOW);
        for at in [NOW, NOW - 3600, NOW - D] {
            p.record_open("/w/often", at);
        }
        p.record_open("/w/once", NOW - 2 * D);
        p.hide("/w/hidden", true);
        p.record_open("/w/hidden", NOW);
        p.record_open("/w/hidden", NOW);
        let sections = p.sections(&tasks, &s(&["/picked/new", "/w/alpha"]), NOW);
        assert_eq!(paths(&sections.starred), ["/w/star"]);
        assert_eq!(paths(&sections.frequent), ["/w/often"]);
        assert_eq!(paths(&sections.recent), ["/w/once"]);
        assert_eq!(paths(&sections.all), ["/w/alpha", "/w/Beta", "/picked/new", "/w/zeta"]);
        assert!(sections.starred[0].starred);
    }

    #[test]
    fn frequent_and_recent_hold_at_most_five_each() {
        let mut p = Projects::default();
        let all: Vec<String> = (0..14).map(|i| format!("/p/{i:02}")).collect();
        for (i, path) in all.iter().enumerate() {
            // The first seven are opened often (more often the lower), the rest once each, the later the newer.
            if i < 7 {
                for k in 0..(8 - i as u64) {
                    p.record_open(path, NOW - k * 60);
                }
            } else {
                p.record_open(path, NOW - (20 - i as u64) * D);
            }
        }
        let sections = p.sections(&all, &[], NOW);
        assert_eq!(paths(&sections.frequent), ["/p/00", "/p/01", "/p/02", "/p/03", "/p/04"]);
        // Frequent-enough ones that did not fit are recent when they were opened last.
        assert_eq!(paths(&sections.recent), ["/p/05", "/p/06", "/p/13", "/p/12", "/p/11"]);
        assert_eq!(paths(&sections.all), ["/p/07", "/p/08", "/p/09", "/p/10"]);
    }

    #[test]
    fn a_starred_project_shows_even_without_a_task_but_not_when_hidden() {
        let mut p = Projects::default();
        p.star("/only/starred", true);
        p.star("/hidden/starred", true);
        p.hide("/hidden/starred", true);
        assert_eq!(paths(&p.sections(&[], &[], NOW).starred), ["/only/starred"]);
        p.hide("/hidden/starred", false);
        assert_eq!(paths(&p.sections(&[], &[], NOW).starred), ["/only/starred", "/hidden/starred"]);
    }

    #[test]
    fn the_file_round_trips_and_drops_empty_entries() {
        let home = std::env::temp_dir().join(format!("bca-app-projects-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(load(&home), Projects::default());
        let mut p = Projects::default();
        p.rename(r"C:\Users\v\repo", Some("Repo"));
        p.star("/a", true);
        p.set_color("/a", Some("#ff8800"));
        p.record_open("/a", NOW);
        p.hide("/b", true);
        p.rename("/empty", Some("x"));
        p.rename("/empty", None);
        save(&home, &p).unwrap();
        let back = load(&home);
        assert_eq!(back.entry(r"C:\Users\v\repo").unwrap().alias.as_deref(), Some("Repo"));
        assert_eq!(back.entry("/a"), p.entry("/a"));
        assert!(back.entry("/b").unwrap().hidden);
        assert_eq!(back.entry("/empty"), None);
        std::fs::write(path_in(&home), "not json").unwrap();
        assert_eq!(load(&home), Projects::default());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
