//! A conversation's Changes tab, shown in place of its terminal: its turns (each a snapshot taken when a turn
//! ended) or its branch against the base, as a diff (gpui-component's virtualized viewer, unified or side by side,
//! unchanged regions folded), the files on the left, and on the right the review being written: line comments,
//! a verdict and Send Review. Git runs and diffs are parsed on the background executor, never while drawing.

use crate::page::{self, Look};
use crate::syntax;
use bca::changes::{Attribution, FileChange, Target};
use bca::review::{LineComment, Pending, Verdict};
use bca_app_core::AppCore;
use bca_app_core::changes::{Loaded, Which};
use gpui::{
    AnyElement, Context, ElementId, Entity, Focusable, HighlightStyle, IntoElement, ParentElement, Render, SharedString,
    Styled, WeakEntity, Window, div, prelude::*, px, rgb, uniform_list,
};
use gpui_component::checkbox::Checkbox;
use gpui_component::diff::{Diff, DiffAnnotation, DiffEvent, DiffFile, DiffHoverHighlight, DiffLinePosition, DiffLineRange, DiffMode, DiffSide, DiffState};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

const ADDED: u32 = 0x34c759;
const REMOVED: u32 = 0xff3b30;

/// A comment being written: the lines it is on, and the comment it replaces when one is edited.
struct Composer {
    path: String,
    side: DiffSide,
    start: u32,
    end: u32,
    editing: Option<u64>,
    input: Entity<TextareaState>,
}

/// What an annotation under a diff line shows.
enum Card {
    Comment(LineComment),
    Who(String),
}

pub struct ChangesView {
    /// The view's own focus, always drawn: ⌘D keeps working while the diff is still loading.
    root_focus: gpui::FocusHandle,
    /// Move focus into the diff once it is drawn (set by `focus`).
    focus_diff: bool,
    /// What the diff shown was read from (`bca_app_core::changes::fingerprint`); `refresh` skips reading it again
    /// while this holds.
    fingerprint: Option<String>,
    core: Arc<AppCore>,
    agent: String,
    which: Which,
    loaded: Option<Loaded>,
    loading: bool,
    error: Option<SharedString>,
    note: Option<SharedString>,
    diff: Entity<DiffState>,
    split: bool,
    dark: bool,
    /// Each file's first changed line (new side, else old), where Open in Editor goes.
    first_lines: Arc<HashMap<String, u32>>,
    attribution: Vec<Attribution>,
    pending: Pending,
    composer: Option<Composer>,
    sign: bool,
    sending: bool,
    /// Bumped by each load, so an older one finishing late is dropped.
    generation: u64,
}

/// The diff viewer's syntax colours (`syntax`), for a dark or light theme.
fn highlighter(dark: bool) -> impl Fn(&str, &str) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync + 'static {
    let palette = syntax::Palette::new(dark);
    move |language, text| syntax::highlight(language, text, &palette)
}

/// Each file's first changed line in `patch`: its new number, or the old one where the change only removes.
fn first_changed_lines(patch: &str) -> HashMap<String, u32> {
    bca::diff::parse(patch)
        .iter()
        .filter_map(|f| {
            let line = f.hunks.iter().flat_map(|h| &h.lines).find(|l| l.kind != bca::diff::Kind::Context)?;
            Some((f.path().to_string(), line.new.or(line.old)?))
        })
        .collect()
}

/// Opens `path` (relative to `root`) in the user's editor at `line`, off the UI thread.
fn open_in_editor(root: &Path, path: &str, line: Option<u32>, cx: &mut gpui::App) {
    let full = root.join(path).to_string_lossy().into_owned();
    cx.background_executor()
        .spawn(async move {
            if let Err(e) = bca::platform::open_in_editor(&full, line) {
                eprintln!("bca-app: could not open {full} in an editor: {e}");
            }
        })
        .detach();
}

impl ChangesView {
    pub fn new(core: Arc<AppCore>, agent: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dark = cx.theme().is_dark();
        let diff = cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx).with_syntax_highlighter(highlighter(dark)));
        cx.subscribe_in(&diff, window, |view, _, event: &DiffEvent, window, cx| {
            if let DiffEvent::SelectionEnded(range) = event {
                view.compose(range, window, cx);
            }
        })
        .detach();
        let pending = bca::review::load(&core.cfg.home, &agent);
        let mut view = ChangesView {
            root_focus: cx.focus_handle(),
            focus_diff: false,
            fingerprint: None,
            core,
            agent,
            which: Which::Turn(None),
            loaded: None,
            loading: false,
            error: None,
            note: None,
            diff,
            split: false,
            dark,
            first_lines: Arc::default(),
            attribution: Vec::new(),
            pending,
            composer: None,
            sign: false,
            sending: false,
            generation: 0,
        };
        view.reload(cx);
        view
    }

    /// Puts the keyboard in the view now and in the diff once it is drawn (arrows scroll, shift-arrows select
    /// lines). Focusing the diff before it is drawn would leave no focus at all, and the app's shortcuts with it.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.root_focus, cx);
        self.focus_diff = true;
        cx.notify();
    }

    fn target(&self) -> Option<&Target> {
        self.loaded.as_ref().and_then(|l| l.target.as_ref())
    }

    /// Reads the turns and the diff `self.which` names again. Opened on a conversation without turn snapshots yet,
    /// the tab shows its branch instead.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(false, cx);
    }

    /// Shows the diff it has at once, and reads it again only if what it depends on changed since (a new turn, an
    /// edit, a commit): switching to the tab stays instant.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loaded.is_none() {
            self.load(false, cx);
        } else {
            self.load(true, cx);
        }
    }

    /// `quiet`: keep showing the current diff while checking, and keep it when the fingerprint is unchanged.
    fn load(&mut self, quiet: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        if !quiet {
            self.loading = true;
            self.error = None;
            cx.notify();
        }
        let (core, agent, which) = (self.core.clone(), self.agent.clone(), self.which);
        let opening = self.loaded.is_none();
        let known = self.fingerprint.clone().filter(|_| quiet);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let print = bca_app_core::changes::fingerprint(&agent, which).ok();
                    if print.is_some() && print == known {
                        return Ok(None);
                    }
                    let home = core.cfg.home.clone();
                    let mut loaded = bca_app_core::changes::load(&home, &agent, which)?;
                    if opening && loaded.target.is_none() && which == Which::Turn(None) {
                        loaded = bca_app_core::changes::load(&home, &agent, Which::Branch)?;
                    }
                    let files = DiffFile::parse(&loaded.changes.patch).map_err(|e| format!("The diff could not be read: {e}"))?;
                    let first = first_changed_lines(&loaded.changes.patch);
                    Ok::<_, String>(Some((loaded, files, first, print)))
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.loading = false;
                match result {
                    Ok(None) => {}
                    Ok(Some((loaded, files, first, print))) => {
                        view.fingerprint = print;
                        view.which = loaded.which;
                        view.diff.update(cx, |d, cx| d.set_files(files, cx));
                        view.first_lines = Arc::new(first);
                        view.attribution.clear();
                        let branch = loaded.target.clone().filter(|_| loaded.which == Which::Branch);
                        view.loaded = Some(loaded);
                        if let Some(target) = branch {
                            view.attribute(target, generation, cx);
                        }
                    }
                    Err(e) => view.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Finds who last changed each hunk of the branch (one git diff per turn snapshot), then labels the hunks.
    fn attribute(&mut self, target: Target, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { bca_app_core::changes::attribute(&target) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |view, cx| {
                if view.generation == generation {
                    view.attribution = found.unwrap_or_default();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn show(&mut self, which: Which, cx: &mut Context<Self>) {
        self.which = which;
        self.composer = None;
        self.reload(cx);
    }

    fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.split = split;
        self.diff.update(cx, |d, cx| d.set_mode(if split { DiffMode::Split } else { DiffMode::Unified }, cx));
        cx.notify();
    }

    // ---- The review ----------------------------------------------------------------------------------------------

    fn persist(&mut self) {
        if let Err(e) = bca::review::save(&self.core.cfg.home, &self.agent, &self.pending) {
            self.note = Some(format!("The review could not be saved: {e}").into());
        }
    }

    /// Opens the comment box for the lines of `range` (one side), keeping what was typed for another range.
    fn compose(&mut self, range: &DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        let (start, end) = if range.side() == range.end_side() {
            (range.start().min(range.end()) as u32, range.start().max(range.end()) as u32)
        } else {
            (range.start() as u32, range.start() as u32)
        };
        let typed = self.composer.as_ref().filter(|c| c.editing.is_none()).map(|c| c.input.read(cx).value().to_string()).unwrap_or_default();
        self.open_composer(range.path().to_string(), range.side(), (start, end), None, typed, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_composer(&mut self, path: String, side: DiffSide, (start, end): (u32, u32), editing: Option<u64>, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("Comment on these lines").default_value(text));
        input.update(cx, |s, cx| s.focus(window, cx));
        self.composer = Some(Composer { path, side, start, end, editing, input });
        cx.notify();
    }

    fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.pending.comments.iter().find(|c| c.id == id).cloned() else { return };
        let side = if c.old_side { DiffSide::Original } else { DiffSide::Modified };
        self.open_composer(c.path, side, (c.start, c.end), Some(id), c.text, window, cx);
    }

    fn delete_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pending.remove(id);
        self.persist();
        cx.notify();
    }

    /// The lines of `path` between `start` and `end` on `side`, as the diff shows them.
    fn quoted(&self, path: &str, side: DiffSide, start: u32, end: u32, cx: &gpui::App) -> Vec<String> {
        let state = self.diff.read(cx);
        let Some(file) = state.files().iter().find(|f| f.path().as_ref() == path) else { return Vec::new() };
        file.source_lines()
            .filter(|(pos, _)| pos.side() == side && (start as usize..=end as usize).contains(&pos.line()))
            .map(|(_, text)| text.to_string())
            .collect()
    }

    fn save_comment(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.composer.take() else { return };
        let text = c.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.composer = Some(c);
            return;
        }
        let quoted = self.quoted(&c.path, c.side, c.start, c.end, cx);
        let view = self.target().map(|t| t.title.clone());
        self.pending.put(LineComment {
            id: c.editing.unwrap_or(0),
            path: c.path,
            start: c.start,
            end: c.end,
            old_side: c.side == DiffSide::Original,
            quoted,
            text,
            view,
        });
        self.persist();
        self.diff.update(cx, |d, cx| d.set_selected_lines(None, cx));
        cx.notify();
    }

    fn set_verdict(&mut self, verdict: Verdict, cx: &mut Context<Self>) {
        self.pending.verdict = verdict;
        self.persist();
        cx.notify();
    }

    /// Queues the review to the agent (and records the sign-off when asked); the pending review then starts over.
    fn send(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target().cloned() else { return };
        let (verdict, comments) = (self.pending.verdict, self.pending.comments.clone());
        let sign = self.sign && verdict == Verdict::Approve && target.live;
        let (home, agent) = (self.core.cfg.home.clone(), self.agent.clone());
        self.sending = true;
        self.note = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { bca_app_core::changes::send_review(&home, &agent, &target, verdict, &comments, sign) })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |view, cx| {
                view.sending = false;
                match result {
                    Ok(said) => {
                        view.pending = Pending::default();
                        view.sign = false;
                        view.composer = None;
                        view.persist();
                        view.note = Some(said.into());
                    }
                    Err(e) => view.note = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- Drawing -------------------------------------------------------------------------------------------------

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let turns = matches!(self.which, Which::Turn(_));
        let title = self.target().map(|t| t.title.clone()).unwrap_or_default();
        let stat = self.loaded.as_ref().filter(|l| l.target.is_some()).map(|l| l.changes.stat().summary());
        h_flex()
            .h(px(40.))
            .px(px(12.))
            .gap(px(6.))
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .child(page::chip("show-turns", "Turns", turns, cx, cx.listener(|v, _, _, cx| v.show(Which::Turn(None), cx))))
            .child(page::chip("show-branch", "Branch", !turns, cx, cx.listener(|v, _, _, cx| v.show(Which::Branch, cx))))
            .child(div().ml(px(8.)).min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).child(title))
            .children(stat.map(|s| div().flex_none().text_size(px(12.)).text_color(theme.muted_foreground).child(s)))
            .when(self.loading, |r| r.child(page::note("Loading…", cx)))
            .child(div().flex_1())
            .child(page::chip("unified", "Unified", !self.split, cx, cx.listener(|v, _, _, cx| v.set_split(false, cx))))
            .child(page::chip("split", "Side by Side", self.split, cx, cx.listener(|v, _, _, cx| v.set_split(true, cx))))
            .child(page::button("refresh-changes", "Refresh", Look::Plain, !self.loading, cx, cx.listener(|v, _, _, cx| v.reload(cx))))
            .into_any_element()
    }

    /// The turns (newest first) and the changed files.
    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut col = v_flex().w(px(250.)).h_full().flex_none().border_r_1().border_color(theme.border);
        if let (Which::Turn(_), Some(loaded)) = (self.which, &self.loaded) {
            let current = self.target().map(|t| t.to.clone());
            let mut list = v_flex().id("turns").max_h(px(240.)).overflow_y_scroll().px(px(6.)).pb(px(6.));
            if loaded.turns.is_empty() {
                list = list.child(div().px(px(6.)).child(page::note("No turns yet: a snapshot is taken when a turn that changed files ends.", cx)));
            }
            for turn in loaded.turns.iter().rev() {
                let on = current.as_deref() == Some(turn.commit.as_str());
                let n = turn.n;
                list = list.child(
                    v_flex()
                        .id(("turn", n as usize))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .when(on, |r| r.bg(theme.primary.opacity(0.14)))
                        .hover(|s| s.bg(theme.list_hover))
                        .child(h_flex().gap(px(6.)).child(div().font_weight(gpui::FontWeight::MEDIUM).child(format!("Turn {n}"))).child(
                            div().text_size(px(11.)).text_color(theme.muted_foreground).child(bca::sign::when(turn.time)),
                        ))
                        .child(div().text_size(px(11.)).text_color(theme.muted_foreground).child(turn.stat.summary()))
                        .on_click(cx.listener(move |v, _, _, cx| v.show(Which::Turn(Some(n)), cx))),
                );
            }
            col = col.child(page::section("Turns", cx)).child(list).child(div().border_b_1().border_color(theme.border));
        }
        let files: Arc<Vec<FileChange>> = Arc::new(self.loaded.as_ref().map(|l| l.changes.files.clone()).unwrap_or_default());
        let this = cx.entity().downgrade();
        let root = self.target().map(|t| t.root.clone());
        let (muted, hover) = (theme.muted_foreground, theme.list_hover);
        let count = files.len();
        let rows = uniform_list("changed-files", count, move |range, _, _| {
            range
                .map(|i| {
                    let f = &files[i];
                    let (this, path, large, root) = (this.clone(), f.path.clone(), f.large, root.clone());
                    let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
                    let detail = if f.large {
                        "too large to show".to_string()
                    } else if f.binary {
                        "binary".to_string()
                    } else {
                        String::new()
                    };
                    h_flex()
                        .id(("file", i))
                        .h(px(24.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(5.))
                        .hover(move |s| s.bg(hover))
                        .child(div().w(px(10.)).flex_none().text_size(px(11.)).text_color(muted).child(f.status.to_string()))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .when(!detail.is_empty(), |r| r.child(div().flex_none().text_size(px(10.5)).text_color(muted).child(detail)))
                        .when(!f.binary, |r| {
                            r.child(div().flex_none().text_size(px(11.)).text_color(rgb(ADDED)).child(format!("+{}", f.added)))
                                .child(div().flex_none().text_size(px(11.)).text_color(rgb(REMOVED)).child(format!("-{}", f.removed)))
                        })
                        .on_click(move |_, _, cx| {
                            if large {
                                if let Some(root) = &root {
                                    open_in_editor(root, &path, None, cx);
                                }
                                return;
                            }
                            let _ = this.update(cx, |v, cx| v.diff.update(cx, |d, cx| d.scroll_to_file(&path, cx)));
                        })
                })
                .collect()
        })
        .flex_1()
        .px(px(6.));
        col.child(page::section(format!("Files ({count})"), cx)).child(rows).into_any_element()
    }

    /// The comment cards and "who changed this" labels under diff lines.
    fn annotations(&self) -> (Vec<DiffAnnotation>, HashMap<SharedString, Card>) {
        let view = self.target().map(|t| t.title.clone());
        let mut list = Vec::new();
        let mut cards = HashMap::new();
        for c in self.pending.comments.iter().filter(|c| c.view == view) {
            let id: SharedString = format!("comment-{}", c.id).into();
            let side = if c.old_side { DiffSide::Original } else { DiffSide::Modified };
            list.push(DiffAnnotation::line(ElementId::Name(id.clone()), DiffLinePosition::new(c.path.clone(), side, c.end as usize)));
            cards.insert(id, Card::Comment(c.clone()));
        }
        for (i, a) in self.attribution.iter().enumerate() {
            let id: SharedString = format!("who-{i}").into();
            let side = if a.removed_only { DiffSide::Original } else { DiffSide::Modified };
            list.push(DiffAnnotation::line(ElementId::Name(id.clone()), DiffLinePosition::new(a.path.clone(), side, a.line as usize)));
            cards.insert(id, Card::Who(format!("{} · turn {}", a.agent, a.turn)));
        }
        (list, cards)
    }

    fn diff_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(loaded) = &self.loaded else {
            let text = self.error.clone().unwrap_or_else(|| "Loading…".into());
            return div().p(px(24.)).child(page::note(text, cx)).into_any_element();
        };
        let Some(target) = &loaded.target else {
            return div().p(px(24.)).child(page::note("Nothing to compare yet.", cx)).into_any_element();
        };
        if loaded.changes.files.is_empty() {
            return div().p(px(24.)).child(page::note("No changes.", cx)).into_any_element();
        }
        let large: Vec<&str> = loaded.changes.files.iter().filter(|f| f.large).map(|f| f.path.as_str()).collect();
        let (annotations, cards) = self.annotations();
        let cards = Rc::new(cards);
        let this = cx.entity().downgrade();
        let adder = this.clone();
        let (root, first) = (target.root.clone(), self.first_lines.clone());
        let diff = Diff::new(&self.diff)
            .hover_highlight(DiffHoverHighlight::Line)
            .annotations(annotations)
            .render_annotation(move |annotation, _, cx| match annotation.id() {
                ElementId::Name(name) => match cards.get(name) {
                    Some(card) => card_view(card, this.clone(), cx),
                    None => div().into_any_element(),
                },
                _ => div().into_any_element(),
            })
            .render_header_suffix(move |file, _, cx| {
                let (root, path, line) = (root.clone(), file.path().to_string(), first.get(file.path().as_ref()).copied());
                page::button(ElementId::Name(format!("edit-{path}").into()), "Open in Editor", Look::Plain, true, cx, move |_, _, cx| {
                    open_in_editor(&root, &path, line, cx)
                })
            })
            .on_add_annotation(move |range, window, cx| {
                let _ = adder.update(cx, |v, cx| v.compose(range, window, cx));
            })
            .size_full();
        v_flex()
            .size_full()
            .when(!large.is_empty(), |c| {
                let text = format!("Too large to show here (open them from the list): {}", large.join(", "));
                c.child(div().px(px(14.)).py(px(6.)).flex_none().child(page::note(text, cx)))
            })
            .child(div().flex_1().min_h_0().child(diff))
            .into_any_element()
    }

    fn composer_view(&self, c: &Composer, cx: &mut Context<Self>) -> AnyElement {
        let side = if c.side == DiffSide::Original { " (removed)" } else { "" };
        let lines = if c.end > c.start { format!("{}-{}", c.start, c.end) } else { c.start.to_string() };
        let label = if c.editing.is_some() { "Save" } else { "Add Comment" };
        v_flex()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().primary)
            .child(div().text_size(px(12.)).truncate().child(format!("{}:{lines}{side}", c.path)))
            .child(Textarea::new(&c.input))
            .child(
                h_flex()
                    .gap(px(6.))
                    .justify_end()
                    .child(page::button("comment-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|v, _, _, cx| {
                        v.composer = None;
                        cx.notify();
                    })))
                    .child(page::button("comment-save", label, Look::Primary, true, cx, cx.listener(|v, _, _, cx| v.save_comment(cx)))),
            )
            .into_any_element()
    }

    /// The review being written: its comments, the verdict, the sign-off choice and Send Review.
    fn review_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let comments: Vec<LineComment> = self.pending.comments.clone();
        let mut list = v_flex().id("review-comments").flex_1().min_h_0().overflow_y_scroll().gap(px(8.));
        if comments.is_empty() && self.composer.is_none() {
            list = list.child(page::note("Click a line number (shift-click for more lines) or the + beside a line to comment.", cx));
        }
        if let Some(c) = &self.composer {
            list = list.child(self.composer_view(c, cx));
        }
        let this = cx.entity().downgrade();
        for c in comments {
            let (path, side, line) = (c.path.clone(), if c.old_side { DiffSide::Original } else { DiffSide::Modified }, c.start as usize);
            let elsewhere = c.view != self.target().map(|t| t.title.clone());
            list = list.child(
                v_flex()
                    .id(("review-comment", c.id as usize))
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.primary)
                            .truncate()
                            .child(format!("{}{}", c.place(), c.view.as_ref().filter(|_| elsewhere).map(|v| format!(" · {v}")).unwrap_or_default())),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let position = DiffLinePosition::new(path.clone(), side, line);
                        v.diff.update(cx, |d, cx| d.scroll_to_line(position, cx));
                    }))
                    .child(card_view(&Card::Comment(c), this.clone(), cx)),
            );
        }
        let verdict = self.pending.verdict;
        let live = self.target().is_some_and(|t| t.live);
        let can_send = self.target().is_some() && !self.sending && (verdict == Verdict::Approve || !self.pending.comments.is_empty());
        let mut verdicts = h_flex().gap(px(4.)).flex_wrap();
        for v in Verdict::ALL {
            verdicts = verdicts.child(page::chip(("verdict", v as usize), v.label(), verdict == v, cx, cx.listener(move |view, _, _, cx| view.set_verdict(v, cx))));
        }
        v_flex()
            .w(px(300.))
            .h_full()
            .flex_none()
            .p(px(12.))
            .gap(px(10.))
            .border_l_1()
            .border_color(theme.border)
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!("Review ({})", self.pending.comments.len())))
            .child(list)
            .child(verdicts)
            .when(live && verdict == Verdict::Approve, |c| {
                let this = this.clone();
                c.child(Checkbox::new("record-signoff").label("Record sign-off").checked(self.sign).on_click(move |on, _, cx| {
                    let on = *on;
                    let _ = this.update(cx, |v, cx| {
                        v.sign = on;
                        cx.notify();
                    });
                }))
            })
            .when_some(self.note.clone(), |c, n| c.child(page::note(n, cx)))
            .child(page::button("send-review", if self.sending { "Sending…" } else { "Send Review" }, Look::Primary, can_send, cx, cx.listener(|v, _, _, cx| v.send(cx))))
            .into_any_element()
    }
}

/// A comment (with Edit and Delete) or a "who changed this" label.
fn card_view(card: &Card, this: WeakEntity<ChangesView>, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    match card {
        Card::Who(label) => div().px(px(12.)).py(px(1.)).text_size(px(10.5)).text_color(theme.muted_foreground).child(label.clone()).into_any_element(),
        Card::Comment(c) => {
            let (edit, delete, id) = (this.clone(), this, c.id);
            v_flex()
                .mx(px(8.))
                .my(px(4.))
                .p(px(8.))
                .gap(px(6.))
                .rounded(px(7.))
                .bg(theme.muted)
                .border_1()
                .border_color(theme.border)
                .child(div().text_size(px(12.5)).child(c.text.clone()))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(page::button(("comment-edit", id as usize), "Edit", Look::Plain, true, cx, move |_, window, cx| {
                            let _ = edit.update(cx, |v, cx| v.edit_comment(id, window, cx));
                        }))
                        .child(page::button(("comment-delete", id as usize), "Delete", Look::Danger, true, cx, move |_, _, cx| {
                            let _ = delete.update(cx, |v, cx| v.delete_comment(id, cx));
                        })),
                )
                .into_any_element()
        }
    }
}

impl Render for ChangesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().is_dark();
        if dark != self.dark {
            self.dark = dark;
            self.diff.update(cx, |d, cx| d.set_syntax_highlighter(highlighter(dark), cx));
        }
        if self.focus_diff && self.loaded.is_some() && self.root_focus.is_focused(_window) {
            self.focus_diff = false;
            let (diff, root) = (self.diff.focus_handle(cx), self.root_focus.clone());
            // Only if the view still has focus then: a quick second ⌘D may have gone back to the terminal.
            _window.on_next_frame(move |window, cx| {
                if root.is_focused(window) {
                    window.focus(&diff, cx);
                }
            });
        }
        let theme = cx.theme().clone();
        v_flex()
            .track_focus(&self.root_focus)
            .size_full()
            .bg(theme.background)
            .child(self.toolbar(cx))
            .when_some(self.error.clone().filter(|_| self.loaded.is_some()), |c, e| c.child(div().px(px(14.)).py(px(6.)).child(page::error(e))))
            .child(h_flex().flex_1().min_h_0().child(self.sidebar(cx)).child(div().flex_1().min_w_0().h_full().child(self.diff_view(cx))).child(self.review_panel(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_in_editor_goes_to_each_files_first_change() {
        let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n\
                     diff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n";
        let first = first_changed_lines(patch);
        assert_eq!(first.get("a.rs"), Some(&2));
        assert_eq!(first.get("gone.rs"), Some(&1));
    }
}
