//! The Summary page: a banner identifying the server, CPU/memory/storage
//! gauges, the history chart, storage devices, updates and power.
use super::*;
use crate::live::{Kind, Report, Request};
use gpui_kit::component::plot::shape::{Arc, ArcData};
use gpui_kit::component::tooltip::Tooltip;
use std::f32::consts::TAU;

/// What one of the CPU, memory and storage cards shows.
struct Gauge {
    icon: Lucide,
    accent: Hsla,
    title: &'static str,
    percent: Option<f64>,
    /// In use, free and total (cores for the CPU).
    readings: [(&'static str, String); 3],
    note: String,
}

fn load_color(percent: f64, cx: &App) -> Hsla {
    let theme = cx.theme();
    if percent >= 85.0 { theme.red } else if percent >= 60.0 { theme.yellow } else { theme.green }
}

/// A thick usage ring with the percentage in its middle.
fn usage_ring(percent: Option<f64>, color: Hsla, track: Hsla, caption: &'static str, size: f32, muted: Hsla) -> Div {
    let fraction = percent.map_or(0.0, |p| (p / 100.0).clamp(0.0, 1.0)) as f32;
    let arcs = canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let outer = bounds.size.width.as_f32() / 2.0;
        let arc = Arc::new().inner_radius(outer - 12.0).outer_radius(outer);
        arc.paint(&ArcData::new(&(), 0, 100.0, 0.0, TAU), track, &bounds, window);
        if fraction > 0.0 {
            // At least a sliver, so a 1% reading does not look like zero.
            let end = fraction.max(0.025) * TAU;
            arc.paint(&ArcData::new(&(), 1, fraction * 100.0, 0.0, end), color, &bounds, window);
        }
    });
    div().relative().flex_shrink_0().size(px(size))
        .child(arcs.absolute().size_full())
        .child(
            v_flex().absolute().top_0().left_0().size_full().items_center().justify_center()
                .child(div().text_2xl().font_bold().text_color(color)
                    .child(percent.map_or_else(|| "-".to_string(), |p| format!("{p:.0}%"))))
                .child(div().text_xs().text_color(muted).child(caption)),
        )
}

impl AwanApp {
    pub(super) fn render_summary(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.terminal().connected
            && self.terminal().live.checked[Kind::Summary.index()].is_none()
            && self.terminal().live.busy.is_none()
            && !self.terminal().update_running
        {
            self.terminal_mut().request_live(Request::new(Kind::Summary));
        }
        let t = self.t();
        let lang = self.lang;
        let layout = self.layout();
        let pad = layout.page_pad();
        let Some(report) = self.terminal().live.data[Kind::Summary.index()].as_ref() else {
            let status = self.live_status_row(Kind::Summary, cx);
            let muted = cx.theme().muted_foreground;
            let connected = self.terminal().connected;
            return v_flex().w_full().min_w_0().p(pad).gap_4()
                .child(status)
                .child(
                    surface_card(cx).p_8().gap_3().items_center().justify_center()
                        .when(connected, |el| el.child(Spinner::new().color(cx.theme().blue)))
                        .when(!connected, |el| el.child(icon_tile(Lucide::Server, muted, 42.)))
                        .child(div().text_sm().font_semibold().text_center().child(
                            if connected { t.live_reading } else { t.live_offline_hint }
                        )),
                )
                .into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let radius = cx.theme().radius;
        let (blue, magenta, cyan, green, yellow, red) = (
            cx.theme().blue, cx.theme().magenta, cx.theme().cyan, cx.theme().green, cx.theme().yellow, cx.theme().red,
        );
        let can_manage = self.terminal().can_maintain();

        let na = || t.not_available.to_string();
        let number = |key: &str| report.value(key).parse::<f64>().ok();
        let gib = |bytes: Option<f64>| bytes.map_or_else(na, |bytes| format!("{:.1} GiB", bytes / 1_073_741_824.0));
        let used_label = i18n::tr_lang(lang, "Used", "Terpakai");
        let free_label = i18n::tr_lang(lang, "Free", "Bebas");
        let capacity_readings = |used: Option<f64>, free: Option<f64>, total: Option<f64>| [
            (used_label, gib(used)),
            (free_label, gib(free.or_else(|| Some((total? - used?).max(0.0))))),
            ("Total", gib(total)),
        ];
        let cpu_percent = number("cpu").map(|v| v.clamp(0.0, 100.0));
        let gauges = [
            Gauge {
                icon: Lucide::Cpu,
                accent: blue,
                title: t.summary_cpu_usage,
                percent: cpu_percent,
                readings: [
                    (used_label, cpu_percent.map_or_else(na, |p| format!("{p:.1}%"))),
                    (i18n::tr_lang(lang, "Idle", "Menganggur"), cpu_percent.map_or_else(na, |p| format!("{:.1}%", 100.0 - p))),
                    (i18n::tr_lang(lang, "Cores", "Core"), number("cores").map_or_else(na, |cores| format!("{cores:.0}"))),
                ],
                note: i18n::logical_cpus(lang, report.value("cores")),
            },
            Gauge {
                icon: Lucide::MemoryStick,
                accent: magenta,
                title: t.summary_memory,
                percent: crate::live::percent(report.value("memory_used"), report.value("memory_total")),
                readings: capacity_readings(number("memory_used"), None, number("memory_total")),
                note: t.summary_memory_note.into(),
            },
            Gauge {
                icon: Lucide::HardDrive,
                accent: cyan,
                title: t.summary_storage,
                percent: crate::live::percent(report.value("disk_used"), report.value("disk_total")),
                readings: capacity_readings(number("disk_used"), number("disk_free"), number("disk_total")),
                note: t.summary_storage_note.into(),
            },
        ];
        let columns = layout.summary_metric_cols();
        // Too narrow for the values beside the ring: put them underneath.
        let stacked_gauge = (layout.content_w - 60.0) / (columns as f32) < 300.0;
        let [cpu_card, memory_card, disk_card] = gauges.map(|gauge| self.gauge_card(gauge, stacked_gauge, cx));
        let gauge_grid: AnyElement = match columns {
            3 => h_flex().w_full().min_w_0().gap_3().items_stretch()
                .child(cpu_card).child(memory_card).child(disk_card)
                .into_any_element(),
            2 => v_flex().w_full().min_w_0().gap_3()
                .child(h_flex().w_full().min_w_0().gap_3().items_stretch().child(cpu_card).child(memory_card))
                .child(disk_card)
                .into_any_element(),
            _ => v_flex().w_full().min_w_0().gap_2p5().child(cpu_card).child(memory_card).child(disk_card).into_any_element(),
        };

        let hero = self.summary_hero(report, cx);
        let live_error = self.terminal().live.errors[Kind::Summary.index()].clone();
        let history_card = self.render_history_card(muted, green, can_manage, layout, cx);

        let mut left = v_flex().flex_1().min_w_0().w_full().gap_3();
        if let Some(devices) = self.storage_devices(report, cx) {
            left = left.child(devices).children(self.render_disk_usage(cx));
        }
        let right = v_flex().flex_1().min_w_0().w_full().gap_3()
            .children(self.updates_card(report, cx))
            .child(self.power_card(cx));
        let lower: AnyElement = if layout.summary_two_col() {
            h_flex().w_full().min_w_0().gap_3().items_start().child(left).child(right).into_any_element()
        } else {
            v_flex().w_full().min_w_0().gap_3().child(left).child(right).into_any_element()
        };

        let mut errors = v_flex().w_full().min_w_0().gap_1p5();
        for row in &report.rows {
            if row.first().is_some_and(|key| key.ends_with("_error")) {
                errors = errors.child(notice_row(Lucide::TriangleAlert, yellow, radius, row.join(": ")));
            }
        }

        v_flex().w_full().min_w_0().p(pad).gap_3p5()
            .child(hero)
            .children(live_error.map(|error| notice_row(Lucide::TriangleAlert, red, radius, error)))
            .child(gauge_grid)
            .child(history_card)
            .child(lower)
            .child(errors)
            .child(div().text_xs().text_color(muted).child(t.summary_refresh_note))
            .into_any_element()
    }

    /// The banner: which server this is, its main facts and quick actions.
    fn summary_hero(&self, report: &Report, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let connected = self.terminal().connected;
        let reading = self.terminal().live.busy == Some(Kind::Summary);
        let can_reload = connected && self.terminal().live.busy.is_none() && !self.terminal().update_running;
        // White on a deep gradient reads the same in the light and dark themes.
        let ink = white();

        let address = self.active_host().map(|host| host.address.clone());
        let network_ips: Vec<String> = report.rows.iter()
            .find(|row| row.first().map(String::as_str) == Some("addresses"))
            .and_then(|row| row.get(1))
            .map(|value| value.split_whitespace().filter(|ip| Some(*ip) != address.as_deref()).map(str::to_owned).collect())
            .unwrap_or_default();
        let uptime = report.value("uptime").parse::<u64>().ok()
            .map(|s| i18n::uptime_value(lang, s / 86400, s / 3600 % 24, s / 60 % 60))
            .unwrap_or_else(|| t.not_available.into());
        let swap = capacity(report.value("swap_used"), report.value("swap_total"), t);

        let (dot, state) = if connected { (rgb(0x4ADE80), t.live_badge) } else { (rgb(0xCBD5E1), t.offline_badge) };
        let state_pill = h_flex().id("summary-state").flex_shrink_0().gap_1p5().items_center().px_2p5().py_0p5().rounded_full()
            .bg(ink.opacity(0.14)).border_1().border_color(ink.opacity(0.24))
            .when(connected, |el| el.tooltip(move |window, cx| Tooltip::new(t.summary_ssh_connected).build(window, cx)))
            .child(div().size(px(7.)).rounded_full().bg(dot))
            .child(div().text_xs().font_semibold().child(state));

        let action = |id: &'static str, icon: AnyElement, label: &'static str, enabled: bool| {
            h_flex().id(id).gap_1p5().items_center().px_3().py_1p5().rounded(px(8.))
                .bg(ink.opacity(0.14)).border_1().border_color(ink.opacity(0.24)).text_sm().font_semibold()
                .when(enabled, |el| el.cursor_pointer().hover(move |style| style.bg(ink.opacity(0.28))))
                .when(!enabled, |el| el.opacity(0.55))
                .child(icon)
                .child(label)
        };
        let glyph = |icon: Lucide| Icon::new(icon).small().text_color(ink).into_any_element();
        let actions = h_flex().gap_2().items_center().flex_wrap()
            .child(action("summary-terminal", glyph(Lucide::SquareTerminal), "Terminal", true)
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(index) = this.active { this.switch_to(index, Page::Terminal, window, cx); }
                    cx.notify();
                })))
            .child(action("summary-files", glyph(Lucide::FileCode), "File Editor", true)
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(index) = this.active { this.switch_to(index, Page::Editor, window, cx); }
                    cx.notify();
                })))
            .child(action(
                "summary-reload",
                if reading { Spinner::new().small().color(ink).into_any_element() } else { glyph(Lucide::RefreshCw) },
                t.live_reload,
                can_reload,
            ).on_click(cx.listener(move |this, _, _, cx| {
                if can_reload { this.reload_live(Kind::Summary); }
                cx.notify();
            })));

        let heading = h_flex().w_full().min_w_0().gap_3().items_center().flex_wrap()
            .child(
                h_flex().size(px(52.)).flex_shrink_0().justify_center().rounded(px(14.))
                    .bg(ink.opacity(0.16)).border_1().border_color(ink.opacity(0.24))
                    .child(Icon::new(Lucide::Server).large().text_color(ink)),
            )
            .child(
                v_flex().flex_1().min_w(px(220.)).gap_0p5()
                    .child(h_flex().w_full().min_w_0().gap_2p5().items_center()
                        .child(div().min_w_0().truncate().text_2xl().font_bold().child(report.value("hostname").to_string()))
                        .child(state_pill))
                    .child(div().w_full().text_sm().opacity(0.85).truncate().child(report.value("os").to_string())),
            )
            .child(actions);

        let fact = |icon: Lucide, label: &'static str, value: AnyElement| {
            v_flex().flex_1().min_w(px(170.)).gap_1().px_3().py_2().rounded(px(10.))
                .bg(ink.opacity(0.10)).border_1().border_color(ink.opacity(0.16))
                .child(h_flex().gap_1p5().items_center().text_xs().opacity(0.78)
                    .child(Icon::new(icon).xsmall().text_color(ink))
                    .child(div().truncate().child(label)))
                .child(value)
        };
        // Long values are cut off, so the tooltip carries the whole text.
        let text = |id: &'static str, value: String| {
            let tip = value.clone();
            div().id(id).w_full().text_sm().font_semibold().truncate()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(value)
                .into_any_element()
        };
        let copyable = |values: Vec<String>| {
            h_flex().w_full().min_w_0().gap_3().flex_wrap().children(values.into_iter().map(|value| {
                let copied = value.clone();
                h_flex().id(SharedString::from(format!("copy-{value}"))).max_w_full().min_w_0().gap_1().items_center()
                    .cursor_pointer().hover(|style| style.opacity(0.8))
                    .tooltip(move |window, cx| Tooltip::new(t.summary_copy).build(window, cx))
                    .on_click(move |_, window, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()));
                        window.push_notification(t.summary_copied, cx);
                    })
                    .child(div().min_w_0().truncate().text_sm().font_semibold().font_family("monospace").child(value))
                    .child(Icon::new(Lucide::Copy).xsmall().text_color(ink))
            })).into_any_element()
        };
        let facts = h_flex().w_full().min_w_0().gap_2().flex_wrap().items_stretch()
            .child(fact(Lucide::Clock, t.summary_uptime, text("fact-uptime", uptime)))
            .child(fact(Lucide::Cpu, t.summary_cpu_model, text("fact-cpu", report.value("cpu_model").to_string())))
            .child(fact(Lucide::Layers, t.summary_kernel, text("fact-kernel", report.value("kernel").to_string())))
            .child(fact(Lucide::ArrowLeftRight, t.summary_swap, text("fact-swap", swap)))
            .children(address.map(|ip| fact(Lucide::Globe, t.summary_ip, copyable(vec![ip]))))
            .when(!network_ips.is_empty(), |facts| {
                facts.child(fact(Lucide::Network, t.summary_network_ips, copyable(network_ips)))
            });

        v_flex().w_full().min_w_0().gap_4().p_4().rounded(px(16.)).text_color(ink).shadow_md()
            .bg(linear_gradient(115., linear_color_stop(rgb(0x312E81), 0.), linear_color_stop(rgb(0x0E7490), 1.)))
            .child(heading)
            .child(facts)
            .into_any_element()
    }

    fn gauge_card(&self, gauge: Gauge, stacked: bool, cx: &App) -> AnyElement {
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        let accent = gauge.accent;
        let color = gauge.percent.map_or(muted, |p| load_color(p, cx));
        let level = match gauge.percent {
            Some(p) if p >= 85.0 => i18n::tr_lang(lang, "Critical", "Kritis"),
            Some(p) if p >= 60.0 => i18n::tr_lang(lang, "High", "Tinggi"),
            Some(_) => "Normal",
            None => self.t().not_available,
        };
        let ring = usage_ring(
            gauge.percent, color, accent.opacity(0.16),
            i18n::tr_lang(lang, "used", "terpakai"), if stacked { 136. } else { 120. }, muted,
        );
        // The first reading is the one in use, colored like the ring.
        let dots = [color, accent.opacity(0.3), muted.opacity(0.35)];
        let values: AnyElement = if stacked {
            h_flex().w_full().min_w_0().gap_2().children(
                gauge.readings.into_iter().zip(dots).map(|((name, value), dot)| {
                    v_flex().flex_1().min_w_0().items_center()
                        .child(h_flex().gap_1().items_center()
                            .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(dot))
                            .child(div().text_xs().text_color(muted).child(name)))
                        .child(div().max_w_full().truncate().text_base().font_bold().child(value))
                }),
            ).into_any_element()
        } else {
            v_flex().flex_1().min_w_0().gap_1p5().children(
                gauge.readings.into_iter().zip(dots).map(|((name, value), dot)| {
                    h_flex().w_full().min_w_0().gap_2().items_center().px_2p5().py_1().rounded(px(8.))
                        .bg(cx.theme().background.opacity(0.7))
                        .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(dot))
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(name))
                        .child(div().flex_shrink_0().text_base().font_bold().child(value))
                }),
            ).into_any_element()
        };
        let body: AnyElement = if stacked {
            v_flex().w_full().items_center().gap_3().child(ring).child(values).into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_4().items_center().child(ring).child(values).into_any_element()
        };

        surface_card(cx).flex_1().min_w_0().border_color(accent.opacity(0.35))
            .child(
                v_flex().w_full().h_full().min_w_0().gap_3().p_4().rounded(px(11.))
                    .bg(linear_gradient(160., linear_color_stop(accent.opacity(0.18), 0.), linear_color_stop(accent.opacity(0.02), 0.85)))
                    .child(h_flex().w_full().min_w_0().gap_2p5().items_center()
                        .child(icon_tile(gauge.icon, accent, 36.))
                        .child(div().flex_1().min_w_0().truncate().text_sm().font_bold().child(gauge.title))
                        .child(status_pill(color, level, true)))
                    .child(body)
                    .child(div().w_full().truncate().text_xs().text_color(muted).child(gauge.note)),
            )
            .into_any_element()
    }

    /// One block per mounted filesystem; `None` when the server listed none.
    fn storage_devices(&self, report: &Report, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rows: Vec<&Vec<String>> = report.rows.iter()
            .filter(|row| row.len() == 6 && row[0] == "disk")
            .collect();
        if rows.is_empty() { return None; }
        let t = self.t();
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        let cyan = cx.theme().cyan;
        let mut card = surface_card(cx).gap_2p5().p_4()
            .child(card_section_header(Lucide::HardDrive, cyan, t.summary_disks_heading, cx));
        for (index, row) in rows.into_iter().enumerate() {
            let percent = crate::live::percent(&row[4], &row[5]);
            let color = percent.map_or(muted, |p| load_color(p, cx));
            let mount = row[1].clone();
            card = card.child(
                v_flex().w_full().min_w_0().gap_2p5().p_3().rounded(px(10.))
                    .bg(cx.theme().muted.opacity(0.3)).border_1().border_color(color.opacity(0.25))
                    .child(h_flex().w_full().min_w_0().gap_2p5().items_center().flex_wrap()
                        .child(icon_tile(Lucide::HardDrive, color, 34.))
                        .child(v_flex().flex_1().min_w(px(100.))
                            .child(div().w_full().truncate().text_sm().font_bold().child(row[1].clone()))
                            .child(div().w_full().truncate().text_xs().font_family("monospace").text_color(muted)
                                .child(format!("{} · {}", row[2], row[3]))))
                        .child(div().flex_shrink_0().text_sm().font_bold().child(capacity(&row[4], &row[5], t)))
                        .children(percent.map(|p| status_pill(color, format!("{p:.0}%"), false)))
                        .child(Button::new(("disk-analyze", index)).xsmall().outline().icon(Lucide::FolderSearch)
                            .tooltip(i18n::tr_lang(lang, "Find what uses the space", "Cari pemakai ruang"))
                            .on_click(cx.listener(move |this, _, _, cx| this.analyze_disk(mount.clone(), cx)))))
                    .children(percent.map(|p| {
                        let fill = (p / 100.0).clamp(0.0, 1.0) as f32;
                        div().w_full().h(px(8.)).rounded_full().bg(color.opacity(0.16))
                            .child(div().h_full().min_w(px(8.)).w(relative(fill)).rounded_full()
                                .bg(linear_gradient(90., linear_color_stop(color.opacity(0.6), 0.), linear_color_stop(color, 1.))))
                    })),
            );
        }
        Some(card.into_any_element())
    }

    /// Pending package updates; `None` when the server could not count them.
    fn updates_card(&self, report: &Report, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = report.value("updates_available").parse::<u32>().ok()?;
        let t = self.t();
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        let (green, yellow, red) = (cx.theme().green, cx.theme().yellow, cx.theme().red);
        let can_manage = self.terminal().can_maintain();
        let (accent, icon, headline): (Hsla, Lucide, SharedString) = if count == 0 {
            (green, Lucide::CircleCheck, t.summary_updates_none.into())
        } else {
            (yellow, Lucide::CircleAlert, i18n::updates_available(lang, count).into())
        };

        let mut body = v_flex().w_full().h_full().min_w_0().gap_3().p_4().rounded(px(11.))
            .bg(linear_gradient(135., linear_color_stop(accent.opacity(0.16), 0.), linear_color_stop(accent.opacity(0.02), 1.)))
            .child(h_flex().w_full().min_w_0().gap_3().items_center()
                .child(icon_tile(icon, accent, 46.))
                .child(v_flex().flex_1().min_w_0()
                    .child(div().text_xs().font_semibold().text_color(muted).child(t.summary_updates_heading))
                    .child(div().w_full().text_base().font_bold().child(headline))));

        let mut actions = h_flex().w_full().gap_2().items_center().flex_wrap()
            .child(Button::new("summary-update-system").small().primary().icon(Lucide::RefreshCw).label(t.control_update_system).disabled(!can_manage)
                .on_click(cx.listener(|this, _, window, cx| { this.confirm_system_update(window, cx); })));
        if let Some(release) = report.rows.iter()
            .find(|row| row.first().map(String::as_str) == Some("os_upgrade"))
            .and_then(|row| row.get(1))
            .filter(|release| !release.is_empty())
        {
            let release_owned = release.clone();
            body = body.child(notice_row(
                Lucide::TriangleAlert,
                yellow,
                px(8.),
                format!("{}: {release}", i18n::tr_lang(lang, "OS release upgrade available", "Pembaruan rilis OS tersedia")),
            ));
            actions = actions.child(
                solid_danger(Button::new("summary-upgrade-os").small()).label("Upgrade OS").disabled(!can_manage)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_os_upgrade(release_owned.clone(), window, cx);
                    })),
            );
        }
        body = body.child(actions);

        if self.terminal().update_running {
            let (percent, stage) = self.terminal().update_progress.clone().unwrap_or((5, String::new()));
            let status_line = if stage.is_empty() {
                format!("{} ({percent}%)", i18n::maintenance_running(lang, &self.terminal().task_title))
            } else {
                format!("{} · {percent}% · {stage}", self.terminal().task_title)
            };
            body = body.child(
                v_flex().gap_1().w_full().min_w_0()
                    .child(h_flex().gap_2().items_center().min_w_0()
                        .child(Spinner::new().small().color(muted))
                        .child(div().flex_1().min_w_0().text_xs().text_color(muted).truncate().child(status_line)))
                    .child(Progress::new("summary-update-progress").value(percent as f32).color(green).h(px(6.))),
            );
        } else if let Some(result) = &self.terminal().update_result {
            if self.terminal().update_ok {
                body = body.child(notice_row(Lucide::Check, green, px(8.), result.clone()));
            } else {
                body = body
                    .child(notice_row(Lucide::TriangleAlert, red, px(8.), result.clone()))
                    .child(h_flex().gap_2().items_center().flex_wrap().child(
                        Button::new("summary-fix-packages").small().outline().icon(Lucide::RefreshCw)
                            .label(i18n::tr_lang(lang, "Fix Packages (dpkg & apt -f)", "Perbaiki Paket (dpkg & apt -f)"))
                            .disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| { this.confirm_fix_packages(window, cx); })),
                    ));
            }
        }
        if report.value("reboot_required") == "1" {
            body = body.child(notice_row(Lucide::TriangleAlert, red, px(8.), t.summary_reboot_required));
        }
        Some(surface_card(cx).border_color(accent.opacity(0.35)).child(body).into_any_element())
    }

    fn power_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let red = cx.theme().red;
        let can_manage = self.terminal().can_maintain();
        surface_card(cx).border_color(red.opacity(0.35))
            .child(
                v_flex().w_full().min_w_0().gap_3().p_4().rounded(px(11.))
                    .bg(linear_gradient(135., linear_color_stop(red.opacity(0.13), 0.), linear_color_stop(red.opacity(0.01), 1.)))
                    .child(h_flex().w_full().min_w_0().gap_3().items_center()
                        .child(icon_tile(Lucide::Power, red, 46.))
                        .child(div().flex_1().min_w_0().text_base().font_bold().child(t.summary_power_heading)))
                    .child(h_flex().w_full().gap_2().flex_wrap()
                        .child(solid_danger(Button::new("summary-reboot").small()).icon(Lucide::RotateCw).label(t.control_reboot).disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| { this.confirm_power_action(true, window, cx); })))
                        .child(solid_danger(Button::new("summary-shutdown").small()).icon(Lucide::Power).label(t.control_shutdown).disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| { this.confirm_power_action(false, window, cx); })))),
            )
            .into_any_element()
    }
}
