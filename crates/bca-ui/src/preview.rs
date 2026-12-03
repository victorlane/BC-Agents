//! A file tab (the Tauri app's `preview.ts`): Markdown rendered (and editable), text and code in a monospace list
//! with line numbers, images, Word documents as rich text on macOS; anything else gets "Open with Default App".

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::filepreview::Preview;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, ScrollStrategy, SharedString,
    Styled, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme, h_flex, v_flex};
use std::sync::Arc;

enum Shown {
    Loading,
    Failed(String),
    Ready(Preview),
}

pub struct FilePreview {
    core: Arc<AppCore>,
    path: String,
    line: Option<u32>,
    shown: Shown,
    /// Text files, split once for the line list.
    lines: Arc<Vec<SharedString>>,
    scroll: UniformListScrollHandle,
    /// Markdown being edited: the editor and the text it started from (the save checks the file still has it).
    editing: Option<(Entity<TextareaState>, String)>,
    note: Option<SharedString>,
}

impl EventEmitter<PageEvent> for FilePreview {}

impl FilePreview {
    pub fn new(core: Arc<AppCore>, path: String, line: Option<u32>, cx: &mut Context<Self>) -> Self {
        let mut this = FilePreview {
            core,
            path,
            line,
            shown: Shown::Loading,
            lines: Arc::new(Vec::new()),
            scroll: UniformListScrollHandle::new(),
            editing: None,
            note: None,
        };
        this.reload(cx);
        this
    }

    /// Jumps to `line` (1-based) once shown.
    pub fn go_to(&mut self, line: Option<u32>, cx: &mut Context<Self>) {
        self.line = line;
        if let Some(l) = line {
            self.scroll.scroll_to_item(l.saturating_sub(1) as usize, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let (core, path) = (self.core.clone(), self.path.clone());
        self.editing = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { core.file_preview(&path) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |fp, cx| {
                fp.shown = match result {
                    Ok(p) => {
                        if let Preview::Text(text) = &p {
                            fp.lines = Arc::new(text.lines().map(|l| SharedString::from(l.replace('\t', "    "))).collect());
                            if let Some(l) = fp.line {
                                fp.scroll.scroll_to_item(l.saturating_sub(1) as usize, ScrollStrategy::Center);
                            }
                        }
                        Shown::Ready(p)
                    }
                    Err(e) => Shown::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn open_externally(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.core.path_open(&self.path) {
            cx.emit(PageEvent::Error(e));
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Ready(Preview::Markdown(text)) = &self.shown else { return };
        let text = text.clone();
        let state = cx.new(|cx| TextareaState::new(window, cx).rows(24).default_value(text.clone()));
        state.update(cx, |s, cx| s.focus(window, cx));
        self.editing = Some((state, text));
        self.note = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some((state, original)) = &self.editing else { return };
        let text = state.read(cx).value().to_string();
        match self.core.file_save(&self.path, original, &text) {
            Ok(()) => {
                self.shown = Shown::Ready(Preview::Markdown(text));
                self.editing = None;
                self.note = Some("Saved.".into());
            }
            Err(e) => self.note = Some(e.into()),
        }
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let markdown = matches!(self.shown, Shown::Ready(Preview::Markdown(_)));
        let editing = self.editing.is_some();
        let reveal = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
        let path = self.path.clone();
        h_flex()
            .h(px(44.))
            .px(px(16.))
            .gap(px(8.))
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .child(page::icon("file-text").size(px(15.)).text_color(theme.primary))
            .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(self.path.clone()))
            .when_some(self.note.clone(), |r, n| r.child(page::note(n, cx)))
            .when(markdown && !editing, |r| {
                r.child(page::button("md-edit", "Edit", Look::Plain, true, cx, cx.listener(|fp, _, w, cx| fp.edit(w, cx))))
            })
            .when(editing, |r| {
                r.child(page::button("md-cancel", "Cancel", Look::Plain, true, cx, cx.listener(|fp, _, _, cx| {
                    fp.editing = None;
                    cx.notify();
                })))
                .child(page::button("md-save", "Save", Look::Primary, true, cx, cx.listener(|fp, _, _, cx| fp.save(cx))))
            })
            .when(!editing, |r| {
                r.child(page::button("reload", "Reload", Look::Plain, true, cx, cx.listener(|fp, _, _, cx| {
                    fp.note = None;
                    fp.reload(cx);
                })))
            })
            .child(page::button("open", "Open with Default App", Look::Plain, true, cx, cx.listener(|fp, _, _, cx| fp.open_externally(cx))))
            .child(page::button("reveal", reveal, Look::Plain, true, cx, move |_, _, _| {
                let _ = bca::platform::reveal(&path);
            }))
            .into_any_element()
    }

    fn text_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let lines = self.lines.clone();
        let highlight = self.line.map(|l| l.saturating_sub(1) as usize);
        let digits = lines.len().max(1).to_string().len();
        let mono: SharedString = if cfg!(windows) { "Cascadia Mono".into() } else { "Menlo".into() };
        let (muted, hl) = (theme.muted_foreground, theme.primary.opacity(0.12));
        // Coloured line by line as each comes into view, with the Changes tab's highlighter.
        let (language, palette) = (crate::syntax::language_of(&self.path), crate::syntax::Palette::new(theme.is_dark()));
        uniform_list("lines", lines.len(), move |range, _, _| {
            range
                .map(|i| {
                    let text = gpui::StyledText::new(lines[i].clone()).with_highlights(crate::syntax::highlight(language, &lines[i], &palette));
                    h_flex()
                        .id(i)
                        .h(px(19.))
                        .px(px(12.))
                        .when(highlight == Some(i), |r| r.bg(hl))
                        .child(div().w(px(9. * digits as f32 + 14.)).flex_none().text_color(muted).child((i + 1).to_string()))
                        .child(div().whitespace_nowrap().child(text))
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
        .py(px(8.))
        .font_family(mono)
        .text_size(px(12.5))
        .into_any_element()
    }

    fn external(&self, reason: &str, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(page::icon("external-link").size(px(28.)).text_color(cx.theme().muted_foreground))
            .child(div().max_w(px(460.)).text_center().child(reason.to_string()))
            .child(page::button("open-big", "Open with Default App", Look::Primary, true, cx, cx.listener(|fp, _, _, cx| fp.open_externally(cx))))
            .into_any_element()
    }
}

impl Render for FilePreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body: AnyElement = match &self.shown {
            Shown::Loading => div().p(px(24.)).child(page::note("Loading…", cx)).into_any_element(),
            Shown::Failed(e) => div().p(px(24.)).child(page::error(e.clone())).into_any_element(),
            Shown::Ready(Preview::Markdown(_)) if self.editing.is_some() => {
                let (state, _) = self.editing.as_ref().expect("editing");
                div().size_full().p(px(16.)).child(Textarea::new(state).h_full()).into_any_element()
            }
            Shown::Ready(Preview::Markdown(text)) => {
                // Web links go to the browser; links to other files open in a file tab, relative to this file.
                let this = cx.entity().downgrade();
                let dir = std::path::Path::new(&self.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let view = TextView::markdown("md", text.clone()).selectable(true).on_link_click(move |url, _, _, cx| {
                    let url = url.to_string();
                    if url.contains("://") || url.starts_with("mailto:") {
                        let _ = bca::platform::open_target(&url);
                        return;
                    }
                    let (written, _) = bca_app_core::filepreview::split_location(url.split('#').next().unwrap_or(&url));
                    let home = bca::platform::home_dir().to_string_lossy().into_owned();
                    if let Some(found) = bca_app_core::files::resolve(&written, &dir, &home) {
                        let _ = this.update(cx, |_, cx| cx.emit(PageEvent::OpenFile(found.path)));
                    }
                });
                div()
                    .id("markdown")
                    .size_full()
                    .overflow_y_scroll()
                    .child(div().max_w(px(860.)).px(px(32.)).py(px(20.)).child(view))
                    .into_any_element()
            }
            Shown::Ready(Preview::Html(html)) => div()
                .id("html")
                .size_full()
                .overflow_y_scroll()
                .child(div().max_w(px(860.)).px(px(32.)).py(px(20.)).child(TextView::html("doc", html.clone()).selectable(true)))
                .into_any_element(),
            Shown::Ready(Preview::Text(_)) => self.text_list(cx),
            Shown::Ready(Preview::Image(path)) => div()
                .size_full()
                .p(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.muted)
                .child(gpui::img(path.clone()).max_w_full().max_h_full().object_fit(gpui::ObjectFit::Contain))
                .into_any_element(),
            Shown::Ready(Preview::Folder) => self.external("This is a folder.", cx),
            Shown::Ready(Preview::External(reason)) => {
                let reason = reason.clone();
                self.external(&reason, cx)
            }
        };
        v_flex().size_full().bg(theme.background).child(self.header(cx)).child(div().flex_1().min_h_0().child(body))
    }
}
