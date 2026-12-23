//! The Ports page: what is listening on the server, and SSH tunnels that
//! bring one of those ports to this computer.
use super::system_ui::*;
use super::*;
use crate::live::Kind;

/// Rows drawn at once; a search narrows a longer list.
const SHOWN_LIMIT: usize = 200;

impl AwanApp {
    pub(super) fn render_ports(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_live(Kind::Ports);
        let lang = self.lang;
        let layout = self.layout();
        let status = self.live_status_row(Kind::Ports, cx);
        let tunnel = self.render_tunnel_card(cx);
        let mut content = v_flex().w_full().min_w_0().p(layout.page_pad()).gap_3().child(status).child(tunnel);
        let Some(report) = self.terminal().live.data[Kind::Ports.index()].as_ref() else {
            return content.child(self.pending_card(Kind::Ports, cx)).into_any_element();
        };
        let errors: Vec<AnyElement> = report.rows.iter()
            .filter(|row| row.len() == 2 && row[0] == "socket_error")
            .map(|row| notice_row(Lucide::TriangleAlert, cx.theme().yellow, px(8.), row[1].clone()).into_any_element())
            .collect();
        let sockets = crate::system::sockets(report);
        let total = sockets.len();
        let public = sockets.iter().filter(|socket| socket.public).count();
        let (needle, filter) = (needle(&self.sys.port_search, cx), self.sys.port_scope);
        let shown: Vec<crate::system::Socket> = sockets.into_iter()
            .filter(|socket| match filter { 1 => socket.public, 2 => !socket.public, _ => true })
            .filter(|socket| {
                needle.is_empty() || socket.port.to_string().contains(&needle) || socket.protocol.contains(&needle)
                    || socket.process.to_lowercase().contains(&needle)
                    || crate::docker::port_service(&socket.port.to_string()).is_some_and(|name| name.to_lowercase().contains(&needle))
            })
            .collect();

        let mut chips = h_flex().w_full().gap_2().items_center().flex_wrap();
        for (index, label, count) in [
            (0u8, i18n::tr_lang(lang, "All", "Semua"), total),
            (1, i18n::tr_lang(lang, "Public", "Publik"), public),
            (2, i18n::tr_lang(lang, "This server only", "Lokal server"), total - public),
        ] {
            chips = chips.child(filter_chip(("port-scope", index as usize), label, Some(count), filter == index)
                .on_click(cx.listener(move |this, _, _, cx| { this.sys.port_scope = index; cx.notify(); })));
        }
        chips = chips.child(div().flex_1().min_w(px(180.)).child(Input::new(&self.sys.port_search)));
        content = content.children(errors).child(chips);

        let theme = cx.theme();
        let (muted, divider, green, yellow) = (theme.muted_foreground, theme.border.opacity(0.6), theme.green, theme.yellow);
        let connected = self.terminal().connected;
        let mut list = surface_card(cx);
        if shown.is_empty() {
            list = list.child(empty_body(Lucide::Network, muted, i18n::tr_lang(lang, "No listening port matches.", "Tidak ada port listening yang cocok.")));
        }
        for (index, socket) in shown.iter().take(SHOWN_LIMIT).enumerate() {
            let port = socket.port;
            let udp = socket.protocol == "udp";
            let service = crate::docker::port_service(&port.to_string());
            let owner = match (socket.process.is_empty(), socket.pid) {
                (false, Some(pid)) => format!("{} · PID {pid}", socket.process),
                (false, None) => socket.process.clone(),
                _ => i18n::tr_lang(lang, "Owner needs root to read", "Pemilik perlu akses root").to_string(),
            };
            let target = socket.tunnel_target();
            let mut actions = h_flex().flex_shrink_0().gap_1().items_center();
            if !udp {
                actions = actions.child(Button::new(("port-tunnel", index)).small().outline().icon(Lucide::Cable).label("Tunnel").disabled(!connected)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.sys.tunnel_input.update(cx, |input, cx| input.set_value(target.clone(), window, cx));
                        this.open_port_tunnel(window, cx);
                    })));
            }
            actions = actions.child(Button::new(("port-firewall", index)).small().ghost().icon(Lucide::Shield)
                .tooltip(i18n::tr_lang(lang, "Firewall rule for this port", "Aturan firewall untuk port ini"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.firewall_port.update(cx, |input, cx| input.set_value(port.to_string(), window, cx));
                    this.firewall_udp = udp;
                    this.navigate_to(Page::Firewall);
                    cx.notify();
                })));
            list = list.child(
                h_flex().w_full().min_w_0().gap_3().items_center().px_3().py_2().flex_wrap()
                    .border_b_1().border_color(divider)
                    .child(v_flex().w(px(92.)).flex_shrink_0()
                        .child(div().text_base().font_bold().child(port.to_string()))
                        .child(div().text_xs().text_color(muted).truncate().child(match service {
                            Some(name) => format!("{} · {name}", socket.protocol.to_uppercase()),
                            None => socket.protocol.to_uppercase(),
                        })))
                    .child(v_flex().flex_1().min_w(px(150.))
                        .child(div().w_full().text_sm().font_medium().truncate().child(owner))
                        .child(div().w_full().text_xs().font_family("monospace").text_color(muted).truncate().child(socket.addresses.join(", "))))
                    .child(status_pill(if socket.public { yellow } else { green }, if socket.public {
                        i18n::tr_lang(lang, "Public", "Publik")
                    } else {
                        i18n::tr_lang(lang, "Local", "Lokal")
                    }, true))
                    .child(actions),
            );
        }
        let note = i18n::tr_lang(lang,
            "Listening means a program is waiting on the port. Whether it can be reached from outside is decided by the firewall.",
            "Listening berarti ada program yang menunggu di port tersebut. Bisa diakses dari luar atau tidak ditentukan oleh firewall.",
        );
        content = content.child(list);
        if shown.len() > SHOWN_LIMIT {
            content = content.child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                "Only the first 200 ports are shown; search to narrow the list.",
                "Hanya 200 port pertama yang ditampilkan; gunakan pencarian.",
            )));
        }
        content.child(div().text_xs().text_color(muted).child(note)).into_any_element()
    }

    fn render_tunnel_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let theme = cx.theme();
        let (muted, blue, green, red) = (theme.muted_foreground, theme.blue, theme.green, theme.red);
        let terminal = self.terminal();
        let (tunnel, target, error, connected) = (terminal.tunnel, terminal.tunnel_target.clone(), terminal.tunnel_error.clone(), terminal.connected);
        let mut card = surface_card(cx).p_3p5().gap_2p5()
            .child(card_section_header(Lucide::Cable, blue, i18n::tr_lang(lang, "SSH tunnel", "Tunnel SSH"), cx))
            .child(div().text_xs().text_color(muted).child(i18n::tr_lang(lang,
                "Reach a port on the server from this computer without opening it to the internet. One tunnel is open at a time.",
                "Akses port di server dari komputer ini tanpa membukanya ke internet. Satu tunnel aktif dalam satu waktu.",
            )))
            .child(h_flex().w_full().gap_2().items_center().flex_wrap()
                .child(div().flex_1().min_w(px(180.)).child(Input::new(&self.sys.tunnel_input)))
                .child(Button::new("tunnel-open").small().primary().icon(Lucide::Plug).label(i18n::tr_lang(lang, "Open tunnel", "Buka tunnel")).disabled(!connected)
                    .on_click(cx.listener(|this, _, window, cx| this.open_port_tunnel(window, cx)))));
        match (tunnel, target) {
            (Some(local), Some(target)) => {
                let address = format!("127.0.0.1:{local}");
                let copied = address.clone();
                let url = format!("http://{address}");
                card = card.child(
                    h_flex().w_full().min_w_0().gap_2().items_center().flex_wrap().p_2p5().rounded(px(8.))
                        .bg(green.opacity(0.09)).border_1().border_color(green.opacity(0.32))
                        .child(Icon::new(Lucide::CircleCheck).small().text_color(green))
                        .child(div().flex_1().min_w(px(180.)).text_sm().font_family("monospace").child(format!("{address} → {target}")))
                        .child(Button::new("tunnel-copy").small().ghost().icon(Lucide::Copy).label(i18n::tr_lang(lang, "Copy", "Salin"))
                            .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()))))
                        .child(Button::new("tunnel-browser").small().ghost().icon(Lucide::ExternalLink).label("Browser")
                            .on_click(move |_, _, cx| cx.open_url(&url)))
                        .child(Button::new("tunnel-close").small().icon(Lucide::Unplug).label(i18n::tr_lang(lang, "Close", "Tutup"))
                            .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().close_tunnel(); cx.notify(); }))),
                );
            }
            (None, Some(target)) => {
                card = card.child(h_flex().gap_2().items_center()
                    .child(Spinner::new().small().color(blue))
                    .child(div().text_xs().text_color(muted).child(format!("{} {target}...", i18n::tr_lang(lang, "Opening tunnel to", "Membuka tunnel ke")))));
            }
            _ => {}
        }
        if let Some(error) = error {
            card = card.child(notice_row(Lucide::TriangleAlert, red, px(8.), error));
        }
        card.into_any_element()
    }

    fn open_port_tunnel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut target = self.sys.tunnel_input.read(cx).value().trim().to_string();
        // A bare port means that port on the server itself.
        if target.parse::<u16>().is_ok() { target = format!("localhost:{target}"); }
        match self.terminal_mut().open_tunnel(&target) {
            // Not every port speaks HTTP, so the browser is left to the user.
            Ok(()) => self.terminal_mut().tunnel_open_browser = false,
            Err(error) => window.push_notification(error, cx),
        }
        cx.notify();
    }
}
