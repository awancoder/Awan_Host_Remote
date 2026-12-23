//! Files open in the File Editor: one tab each, with its own draft, cursor and
//! undo history.
use super::*;
use crate::tab_text::{TAB_WIDTH, TabText};
use gpui_kit::component::input::{EditorState, TabSize};
use gpui_kit::component::tooltip::Tooltip;

/// Open tabs are capped so drafts and undo history cannot grow without bound.
const MAX_OPEN_FILES: usize = 12;

pub(super) struct EditorDoc {
    pub(super) path: String,
    /// `user@[address]:port` the file was read from.
    pub(super) host: String,
    pub(super) text: Entity<EditorState>,
    /// Content as last read or written; the draft is dirty when it differs.
    pub(super) original: String,
    /// `None` after a failed save: the file has to be reloaded before saving.
    pub(super) revision: Option<String>,
    /// Set when the file's tabs are shown as spaces and put back on save.
    pub(super) tabs: Option<TabText>,
    /// Markdown files: show the rendered preview instead of the text editor.
    pub(super) preview: bool,
}

impl EditorDoc {
    pub(super) fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Compares in place, so checking every tab copies no file content.
    pub(super) fn dirty(&self, cx: &App) -> bool {
        self.text.read(cx).text() != self.original.as_str()
    }

    /// The draft as it is written to a file, tabs included.
    pub(super) fn content(&self, cx: &App) -> String {
        let draft = self.text.read(cx).value();
        match &self.tabs {
            Some(tabs) => tabs.restore(&draft),
            None => draft.to_string(),
        }
    }
}

/// A read waiting for its reply.
pub(super) struct PendingRead {
    host: String,
    /// Set once discarding the open draft of that file has been confirmed.
    replace_draft: bool,
}

/// A save waiting for its reply, so the result lands on the right tab even if
/// another one is in view by then.
pub(super) struct PendingSave {
    pub(super) host: String,
    path: String,
    /// The draft as shown, and as sent.
    text: String,
    content: String,
}

impl AwanApp {
    pub(super) fn active_doc(&self) -> Option<&EditorDoc> {
        self.editor_docs.get(self.editor_active)
    }

    fn doc_index(&self, host: &str, path: &str) -> Option<usize> {
        self.editor_docs.iter().position(|doc| doc.path == path && doc.host == host)
    }

    /// Whether `path` names the file in view, which turns Open into Reload.
    pub(super) fn path_is_active(&self, path: &str) -> bool {
        self.active_doc()
            .is_some_and(|doc| doc.path == path && self.editor_host_string().as_deref() == Some(doc.host.as_str()))
    }

    pub(super) fn activate_doc(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.editor_docs.get(index) else { return; };
        let path = doc.path.clone();
        let text = doc.text.clone();
        let preview = doc.preview;
        self.editor_active = index;
        self.editor_path_input.update(cx, |state, cx| state.set_value(path, window, cx));
        self.editor_message = None;
        self.narrow_pane_open = false;
        self.editor_tab_scroll.scroll_to_item(index);
        // So typing and shortcuts reach the file now in view. Deferred, since a
        // dialog being confirmed is still open here; and only on this page, so
        // a slow read cannot take the keyboard from the terminal.
        if !preview {
            cx.defer_in(window, move |this, window, cx| {
                if this.page == Page::Editor && !window.has_active_dialog(cx) {
                    text.update(cx, |state, cx| state.focus(window, cx));
                }
            });
        }
        cx.notify();
    }

    pub(super) fn cycle_doc(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.editor_docs.len();
        if count < 2 { return; }
        let step = if backwards { count - 1 } else { 1 };
        self.activate_doc((self.editor_active + step) % count, window, cx);
    }

    /// Opens `path` in a tab, or switches to the tab that already has it.
    pub(super) fn select_remote_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.editor_host_string() else { return; };
        if let Some(index) = self.doc_index(&host, &path) {
            self.activate_doc(index, window, cx);
            return;
        }
        if self.terminal().file_busy { return; }
        if self.editor_docs.len() >= MAX_OPEN_FILES {
            let message = match self.lang {
                Language::English => format!("{MAX_OPEN_FILES} files are open. Close a tab first."),
                Language::Indonesian => format!("{MAX_OPEN_FILES} file sedang dibuka. Tutup salah satu tab dulu."),
            };
            window.push_notification(message, cx);
            return;
        }
        self.open_remote_file(path, false, cx);
    }

    /// Opens whatever is typed in the path bar.
    pub(super) fn open_typed_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal().connected { return; }
        let path = self.editor_path_input.read(cx).value().to_string();
        if path.is_empty() { return; }
        if self.path_is_active(&path) {
            self.reload_active_doc(window, cx);
        } else {
            self.select_remote_file(path, window, cx);
        }
    }

    fn reload_active_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal().file_busy { return; }
        let Some(doc) = self.active_doc() else { return; };
        let path = doc.path.clone();
        if !doc.dirty(cx) {
            self.open_remote_file(path, false, cx);
            return;
        }
        let t = self.t();
        let description = i18n::discard_draft_desc(self.lang, &path);
        self.confirm_discard(t.editor_discard_draft_title, description, t.editor_discard_draft_ok, window, cx,
            move |this, _, cx| this.open_remote_file(path.clone(), true, cx));
    }

    fn open_remote_file(&mut self, path: String, replace_draft: bool, cx: &mut Context<Self>) {
        let Some(host) = self.editor_host_string() else { return; };
        match self.terminal_mut().request_file(crate::remote_file::Request::Read { path }) {
            Ok(()) => {
                self.editor_pending = Some(PendingRead { host, replace_draft });
                self.editor_save = None;
                self.explorer_browsing = false;
                self.editor_message = None;
                self.narrow_pane_open = false;
            }
            Err(error) => { self.editor_message = Some(error); self.editor_failed = true; }
        }
        cx.notify();
    }

    /// Puts a file that was just read into its tab.
    pub(super) fn show_read_file(&mut self, path: String, revision: String, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.editor_pending.take() else { return; };
        let open = self.doc_index(&pending.host, &path);
        // A path typed another way can resolve to a file that is already open,
        // and a draft can be edited while its reload is under way: it stays
        // unless discarding it was confirmed.
        if let Some(index) = open {
            if !pending.replace_draft && self.editor_docs[index].dirty(cx) {
                self.activate_doc(index, window, cx);
                return;
            }
        }
        let language = language_for_path(&path);
        let fallback_indent = default_indent(&path);
        let tabs = TabText::new(&path, &text);
        let display_text = match &tabs { Some(tabs) => tabs.shown(), None => text };
        // In a tab-indented file the Tab key inserts exactly one saved tab.
        let tab_size = match &tabs {
            Some(tabs) if tabs.indents() => TAB_WIDTH,
            _ => detect_indent_size(&display_text, fallback_indent),
        };
        let index = match open {
            Some(index) => index,
            None => {
                let state = cx.new(|cx| EditorState::new(window, cx).language("plaintext").indent_guides(true));
                self.editor_docs.push(EditorDoc {
                    path,
                    host: pending.host,
                    text: state,
                    original: String::new(),
                    revision: None,
                    tabs: None,
                    preview: false,
                });
                self.editor_docs.len() - 1
            }
        };
        let doc = &mut self.editor_docs[index];
        doc.original = display_text.clone();
        doc.revision = Some(revision);
        doc.tabs = tabs;
        doc.text.update(cx, |state, cx| {
            state.set_value(display_text, window, cx);
            state.set_highlighter(language, cx);
            state.set_indent_guides(true, window, cx);
            state.set_tab_size(TabSize { tab_size, hard_tabs: false }, cx);
        });
        self.activate_doc(index, window, cx);
    }

    /// Whether the draft in view may be written back: same host, connected and
    /// idle, changed, within the size limit, and still holding the revision
    /// the conflict check compares against.
    pub(super) fn can_save_draft(&self, cx: &App) -> bool {
        let Some(doc) = self.active_doc() else { return false; };
        if doc.revision.is_none() || !self.terminal().connected || self.terminal().file_busy { return false; }
        if self.editor_host_string().as_deref() != Some(doc.host.as_str()) { return false; }
        // With tabs the draft is longer than the file; `save_draft` checks it.
        doc.dirty(cx) && (doc.tabs.is_some() || doc.text.read(cx).text().len() <= crate::remote_file::MAX_BYTES)
    }

    pub(super) fn save_draft(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else { return; };
        let Some(revision) = doc.revision.clone() else { return; };
        let save = PendingSave { host: doc.host.clone(), path: doc.path.clone(), text: doc.text.read(cx).value().to_string(), content: doc.content(cx) };
        // Refused here, so the draft keeps its revision and stays saveable.
        if save.content.len() > crate::remote_file::MAX_BYTES {
            self.editor_message = Some(self.t().editor_oversized_warning.into());
            self.editor_failed = true;
            cx.notify();
            return;
        }
        let request = crate::remote_file::Request::Save { path: save.path.clone(), revision, text: save.content.clone() };
        match self.terminal_mut().request_file(request) {
            Ok(()) => { self.editor_save = Some(save); self.editor_message = None; }
            Err(error) => { self.editor_message = Some(error); self.editor_failed = true; }
        }
        cx.notify();
    }

    pub(super) fn apply_saved(&mut self, save: PendingSave, revision: String) {
        let Some(index) = self.doc_index(&save.host, &save.path) else { return; };
        let doc = &mut self.editor_docs[index];
        // What was sent, not what is in the editor: typing during the save
        // stays marked as unsaved.
        doc.original = save.text;
        doc.revision = Some(revision);
        if let Some(tabs) = &mut doc.tabs { tabs.saved(save.content); }
    }

    /// Marks the tab whose save failed and returns the message to show.
    pub(super) fn save_failed(&mut self, save: PendingSave, error: String) -> String {
        let Some(index) = self.doc_index(&save.host, &save.path) else { return error; };
        // The server's copy is now unknown; saving waits for a reload.
        self.editor_docs[index].revision = None;
        if index == self.editor_active { error } else { format!("{}: {error}", self.editor_docs[index].name()) }
    }

    pub(super) fn close_doc(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.editor_docs.get(index) else { return; };
        // The dialog outlives this index, so the tab is found again by editor.
        let id = doc.text.entity_id();
        if !doc.dirty(cx) {
            self.remove_doc(id, window, cx);
            return;
        }
        let path = doc.path.clone();
        let description = match self.lang {
            Language::English => format!("The unsaved changes will be lost.\n{path}"),
            Language::Indonesian => format!("Perubahan yang belum disimpan akan hilang.\n{path}"),
        };
        let title = i18n::tr_lang(self.lang, "Close without saving?", "Tutup tanpa menyimpan?");
        let ok = i18n::tr_lang(self.lang, "Discard & close", "Buang & tutup");
        self.confirm_discard(title, description, ok, window, cx, move |this, window, cx| this.remove_doc(id, window, cx));
    }

    fn remove_doc(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.editor_docs.iter().position(|doc| doc.text.entity_id() == id) else { return; };
        self.editor_docs.remove(index);
        if index < self.editor_active {
            self.editor_active -= 1;
        } else if index == self.editor_active {
            if self.editor_docs.is_empty() {
                self.editor_active = 0;
                self.editor_message = None;
                self.editor_path_input.update(cx, |state, cx| state.set_value("", window, cx));
            } else {
                self.activate_doc(index.min(self.editor_docs.len() - 1), window, cx);
            }
        }
        cx.notify();
    }

    fn confirm_discard(
        &self,
        title: &'static str,
        description: String,
        ok: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let entity = cx.entity();
        let action = std::rc::Rc::new(action);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let action = action.clone();
            alert
                .title(title)
                .description(description.clone())
                .confirm()
                .ok_text(ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| action(this, window, cx));
                    true
                })
        });
    }

    /// The tabs, scrolling sideways when they do not fit.
    pub(super) fn render_editor_tabs(&self, stacked: bool, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let host = self.editor_host_string();
        let border = cx.theme().border;
        let tabs: Vec<AnyElement> = self.editor_docs.iter().enumerate().map(|(index, doc)| {
            let active = index == self.editor_active;
            let name = doc.name().to_string();
            // Marks files from another server, and tells equal names apart.
            let hint = if host.as_deref() != Some(doc.host.as_str()) {
                doc.host.split(['[', ']']).nth(1).map(str::to_string)
            } else if self.editor_docs.iter().enumerate().any(|(other, peer)| other != index && peer.name() == doc.name()) {
                doc.path.rsplit('/').nth(1).map(str::to_string)
            } else {
                None
            };
            let (icon, icon_color) = file_icon(&name, cx);
            let dirty = doc.dirty(cx);
            let path = doc.path.clone();
            h_flex().id(("editor-tab", index)).relative().h_full().flex_shrink_0().max_w(px(260.))
                .items_center().gap_1p5().pl_3().pr_1().border_r_1().border_color(border).cursor_pointer()
                .when(stacked && index == 0, |el| el.rounded_tl(EDITOR_INNER_RADIUS))
                .when(active, |el| el.bg(cx.theme().background))
                .when(!active, |el| {
                    el.text_color(cx.theme().muted_foreground).hover(|style| style.bg(cx.theme().background.opacity(0.6)))
                })
                .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.activate_doc(index, window, cx)))
                .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_doc(index, window, cx)))
                .when(active, |el| el.child(div().absolute().top_0().left_0().right_0().h(px(2.)).bg(cx.theme().blue)))
                .child(Icon::new(icon).small().text_color(icon_color).flex_shrink_0())
                .child(div().min_w_0().truncate().text_sm().when(active, |el| el.font_bold()).child(name))
                .children(hint.map(|hint| {
                    div().min_w_0().truncate().text_xs().text_color(cx.theme().muted_foreground).child(hint)
                }))
                .when(dirty, |el| el.child(div().size(px(8.)).flex_shrink_0().rounded(px(4.)).bg(cx.theme().yellow)))
                .child(Button::new(("editor-tab-close", index)).xsmall().ghost().icon(Lucide::X)
                    .tooltip(i18n::tr_lang(lang, "Close (Ctrl+W)", "Tutup (Ctrl+W)"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Otherwise the tab's own click would run as well.
                        cx.stop_propagation();
                        this.close_doc(index, window, cx);
                    })))
                .into_any_element()
        }).collect();
        h_flex().id("editor-tabs").flex_1().min_w_0().h_full()
            .overflow_x_scroll().track_scroll(&self.editor_tab_scroll)
            .children(tabs)
            .into_any_element()
    }
}
