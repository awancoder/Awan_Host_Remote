//! The Schedules page: the account's crontab, other cron files, and timers.
use super::system_ui::*;
use super::*;
use crate::live::Kind;
use crate::system::{Action, CronEntry, describe_schedule, valid_schedule};

impl AwanApp {
    pub(super) fn render_schedules(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Schedules);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Schedules, cx);
        let banner = self.action_banner(cx);
        let mut content = v_flex().w_full().min_w_0().p(layout.page_pad()).gap_3().child(status).children(banner);
        let Some(report) = self.terminal().live.data[Kind::Schedules.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Schedules, cx)).into_any_element();
        };
        let errors = report_errors(report, cx);
        let (own, others): (Vec<CronEntry>, Vec<CronEntry>) = crate::system::cron_entries(report).into_iter().partition(CronEntry::own);
        let timers = crate::system::timers(report);
        let root_hidden = report.get("root_cron_hidden").is_some();
        let cron_missing = report.get("cron_error").is_some();
        content = content.children(errors);

        let theme = cx.theme();
        let (muted, divider, blue, green, yellow, cyan) = (
            theme.muted_foreground, theme.border.opacity(0.6), theme.blue, theme.green, theme.yellow, theme.cyan,
        );
        let can_manage = self.terminal().can_change();

        let mut mine = surface_card(cx).p_3p5().gap_2()
            .child(card_section_header(Lucide::CalendarClock, blue, i18n::tr_lang(lang, "Your cron jobs", "Cron job Anda"), cx)
                .child(Button::new("cron-add").small().primary().icon(IconName::Plus).label(i18n::tr_lang(lang, "Add job", "Tambah job"))
                    .disabled(!can_manage || cron_missing)
                    .on_click(cx.listener(|this, _, window, cx| this.open_cron_dialog(window, cx)))));
        if own.is_empty() {
            mine = mine.child(div().py_3().text_sm().text_color(muted).child(i18n::tr_lang(lang,
                "This account has no cron jobs.", "Akun ini belum punya cron job.",
            )));
        }
        for (index, entry) in own.iter().enumerate() {
            let (schedule, command) = entry.parts();
            let line = entry.line.clone();
            let enabled = entry.enabled;
            let toggle_line = line.clone();
            let summary = describe_schedule(&schedule);
            mine = mine.child(
                h_flex().w_full().min_w_0().gap_2p5().items_center().py_1p5().flex_wrap().border_b_1().border_color(divider)
                    .child(v_flex().flex_1().min_w(px(180.))
                        .child(h_flex().w_full().min_w_0().gap_2().items_center()
                            .child(div().min_w_0().text_sm().font_semibold().truncate().child(summary))
                            .when(!enabled, |row| row.child(status_pill(yellow, i18n::tr_lang(lang, "Paused", "Dijeda"), false))))
                        .child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(format!("{schedule}  {command}"))))
                    .child(h_flex().flex_shrink_0().gap_0p5()
                        .child(Button::new(("cron-toggle", index)).small().ghost()
                            .icon(if enabled { Lucide::Pause } else { Lucide::Play })
                            .tooltip(if enabled { i18n::tr_lang(lang, "Pause", "Jeda") } else { i18n::tr_lang(lang, "Resume", "Lanjutkan") })
                            .disabled(!can_manage)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let action = Action::CronToggle(toggle_line.clone());
                                this.confirm_system(toggle_line.clone(), false, action, window, cx);
                            })))
                        .child(Button::new(("cron-delete", index)).small().ghost().icon(Lucide::Trash).tooltip(i18n::tr_lang(lang, "Delete", "Hapus"))
                            .disabled(!can_manage)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let action = Action::CronRemove(line.clone());
                                this.confirm_system(line.clone(), true, action, window, cx);
                            })))),
            );
        }
        mine = mine.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
            "Before each change the previous crontab is copied to ~/.awan-crontab.bak.",
            "Sebelum setiap perubahan, crontab lama disalin ke ~/.awan-crontab.bak.",
        )));
        content = content.child(mine);

        let mut system = surface_card(cx).p_3p5().gap_2()
            .child(card_section_header(Lucide::Lock, cyan, i18n::tr_lang(lang, "Root and system cron (read only)", "Cron root dan sistem (hanya baca)"), cx));
        if others.is_empty() {
            system = system.child(div().py_2().text_sm().text_color(muted).child(i18n::tr_lang(lang, "Nothing to show.", "Tidak ada data.")));
        }
        for entry in &others {
            let (schedule, command) = entry.parts();
            system = system.child(
                v_flex().w_full().min_w_0().py_1().border_b_1().border_color(divider)
                    .child(h_flex().w_full().min_w_0().gap_2().items_center().flex_wrap()
                        .child(div().text_sm().font_medium().child(describe_schedule(&schedule)))
                        .child(div().text_xs().text_color(muted).child(entry.source.clone())))
                    .child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(format!("{schedule}  {command}"))),
            );
        }
        if root_hidden {
            system = system.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                "Root's crontab is not shown: this account cannot use sudo without a password.",
                "Crontab root tidak ditampilkan: akun ini tidak bisa sudo tanpa password.",
            )));
        }
        content = content.child(system);

        let mut timer_card = surface_card(cx).p_3p5().gap_2()
            .child(card_section_header(Lucide::Timer, green, "systemd timers", cx));
        if timers.is_empty() {
            timer_card = timer_card.child(div().py_2().text_sm().text_color(muted).child(i18n::tr_lang(lang, "No timers were found.", "Tidak ada timer.")));
        }
        for timer in &timers {
            timer_card = timer_card.child(
                h_flex().w_full().min_w_0().gap_2p5().items_center().py_1p5().flex_wrap().border_b_1().border_color(divider)
                    .child(v_flex().flex_1().min_w(px(200.))
                        .child(div().w_full().text_sm().font_semibold().truncate().child(timer.unit.clone()))
                        .child(div().w_full().text_xs().text_color(muted).truncate().child(format!("{} -> {}", timer.description, timer.activates))))
                    .child(v_flex().flex_shrink_0()
                        .child(div().text_xs().child(format!("{}: {}", i18n::tr_lang(lang, "Next", "Berikutnya"), timer.next)))
                        .child(div().text_xs().text_color(muted).child(format!("{}: {}", i18n::tr_lang(lang, "Last", "Terakhir"), timer.last))))
                    .child(status_pill(if timer.active { green } else { muted }, if timer.active {
                        i18n::tr_lang(lang, "Active", "Aktif")
                    } else {
                        i18n::tr_lang(lang, "Off", "Mati")
                    }, true)),
            );
        }
        content.child(timer_card).into_any_element()
    }

    fn open_cron_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        let entity = cx.entity();
        let schedule = self.sys.cron_schedule.clone();
        let command = self.sys.cron_command.clone();
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            let mut presets = h_flex().w_full().gap_1().items_center().flex_wrap();
            for (index, (value, en, id)) in [
                ("*/5 * * * *", "Every 5 min", "Tiap 5 menit"), ("0 * * * *", "Hourly", "Tiap jam"),
                ("0 2 * * *", "Daily 02:00", "Harian 02:00"), ("0 3 * * 0", "Weekly", "Mingguan"),
                ("@reboot", "At boot", "Saat boot"),
            ].into_iter().enumerate() {
                let schedule = schedule.clone();
                presets = presets.child(Button::new(("cron-preset", index)).xsmall().outline().label(i18n::tr_lang(lang, en, id))
                    .on_click(move |_, window, cx| schedule.update(cx, |input, cx| input.set_value(value, window, cx))));
            }
            dialog
                .title(i18n::tr_lang(lang, "Add cron job", "Tambah cron job"))
                .child(Form::new()
                    .child(Field::new().label(i18n::tr_lang(lang, "Schedule (minute hour day month weekday)", "Jadwal (menit jam tanggal bulan hari)")).child(Input::new(&schedule)))
                    .child(Field::new().label(i18n::tr_lang(lang, "Command", "Perintah")).child(Input::new(&command))))
                .child(presets)
                .child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                    "The job runs as the SSH account, with a minimal environment: use full paths.",
                    "Job berjalan sebagai akun SSH dengan environment minimal: gunakan path lengkap.",
                )))
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("cron-cancel").label(i18n::tr_lang(lang, "Cancel", "Batal"))))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("cron-submit").primary().label(i18n::tr_lang(lang, "Add", "Tambah")),
                        )),
                )
                // Returning false keeps the dialog (and what was typed) open.
                .on_ok(move |_, window, cx| entity.update(cx, |this, cx| this.submit_cron(window, cx)))
        });
    }

    fn submit_cron(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let schedule = self.sys.cron_schedule.read(cx).value().trim().to_string();
        let command = self.sys.cron_command.read(cx).value().trim().to_string();
        if !valid_schedule(&schedule) {
            window.push_notification(i18n::tr_lang(self.lang,
                "Use five fields such as 0 2 * * *, or @daily.", "Gunakan lima kolom seperti 0 2 * * *, atau @daily.",
            ), cx);
            return false;
        }
        if command.is_empty() {
            window.push_notification(i18n::tr_lang(self.lang, "Enter a command.", "Isi perintahnya."), cx);
            return false;
        }
        if !self.run_system(Action::CronAdd(format!("{schedule} {command}")), window, cx) { return false; }
        self.sys.cron_command.update(cx, |input, cx| input.set_value("", window, cx));
        true
    }
}
