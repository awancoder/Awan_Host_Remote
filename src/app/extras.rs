//! Additions to existing pages: downloads from the file editor's explorer,
//! importing hosts from the SSH config, and disk usage on the Summary page.
use super::*;
use crate::live::Kind;

impl AwanApp {
    /// Asks where to save, then streams the file (or folder archive) there.
    pub(super) fn start_remote_download(&mut self, remote: String, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal().download.is_some() {
            window.push_notification(i18n::tr_lang(self.lang, "Wait for the running download or stop it.", "Tunggu unduhan yang berjalan atau hentikan."), cx);
            return;
        }
        let Some(address) = self.active_address() else { return; };
        let name = remote.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or("download").to_string();
        let suggested = if folder { format!("{name}.tar.gz") } else { name };
        let receiver = cx.prompt_for_new_path(&downloads_dir(), Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return; };
            let _ = this.update_in(cx, |app, window, cx| {
                // The host the file is on, even if another is in view by now.
                if let Some(session) = app.sessions.get_mut(&address) {
                    if let Err(error) = session.terminal.start_download(remote, folder, path) {
                        window.push_notification(error, cx);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn download_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lang = self.lang;
        let download = self.terminal().download.as_ref()?;
        let text = format!("{} {} · {}", i18n::tr_lang(lang, "Downloading", "Mengunduh"), download.name, format_bytes(download.bytes));
        let stopping = download.stopping;
        Some(h_flex().w_full().min_w_0().gap_2().items_center()
            .child(Spinner::new().small().color(cx.theme().blue))
            .child(div().flex_1().min_w_0().text_xs().truncate().child(text))
            .child(Button::new("download-stop").xsmall().outline().disabled(stopping)
                .label(if stopping { i18n::tr_lang(lang, "Stopping", "Menghentikan") } else { i18n::tr_lang(lang, "Stop", "Hentikan") })
                .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().cancel_download(); cx.notify(); })))
            .into_any_element())
    }

    /// Adds hosts from `~/.ssh/config` that are not listed yet.
    pub(super) fn import_ssh_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        let entries = match crate::ssh_config::read() {
            Ok(entries) => entries,
            Err(error) => { window.push_notification(error, cx); return; }
        };
        let (mut added, mut skipped) = (0usize, 0usize);
        for entry in entries {
            let form = HostForm {
                name: entry.alias, address: entry.address, port: entry.port.to_string(), user: entry.user,
                key_auth: entry.identity.is_some(),
            };
            match form.host() {
                Ok(host) if !self.hosts.iter().any(|existing| existing.address == host.address) => {
                    if let Some(identity) = entry.identity {
                        self.sys.imported_keys.insert(host.address.clone(), identity);
                    }
                    self.hosts.push(host);
                    added += 1;
                }
                _ => skipped += 1,
            }
        }
        let message = if added == 0 {
            format!("{} ({skipped} {})", i18n::tr_lang(lang, "No new host in the SSH config.", "Tidak ada host baru di SSH config."),
                i18n::tr_lang(lang, "already listed or not usable", "sudah ada atau tidak bisa dipakai"))
        } else {
            format!("{added} {} {skipped} {}. {}",
                i18n::tr_lang(lang, "host(s) added,", "host ditambahkan,"),
                i18n::tr_lang(lang, "skipped", "dilewati"),
                i18n::tr_lang(lang, "Connect once to keep a host after restarting the app.", "Hubungkan sekali agar host tetap ada setelah aplikasi dibuka ulang."))
        };
        window.push_notification(message, cx);
        cx.notify();
    }

    pub(super) fn analyze_disk(&mut self, path: String, cx: &mut Context<Self>) {
        let live = &mut self.terminal_mut().live;
        live.disk_path = Some(path);
        live.reset(Kind::Disk);
        self.ensure_live(Kind::Disk);
        cx.notify();
    }

    /// The largest folders and files under the chosen path, on the Summary page.
    pub(super) fn render_disk_usage(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lang = self.lang;
        let path = self.terminal().live.disk_path.clone()?;
        let theme = cx.theme();
        let (muted, divider, cyan, blue, yellow, track) = (
            theme.muted_foreground, theme.border.opacity(0.6), theme.cyan, theme.blue, theme.yellow, theme.muted.opacity(0.8),
        );
        let reading = self.terminal().live.busy == Some(Kind::Disk);
        let parent = (path != "/").then(|| parent_dir(&path));
        let mut header = card_section_header(Lucide::FolderSearch, cyan,
            format!("{}: {path}", i18n::tr_lang(lang, "Disk usage", "Pemakaian disk")), cx);
        if let Some(parent) = parent {
            header = header.child(Button::new("disk-up").xsmall().outline().icon(Lucide::ArrowUp).label(i18n::tr_lang(lang, "Up", "Naik"))
                .on_click(cx.listener(move |this, _, _, cx| this.analyze_disk(parent.clone(), cx))));
        }
        header = header.child(Button::new("disk-close").xsmall().ghost().icon(Lucide::X)
            .on_click(cx.listener(|this, _, _, cx| {
                let live = &mut this.terminal_mut().live;
                live.disk_path = None;
                live.reset(Kind::Disk);
                cx.notify();
            })));
        let mut card = surface_card(cx).p_3p5().gap_2().child(header);
        let Some(report) = self.terminal().live.data[Kind::Disk.index()].as_ref() else {
            return Some(card.child(self.pending_card(Kind::Disk, cx)).into_any_element());
        };
        let total = report.get("total").and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
        let limited = report.get("limited").is_some();
        let entries = crate::system::disk_entries(report);
        card = card.child(div().text_xs().text_color(muted).child(format!("{}: {}. {}",
            i18n::tr_lang(lang, "Total on this filesystem", "Total di filesystem ini"), format_bytes(total),
            if reading { i18n::tr_lang(lang, "Reading...", "Membaca...") } else { i18n::tr_lang(lang, "Click a folder to look inside.", "Klik folder untuk melihat isinya.") })));
        if limited {
            card = card.child(notice_row(Lucide::Info, yellow, px(8.), i18n::tr_lang(lang,
                "Without root, folders of other accounts are not counted.", "Tanpa root, folder milik akun lain tidak dihitung.",
            )));
        }
        if entries.is_empty() {
            card = card.child(div().py_2().text_sm().text_color(muted).child(i18n::tr_lang(lang, "Nothing to show.", "Tidak ada data.")));
        }
        for (index, entry) in entries.into_iter().enumerate() {
            let share = if total == 0 { 0.0 } else { (entry.size as f64 / total as f64).clamp(0.0, 1.0) as f32 };
            let name = entry.path.trim_end_matches('/').rsplit('/').next().unwrap_or(&entry.path).to_string();
            let target = entry.path.clone();
            let folder = entry.folder;
            card = card.child(
                h_flex().id(("disk-entry", index)).w_full().min_w_0().gap_2p5().items_center().py_1().px_1().border_b_1().border_color(divider)
                    .when(folder, |row| row.cursor_pointer().hover(|style| style.bg(track))
                        .on_click(cx.listener(move |this, _, _, cx| this.analyze_disk(target.clone(), cx))))
                    .child(Icon::new(if folder { Lucide::Folder } else { Lucide::File }).small().text_color(if folder { cyan } else { muted }).flex_shrink_0())
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(name))
                    .child(div().w(px(90.)).flex_shrink_0().h(px(5.)).rounded_full().bg(track)
                        .child(div().h_full().w(relative(share)).rounded_full().bg(blue)))
                    .child(div().w(px(84.)).flex_shrink_0().text_xs().font_semibold().child(format_bytes(entry.size))),
            );
        }
        Some(card.into_any_element())
    }
}
