//! The Logs page: the system journal and files under `/var/log`.
use super::system_ui::*;
use super::*;
use crate::live::{Kind, LogQuery, LogSource};

impl AwanApp {
    /// Switches what the page reads; the new log is fetched right away.
    pub(super) fn show_log(&mut self, query: LogQuery, cx: &mut Context<Self>) {
        let live = &mut self.terminal_mut().live;
        live.log = query;
        live.reset(Kind::Logs);
        cx.notify();
    }

    pub(super) fn render_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Logs);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Logs, cx);
        let query = self.terminal().live.log.clone();
        let mut content = v_flex().flex_1().min_h_0().size_full().min_w_0().p(layout.page_pad()).gap_2p5().child(status);

        let mut sources = h_flex().w_full().gap_1p5().items_center().flex_wrap();
        for (index, source) in LogSource::ALL.into_iter().enumerate() {
            let label = match source {
                LogSource::All => i18n::tr_lang(lang, "Journal", "Journal"),
                LogSource::Errors => i18n::tr_lang(lang, "Errors", "Error"),
                LogSource::Auth => i18n::tr_lang(lang, "Sign-ins", "Login"),
                LogSource::Kernel => "Kernel",
                LogSource::Unit => "Service",
                LogSource::File => i18n::tr_lang(lang, "Files", "File"),
            };
            sources = sources.child(filter_chip(("log-source", index), label, None, query.source == source)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let lines = this.terminal().live.log.lines;
                    let target = if source == LogSource::Unit { this.sys.log_unit.read(cx).value().trim().to_string() } else { String::new() };
                    this.show_log(LogQuery { source, target, lines }, cx);
                })));
        }
        sources = sources.child(div().w(px(12.)));
        for lines in [100u32, 300, 1000] {
            sources = sources.child(filter_chip(("log-lines", lines as usize), &lines.to_string(), None, query.lines == lines)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let query = LogQuery { lines, ..this.terminal().live.log.clone() };
                    this.show_log(query, cx);
                })));
        }
        content = content.child(sources);

        if query.source == LogSource::Unit {
            content = content.child(h_flex().w_full().gap_2().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&self.sys.log_unit)))
                .child(Button::new("log-unit-show").small().primary().label(i18n::tr_lang(lang, "Show", "Tampilkan"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let target = this.sys.log_unit.read(cx).value().trim().to_string();
                        let lines = this.terminal().live.log.lines;
                        this.show_log(LogQuery { source: LogSource::Unit, target, lines }, cx);
                    }))));
        }

        let Some(report) = self.terminal().live.data[Kind::Logs.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Logs, cx)).into_any_element();
        };
        let limited = report.get("limited").is_some();
        let truncated = report.get("truncated").is_some();
        let errors = report_errors(report, cx);
        let files: Vec<(String, u64)> = report.rows.iter()
            .filter(|row| row.len() == 3 && row[0] == "file")
            .map(|row| (row[1].clone(), row[2].parse().unwrap_or(0)))
            .collect();
        let needle = needle(&self.sys.log_search, cx);
        let lines: Vec<&str> = report.rows.iter()
            .filter(|row| row.len() == 2 && row[0] == "line")
            .map(|row| row[1].as_str())
            .filter(|line| needle.is_empty() || line.to_lowercase().contains(&needle))
            .collect();
        let count = lines.len();
        let text = lines.join("\n");

        let muted = cx.theme().muted_foreground;
        content = content.children(errors);
        if limited {
            content = content.child(notice_row(Lucide::Info, cx.theme().yellow, px(8.), i18n::tr_lang(lang,
                "This account only sees part of the journal. Root, or the adm group, sees all of it.",
                "Akun ini hanya melihat sebagian journal. Root atau grup adm dapat melihat semuanya.",
            )));
        }
        if truncated {
            content = content.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                "Very long output: only the newest part is shown.", "Output sangat panjang: hanya bagian terbaru yang ditampilkan.",
            )));
        }

        if query.source == LogSource::File {
            let mut chooser = h_flex().w_full().gap_1p5().items_center().flex_wrap().p_2();
            for (index, (path, size)) in files.iter().enumerate() {
                let target = path.clone();
                chooser = chooser.child(Button::new(("log-file", index)).xsmall().outline().selected(query.target == *path)
                    .label(format!("{} ({})", path.trim_start_matches("/var/log/"), format_bytes(*size)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let lines = this.terminal().live.log.lines;
                        this.show_log(LogQuery { source: LogSource::File, target: target.clone(), lines }, cx);
                    })));
            }
            if files.is_empty() {
                chooser = chooser.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                    "No log file was found under /var/log.", "Tidak ada file log di /var/log.",
                )));
            }
            content = content.child(surface_card(cx).flex_shrink_0().child(
                div().id("log-files").w_full().max_h(px(130.)).overflow_y_scroll().child(chooser),
            ));
        }

        if text != self.sys.log_shown {
            self.sys.log_shown = text.clone();
            self.sys.log_editor.update(cx, |state, cx| state.set_value(&text, window, cx));
        }
        let copied = text.clone();
        content = content.child(h_flex().w_full().gap_2().items_center()
            .child(div().flex_1().min_w_0().child(Input::new(&self.sys.log_search)))
            .child(div().flex_shrink_0().text_xs().text_color(muted).child(format!("{count} {}", i18n::tr_lang(lang, "lines", "baris"))))
            .child(Button::new("log-copy").small().ghost().icon(Lucide::Copy).label(i18n::tr_lang(lang, "Copy", "Salin")).disabled(count == 0)
                .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone())))));

        let body = if count == 0 {
            let waiting = query.target.is_empty() && matches!(query.source, LogSource::Unit | LogSource::File);
            let message = if !waiting {
                i18n::tr_lang(lang, "No log lines.", "Tidak ada baris log.")
            } else if query.source == LogSource::Unit {
                i18n::tr_lang(lang, "Type a service name and press Show.", "Ketik nama service lalu tekan Tampilkan.")
            } else {
                i18n::tr_lang(lang, "Choose a file above.", "Pilih file di atas.")
            };
            empty_body(Lucide::ScrollText, muted, message)
        } else {
            let theme = cx.theme();
            div().flex_1().min_h_0().w_full()
                .child(gpui_kit::component::input::Editor::new(&self.sys.log_editor).font_family(theme.mono_font_family.clone()).h_full())
                .into_any_element()
        };
        content.child(surface_card(cx).flex_1().min_h(px(180.)).child(body)).into_any_element()
    }
}
