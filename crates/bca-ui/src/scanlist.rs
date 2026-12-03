//! The projects found on this computer, to tick (the first-run guide's Projects step in the Tauri app's
//! `onboarding.ts`; the scan is `bca_app_core::projectscan`). The usual code folders are looked through at once;
//! Desktop, Documents and Downloads only when the person clicks the button that names them, since macOS asks
//! before an app may list each one. The newest project starts ticked; "Other Folder…" adds any folder.

use bca_app_core::AppCore;
use bca_app_core::projectscan::FoundProject;
use gpui::{AnyElement, Context, IntoElement, ParentElement, PathPromptOptions, Render, Styled, Window, div, prelude::*, px};
use gpui_component::checkbox::Checkbox;
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;

/// How many found projects start ticked: the most recently changed one. Each ticked project starts an agent, and
/// each agent's own first run (theme, sign-in, trusting the folder) repeats per project (#283).
const PRESELECT: usize = 1;

pub struct ScanList {
    core: Arc<AppCore>,
    found: Vec<FoundProject>,
    ticked: Vec<String>,
    /// The person ticked or unticked something: a later scan no longer changes the ticks.
    touched: bool,
    scanning: bool,
    protected_left: Vec<String>,
    partial: bool,
    /// Projects the sidebar already lists: not offered again.
    known: Vec<String>,
}

/// The newest `PRESELECT` projects (by modification time).
pub fn preselected(found: &[FoundProject]) -> Vec<String> {
    let mut newest: Vec<&FoundProject> = found.iter().collect();
    newest.sort_by(|a, b| b.modified.cmp(&a.modified));
    newest.into_iter().take(PRESELECT).map(|p| p.path.clone()).collect()
}

/// `have` followed by the projects of `more` it does not list yet.
pub fn merge(mut have: Vec<FoundProject>, more: Vec<FoundProject>) -> Vec<FoundProject> {
    for p in more {
        if !have.iter().any(|h| h.path == p.path) {
            have.push(p);
        }
    }
    have
}

/// The guarded folders as the Finder names them together: "Desktop, Documents & Downloads".
pub fn places_text(left: &[String]) -> String {
    match left {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} & {last}", rest.join(", ")),
    }
}

/// What an empty list says, and what to do next. A `partial` scan ran out of time, so it does not say nothing is
/// there.
pub fn empty_text(left: &[String], partial: bool) -> String {
    let next = (!left.is_empty()).then(|| format!("Search {}, or choose a folder.", places_text(left)));
    match (partial, next) {
        (true, next) => format!(
            "The search stopped before it finished, with no projects found yet. {}",
            next.unwrap_or_else(|| "Choose a folder to start.".into())
        ),
        (false, Some(next)) => format!("No projects in the usual code folders. {next}"),
        (false, None) => "No projects found. Choose a folder to start.".into(),
    }
}

/// Starts agent `kind` in each of `projects`, in order; answers the first conversation started.
/// Blocking: a launch can wait for project memory's server to come up.
pub fn start_projects(core: &AppCore, projects: &[String], kind: &str) -> Result<Option<String>, String> {
    let mut first = None;
    for path in projects {
        let changed = core.task_new(path, "", kind, None, None, true)?;
        let _ = core.project_opened(path);
        first = first.or(changed.agent);
    }
    Ok(first)
}

fn folder_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

impl ScanList {
    /// Starts looking through the usual code folders at once; the `known` projects are left out.
    pub fn new(core: Arc<AppCore>, known: Vec<String>, cx: &mut Context<Self>) -> Self {
        let mut list = ScanList {
            core,
            found: Vec::new(),
            ticked: Vec::new(),
            touched: false,
            scanning: false,
            protected_left: Vec::new(),
            partial: false,
            known,
        };
        list.scan(false, cx);
        list
    }

    /// The ticked projects, in the listed order.
    pub fn ticked(&self) -> Vec<String> {
        self.found.iter().filter(|p| self.ticked.contains(&p.path)).map(|p| p.path.clone()).collect()
    }

    /// Looks for projects (with `protected`, in Desktop, Documents and Downloads too) and adds what is new.
    pub fn scan(&mut self, protected: bool, cx: &mut Context<Self>) {
        self.scanning = true;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { core.projects_scan(protected) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |list, cx| {
                let new = result.projects.into_iter().filter(|p| !list.known.contains(&p.path)).collect();
                list.found = merge(std::mem::take(&mut list.found), new);
                list.protected_left = result.protected_left;
                list.partial = result.partial;
                if !list.touched {
                    list.ticked = preselected(&list.found);
                }
                list.scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn tick(&mut self, path: String, on: bool, cx: &mut Context<Self>) {
        self.touched = true;
        self.ticked.retain(|p| *p != path);
        if on {
            self.ticked.push(path);
        }
        cx.notify();
    }

    /// Picks any folder; it goes first in the list, ticked.
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = bca::platform::simplify(path).to_string_lossy().into_owned();
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |list, cx| {
                list.found.retain(|p| p.path != path);
                let modified = bca::agent::now_secs();
                list.found.insert(0, FoundProject { name: folder_name(&path), path: path.clone(), git: false, modified });
                list.tick(path, true, cx);
            });
        })
        .detach();
    }

    fn row(&self, ix: usize, p: &FoundProject, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let path = p.path.clone();
        let this = cx.entity().downgrade();
        let parent = crate::model::project_parent(&p.path, &bca::platform::home_dir().to_string_lossy());
        h_flex()
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(6.))
            .when(ix % 2 == 0, |r| r.bg(theme.muted))
            .child(Checkbox::new(("project", ix)).checked(self.ticked.contains(&p.path)).on_click(move |on, _, cx| {
                let _ = this.update(cx, |list, cx| list.tick(path.clone(), *on, cx));
            }))
            .child(div().flex_1().min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).child(p.name.clone()))
            .child(div().text_size(px(11.)).text_color(theme.muted_foreground).truncate().child(parent))
            .into_any_element()
    }
}

impl Render for ScanList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex().id("found-projects").max_h(px(260.)).overflow_y_scroll().gap(px(1.));
        if self.scanning {
            list = list.child(crate::page::note("Looking…", cx));
        } else if self.found.is_empty() {
            list = list.child(crate::page::note(empty_text(&self.protected_left, self.partial), cx));
        }
        let rows: Vec<AnyElement> = self.found.clone().iter().enumerate().map(|(i, p)| self.row(i, p, cx)).collect();
        list = list.children(rows);
        if !self.scanning && self.partial && !self.found.is_empty() {
            list = list.child(crate::page::note("The search stopped early; some projects may not be listed.", cx));
        }
        let other_label = if self.found.is_empty() { "Choose Folder…" } else { "Other Folder…" };
        let other = cx.listener(|list, _, _, cx| list.choose_folder(cx));
        let mut foot = h_flex().gap(px(8.)).child(crate::page::button("other-folder", other_label, crate::page::Look::Plain, true, cx, other));
        if !self.protected_left.is_empty() && !self.scanning {
            let search = cx.listener(|list, _, _, cx| list.scan(true, cx));
            let label = format!("Search {}", places_text(&self.protected_left));
            foot = foot.child(crate::page::button("search-protected", label, crate::page::Look::Plain, true, cx, search));
        }
        v_flex().gap(px(8.)).child(list).child(foot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(path: &str, modified: u64) -> FoundProject {
        FoundProject { path: path.into(), name: folder_name(path), git: true, modified }
    }

    #[test]
    fn only_the_newest_project_starts_ticked() {
        let found = [project("/c/old", 10), project("/c/new", 30), project("/c/mid", 20)];
        assert_eq!(preselected(&found), ["/c/new"]);
        assert!(preselected(&[]).is_empty());
    }

    #[test]
    fn a_later_scan_adds_only_new_paths_after_the_listed_ones() {
        let merged = merge(vec![project("/c/a", 1), project("/c/b", 2)], vec![project("/c/b", 9), project("/c/c", 3)]);
        let paths: Vec<&str> = merged.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, ["/c/a", "/c/b", "/c/c"]);
        assert_eq!(merged[1].modified, 2, "the earlier listing wins");
    }

    #[test]
    fn the_protected_folders_are_named_as_the_finder_does() {
        let left = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(places_text(&left(&[])), "");
        assert_eq!(places_text(&left(&["Desktop"])), "Desktop");
        assert_eq!(places_text(&left(&["Desktop", "Documents", "Downloads"])), "Desktop, Documents & Downloads");
    }

    #[test]
    fn an_empty_list_says_what_to_do_next() {
        let left = vec!["Desktop".to_string(), "Documents".to_string()];
        assert_eq!(empty_text(&left, false), "No projects in the usual code folders. Search Desktop & Documents, or choose a folder.");
        assert_eq!(empty_text(&[], false), "No projects found. Choose a folder to start.");
        assert!(empty_text(&[], true).starts_with("The search stopped before it finished"));
        assert!(empty_text(&left, true).ends_with("Search Desktop & Documents, or choose a folder."));
    }

    #[test]
    fn folder_names_on_both_platforms() {
        assert_eq!(folder_name("/Users/v/code/app/"), "app");
        assert_eq!(folder_name(r"C:\Users\v\code\app"), "app");
    }
}
