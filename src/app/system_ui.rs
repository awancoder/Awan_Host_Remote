//! State and building blocks shared by the server management pages.
use std::collections::HashMap;

use gpui_kit::component::input::{EditorState, TextareaState};

use super::*;
use crate::live::Kind;

pub(super) struct SystemUi {
    pub service_search: Entity<InputState>,
    /// 0 = all, 1 = running, 2 = failed, 3 = enabled at boot.
    pub service_filter: u8,
    pub service_scroll: UniformListScrollHandle,
    pub process_search: Entity<InputState>,
    pub process_by_memory: bool,
    pub process_scroll: UniformListScrollHandle,
    pub port_search: Entity<InputState>,
    /// 0 = all, 1 = public, 2 = loopback only.
    pub port_scope: u8,
    pub tunnel_input: Entity<InputState>,
    pub log_unit: Entity<InputState>,
    pub log_search: Entity<InputState>,
    pub log_editor: Entity<EditorState>,
    /// What `log_editor` holds, so it is only replaced when that changes.
    pub log_shown: String,
    pub cron_schedule: Entity<InputState>,
    pub cron_command: Entity<InputState>,
    pub key_input: Entity<InputState>,
    pub snippets: Vec<crate::snippets::Snippet>,
    pub snippet_name: Entity<InputState>,
    pub snippet_command: Entity<TextareaState>,
    /// Private key paths of hosts imported from the SSH config, by address.
    pub imported_keys: HashMap<String, String>,
}

impl SystemUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<AwanApp>) -> Self {
        let mut input = |placeholder: &'static str, cx: &mut Context<AwanApp>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let service_search = input(i18n::tr("Search services...", "Cari service..."), cx);
        let process_search = input(i18n::tr("Search name, user, or PID...", "Cari nama, user, atau PID..."), cx);
        let port_search = input(i18n::tr("Search port or process...", "Cari port atau proses..."), cx);
        let tunnel_input = input("localhost:5432", cx);
        let log_unit = input("nginx.service", cx);
        let log_search = input(i18n::tr("Filter lines...", "Saring baris..."), cx);
        let cron_schedule = input("0 2 * * *", cx);
        let cron_command = input("/usr/local/bin/backup.sh", cx);
        let key_input = input("ssh-ed25519 AAAA... user@laptop", cx);
        let snippet_name = input("Restart web server", cx);
        Self {
            service_search, service_filter: 0, service_scroll: UniformListScrollHandle::new(),
            process_search, process_by_memory: false, process_scroll: UniformListScrollHandle::new(),
            port_search, port_scope: 0,
            tunnel_input, log_unit, log_search,
            log_editor: cx.new(|cx| EditorState::new(window, cx).language("plaintext")),
            log_shown: String::new(),
            cron_schedule, cron_command, key_input,
            snippets: crate::snippets::load(),
            snippet_name,
            snippet_command: cx.new(|cx| TextareaState::new(window, cx).rows(5)),
            imported_keys: HashMap::new(),
        }
    }
}

/// The text of a search box, lowercased for matching.
pub(super) fn needle(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().trim().to_lowercase()
}

/// A filter button that shows how many rows it would list.
pub(super) fn filter_chip(id: impl Into<ElementId>, label: &str, count: Option<usize>, selected: bool) -> Button {
    let text = match count { Some(count) => format!("{label} ({count})"), None => label.to_string() };
    Button::new(id).small().outline().selected(selected).label(text)
}

/// A scrolling list that builds only the rows in view.
pub(super) fn virtual_body(list: impl IntoElement, scroll: &UniformListScrollHandle) -> AnyElement {
    div().relative().flex_1().min_h_0().w_full().child(list).vertical_scrollbar(scroll).into_any_element()
}

pub(super) fn empty_body(icon: Lucide, color: Hsla, text: impl Into<SharedString>) -> AnyElement {
    v_flex().flex_1().w_full().items_center().justify_center().gap_2().p_6()
        .child(icon_tile(icon, color, 44.))
        .child(div().text_sm().text_center().child(text.into()))
        .into_any_element()
}

/// Warnings the server script attached to an otherwise readable page.
pub(super) fn report_errors(report: &crate::live::Report, cx: &App) -> Vec<AnyElement> {
    report.rows.iter()
        .filter(|row| row.len() == 2 && row[0].ends_with("_error"))
        .map(|row| notice_row(Lucide::TriangleAlert, cx.theme().yellow, px(8.), row[1].clone()).into_any_element())
        .collect()
}

impl AwanApp {
    /// Reads a page's data when it has none; the timer handles later refreshes.
    pub(super) fn ensure_live(&mut self, kind: Kind) {
        let terminal = self.terminal();
        if terminal.connected && terminal.live.checked[kind.index()].is_none() && terminal.live.busy.is_none() && !terminal.update_running {
            self.reload_live(kind);
        }
    }

    pub(super) fn reload_live(&mut self, kind: Kind) {
        let request = self.terminal().live.request(kind);
        self.terminal_mut().request_live(request);
    }

    /// Shown in place of a list that has not arrived: reading, failed, or offline.
    pub(super) fn pending_card(&self, kind: Kind, cx: &App) -> AnyElement {
        let t = self.t();
        let terminal = self.terminal();
        let muted = cx.theme().muted_foreground;
        let mut card = surface_card(cx).p_8().gap_3().items_center().justify_center();
        card = if let Some(error) = &terminal.live.errors[kind.index()] {
            card.child(icon_tile(Lucide::TriangleAlert, cx.theme().red, 44.))
                .child(div().w_full().text_sm().text_center().child(error.clone()))
        } else if terminal.connected {
            card.child(Spinner::new().color(cx.theme().blue))
                .child(div().text_sm().font_semibold().child(t.live_reading))
        } else {
            card.child(icon_tile(Lucide::Server, muted, 44.))
                .child(div().text_sm().font_semibold().text_center().child(t.live_offline_hint))
        };
        card.into_any_element()
    }

    /// Progress of a running change, or how the last one ended.
    pub(super) fn action_banner(&self, cx: &App) -> Option<AnyElement> {
        let terminal = self.terminal();
        if terminal.update_running {
            return Some(h_flex().w_full().min_w_0().gap_2().items_center().p_2p5().rounded(px(8.))
                .bg(cx.theme().blue.opacity(0.09)).border_1().border_color(cx.theme().blue.opacity(0.32))
                .child(Spinner::new().small().color(cx.theme().blue))
                .child(div().flex_1().min_w_0().text_xs().child(format!(
                    "{}: {}", terminal.task_title,
                    i18n::tr_lang(self.lang, "running. Type the sudo password in the terminal below if asked.", "berjalan. Ketik password sudo di terminal bawah jika diminta."),
                )))
                .into_any_element());
        }
        let result = terminal.update_result.clone()?;
        let (icon, color) = if terminal.update_ok { (Lucide::CircleCheck, cx.theme().green) } else { (Lucide::TriangleAlert, cx.theme().red) };
        Some(notice_row(icon, color, px(8.), result).into_any_element())
    }

    /// Asks before running a change, then opens the terminal so its output
    /// and any sudo prompt are visible.
    pub(super) fn confirm_system(&mut self, description: String, danger: bool, action: crate::system::Action, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let title: SharedString = action.title().into();
        let description: SharedString = description.into();
        let ok = i18n::tr_lang(self.lang, "Run", "Jalankan");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let action = action.clone();
            let mut alert = alert.title(title.clone()).description(description.clone()).confirm().ok_text(ok);
            if danger {
                alert = alert.ok_variant(gpui_kit::component::button::ButtonVariant::Danger);
            }
            alert.on_ok(move |_, window, cx| {
                entity.update(cx, |this, cx| {
                    this.run_system(action.clone(), window, cx);
                });
                true
            })
        });
    }

    /// Returns whether the change started; if not, the user is told why.
    pub(super) fn run_system(&mut self, action: crate::system::Action, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let started = self.terminal_mut().start_maintenance(crate::packages::Maintenance::System(action));
        if started {
            self.terminal_footer_open = true;
        } else {
            window.push_notification(i18n::tr_lang(self.lang,
                "Not started: wait for the running operation, or reconnect SSH.",
                "Belum dijalankan: tunggu operasi yang berjalan, atau hubungkan ulang SSH.",
            ), cx);
        }
        cx.notify();
        started
    }
}
