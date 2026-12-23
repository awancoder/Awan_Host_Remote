//! The Processes page: what is using CPU and memory, and ending a process.
use std::rc::Rc;

use super::system_ui::*;
use super::*;
use crate::live::Kind;
use crate::system::{Action, Process};

/// "3d 4h", "5h 12m", "8m", "30s".
fn age_text(seconds: u64) -> String {
    match seconds {
        86_400.. => format!("{}d {}h", seconds / 86_400, seconds / 3600 % 24),
        3600.. => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
        60.. => format!("{}m", seconds / 60),
        _ => format!("{seconds}s"),
    }
}

impl AwanApp {
    pub(super) fn render_processes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Processes);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Processes, cx);
        let banner = self.action_banner(cx);
        let mut content = v_flex().flex_1().min_h_0().size_full().min_w_0().p(layout.page_pad()).gap_3().child(status).children(banner);
        let Some(report) = self.terminal().live.data[Kind::Processes.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Processes, cx)).into_any_element();
        };
        let errors = report_errors(report, cx);
        let total = report.get("process_total").unwrap_or("-").to_string();
        let cores = report.get("cores").and_then(|value| value.parse::<u32>().ok()).unwrap_or(1).max(1);
        let memory_total = report.get("memory_total").and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
        let mut processes = crate::system::processes(report);
        let by_memory = self.sys.process_by_memory;
        if by_memory {
            processes.sort_by(|a, b| b.memory.cmp(&a.memory));
        } else {
            processes.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        }
        let needle = needle(&self.sys.process_search, cx);
        let shown: Vec<Process> = processes.into_iter()
            .filter(|process| needle.is_empty() || process.name.to_lowercase().contains(&needle) || process.command.to_lowercase().contains(&needle)
                || process.user.to_lowercase().contains(&needle) || process.pid.to_string() == needle)
            .collect();

        let theme = cx.theme();
        let (blue, green, cyan) = (theme.blue, theme.green, theme.cyan);
        let memory_text = if memory_total == 0 { "-".to_string() } else { format_bytes(memory_total) };
        let tiles = h_flex().w_full().min_w_0().gap_2p5().items_stretch().flex_wrap()
            .child(stat_tile(Lucide::Activity, blue, total, i18n::tr_lang(lang, "Processes", "Proses").into(), cx))
            .child(stat_tile(Lucide::Cpu, cyan, cores.to_string(), i18n::tr_lang(lang, "CPU cores", "Core CPU").into(), cx))
            .child(stat_tile(Lucide::MemoryStick, green, memory_text, "Total RAM".into(), cx));
        let controls = h_flex().w_full().gap_2().items_center().flex_wrap()
            .child(filter_chip("process-sort-cpu", i18n::tr_lang(lang, "Highest CPU", "CPU tertinggi"), None, !by_memory)
                .on_click(cx.listener(|this, _, _, cx| { this.sys.process_by_memory = false; cx.notify(); })))
            .child(filter_chip("process-sort-memory", i18n::tr_lang(lang, "Highest RAM", "RAM tertinggi"), None, by_memory)
                .on_click(cx.listener(|this, _, _, cx| { this.sys.process_by_memory = true; cx.notify(); })))
            .child(div().flex_1().min_w(px(180.)).child(Input::new(&self.sys.process_search)));
        content = content.child(tiles).children(errors).child(controls);

        let count = shown.len();
        let body = if count == 0 {
            empty_body(Lucide::Search, cx.theme().muted_foreground, i18n::tr_lang(lang, "No process matches.", "Tidak ada proses yang cocok."))
        } else {
            let shown = Rc::new(shown);
            let entity = cx.entity();
            let theme = cx.theme();
            let (muted, divider, stripe, track, red, yellow) = (
                theme.muted_foreground, theme.border.opacity(0.6), theme.muted.opacity(0.22), theme.muted.opacity(0.8), theme.red, theme.yellow,
            );
            let can_manage = self.terminal().can_change();
            let wide = layout.content_w >= 640.0;
            let list = uniform_list("processes", count, move |range, _, _| {
                range.filter(|index| *index < shown.len()).map(|index| {
                    let process = &shown[index];
                    // The bar is the share of the whole machine; the number is per core, like `top`.
                    let share = (process.cpu / f64::from(cores) / 100.0).clamp(0.0, 1.0) as f32;
                    let load = if share > 0.75 { red } else if share > 0.4 { yellow } else { blue };
                    let detail = if process.command.is_empty() { format!("[{}]", process.name) } else { process.command.clone() };
                    let memory_share = if memory_total == 0 { 0.0 } else { process.memory as f64 / memory_total as f64 * 100.0 };
                    let button = |id: &str, icon: Lucide, tip: &'static str, force: bool| {
                        let entity = entity.clone();
                        let (pid, name) = (process.pid, process.name.clone());
                        Button::new(SharedString::from(format!("{id}-{pid}"))).small().ghost().icon(icon).tooltip(tip).disabled(!can_manage)
                            .on_click(move |_, window, cx| entity.update(cx, |this, cx| this.confirm_kill(pid, name.clone(), force, window, cx)))
                    };
                    // Only the states worth a second look; sleeping is normal.
                    let state = match process.state.as_str() {
                        "Z" => Some("Zombie"),
                        "D" => Some(i18n::tr_lang(lang, "Waiting on I/O", "Menunggu I/O")),
                        "T" => Some(i18n::tr_lang(lang, "Stopped", "Dihentikan")),
                        _ => None,
                    };
                    h_flex().w_full().h(px(56.)).min_w_0().gap_2p5().items_center().px_3()
                        .border_b_1().border_color(divider)
                        .when(index % 2 == 1, |row| row.bg(stripe))
                        .child(v_flex().flex_1().min_w_0()
                            .child(h_flex().w_full().min_w_0().gap_2().items_center()
                                .child(div().min_w_0().text_sm().font_semibold().truncate().child(process.name.clone()))
                                .children(state.map(|state| status_pill(yellow, state, false))))
                            .child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(detail)))
                        .when(wide, |row| row.child(v_flex().w(px(96.)).flex_shrink_0()
                            .child(div().text_xs().truncate().child(process.user.clone()))
                            .child(div().text_xs().text_color(muted).truncate().child(format!("PID {} · {}", process.pid, age_text(process.age))))))
                        .child(v_flex().w(px(72.)).flex_shrink_0().gap_1()
                            .child(div().text_xs().font_semibold().child(format!("{:.1}%", process.cpu)))
                            .child(div().w_full().h(px(4.)).rounded_full().bg(track)
                                .child(div().h_full().w(relative(share)).rounded_full().bg(load))))
                        .child(v_flex().w(px(84.)).flex_shrink_0()
                            .child(div().text_xs().font_semibold().truncate().child(format_bytes(process.memory)))
                            .child(div().text_xs().text_color(muted).child(format!("{memory_share:.1}%"))))
                        .child(h_flex().flex_shrink_0().gap_0p5()
                            .child(button("proc-end", Lucide::X, i18n::tr_lang(lang, "End process", "Hentikan proses"), false))
                            .child(button("proc-kill", Lucide::Skull, i18n::tr_lang(lang, "Force kill", "Paksa matikan"), true)))
                        .into_any_element()
                }).collect::<Vec<_>>()
            })
            .size_full()
            .track_scroll(&self.sys.process_scroll);
            virtual_body(list, &self.sys.process_scroll)
        };
        content.child(surface_card(cx).flex_1().min_h_0().child(body)).into_any_element()
    }

    fn confirm_kill(&mut self, pid: u32, name: String, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().map(|host| host.name.clone()) else { return; };
        let lang = self.lang;
        let mut description = if force {
            format!("{} {name} (PID {pid}) {} {host}. {}", i18n::tr_lang(lang, "Force kill", "Paksa matikan"), i18n::tr_lang(lang, "on", "di"),
                i18n::tr_lang(lang, "It cannot save its work first.", "Proses tidak sempat menyimpan pekerjaannya."))
        } else {
            format!("{} {name} (PID {pid}) {} {host}.", i18n::tr_lang(lang, "Ask", "Minta"), i18n::tr_lang(lang, "to exit on", "berhenti di"))
        };
        if name.starts_with("sshd") {
            description.push_str(i18n::tr_lang(lang,
                " Warning: this is the SSH server; your connection may drop.",
                " Peringatan: ini server SSH; koneksi Anda bisa terputus.",
            ));
        }
        self.confirm_system(description, true, Action::Kill { pid, name, force }, window, cx);
    }
}
