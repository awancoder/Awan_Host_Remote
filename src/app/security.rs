//! The Security page: a checklist built from the server's settings, the
//! account's authorized keys, accounts with a shell, and sign-in history.
use super::system_ui::*;
use super::*;
use crate::live::Kind;
use crate::system::{Action, Check, Fix, Level, valid_public_key};

impl AwanApp {
    pub(super) fn render_security(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Security);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Security, cx);
        let banner = self.action_banner(cx);
        let mut content = v_flex().w_full().min_w_0().p(layout.page_pad()).gap_3().child(status).children(banner);
        let Some(report) = self.terminal().live.data[Kind::Security.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Security, cx)).into_any_element();
        };
        let errors = report_errors(report, cx);
        let checks = crate::system::checks(report);
        let keys = crate::system::ssh_keys(report);
        let accounts = crate::system::accounts(report);
        let attackers = crate::system::attackers(report);
        let logins = crate::system::logins(report);
        let key_user = report.get("key_user").map(str::to_string);
        content = content.children(errors);

        let theme = cx.theme();
        let (muted, divider, green, yellow, red, blue, cyan, magenta) = (
            theme.muted_foreground, theme.border.opacity(0.6), theme.green, theme.yellow, theme.red, theme.blue, theme.cyan, theme.magenta,
        );
        let can_manage = self.terminal().can_change();
        let count = |level: Level| checks.iter().filter(|check| check.level == level).count().to_string();
        content = content.child(h_flex().w_full().min_w_0().gap_2p5().items_stretch().flex_wrap()
            .child(stat_tile(Lucide::ShieldCheck, green, count(Level::Good), i18n::tr_lang(lang, "Passed", "Aman").into(), cx))
            .child(stat_tile(Lucide::TriangleAlert, yellow, count(Level::Warn), i18n::tr_lang(lang, "Warnings", "Peringatan").into(), cx))
            .child(stat_tile(Lucide::CircleAlert, red, count(Level::Bad), i18n::tr_lang(lang, "To fix", "Perlu diperbaiki").into(), cx))
            .child(stat_tile(Lucide::Search, muted, count(Level::Unknown), i18n::tr_lang(lang, "Not readable", "Tidak terbaca").into(), cx)));

        let mut list = surface_card(cx).p_3p5().gap_2()
            .child(card_section_header(Lucide::ListChecks, blue, i18n::tr_lang(lang, "Checklist", "Daftar periksa"), cx));
        for (index, check) in checks.into_iter().enumerate() {
            let Check { level, title, detail, fix } = check;
            let (icon, color) = match level {
                Level::Good => (Lucide::CircleCheck, green),
                Level::Warn => (Lucide::TriangleAlert, yellow),
                Level::Bad => (Lucide::CircleAlert, red),
                Level::Unknown => (Lucide::Search, muted),
            };
            let mut row = h_flex().w_full().min_w_0().gap_2p5().items_center().py_1p5().flex_wrap().border_b_1().border_color(divider)
                .child(icon_tile(icon, color, 30.))
                .child(v_flex().flex_1().min_w(px(200.))
                    .child(div().text_sm().font_semibold().child(title))
                    .child(div().w_full().text_xs().text_color(muted).child(detail)));
            let label = match fix {
                // A firewall that is already on only needs a link to its page.
                Some(Fix::Firewall) => Some(i18n::tr_lang(lang, "Open Firewall", "Buka Firewall")),
                Some(Fix::Fail2ban) => Some(i18n::tr_lang(lang, "Set up", "Pasang")),
                Some(Fix::AutoUpdates) => Some(i18n::tr_lang(lang, "Enable", "Aktifkan")),
                Some(Fix::Summary) => Some(i18n::tr_lang(lang, "Open Summary", "Buka Summary")),
                None => None,
            };
            if let (Some(fix), Some(label)) = (fix, label) {
                let runs = matches!(fix, Fix::Fail2ban | Fix::AutoUpdates);
                row = row.child(Button::new(("security-fix", index)).small().outline().label(label).disabled(runs && !can_manage)
                    .on_click(cx.listener(move |this, _, window, cx| this.apply_fix(fix, window, cx))));
            }
            list = list.child(row);
        }
        content = content.child(list);

        let mut key_card = surface_card(cx).p_3p5().gap_2()
            .child(card_section_header(Lucide::KeyRound, magenta, match &key_user {
                Some(user) => format!("{} {user}", i18n::tr_lang(lang, "SSH keys allowed to sign in as", "SSH key yang boleh login sebagai")),
                None => "SSH keys".to_string(),
            }, cx));
        if keys.is_empty() {
            key_card = key_card.child(div().py_2().text_sm().text_color(muted).child(i18n::tr_lang(lang, "No authorized key.", "Belum ada authorized key.")));
        }
        for (index, key) in keys.iter().enumerate() {
            let line = key.line.clone();
            let name = if key.comment.is_empty() { i18n::tr_lang(lang, "(no name)", "(tanpa nama)").to_string() } else { key.comment.clone() };
            let shown_name = name.clone();
            key_card = key_card.child(
                h_flex().w_full().min_w_0().gap_2p5().items_center().py_1p5().border_b_1().border_color(divider)
                    .child(v_flex().flex_1().min_w_0()
                        .child(h_flex().w_full().min_w_0().gap_2().items_center()
                            .child(div().min_w_0().text_sm().font_semibold().truncate().child(shown_name))
                            .child(status_pill(cyan, key.kind.clone(), false))
                            .when(key.restricted, |row| row.child(status_pill(yellow, i18n::tr_lang(lang, "Restricted", "Dibatasi"), false))))
                        .child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(key.fingerprint.clone())))
                    .child(Button::new(("key-remove", index)).small().ghost().text_color(red).icon(Lucide::Trash)
                        .tooltip(i18n::tr_lang(lang, "Remove", "Hapus")).disabled(!can_manage)
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_key_removal(name.clone(), line.clone(), window, cx)))),
            );
        }
        key_card = key_card.child(h_flex().w_full().gap_2().items_center().flex_wrap().pt_1()
            .child(div().flex_1().min_w(px(200.)).child(Input::new(&self.sys.key_input)))
            .child(Button::new("key-add").small().primary().icon(IconName::Plus).label(i18n::tr_lang(lang, "Add key", "Tambah key")).disabled(!can_manage)
                .on_click(cx.listener(|this, _, window, cx| this.confirm_key_add(window, cx)))));
        content = content.child(key_card);

        if !accounts.is_empty() {
            let mut card = surface_card(cx).p_3p5().gap_2()
                .child(card_section_header(Lucide::UserRound, blue, i18n::tr_lang(lang, "Accounts that can sign in", "Akun yang bisa login"), cx));
            for account in &accounts {
                card = card.child(
                    h_flex().w_full().min_w_0().gap_2().items_center().py_1().border_b_1().border_color(divider)
                        .child(div().flex_1().min_w_0().text_sm().font_medium().truncate().child(account.name.clone()))
                        .when(account.admin, |row| row.child(status_pill(yellow, "sudo / root", false)))
                        .child(div().w(px(70.)).flex_shrink_0().text_xs().text_color(muted).child(format!("UID {}", account.uid)))
                        .child(div().w(px(130.)).flex_shrink_0().text_xs().font_family("monospace").text_color(muted).truncate().child(account.shell.clone())),
                );
            }
            content = content.child(card);
        }

        if !attackers.is_empty() {
            let mut card = surface_card(cx).p_3p5().gap_2()
                .child(card_section_header(Lucide::Globe, red, i18n::tr_lang(lang, "Most failed sign-ins by address (24 hours)", "Alamat dengan login gagal terbanyak (24 jam)"), cx));
            for (address, attempts) in &attackers {
                card = card.child(h_flex().w_full().min_w_0().gap_2().items_center().py_1().border_b_1().border_color(divider)
                    .child(div().flex_1().min_w_0().text_sm().font_family("monospace").truncate().child(address.clone()))
                    .child(status_pill(red, format!("{attempts}x"), false)));
            }
            content = content.child(card);
        }

        let mut history = surface_card(cx).p_3p5().gap_1()
            .child(card_section_header(Lucide::Clock, cyan, i18n::tr_lang(lang, "Recent sign-ins", "Login terakhir"), cx));
        if logins.is_empty() {
            history = history.child(div().py_2().text_sm().text_color(muted).child(i18n::tr_lang(lang,
                "No history is readable with this account.", "Riwayat tidak terbaca dengan akun ini.",
            )));
        }
        for line in logins {
            history = history.child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(line));
        }
        content.child(history).into_any_element()
    }

    fn apply_fix(&mut self, fix: Fix, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().map(|host| host.name.clone()) else { return; };
        let lang = self.lang;
        match fix {
            Fix::Firewall => self.navigate_to(Page::Firewall),
            Fix::Summary => self.navigate_to(Page::Summary),
            Fix::Fail2ban => {
                let description = format!("{} {host}. {}",
                    i18n::tr_lang(lang, "Install Fail2ban and protect SSH on", "Pasang Fail2ban dan lindungi SSH di"),
                    i18n::tr_lang(lang,
                        "Addresses with repeated wrong passwords are blocked for a while, including yours if you mistype several times.",
                        "Alamat yang berulang kali salah password akan diblokir sementara, termasuk alamat Anda jika salah berkali-kali.",
                    ));
                self.confirm_system(description, false, Action::Fail2ban, window, cx);
            }
            Fix::AutoUpdates => {
                let description = format!("{} {host}.", i18n::tr_lang(lang,
                    "Install the package and turn on automatic updates on", "Pasang paket dan aktifkan update otomatis di"));
                self.confirm_system(description, false, Action::AutoUpdates, window, cx);
            }
        }
        cx.notify();
    }

    fn confirm_key_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.sys.key_input.read(cx).value().trim().to_string();
        if !valid_public_key(&key) {
            window.push_notification(i18n::tr_lang(self.lang,
                "Paste one public key line, e.g. ssh-ed25519 AAAA... name. Never paste a private key.",
                "Tempel satu baris public key, mis. ssh-ed25519 AAAA... nama. Jangan tempel private key.",
            ), cx);
            return;
        }
        let description = i18n::tr_lang(self.lang,
            "Whoever holds the matching private key will be able to sign in as this account.",
            "Siapa pun yang memegang private key pasangannya akan bisa login sebagai akun ini.",
        ).to_string();
        self.confirm_system(description, false, Action::KeyAdd(key), window, cx);
    }

    fn confirm_key_removal(&mut self, name: String, line: String, window: &mut Window, cx: &mut Context<Self>) {
        let description = format!("{} {name}. {}",
            i18n::tr_lang(self.lang, "Remove the key", "Hapus key"),
            i18n::tr_lang(self.lang,
                "If this app signs in with it, or it is the only key and passwords are off, you will be locked out. A copy is kept as authorized_keys.awan-bak.",
                "Jika aplikasi ini login memakai key tersebut, atau itu satu-satunya key dan password dimatikan, Anda tidak bisa masuk lagi. Salinan disimpan sebagai authorized_keys.awan-bak.",
            ));
        self.confirm_system(description, true, Action::KeyRemove(line), window, cx);
    }
}
