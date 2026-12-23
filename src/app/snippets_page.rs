//! The Snippets page: commands saved on this computer, run in the active
//! host's terminal.
use gpui_kit::component::input::Textarea;

use super::system_ui::*;
use super::*;
use crate::snippets::{MAX_COMMAND, Snippet};

impl AwanApp {
    pub(super) fn render_snippets(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let layout = self.layout();
        let theme = cx.theme();
        let (muted, blue, chip) = (theme.muted_foreground, theme.blue, theme.muted.opacity(0.4));
        let target = self.active_host().filter(|_| self.terminal().connected).map(|host| host.name.clone());

        let mut content = v_flex().w_full().min_w_0().p(layout.page_pad()).gap_3()
            .child(h_flex().w_full().gap_2().items_center().flex_wrap()
                .child(div().flex_1().min_w(px(200.)).text_xs().text_color(muted).child(match &target {
                    Some(name) => format!("{} {name}.", i18n::tr_lang(lang, "Run sends the command to the terminal of", "Jalankan akan mengirim perintah ke terminal")),
                    None => i18n::tr_lang(lang, "Connect a host to run a snippet.", "Hubungkan host untuk menjalankan snippet.").to_string(),
                }))
                .child(Button::new("snippet-add").small().primary().icon(IconName::Plus).label(i18n::tr_lang(lang, "New snippet", "Snippet baru"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_snippet_dialog(None, window, cx)))));

        if self.sys.snippets.is_empty() {
            content = content.child(surface_card(cx).p_6().child(empty_body(Lucide::SquareTerminal, blue, i18n::tr_lang(lang,
                "Save the commands you type often.", "Simpan perintah yang sering Anda ketik.",
            ))));
        }
        for (index, snippet) in self.sys.snippets.iter().enumerate() {
            let preview: Vec<String> = snippet.command.lines().take(4).map(str::to_string).collect();
            let more = snippet.command.lines().count() > preview.len();
            let copied = snippet.command.clone();
            let mut code = v_flex().w_full().min_w_0().p_2p5().rounded(px(8.)).bg(chip);
            for line in preview {
                code = code.child(div().w_full().text_xs().font_family("monospace").truncate().child(line));
            }
            if more {
                code = code.child(div().text_xs().text_color(muted).child("..."));
            }
            content = content.child(surface_card(cx).p_3p5().gap_2()
                .child(h_flex().w_full().min_w_0().gap_2().items_center()
                    .child(div().flex_1().min_w_0().text_sm().font_bold().truncate().child(snippet.name.clone()))
                    .child(Button::new(("snippet-run", index)).small().primary().icon(Lucide::Play).label(i18n::tr_lang(lang, "Run", "Jalankan"))
                        .disabled(target.is_none())
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_snippet_run(index, window, cx))))
                    .child(Button::new(("snippet-copy", index)).small().ghost().icon(Lucide::Copy).tooltip(i18n::tr_lang(lang, "Copy", "Salin"))
                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()))))
                    .child(Button::new(("snippet-edit", index)).small().ghost().icon(Lucide::Pencil).tooltip("Edit")
                        .on_click(cx.listener(move |this, _, window, cx| this.open_snippet_dialog(Some(index), window, cx))))
                    .child(Button::new(("snippet-delete", index)).small().ghost().icon(Lucide::Trash).tooltip(i18n::tr_lang(lang, "Delete", "Hapus"))
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_snippet_delete(index, window, cx)))))
                .child(code));
        }
        content.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
            "Snippets are stored as plain text on this computer: do not put passwords or tokens in them.",
            "Snippet disimpan sebagai teks biasa di komputer ini: jangan isi password atau token.",
        ))).into_any_element()
    }

    fn save_snippets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = crate::snippets::save(&self.sys.snippets) {
            window.push_notification(format!("{}: {error}", i18n::tr_lang(self.lang, "Unable to save snippets", "Snippet tidak dapat disimpan")), cx);
        }
        cx.notify();
    }

    fn open_snippet_dialog(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        let existing = index.and_then(|index| self.sys.snippets.get(index).cloned());
        let name = self.sys.snippet_name.clone();
        let command = self.sys.snippet_command.clone();
        let (old_name, old_command) = existing.map(|snippet| (snippet.name, snippet.command)).unwrap_or_default();
        name.update(cx, |input, cx| input.set_value(old_name, window, cx));
        command.update(cx, |input, cx| input.set_value(old_command, window, cx));
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            dialog
                .title(if index.is_some() { i18n::tr_lang(lang, "Edit snippet", "Edit snippet") } else { i18n::tr_lang(lang, "New snippet", "Snippet baru") })
                .child(Form::new()
                    .child(Field::new().label(i18n::tr_lang(lang, "Name", "Nama")).child(Input::new(&name)))
                    .child(Field::new().label(i18n::tr_lang(lang, "Command", "Perintah")).child(Textarea::new(&command))))
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("snippet-cancel").label(i18n::tr_lang(lang, "Cancel", "Batal"))))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("snippet-submit").primary().label(i18n::tr_lang(lang, "Save", "Simpan")),
                        )),
                )
                // Returning false keeps the dialog (and what was typed) open.
                .on_ok(move |_, window, cx| entity.update(cx, |this, cx| this.submit_snippet(index, window, cx)))
        });
    }

    fn submit_snippet(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.sys.snippet_name.read(cx).value().trim().to_string();
        let command = self.sys.snippet_command.read(cx).value().trim().to_string();
        if name.is_empty() || command.is_empty() || command.len() > MAX_COMMAND {
            window.push_notification(i18n::tr_lang(self.lang,
                "Enter a name and a command of at most 8 KB.", "Isi nama dan perintah maksimal 8 KB.",
            ), cx);
            return false;
        }
        let snippet = Snippet { name, command };
        match index.and_then(|index| self.sys.snippets.get_mut(index)) {
            Some(existing) => *existing = snippet,
            None => self.sys.snippets.push(snippet),
        }
        self.save_snippets(window, cx);
        true
    }

    fn confirm_snippet_delete(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self.sys.snippets.get(index).cloned() else { return; };
        let lang = self.lang;
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let snippet = snippet.clone();
            alert
                .title(i18n::tr_lang(lang, "Delete snippet?", "Hapus snippet?"))
                .description(snippet.name.clone())
                .confirm()
                .ok_text(i18n::tr_lang(lang, "Delete", "Hapus"))
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| {
                        this.sys.snippets.retain(|existing| *existing != snippet);
                        this.save_snippets(window, cx);
                    });
                    true
                })
        });
    }

    fn confirm_snippet_run(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = self.sys.snippets.get(index).cloned() else { return; };
        let Some(host) = self.active_host().map(|host| host.name.clone()) else { return; };
        let lang = self.lang;
        let title: SharedString = format!("{} {host}?", i18n::tr_lang(lang, "Run on", "Jalankan di")).into();
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let command = snippet.command.clone();
            alert
                .title(title.clone())
                .description(snippet.command.clone())
                .confirm()
                .ok_text(i18n::tr_lang(lang, "Run", "Jalankan"))
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| this.run_snippet(command.clone(), window, cx));
                    true
                })
        });
    }

    fn run_snippet(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let problem = match self.terminal_widget() {
            None => Some(self.t().terminal_not_ready),
            Some(widget) if widget.read(cx).in_alternate_screen() => Some(self.t().terminal_fullscreen_app),
            Some(_) => None,
        };
        match problem {
            Some(problem) => window.push_notification(problem, cx),
            // Enter is a carriage return to a terminal, also between lines.
            None => self.run_in_terminal(command.replace("\r\n", "\n").replace('\n', "\r"), window, cx),
        }
    }
}
