//! The Services page: systemd units with start/stop/restart and boot switches.
use std::rc::Rc;

use super::system_ui::*;
use super::*;
use crate::live::{Kind, LogQuery, LogSource};
use crate::system::{Action, Service, ServiceVerb};

impl AwanApp {
    pub(super) fn render_services(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Services);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Services, cx);
        let banner = self.action_banner(cx);
        let mut content = v_flex().flex_1().min_h_0().size_full().min_w_0().p(layout.page_pad()).gap_3().child(status).children(banner);
        let Some(report) = self.terminal().live.data[Kind::Services.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Services, cx)).into_any_element();
        };
        let errors = report_errors(report, cx);
        let services = crate::system::services(report);
        let (total, running, failed, enabled) = (
            services.len(),
            services.iter().filter(|service| service.running()).count(),
            services.iter().filter(|service| service.failed()).count(),
            services.iter().filter(|service| service.enabled()).count(),
        );
        let filter = self.sys.service_filter;
        let needle = needle(&self.sys.service_search, cx);
        let shown: Vec<Service> = services.into_iter()
            .filter(|service| match filter { 1 => service.running(), 2 => service.failed(), 3 => service.enabled(), _ => true })
            .filter(|service| needle.is_empty() || service.unit.to_lowercase().contains(&needle) || service.description.to_lowercase().contains(&needle))
            .collect();

        let mut chips = h_flex().w_full().gap_2().items_center().flex_wrap();
        for (index, label, count) in [
            (0u8, i18n::tr_lang(lang, "All", "Semua"), total),
            (1, i18n::tr_lang(lang, "Running", "Berjalan"), running),
            (2, i18n::tr_lang(lang, "Failed", "Gagal"), failed),
            (3, i18n::tr_lang(lang, "Start at boot", "Aktif saat boot"), enabled),
        ] {
            chips = chips.child(filter_chip(("service-filter", index as usize), label, Some(count), filter == index)
                .on_click(cx.listener(move |this, _, _, cx| { this.sys.service_filter = index; cx.notify(); })));
        }
        chips = chips.child(div().flex_1().min_w(px(180.)).child(Input::new(&self.sys.service_search)));
        content = content.children(errors).child(chips);

        let count = shown.len();
        let body = if count == 0 {
            let text = if total == 0 {
                i18n::tr_lang(lang, "No services were reported.", "Tidak ada service yang dilaporkan.")
            } else {
                i18n::tr_lang(lang, "No service matches this filter.", "Tidak ada service yang cocok.")
            };
            empty_body(Lucide::Search, cx.theme().muted_foreground, text)
        } else {
            let shown = Rc::new(shown);
            let entity = cx.entity();
            let theme = cx.theme();
            let (muted, divider, green, red, gray, stripe) = (
                theme.muted_foreground, theme.border.opacity(0.6), theme.green, theme.red,
                theme.muted_foreground.opacity(0.5), theme.muted.opacity(0.22),
            );
            let can_manage = self.terminal().can_change();
            let wide = layout.content_w >= 640.0;
            let list = uniform_list("services", count, move |range, _, _| {
                range.filter(|index| *index < shown.len()).map(|index| {
                    let service = &shown[index];
                    let color = if service.failed() { red } else if service.running() { green } else { gray };
                    let button = |id: &str, icon: Lucide, tip: &'static str, verb: ServiceVerb| {
                        let entity = entity.clone();
                        let unit = service.unit.clone();
                        Button::new(SharedString::from(format!("{id}-{}", service.unit))).small().ghost().icon(icon).tooltip(tip).disabled(!can_manage)
                            .on_click(move |_, window, cx| entity.update(cx, |this, cx| this.confirm_service(unit.clone(), verb, window, cx)))
                    };
                    let mut actions = h_flex().flex_shrink_0().gap_0p5().items_center();
                    if service.running() {
                        actions = actions
                            .child(button("svc-restart", Lucide::RotateCw, "Restart", ServiceVerb::Restart))
                            .child(button("svc-stop", Lucide::Square, "Stop", ServiceVerb::Stop));
                    } else {
                        actions = actions.child(button("svc-start", Lucide::Play, "Start", ServiceVerb::Start));
                    }
                    if service.switchable() {
                        actions = actions.child(if service.enabled() {
                            button("svc-disable", Lucide::PowerOff, i18n::tr_lang(lang, "Do not start at boot", "Jangan jalankan saat boot"), ServiceVerb::Disable)
                        } else {
                            button("svc-enable", Lucide::Power, i18n::tr_lang(lang, "Start at boot", "Jalankan saat boot"), ServiceVerb::Enable)
                        });
                    }
                    let logs = {
                        let entity = entity.clone();
                        let unit = service.unit.clone();
                        Button::new(SharedString::from(format!("svc-logs-{}", service.unit))).small().ghost().icon(Lucide::ScrollText)
                            .tooltip(i18n::tr_lang(lang, "Show log", "Lihat log"))
                            .on_click(move |_, window, cx| entity.update(cx, |this, cx| this.open_unit_log(unit.clone(), window, cx)))
                    };
                    h_flex().w_full().h(px(56.)).min_w_0().gap_2p5().items_center().px_3()
                        .border_b_1().border_color(divider)
                        .when(index % 2 == 1, |row| row.bg(stripe))
                        .child(div().size(px(9.)).flex_none().rounded_full().bg(color))
                        .child(v_flex().flex_1().min_w_0()
                            .child(div().w_full().text_sm().font_semibold().truncate().child(service.name().to_string()))
                            .child(div().w_full().text_xs().text_color(muted).truncate().child(service.description.clone())))
                        .when(wide, |row| row
                            .child(div().w(px(88.)).flex_shrink_0().child(status_pill(color, service.sub.clone(), false)))
                            .child(div().w(px(76.)).flex_shrink_0().text_xs().text_color(muted).truncate().child(service.enabled.clone())))
                        .child(actions.child(logs))
                        .into_any_element()
                }).collect::<Vec<_>>()
            })
            .size_full()
            .track_scroll(&self.sys.service_scroll);
            virtual_body(list, &self.sys.service_scroll)
        };
        content.child(surface_card(cx).flex_1().min_h_0().child(body)).into_any_element()
    }

    fn confirm_service(&mut self, unit: String, verb: ServiceVerb, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().map(|host| host.name.clone()) else { return; };
        let cuts = matches!(verb, ServiceVerb::Stop | ServiceVerb::Restart | ServiceVerb::Disable) && crate::system::critical_service(&unit);
        let mut description = format!("systemctl {} {unit} {} {host}.", verb.word(), i18n::tr_lang(self.lang, "on", "di"));
        if cuts {
            description.push_str(i18n::tr_lang(self.lang,
                " Warning: this service keeps the server reachable. Your SSH connection may drop and you may not be able to reconnect.",
                " Peringatan: layanan ini menjaga server tetap dapat diakses. Koneksi SSH bisa terputus dan mungkin tidak dapat disambung lagi.",
            ));
        }
        let danger = matches!(verb, ServiceVerb::Stop | ServiceVerb::Disable) || cuts;
        self.confirm_system(description, danger, Action::Service { unit, verb }, window, cx);
    }

    fn open_unit_log(&mut self, unit: String, window: &mut Window, cx: &mut Context<Self>) {
        self.sys.log_unit.update(cx, |input, cx| input.set_value(unit.clone(), window, cx));
        let lines = self.terminal().live.log.lines;
        self.show_log(LogQuery { source: LogSource::Unit, target: unit, lines }, cx);
        self.navigate_to(Page::Logs);
        cx.notify();
    }
}
