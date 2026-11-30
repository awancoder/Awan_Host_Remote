use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, Selectable, Sizable, WindowExt, h_flex, v_flex,
    breadcrumb::{Breadcrumb, BreadcrumbItem},
    button::{Button, ButtonVariants},
    chart::AreaChart,
    checkbox::Checkbox,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    form::{Field, Form},
    input::{Input, InputState},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    notification::Notification,
    progress::{Progress, ProgressCircle},
    resizable::{h_resizable, resizable_panel},
    scroll::{ScrollableElement, Scrollbar, ScrollbarMode},
    sidebar::{Sidebar, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    skeleton::Skeleton,
    spinner::Spinner,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableState},
    tag::Tag,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::StyledExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::i18n::{self, Language};
use crate::model::{Host, HostForm, Page};
use crate::{host_store, ssh, terminal_widget::TerminalWidget};

/// One host's live SSH state: its shell session (connection, status, live
/// Summary/Control/Ports/Database data - all nested inside `Terminal`
/// already) plus the terminal widget rendering its PTY. Kept per host
/// (keyed by the host's normalized address, the same stable identity
/// `host_store` uses) so connecting to a second host does not tear down
/// the first - only an explicit Disconnect, or deleting the host profile,
/// does that.
#[derive(Default)]
struct Session {
    terminal: crate::terminal::Terminal,
    widget: Option<Entity<TerminalWidget>>,
}

/// Source entry for a pending right-click Copy/Paste on the Explorer tree.
/// Kept separate from the OS clipboard, which the text editor's own
/// copy/paste already uses for file *contents*.
struct FsClipboardEntry {
    path: String,
    is_dir: bool,
}

/// What the shared `fs_name_input` dialog is currently being used for - New
/// File/Folder need the parent folder the name goes under; Rename/Move need
/// the source path being renamed/relocated.
enum FsPending {
    NewFile { parent: String },
    NewFolder { parent: String },
    Rename { from: String },
    Move { from: String },
}

/// The Move dialog's folder picker: the item being moved, the folder chosen
/// as its destination, and which folders are open in the picker (separate
/// from the Explorer's own expanded set; both share the cached listings).
struct MovePicker {
    from: String,
    dest: String,
    expanded: std::collections::HashSet<String>,
}

/// The Chmod dialog: the entry, its permission bits when opened, and the
/// bits being edited.
struct ChmodUi {
    path: String,
    is_dir: bool,
    original: u32,
    mode: u32,
    recursive: bool,
}

/// Detailed file / folder properties dialog.
struct FileInfoUi {
    path: String,
    is_dir: bool,
    current_mode: u32,
    loading: bool,
    error: Option<String>,
    info: Option<crate::remote_fs::FileInfo>,
}

enum MoveRow {
    Folder { path: String, name: String, depth: usize, expanded: bool },
    /// Under an open folder: still loading, or it has no subfolders.
    Note { depth: usize, loading: bool },
}

/// Git-over-SSH login wizard state for the host being viewed. The "busy"
/// flag lives on `Terminal::git_busy`, next to its SSH channel.
#[derive(Clone, Default)]
struct GitAuthUi {
    provider: crate::git_auth::Provider,
    status: Option<crate::git_auth::Status>,
    /// Host key fingerprint fetched for the user to compare before trusting.
    fingerprint: Option<String>,
    error: Option<String>,
}

/// One step of a queued Import (a whole folder, or multiple picked files):
/// either a remote folder that must exist before the files under it upload,
/// or one local file to upload to a remote path. Processed one at a time
/// since the fs channel only runs a single operation at once.
enum ImportTask {
    EnsureDir(String),
    UploadFile { remote: String, local: std::path::PathBuf },
}

/// Derived responsive breakpoints for the current window width so every view
/// adapts cleanly when the desktop window is shrunk.
#[derive(Clone, Copy)]
struct LayoutMetrics {
    viewport_w: f32,
    content_w: f32,
    compact_sidebar: bool,
}

impl LayoutMetrics {
    fn from_window(viewport_w: f32, sidebar_collapsed: bool) -> Self {
        let viewport_w = viewport_w.max(160.0);
        let compact_sidebar = viewport_w < 780.0;
        let sidebar_w = if compact_sidebar || sidebar_collapsed {
            0.0
        } else if viewport_w < 1040.0 {
            216.0
        } else {
            244.0
        };
        let content_w = (viewport_w - sidebar_w).max(160.0);
        Self { viewport_w, content_w, compact_sidebar }
    }

    fn sidebar_px(self) -> Pixels {
        if self.viewport_w < 1040.0 { px(216.) } else { px(244.) }
    }

    fn is_very_narrow(self) -> bool { self.viewport_w < 540.0 }

    fn is_narrow_stack(self) -> bool { self.content_w < 480.0 }

    fn is_ultra_narrow(self) -> bool { self.content_w < 340.0 }

    fn hide_pill_ip(self) -> bool { self.viewport_w < 640.0 }

    fn show_active_pill(self) -> bool { self.viewport_w >= 360.0 }

    fn page_pad(self) -> Pixels {
        if self.content_w < 340.0 { px(10.) } else if self.content_w < 520.0 { px(12.) } else { px(18.) }
    }

    fn summary_metric_cols(self) -> usize {
        if self.content_w >= 720.0 { 3 } else if self.content_w >= 460.0 { 2 } else { 1 }
    }

    fn summary_two_col(self) -> bool { self.content_w >= 680.0 }

    fn disk_card_mode(self) -> bool { self.content_w < 540.0 }

    fn stacked_kv(self) -> bool { self.content_w < 380.0 }

    fn split_stacked(self) -> bool { self.content_w < 680.0 }
}

pub struct AwanApp {
    page: Page,
    /// Cached viewport width from the latest render pass so subviews can
    /// compute responsive breakpoints without threading `Window` everywhere.
    viewport_width: f32,
    /// Slide-over sidebar drawer state when the window is in compact mode.
    sidebar_drawer_open: bool,
    /// Manual collapse toggle for the desktop sidebar.
    sidebar_collapsed: bool,
    /// Secondary side-pane toggle (Explorer / Caddy sites / DB tree) when a
    /// split-pane view is rendered in narrow mode.
    narrow_pane_open: bool,
    /// UI display language. Covers every string this file renders; backend
    /// status/error text (ssh.rs, host_store.rs, packages.rs, live.rs,
    /// remote_file.rs, remote_directory.rs, terminal.rs) is not yet routed
    /// through the catalog - see the note on `terminal.status` below.
    lang: Language,
    hosts: Vec<Host>,
    /// Which host's page is currently being viewed - independent of which
    /// hosts are connected (see [`Session`]/[`Self::sessions`]).
    active: Option<usize>,
    notice: Option<String>,
    /// Keyed by `Host::address` (stable across list reordering/deletion,
    /// unlike a `Vec` index). Only entries for hosts that have connected at
    /// least once exist here; [`Self::terminal`]/[`Self::terminal_mut`] fall
    /// back to `empty_session` when the active host has none yet.
    sessions: std::collections::HashMap<String, Session>,
    empty_session: Session,
    host_store: host_store::Store,
    host_store_message: Option<String>,
    /// Which connected hosts' Workspace page lists are expanded in the
    /// sidebar - independent of `active`/`page`: clicking a host row only
    /// expands/collapses its own menu (any number of hosts can be expanded
    /// at once) so the user can see the options (or close them) without
    /// jumping the main panel to that host's Summary. Only clicking an
    /// actual page item underneath switches `active`/`page`.
    sidebar_expanded: std::collections::HashSet<usize>,
    /// Whether `poll_live_page`'s timer may fetch Summary/Server
    /// Control/Ports data automatically. Off just stops the timer; the
    /// manual Reload button in `live_status_row` still works either way.
    live_auto_refresh: bool,
    /// Address of the host `select_host` is waiting to finish connecting,
    /// so the event loop in `start_session` knows to reveal its workspace
    /// (sidebar entry + switch to Summary) the moment it reports `Ready`,
    /// instead of exposing a half-connected session immediately.
    connecting_focus: Option<String>,
    /// Whether the persistent terminal panel is shown at all. Closing it
    /// (its own X button) leaves a slim reopen strip instead of reserving
    /// the panel's full height for nothing.
    terminal_footer_open: bool,
    /// Whether the terminal panel is expanded to fill the whole content
    /// area in place of the page body, instead of sharing a resizable
    /// split with it.
    terminal_footer_fullscreen: bool,
    /// Height of the docked terminal panel; changed by dragging its tab bar.
    terminal_footer_height: Pixels,
    /// `(mouse y, panel height)` when a tab-bar drag started; `None` when
    /// not dragging.
    terminal_footer_drag: Option<(Pixels, Pixels)>,

    host_name: Entity<InputState>,
    host_address: Entity<InputState>,
    host_user: Entity<InputState>,
    host_port: Entity<InputState>,
    host_key_auth: bool,
    host_form_error: Option<String>,

    /// Edit Connection dialog inputs, separate from the Add dialog's so
    /// opening one never pre-fills the other.
    edit_host_name: Entity<InputState>,
    edit_host_address: Entity<InputState>,
    edit_host_user: Entity<InputState>,
    edit_host_port: Entity<InputState>,
    edit_host_key_auth: bool,
    /// Address of the host being edited (its identity before the edit).
    edit_host_from: Option<String>,

    key_path: Entity<InputState>,
    secret: Entity<InputState>,

    firewall_engine: String,
    firewall_port: Entity<InputState>,
    firewall_udp: bool,

    caddy_raw_mode: bool,
    caddy_filename: Entity<InputState>,
    caddy_domains: Entity<InputState>,
    caddy_site_mode: crate::caddy::SiteMode,
    caddy_upstream: Entity<InputState>,
    caddy_root_path: Entity<InputState>,
    caddy_spa_fallback: bool,
    caddy_redirect_target: Entity<InputState>,
    caddy_redirect_permanent: bool,
    caddy_encode: bool,
    caddy_tls_mode: crate::caddy::TlsMode,
    caddy_tls_email: Entity<InputState>,
    caddy_raw_text: Entity<gpui_kit::component::input::EditorState>,
    caddy_original_text: String,

    package_search: Entity<InputState>,
    /// 0 = install catalog, 1 = all installed packages.
    package_tab: usize,
    /// The installed-packages list is virtualized (hundreds of rows), so it
    /// scrolls on its own handle instead of the page's scroll area.
    package_list_scroll: UniformListScrollHandle,
    /// Nginx domain setup dialog. Values are kept between openings so a
    /// failed run (e.g. DNS not ready for Certbot) can be retried as is.
    nginx_domain: Entity<InputState>,
    nginx_port: Entity<InputState>,
    nginx_email: Entity<InputState>,
    nginx_https: bool,
    /// Filter and (virtualized) scroll of the Nginx card's domain list.
    nginx_site_search: Entity<InputState>,
    nginx_site_scroll: UniformListScrollHandle,

    explorer_initialized: bool,
    explorer_owner: String,
    explorer_error: Option<String>,
    /// Resolved home path shown as the tree's root; starts empty until the
    /// server resolves `~` on the first listing.
    explorer_root: String,
    /// Cached listing per directory path, populated lazily as branches are
    /// expanded (fetching the whole hierarchy upfront is not possible: a
    /// listing is only known once its own `Request::List` reply arrives).
    explorer_nodes: std::collections::HashMap<String, crate::remote_directory::Directory>,
    /// Which directory paths are expanded in the tree.
    explorer_expanded: std::collections::HashSet<String>,
    /// The path most recently requested via `Request::List`, so the reply
    /// (or its failure) can be routed back without guessing.
    explorer_pending: Option<String>,
    explorer_query: Entity<InputState>,
    explorer_show_hidden: bool,
    /// The last clicked tree row `(path, is_dir)`. The toolbar's New file /
    /// New folder / Import / Git clone / Paste act on this folder (or the
    /// clicked file's folder) instead of always the root.
    explorer_selected: Option<(String, bool)>,
    /// Set right before sending a `Request::List`; tells `handle_file_result`
    /// whether an error reply belongs to the explorer panel or the editor.
    explorer_browsing: bool,

    editor_path: String,
    editor_host: String,
    editor_pending_host: String,
    editor_path_input: Entity<InputState>,
    editor_text: Entity<gpui_kit::component::input::EditorState>,
    editor_original: String,
    editor_revision: Option<String>,
    editor_message: Option<String>,
    editor_failed: bool,
    editor_saving: bool,
    /// Markdown files: show the rendered preview instead of the text editor.
    editor_preview: bool,

    fs_clipboard: Option<FsClipboardEntry>,
    fs_pending: Option<FsPending>,
    move_picker: Option<MovePicker>,
    chmod_ui: Option<ChmodUi>,
    file_info_ui: Option<FileInfoUi>,
    fs_name_input: Entity<InputState>,
    /// Last file-manager action's (or Import batch's) result/error, shown in
    /// the Explorer panel until the next action replaces it.
    fs_message: Option<String>,
    /// Whether `fs_message` reports a failure (rendered as a red notice)
    /// rather than a neutral/success line.
    fs_message_error: bool,
    /// Last deleted path and recursive flag, kept so permission denial can
    /// offer a sudo retry.
    fs_last_delete: Option<(String, bool)>,
    import_queue: Vec<ImportTask>,
    import_total: usize,
    import_failed: usize,
    /// Folder paths to expand (and whose cache to drop) once the Import
    /// batch finishes, so the newly created folder(s) are immediately
    /// visible instead of sitting collapsed somewhere in a long listing.
    import_reveal: Vec<String>,
    git_url_input: Entity<InputState>,
    git_dir_input: Entity<InputState>,
    /// `(parent folder, cloned folder)` of a running Git clone, so the
    /// Explorer can reveal the result once the maintenance channel finishes.
    git_clone_target: Option<(String, String)>,
    git_auth: GitAuthUi,
    /// Compose file waiting on the background Docker access check before
    /// its confirmation dialog opens.
    compose_pending: Option<String>,

    docker_search: Entity<InputState>,
    stalwart_hostname: Entity<InputState>,
    /// Where the Cloudflare import file was saved, or why it was not.
    stalwart_export: Option<Result<std::path::PathBuf, String>>,
    /// Command typed in the Docker page's Exec dialog.
    docker_exec_input: Entity<InputState>,
    docker_network_input: Entity<InputState>,
    docker_pull_input: Entity<InputState>,
    docker_volume_input: Entity<InputState>,
    /// Docker page tab: 0 = containers, 1 = images, 2 = volumes.
    docker_tab: u8,
    docker_output_editor: Entity<gpui_kit::component::input::EditorState>,
    /// Last `docker::State::revision` scrolled to, so new output keeps the
    /// log pinned to the bottom without re-scrolling on every frame.
    docker_seen_revision: u64,
    /// Docker page order: 0 = by Compose project, 1 = highest CPU first,
    /// 2 = highest RAM first (flat list, to spot what uses the most).
    docker_sort: u8,
    /// Database Browser data grid (virtualized, resizable columns).
    db_grid: Entity<TableState<DbGrid>>,
    /// Last `docker_db::State::revision` loaded into `db_grid`.
    db_grid_revision: u64,
    /// Database Browser right panel: 0 = table data, 1 = SQL editor.
    db_tab: usize,
    db_sql_editor: Entity<gpui_kit::component::input::EditorState>,
    db_sql_grid: Entity<TableState<DbGrid>>,
    db_sql_revision: u64,

    _subscriptions: Vec<Subscription>,
}

impl AwanApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (host_store, events) = host_store::Store::new();
        cx.spawn(async move |this, cx| {
            let mut events = events;
            loop {
                match events.recv().await {
                    Some(event) => {
                        if this.update(cx, |app, cx| { app.handle_host_store_event(event); cx.notify(); }).is_err() { break; }
                    }
                    None => break,
                }
            }
        }).detach();

        // Refreshes whichever live page (Summary/Server Control/Ports) is
        // currently open, on its own interval, instead of a page needing to
        // kick off its own timer each time it becomes visible.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                if this.update(cx, |app, cx| app.poll_live_page(cx)).is_err() { break; }
            }
        }).detach();

        let lang = Language::load_saved().unwrap_or(Language::English);
        i18n::set_current(lang);
        let t = i18n::strings(lang);
        gpui_kit::component::Theme::set_scrollbar_mode(ScrollbarMode::Hover, cx);

        Self {
            page: Page::Hosts,
            viewport_width: 1280.0,
            sidebar_drawer_open: false,
            sidebar_collapsed: false,
            narrow_pane_open: false,
            lang, hosts: Vec::new(), active: None, notice: None,
            sessions: std::collections::HashMap::new(), empty_session: Session::default(),
            host_store, host_store_message: None, sidebar_expanded: std::collections::HashSet::new(), live_auto_refresh: false,
            connecting_focus: None,
            terminal_footer_open: false, terminal_footer_fullscreen: false,
            terminal_footer_height: px(240.), terminal_footer_drag: None,
            host_name: cx.new(|cx| InputState::new(window, cx).placeholder(t.host_name_placeholder)),
            host_address: cx.new(|cx| InputState::new(window, cx).placeholder("192.0.2.10")),
            host_user: cx.new(|cx| InputState::new(window, cx).placeholder("ubuntu").default_value("ubuntu")),
            host_port: cx.new(|cx| InputState::new(window, cx).placeholder("22").default_value("22")),
            host_key_auth: true,
            host_form_error: None,
            edit_host_name: cx.new(|cx| InputState::new(window, cx).placeholder(t.host_name_placeholder)),
            edit_host_address: cx.new(|cx| InputState::new(window, cx).placeholder("192.0.2.10")),
            edit_host_user: cx.new(|cx| InputState::new(window, cx).placeholder("ubuntu")),
            edit_host_port: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
            edit_host_key_auth: true,
            edit_host_from: None,
            key_path: cx.new(|cx| InputState::new(window, cx).placeholder(t.host_key_path_placeholder)),
            secret: cx.new(|cx| InputState::new(window, cx).placeholder(t.host_secret_placeholder).masked(true)),
            firewall_engine: "ufw".into(),
            firewall_port: cx.new(|cx| InputState::new(window, cx).placeholder(t.db_field_port)),
            firewall_udp: false,

            caddy_raw_mode: false,
            caddy_filename: cx.new(|cx| InputState::new(window, cx).placeholder("app.example.com.caddy")),
            caddy_domains: cx.new(|cx| InputState::new(window, cx).placeholder("example.com, www.example.com")),
            caddy_site_mode: crate::caddy::SiteMode::ReverseProxy,
            caddy_upstream: cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1:8080").default_value("127.0.0.1:8080")),
            caddy_root_path: cx.new(|cx| InputState::new(window, cx).placeholder("/var/www/html").default_value("/var/www/html")),
            caddy_spa_fallback: false,
            caddy_redirect_target: cx.new(|cx| InputState::new(window, cx).placeholder("https://example.com")),
            caddy_redirect_permanent: true,
            caddy_encode: true,
            caddy_tls_mode: crate::caddy::TlsMode::Auto,
            caddy_tls_email: cx.new(|cx| InputState::new(window, cx).placeholder("admin@example.com")),
            caddy_raw_text: cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx).language("plaintext").indent_guides(true)),
            caddy_original_text: String::new(),
            package_search: cx.new(|cx| InputState::new(window, cx).placeholder(t.tools_search_placeholder)),
            package_tab: 0,
            package_list_scroll: UniformListScrollHandle::new(),
            nginx_domain: cx.new(|cx| InputState::new(window, cx).placeholder("mail.example.com")),
            nginx_port: cx.new(|cx| InputState::new(window, cx).placeholder("8080")),
            nginx_email: cx.new(|cx| InputState::new(window, cx).placeholder("admin@example.com")),
            nginx_https: true,
            nginx_site_search: cx.new(|cx| InputState::new(window, cx).placeholder(t.nginx_sites_search_placeholder)),
            nginx_site_scroll: UniformListScrollHandle::new(),
            explorer_initialized: false,
            explorer_owner: String::new(),
            explorer_error: None,
            explorer_root: String::new(),
            explorer_nodes: std::collections::HashMap::new(),
            explorer_expanded: std::collections::HashSet::new(),
            explorer_pending: None,
            explorer_query: cx.new(|cx| InputState::new(window, cx).placeholder(t.editor_search_placeholder)),
            explorer_show_hidden: false,
            explorer_selected: None,
            explorer_browsing: false,
            editor_path: String::new(),
            editor_host: String::new(),
            editor_pending_host: String::new(),
            editor_path_input: cx.new(|cx| InputState::new(window, cx).placeholder(t.editor_path_placeholder)),
            editor_text: cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx).language("plaintext").indent_guides(true)),
            editor_original: String::new(),
            editor_revision: None,
            editor_message: None,
            editor_failed: false,
            editor_saving: false,
            editor_preview: false,
            fs_clipboard: None,
            fs_pending: None,
            move_picker: None,
            chmod_ui: None,
            file_info_ui: None,
            fs_name_input: cx.new(|cx| InputState::new(window, cx)),
            fs_message: None,
            fs_message_error: false,
            fs_last_delete: None,
            import_queue: Vec::new(),
            import_total: 0,
            import_failed: 0,
            import_reveal: Vec::new(),
            git_url_input: cx.new(|cx| InputState::new(window, cx).placeholder(t.git_clone_url_placeholder)),
            git_dir_input: cx.new(|cx| InputState::new(window, cx).placeholder(t.git_clone_dir_placeholder)),
            git_clone_target: None,
            git_auth: GitAuthUi::default(),
            compose_pending: None,
            docker_search: cx.new(|cx| InputState::new(window, cx).placeholder(t.docker_search_placeholder)),
            stalwart_hostname: cx.new(|cx| InputState::new(window, cx).placeholder("mail.example.com")),
            stalwart_export: None,
            docker_exec_input: cx.new(|cx| InputState::new(window, cx).placeholder("ls -la /app")),
            docker_network_input: cx.new(|cx| InputState::new(window, cx).placeholder("edge").default_value("edge")),
            docker_pull_input: cx.new(|cx| InputState::new(window, cx).placeholder("nginx:alpine")),
            docker_volume_input: cx.new(|cx| InputState::new(window, cx).placeholder("app_data")),
            docker_tab: 0,
            docker_output_editor: cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx).language("plaintext")),
            docker_seen_revision: 0,
            docker_sort: 0,
            db_grid: cx.new(|cx| TableState::new(DbGrid::default(), window, cx).sortable(true).col_movable(false).cell_selectable(true)),
            db_grid_revision: 0,
            db_tab: 0,
            db_sql_editor: cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx).language("sql")),
            db_sql_grid: cx.new(|cx| TableState::new(DbGrid::default(), window, cx).sortable(true).col_movable(false).cell_selectable(true)),
            db_sql_revision: 0,
            _subscriptions: Vec::new(),
        }
    }

    fn t(&self) -> &'static i18n::Strings { i18n::strings(self.lang) }

    fn layout(&self) -> LayoutMetrics {
        LayoutMetrics::from_window(self.viewport_width, self.sidebar_collapsed)
    }

    fn navigate_to(&mut self, page: Page) {
        self.page = page;
        self.sidebar_drawer_open = false;
    }

    fn active_address(&self) -> Option<String> { self.active_host().map(|host| host.address.clone()) }

    /// The active host's session state, or a standing empty/disconnected
    /// one when there isn't an active host or it has never connected -
    /// callers don't need an `Option` at every read site.
    fn terminal(&self) -> &crate::terminal::Terminal {
        self.active_address().and_then(|address| self.sessions.get(&address)).map(|s| &s.terminal).unwrap_or(&self.empty_session.terminal)
    }

    /// Like [`Self::terminal`], but creates the active host's session entry
    /// on first write instead of falling back to the empty one - so a
    /// connect actually persists. With no active host, mutations land on
    /// the throwaway empty session (callers that can run with no host
    /// selected don't need to special-case this).
    fn terminal_mut(&mut self) -> &mut crate::terminal::Terminal {
        match self.active_address() {
            Some(address) => &mut self.sessions.entry(address).or_default().terminal,
            None => &mut self.empty_session.terminal,
        }
    }

    fn terminal_widget(&self) -> Option<&Entity<TerminalWidget>> {
        self.active_address().and_then(|address| self.sessions.get(&address)).and_then(|s| s.widget.as_ref())
    }

    fn active_host(&self) -> Option<&Host> { self.active.and_then(|index| self.hosts.get(index)) }

    /// Switches which host's page is being viewed, and to which page. Does
    /// **not** touch that host's (or any other host's) session -
    /// connecting/disconnecting is explicit (see [`Self::start_session`] and
    /// the Terminal page's Disconnect button), so other connected hosts stay
    /// live in the background and keep listing in the sidebar.
    fn switch_to(&mut self, index: usize, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal().file_busy {
            self.notice = Some(self.t().host_switch_in_progress.into());
            return;
        }
        self.active = Some(index);
        self.page = page;
        self.notice = None;
        self.sidebar_expanded.insert(index);
        self.narrow_pane_open = match page {
            Page::Editor => self.editor_path.is_empty(),
            Page::Caddy => self.terminal().caddy.selected_file.is_none(),
            Page::DbBrowser => self.terminal().db_browser.selected.is_none(),
            _ => false,
        };
        self.poll_live_page(cx);
        let _ = (window, cx);
    }

    /// Activates a host on its default page (Summary) - used when the user
    /// explicitly picks a host to view from outside the sidebar (the Hosts
    /// page's Connect button, or right after adding a new host).
    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_to(index, Page::Summary, window, cx);
    }

    /// Connects (with the saved login) or restarts the view for a host
    /// picked from the Hosts page, without jumping into its workspace until
    /// the connection is actually confirmed - `start_session`'s event loop
    /// calls `activate` for this host once it reports `Ready` (see
    /// `connecting_focus`). Showing the sidebar's per-host pages and the
    /// Summary view before that point made a stalled or failed connection
    /// look like a live, fully-loaded session.
    fn select_host(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get(index).cloned() else { return; };
        let connected = self.sessions.get(&host.address).is_some_and(|s| s.terminal.connected);
        let busy = self.sessions.get(&host.address).is_some_and(|s| s.terminal.busy());
        if connected {
            self.activate(index, window, cx);
            return;
        }
        // `start_session` (and the `terminal_mut()`/`terminal()` calls it
        // makes before it starts keying everything off `host.address`) acts
        // on whichever host `active` currently points to, so it has to be
        // this one *before* either runs - only the page/sidebar reveal
        // waits for the confirmed connection.
        self.active = Some(index);
        self.connecting_focus = Some(host.address.clone());
        if busy {
            cx.notify();
            return;
        }
        if host.saved {
            self.start_session(&host, true, window, cx);
        } else {
            // No saved login to connect with yet - land on this host's
            // Terminal page, where the password/key form lives, instead of
            // an empty, not-yet-connected Summary.
            self.switch_to(index, Page::Terminal, window, cx);
        }
        cx.notify();
    }

    /// Closes one host's SSH session (and its terminal widget) without
    /// touching the host list, usable for any connected host regardless of
    /// which one is currently being viewed.
    fn disconnect_host(&mut self, address: &str) {
        if let Some(session) = self.sessions.get_mut(address) {
            session.terminal.disconnect();
            session.widget = None;
        }
        self.leave_host_pages(address);
    }

    /// Once the host being viewed is no longer connected, its pages can
    /// only show stale or "Unknown" data - go back to Hosts, where it can
    /// be reconnected. Settings and About are not tied to a host, so they stay.
    fn leave_host_pages(&mut self, address: &str) {
        if self.active_address().as_deref() == Some(address) && !matches!(self.page, Page::Hosts | Page::Settings | Page::About) {
            self.page = Page::Hosts;
        }
    }

    /// Drops the host's session entirely (if any), closing its SSH
    /// connection and terminal widget, then removes it from the list.
    fn remove_host_from_list(&mut self, address: &str) {
        let Some(index) = self.hosts.iter().position(|host| host.address == address) else { return; };
        self.sessions.remove(address);
        self.hosts.remove(index);
        self.active = match self.active {
            Some(active) if active == index => None,
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        self.sidebar_expanded = self.sidebar_expanded.iter().filter_map(|&expanded| match expanded.cmp(&index) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(expanded - 1),
            std::cmp::Ordering::Less => Some(expanded),
        }).collect();
    }

    fn confirm_delete_host(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get(index).cloned() else { return; };
        let lang = self.lang;
        let t = self.t();
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let address = host.address.clone();
            let saved = host.saved;
            alert
                .title(i18n::delete_host_title(lang, &host.name))
                .description(t.hosts_delete_dialog_desc)
                .confirm()
                .ok_text(t.hosts_delete_dialog_ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        if saved {
                            match this.host_store.delete(address.clone()) {
                                Ok(()) => { this.sessions.remove(&address); }
                                Err(error) => this.host_store_message = Some(error.to_string()),
                            }
                        } else {
                            this.remove_host_from_list(&address);
                            this.host_store_message = Some(this.t().hosts_deleted_unsaved.into());
                        }
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn handle_host_store_event(&mut self, event: host_store::Event) {
        self.host_store.event_received();
        match event {
            host_store::Event::Listed(Ok((hosts, skipped))) => {
                for host in hosts {
                    if !self.hosts.iter().any(|existing| existing.address == host.address) { self.hosts.push(host); }
                }
                if skipped > 0 { self.host_store_message = Some(i18n::profiles_skipped(self.lang, skipped)); }
            }
            host_store::Event::Listed(Err(error)) => self.host_store_message = Some(error),
            host_store::Event::Deleted(address, Ok(())) => {
                self.remove_host_from_list(&address);
                self.host_store_message = Some(i18n::profile_deleted(self.lang, &address));
            }
            host_store::Event::Deleted(_, Err(error)) => self.host_store_message = Some(error),
            host_store::Event::Updated(from, Ok((host, warning))) => {
                let t = self.t();
                let message = if host.saved { t.edit_host_done } else { t.edit_host_login_removed };
                self.host_store_message = Some(warning.unwrap_or_else(|| message.into()));
                self.apply_host_edit(&from, host);
            }
            host_store::Event::Updated(_, Err(error)) => self.host_store_message = Some(error),
        }
    }

    /// Replaces the host listed under `from` with its edited details. A
    /// changed address is a different identity: the old address's leftover
    /// (disconnected) session state is dropped with it.
    fn apply_host_edit(&mut self, from: &str, host: Host) {
        let Some(index) = self.hosts.iter().position(|existing| existing.address == from) else { return; };
        if host.address != from {
            self.sessions.remove(from);
            if self.connecting_focus.as_deref() == Some(from) { self.connecting_focus = None; }
        } else if let Some(session) = self.sessions.get_mut(from) {
            // The last failure was for the details just replaced.
            session.terminal.error = None;
        }
        self.hosts[index] = host;
    }

    /// Requests fresh data for whichever live page is currently open, on
    /// that page's own refresh interval - ticked from the timer loop in
    /// `new()`, and also immediately upon switching pages or connecting.
    /// Initial load is always performed on first open even if auto-refresh is off.
    fn poll_live_page(&mut self, cx: &mut Context<Self>) {
        if !self.terminal().connected { return; }

        if self.page == Page::Summary {
            let summary_last = self.terminal().live.checked[crate::live::Kind::Summary.index()];
            let summary_due = match summary_last {
                None => true,
                Some(at) => self.live_auto_refresh && at.elapsed() >= std::time::Duration::from_secs(5),
            };
            if summary_due && self.terminal().live.busy.is_none() && !self.terminal().update_running {
                self.terminal_mut().request_live(crate::live::Request::new(crate::live::Kind::Summary));
                cx.notify();
                return;
            }

            let live = &self.terminal().live;
            let range = live.range;
            let due = match live.checked[crate::live::Kind::History.index()] {
                None => true,
                Some(at) => self.live_auto_refresh && at.elapsed() >= crate::live::ARCHIVE_REFRESH,
            };
            if range != crate::live::Range::Live && due && live.busy.is_none() && !self.terminal().update_running {
                self.terminal_mut().request_live(crate::live::Request::history(range));
                cx.notify();
                return;
            }
            return;
        }

        // Docker page: a fresh CPU/RAM sample every 10 s while it is open.
        // Initial stats sample is always fetched on first open even if auto-refresh is off.
        if self.page == Page::Docker {
            let docker = &self.terminal().docker;
            let due = match docker.stats_at {
                None => true,
                Some(at) => self.live_auto_refresh && at.elapsed() >= std::time::Duration::from_secs(10),
            };
            if !docker.stats_loading && due {
                self.terminal_mut().request_docker_stats();
                cx.notify();
            }
            return;
        }

        // Applications page: auto-scan package inventory on first open if not yet scanned.
        if self.page == Page::Tools {
            if self.terminal().inventory.is_none() && !self.terminal().inventory_scanning && self.terminal().can_maintain() {
                self.terminal_mut().refresh_packages();
                cx.notify();
            }
            return;
        }

        let kind = match self.page {
            Page::Firewall => crate::live::Kind::Ports,
            _ => return,
        };

        let interval = std::time::Duration::from_secs(15);
        let last = self.terminal().live.checked[kind.index()];
        let due = match last {
            None => true,
            Some(at) => self.live_auto_refresh && at.elapsed() >= interval,
        };
        if due && self.terminal().live.busy.is_none() && !self.terminal().update_running {
            self.terminal_mut().request_live(crate::live::Request::new(kind));
            cx.notify();
        }
    }

    /// Connects (or reuses the saved login for) the given host, then spawns
    /// the task that drains SSH events and creates the terminal widget once
    /// the session is established enough to exist. The spawned task
    /// captures `host.address` and always routes back to that host's
    /// session - not whichever one happens to be active when an event
    /// arrives - so switching to a different host mid-connect (or while
    /// several are live at once) can't cross-wire their output.
    fn start_session(&mut self, host: &Host, use_saved: bool, window: &mut Window, cx: &mut Context<Self>) {
        // `Terminal::connect`/`connect_saved` read credentials off
        // `terminal.key_path`/`secret` (plain Strings); the actual typed
        // values live in the Input widgets' own entities and have to be
        // copied across here first, or the session connects with an empty
        // password/key path every time.
        self.terminal_mut().key_path = self.key_path.read(cx).value().to_string();
        self.terminal_mut().secret = self.secret.read(cx).value().to_string();

        let result = if use_saved { self.terminal_mut().connect_saved(host) } else { self.terminal_mut().connect(host) };
        let Some((size, input)) = result else { return; };
        let Some(events) = self.terminal_mut().take_events() else { return; };

        // The widget only knows how to produce plain bytes (keystrokes, PTY
        // query replies); bridge those into `ssh::Command::Input` here so
        // `terminal_widget.rs` stays independent of the SSH session type.
        let (output_tx, mut output_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
        cx.spawn(async move |_this, _cx| {
            while let Some(bytes) = output_rx.recv().await {
                if input.send(ssh::Command::Input { update: false, bytes }).await.is_err() { break; }
            }
        }).detach();

        let widget = cx.new(|cx| TerminalWidget::new(80, 24, output_tx, size, window, cx));
        // So the user can start typing right away instead of having to
        // click the terminal first.
        let focus_handle = widget.read(cx).focus_handle().clone();
        window.focus(&focus_handle, cx);
        let address = host.address.clone();
        self.sessions.entry(address.clone()).or_default().widget = Some(widget.clone());

        // `_in` so `handle_file_result` can reach `window` (needed to write
        // into the editor's `EditorState`) - a plain `cx.spawn` only hands
        // the closure a `Context`, with no window access.
        cx.spawn_in(window, async move |this, cx| {
            let mut events = events;
            loop {
                match events.recv().await {
                    Some(event) => {
                        let outcome = this.update_in(cx, |app, window, cx| {
                            let session = app.sessions.entry(address.clone()).or_default();
                            let was_connected = session.terminal.connected;
                            let error_before = session.terminal.error.clone();
                            let bytes = session.terminal.handle_ssh_event(event);
                            let became_connected = !was_connected && session.terminal.connected;
                            // A drop the user did not ask for: `disconnect_host`
                            // clears `connected` itself, so its trailing `End`
                            // event no longer counts as a change here.
                            let lost = was_connected && !session.terminal.connected;
                            // Only the reason this event brought, not an older message.
                            let lost_error = session.terminal.error.clone().filter(|error| error_before.as_ref() != Some(error));
                            let file_result = session.terminal.file_result.take();
                            let fs_result = session.terminal.fs_result.take();
                            let git_result = session.terminal.git_result.take();
                            let docker_result = session.terminal.docker_result.take();
                            let caddy_result = session.terminal.caddy_result.take();
                            // `session`'s borrow of `app.sessions` must have
                            // ended (last use above) before this, since the
                            // rest of this closure needs `&mut app` as a whole
                            // (handle_file_result/handle_fs_result/activate).
                            if let Some(result) = file_result {
                                // Explorer/Editor state is a single slot for
                                // "whichever host is being viewed" (not yet
                                // per-session); only apply a reply that still
                                // belongs to the host currently on screen, so
                                // switching away mid-request can't bleed a
                                // stale result into a different host's view.
                                if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.handle_file_result(result, window, cx);
                                }
                            }
                            if let Some(result) = fs_result {
                                if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.handle_fs_result(result, window, cx);
                                }
                            }
                            if let Some(result) = git_result {
                                if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.handle_git_result(result, cx);
                                }
                            }
                            if let Some(result) = docker_result {
                                if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.handle_docker_result(result, window, cx);
                                }
                            }
                            if let Some(result) = caddy_result {
                                if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.handle_caddy_result(result, window, cx);
                                }
                            }
                            if became_connected {
                                if let Some(session) = app.sessions.get_mut(&address) {
                                    if session.terminal.caddy.status.is_none() && !session.terminal.caddy.busy {
                                        let _ = session.terminal.request_caddy(crate::caddy::Request::List);
                                    }
                                }
                                if app.connecting_focus.as_deref() == Some(address.as_str()) {
                                    app.connecting_focus = None;
                                    if let Some(index) = app.hosts.iter().position(|host| host.address == address) {
                                        app.activate(index, window, cx);
                                    }
                                } else if app.active_address().as_deref() == Some(address.as_str()) {
                                    app.poll_live_page(cx);
                                }
                            }
                            if lost {
                                app.leave_host_pages(&address);
                                let name = app.hosts.iter().find(|host| host.address == address).map_or(address.clone(), |host| host.name.clone());
                                let lang = app.lang;
                                window.push_notification(
                                    Notification::warning(i18n::host_connection_lost(lang, &name, lost_error.as_deref()))
                                        .title(app.t().host_connection_lost_title),
                                    cx,
                                );
                            }
                            cx.notify();
                            bytes
                        });
                        let Ok(bytes) = outcome else { break; };
                        if let Some(bytes) = bytes {
                            let _ = widget.update(cx, |widget, cx| widget.feed(&bytes, cx));
                        }
                    }
                    None => break,
                }
            }
        }).detach();
    }

    fn open_add_host_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.host_name.clone();
        let address = self.host_address.clone();
        let user = self.host_user.clone();
        let port = self.host_port.clone();
        let t = self.t();
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let key_auth = entity.read(cx).host_key_auth;
            let entity_for_checkbox = entity.clone();
            let entity_for_submit = entity.clone();
            dialog
                .title(t.add_new_host)
                .child(
                    Form::new()
                        .child(Field::new().label(t.add_host_field_name).child(Input::new(&name)))
                        .child(Field::new().label(t.add_host_field_address).child(Input::new(&address)))
                        .child(Field::new().label(t.add_host_field_username).child(Input::new(&user)))
                        .child(Field::new().label(t.add_host_field_port).child(Input::new(&port)))
                        .child(Field::new().label(t.add_host_field_auth).child(
                            Checkbox::new("key-auth").label(t.add_host_use_key_checkbox).checked(key_auth)
                                .on_change(move |value: &bool, _, cx| {
                                    let value = *value;
                                    entity_for_checkbox.update(cx, |this, cx| { this.host_key_auth = value; cx.notify(); });
                                }),
                        )),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("cancel-host").label(t.add_host_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("submit-host").primary().label(t.add_host_submit).on_click(
                                move |_, window, cx| {
                                    entity_for_submit.update(cx, |this, cx| this.submit_host_form(window, cx));
                                },
                            ),
                        )),
                )
        });
    }

    fn submit_host_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = HostForm {
            name: self.host_name.read(cx).value().to_string(),
            address: self.host_address.read(cx).value().to_string(),
            user: self.host_user.read(cx).value().to_string(),
            port: self.host_port.read(cx).value().to_string(),
            key_auth: self.host_key_auth,
        };
        match form.host() {
            Ok(host) => {
                if self.hosts.iter().any(|existing| existing.address == host.address) {
                    self.host_form_error = Some(i18n::host_already_exists(self.lang));
                    window.push_notification(self.host_form_error.clone().unwrap(), cx);
                } else {
                    self.hosts.push(host);
                    let index = self.hosts.len() - 1;
                    self.switch_to(index, Page::Terminal, window, cx);
                }
            }
            Err(error) => {
                self.host_form_error = Some(error.clone());
                window.push_notification(error, cx);
            }
        }
        cx.notify();
    }

    fn open_edit_host_dialog(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.get(index).cloned() else { return; };
        for (input, value) in [
            (&self.edit_host_name, host.name.clone()), (&self.edit_host_address, host.address.clone()),
            (&self.edit_host_user, host.user.clone()), (&self.edit_host_port, host.port.to_string()),
        ] {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        self.edit_host_key_auth = host.key_auth;
        self.edit_host_from = Some(host.address.clone());
        let name = self.edit_host_name.clone();
        let address = self.edit_host_address.clone();
        let user = self.edit_host_user.clone();
        let port = self.edit_host_port.clone();
        let t = self.t();
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            // Read on every render so the checkbox and the warning follow
            // the current choice instead of the value at open time.
            let key_auth = entity.read(cx).edit_host_key_auth;
            let entity_for_checkbox = entity.clone();
            let entity_for_submit = entity.clone();
            dialog
                .title(t.edit_host_title)
                .child(
                    v_flex().gap_3()
                        .child(
                            Form::new()
                                .child(Field::new().label(t.add_host_field_name).child(Input::new(&name)))
                                .child(Field::new().label(t.add_host_field_address).child(Input::new(&address)))
                                .child(Field::new().label(t.add_host_field_username).child(Input::new(&user)))
                                .child(Field::new().label(t.add_host_field_port).child(Input::new(&port)))
                                .child(Field::new().label(t.add_host_field_auth).child(
                                    Checkbox::new("edit-key-auth").label(t.add_host_use_key_checkbox).checked(key_auth)
                                        .on_change(move |value: &bool, _, cx| {
                                            let value = *value;
                                            entity_for_checkbox.update(cx, |this, cx| { this.edit_host_key_auth = value; cx.notify(); });
                                        }),
                                )),
                        )
                        .when(host.saved && key_auth != host.key_auth, |body| {
                            body.child(div().text_xs().text_color(cx.theme().yellow).child(t.edit_host_auth_change_note))
                        }),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("cancel-edit-host").label(t.add_host_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("submit-edit-host").primary().label(t.edit_host_submit).on_click(
                                move |_, window, cx| {
                                    entity_for_submit.update(cx, |this, cx| this.submit_edit_host(window, cx));
                                },
                            ),
                        )),
                )
        });
    }

    /// Validates the Edit dialog like Add does. Unsaved hosts change in
    /// place; saved ones are rewritten in the OS credential store first and
    /// update the list once `host_store` reports back.
    fn submit_edit_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.edit_host_from.clone() else { return; };
        let Some(index) = self.hosts.iter().position(|host| host.address == from) else { return; };
        if self.sessions.get(&from).is_some_and(|s| s.terminal.busy()) {
            window.push_notification(self.t().edit_host_disconnect_first, cx);
            return;
        }
        let form = HostForm {
            name: self.edit_host_name.read(cx).value().to_string(),
            address: self.edit_host_address.read(cx).value().to_string(),
            user: self.edit_host_user.read(cx).value().to_string(),
            port: self.edit_host_port.read(cx).value().to_string(),
            key_auth: self.edit_host_key_auth,
        };
        let host = match form.host() {
            Ok(host) => host,
            Err(error) => { window.push_notification(error, cx); return; }
        };
        if host.address != from && self.hosts.iter().any(|existing| existing.address == host.address) {
            window.push_notification(i18n::host_already_exists(self.lang), cx);
            return;
        }
        if self.hosts[index].saved {
            if let Err(error) = self.host_store.update(from, host) {
                window.push_notification(error.to_string(), cx);
            }
        } else {
            self.apply_host_edit(&from, host);
            window.push_notification(self.t().edit_host_done, cx);
        }
        self.edit_host_from = None;
        cx.notify();
    }

    fn render_sidebar(&self, drawer_mode: bool, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let theme = cx.theme();
        let (border, muted, blue, cyan, green, red) = (
            theme.border,
            theme.muted_foreground,
            theme.blue,
            theme.cyan,
            theme.green,
            theme.red,
        );
        let host_menu = SidebarMenu::new().child(
            SidebarMenuItem::new(t.sidebar_manage_hosts)
                .icon(Lucide::Server)
                .active(self.page == Page::Hosts)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.navigate_to(Page::Hosts);
                    cx.notify();
                })),
        );

        let mut menu = SidebarMenu::new();
        let mut any_live = false;
        for (index, host) in self.hosts.iter().enumerate() {
            let Some(session) = self.sessions.get(&host.address) else { continue; };
            if !session.terminal.connected { continue; }
            any_live = true;
            let is_active = self.active == Some(index);
            let is_expanded = self.sidebar_expanded.contains(&index);
            menu = menu.child(
                SidebarMenuItem::new(host.name.clone())
                    .icon(Icon::new(Lucide::HardDrive).text_color(if is_active { blue } else { green }))
                    .active(is_active && !is_expanded)
                    .suffix(move |_, _| {
                        h_flex().gap_1p5().items_center().flex_shrink_0()
                            .child(div().size(px(7.)).rounded_full().bg(green))
                            .child(Icon::new(if is_expanded { Lucide::ChevronDown } else { Lucide::ChevronRight }).xsmall().text_color(muted))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.sidebar_expanded.insert(index) { this.sidebar_expanded.remove(&index); }
                        cx.notify();
                    })),
            );
            if is_expanded {
                let caddy_installed = session.terminal.is_caddy_installed();
                for page in Page::ALL.into_iter().filter(|page| *page != Page::Hosts && (*page != Page::Caddy || caddy_installed)) {
                    let item_active = is_active && (self.page == page || (page == Page::Docker && matches!(self.page, Page::DbBrowser | Page::Stalwart)));
                    let accent = page_accent(page, cx);
                    menu = menu.child(
                        SidebarMenuItem::new(page.title(lang))
                            .pl(px(18.))
                            .icon(Icon::new(page_icon(page)).text_color(if item_active { accent } else { muted }))
                            .active(item_active)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_to(index, page, window, cx);
                                this.sidebar_drawer_open = false;
                                cx.notify();
                            })),
                    );
                }
            }
        }
        if !any_live {
            menu = menu.child(SidebarMenuItem::new(t.sidebar_no_server).disable(true));
        }

        let auto_refresh_color = if self.live_auto_refresh { green } else { red };
        let auto_refresh_toggle = h_flex().flex_none().w(px(36.)).h(px(20.)).p(px(2.)).rounded_full()
            .bg(auto_refresh_color)
            .when(self.live_auto_refresh, |track| track.justify_end())
            .child(div().size(px(16.)).rounded_full().bg(white()).shadow_xs());
        let auto_refresh_row = h_flex().id("sidebar-auto-refresh").w_full().gap_2().items_center().justify_between().cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_auto_refresh = !this.live_auto_refresh;
                if this.live_auto_refresh {
                    this.poll_live_page(cx);
                }
                cx.notify();
            }))
            .child(
                h_flex().gap_1p5().items_center().min_w_0()
                    .child(div().size(px(7.)).rounded_full().bg(auto_refresh_color).flex_shrink_0())
                    .child(div().text_xs().font_semibold().text_color(auto_refresh_color).truncate()
                        .child(if self.live_auto_refresh { t.live_auto_refresh_on } else { t.live_auto_refresh_off })),
            )
            .child(auto_refresh_toggle);

        let brand_badge = div()
            .size(px(34.))
            .flex_none()
            .rounded(px(10.))
            .bg(linear_gradient(135., linear_color_stop(blue, 0.), linear_color_stop(cyan, 1.)))
            .shadow_xs()
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(Lucide::Server).small().text_color(white()));

        let close_or_collapse = if drawer_mode {
            Button::new("sidebar-drawer-close").xsmall().ghost().icon(Lucide::X)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_drawer_open = false;
                    cx.notify();
                }))
        } else {
            Button::new("sidebar-collapse-btn").xsmall().ghost().icon(Lucide::PanelLeftClose)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_collapsed = true;
                    cx.notify();
                }))
        };

        let sidebar = Sidebar::new("sidebar")
            .w(width)
            .header(
                v_flex().gap_2p5().pb_1()
                    .child(
                        SidebarHeader::new().child(
                            h_flex().w_full().gap_2p5().items_center().justify_between()
                                .child(
                                    h_flex().flex_1().min_w_0().gap_2p5().items_center()
                                        .child(brand_badge)
                                        .child(
                                            v_flex().gap_0().min_w_0()
                                                .child(div().text_sm().font_bold().truncate().child(t.app_tagline))
                                                .child(div().text_xs().text_color(muted).truncate().child("SSH Server Manager")),
                                        ),
                                )
                                .child(close_or_collapse),
                        ),
                    )
                    .child(
                        div().mx_2().px_2p5().py_2().rounded(px(10.))
                            .border_1().border_color(auto_refresh_color.opacity(0.28))
                            .bg(auto_refresh_color.opacity(0.08))
                            .child(auto_refresh_row),
                    ),
            )
            .child(SidebarGroup::new("").child(host_menu))
            .child(SidebarGroup::new(t.sidebar_workspace_label).child(menu))
            .footer(
                h_flex().w_full().p_2().gap_1().items_center().border_t_1().border_color(border)
                    .child(
                        Button::new("sidebar-settings").small().ghost().flex_1().justify_start()
                            .icon(IconName::Settings)
                            .label(t.sidebar_settings_tooltip)
                            .selected(matches!(self.page, Page::Settings | Page::About))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_to(Page::Settings);
                                cx.notify();
                            })),
                    )
                    .child(
                        div().px_1p5().py_0p5().rounded(px(6.)).bg(theme.muted.opacity(0.6))
                            .text_xs().text_color(muted)
                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                    ),
            );

        sidebar.into_any_element()
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            // These manage their own internal layout/scrolling (the
            // terminal canvas needs real pixel bounds; the editor already
            // scrolls its explorer panel and text area) - wrapping them in
            // another scroll container would fight that, not help it.
            Page::Terminal => self.render_terminal(window, cx),
            Page::Editor => self.render_editor(window, cx),
            Page::Caddy => self.render_caddy(cx),
            // The container list scrolls on its own above a docked output
            // panel that stays visible while an action runs.
            Page::Docker => self.render_docker(window, cx),
            // Tree on the left and a virtualized data table on the right,
            // each scrolling on its own.
            Page::DbBrowser => self.render_db_browser(cx),
            // The full package list renders only its visible rows in its own
            // scroll area, which needs a bounded height, not an outer scroll.
            Page::Tools if self.package_tab == 1 => self.render_tools(cx),
            // Everything else is a plain stack of cards/rows that can just
            // grow, so it needs an explicit scroll area once that content
            // is taller than the window (long service/port/package lists).
            _ => {
                let content = match self.page {
                    Page::Hosts => self.render_hosts(window, cx),
                    Page::Summary => self.render_summary(cx),
                    Page::Firewall => self.render_firewall(cx),
                    Page::Tools => self.render_tools(cx),
                    Page::Settings => self.render_settings(cx),
                    Page::About => self.render_about(cx),
                    Page::Stalwart => self.render_stalwart(cx),
                    Page::Terminal | Page::Editor | Page::Caddy | Page::Docker | Page::DbBrowser => unreachable!(),
                };
                div().flex_1().min_h_0().size_full().overflow_y_scrollbar().child(content).into_any_element()
            }
        }
    }

    /// Status row shown at the top of every live page (Summary/Server
    /// Control/Ports): a LIVE/OFFLINE badge, a manual reload button, and
    /// (while connected) a spinner or error line depending on the last
    /// fetch for `kind`.
    fn live_status_row(&self, kind: crate::live::Kind, cx: &Context<Self>) -> AnyElement {
        let t = self.t();
        let connected = self.terminal().connected;
        let can_reload = connected && self.terminal().live.busy.is_none() && !self.terminal().update_running;
        let badge_color = if connected { cx.theme().green } else { cx.theme().muted_foreground };
        let badge = status_pill(badge_color, if connected { t.live_badge } else { t.offline_badge }, true);
        let mut row = h_flex().w_full().min_w_0().gap_2p5().items_center().flex_wrap()
            .child(badge)
            .child(Button::new("reload-live").small().outline().icon(Lucide::RefreshCw).label(t.live_reload)
                .disabled(!can_reload)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.terminal_mut().request_live(crate::live::Request::new(kind));
                    cx.notify();
                })));
        let mut status = h_flex().gap_2().items_center().min_w_0();
        if !connected {
            status = status.child(div().text_xs().text_color(cx.theme().muted_foreground).child(t.live_offline_hint));
        } else if self.terminal().live.busy == Some(kind) {
            status = status
                .child(Spinner::new().small().color(cx.theme().blue))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(t.live_reading));
        } else if let Some(error) = &self.terminal().live.errors[kind.index()] {
            status = status.child(div().text_xs().text_color(cx.theme().red).child(error.clone()));
        }
        row = row.child(status);
        row.into_any_element()
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::{Theme, ThemeMode};
        let t = self.t();
        let lang = self.lang;
        let theme = cx.theme();
        let (muted, border, primary, blue, green, cyan, red, hover) = (theme.muted_foreground, theme.border, theme.primary, theme.blue, theme.green, theme.cyan, theme.red, theme.list_hover);
        let mode = theme.mode;
        let check = |selected: bool| -> AnyElement {
            if selected {
                Icon::new(Lucide::CircleCheck).text_color(primary).into_any_element()
            } else {
                div().size(px(16.)).flex_none().rounded_full().border_1().border_color(border).into_any_element()
            }
        };

        let layout = self.layout();
        let stack_themes = layout.content_w < 500.0;
        let mut theme_cards: Vec<AnyElement> = Vec::new();
        for (index, (option, label, desc, icon)) in [
            (ThemeMode::Light, t.settings_theme_light, t.settings_theme_light_desc, Lucide::Sun),
            (ThemeMode::Dark, t.settings_theme_dark, t.settings_theme_dark_desc, Lucide::Moon),
        ].into_iter().enumerate() {
            let selected = mode == option;
            let hex = |value: u32| -> Hsla { rgb(value).into() };
            let (bg, side, line) = if option == ThemeMode::Dark { (hex(0x18181B), hex(0x27272A), hex(0x3F3F46)) } else { (hex(0xFFFFFF), hex(0xF4F4F5), hex(0xE4E4E7)) };
            let bar = |width: f32, height: f32, color: Hsla| div().w(px(width)).h(px(height)).flex_none().rounded(px(height / 2.)).bg(color);
            let preview = h_flex().w_full().h(px(88.)).rounded(px(8.)).overflow_hidden().border_1().border_color(line).bg(bg)
                .child(v_flex().w(px(42.)).h_full().p(px(6.)).gap(px(5.)).bg(side)
                    .child(bar(22., 6., blue))
                    .child(bar(28., 4., line)).child(bar(24., 4., line)).child(bar(18., 4., line)))
                .child(v_flex().flex_1().min_w_0().p(px(8.)).gap(px(6.))
                    .child(bar(56., 6., line))
                    .child(h_flex().gap(px(5.))
                        .child(v_flex().flex_1().min_w_0().h(px(28.)).p(px(4.)).gap(px(4.)).rounded(px(5.)).border_1().border_color(line)
                            .child(bar(18., 4., green)).child(bar(28., 4., line)))
                        .child(v_flex().flex_1().min_w_0().h(px(28.)).p(px(4.)).gap(px(4.)).rounded(px(5.)).border_1().border_color(line)
                            .child(bar(18., 4., blue)).child(bar(24., 4., line))))
                    .child(bar(72., 4., line)));
            let card = v_flex().id(("settings-theme", index))
                .when(stack_themes, |el| el.w_full().min_w_0())
                .when(!stack_themes, |el| el.flex_1().min_w_0().max_w(px(320.)))
                .p_2().gap_2()
                .rounded(px(12.)).border_2().border_color(if selected { primary } else { border })
                .bg(if selected { primary.opacity(0.05) } else { theme.background })
                .cursor_pointer().hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |_, _, window, cx| { Theme::change(option, Some(window), cx); cx.notify(); }))
                .child(preview)
                .child(h_flex().w_full().min_w_0().px_1().gap_2().items_center()
                    .child(Icon::new(icon).small().text_color(muted).flex_shrink_0())
                    .child(v_flex().flex_1().min_w_0()
                        .child(div().text_sm().font_semibold().truncate().child(label))
                        .child(div().text_xs().text_color(muted).child(desc)))
                    .child(check(selected)));
            theme_cards.push(card.into_any_element());
        }
        let themes: AnyElement = if stack_themes {
            v_flex().w_full().min_w_0().gap_3().children(theme_cards).into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_3().children(theme_cards).into_any_element()
        };

        // Language: one row per language in a single card.
        let mut languages = v_flex().w_full().max_w(px(652.)).rounded(px(12.)).border_1().border_color(border).overflow_hidden();
        for (index, option) in Language::ALL.into_iter().enumerate() {
            let selected = lang == option;
            languages = languages.child(
                h_flex().id(("settings-lang", index)).w_full().gap_3().items_center().px_4().py_3()
                    .when(index > 0, |row| row.border_t_1().border_color(border))
                    .when(selected, |row| row.bg(primary.opacity(0.04)))
                    .cursor_pointer().hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| { this.lang = option; option.persist(); cx.notify(); }))
                    .child(
                        div().w(px(32.)).h(px(22.)).flex_none().rounded(px(4.)).border_1().border_color(border)
                            .overflow_hidden().flex().items_center().justify_center().bg(theme.background)
                            .child(img(option.flag_asset_path()).size_full())
                    )
                    .child(
                        h_flex().flex_1().gap_2().items_center()
                            .child(div().text_sm().font_medium().child(option.label()))
                            .child(div().text_xs().text_color(muted).child(format!("({})", option.code().to_uppercase())))
                    )
                    .child(check(selected)),
            );
        }

        let awan_apps = h_flex().id("settings-awan-apps").w_full().max_w(px(652.)).gap_3().items_center().px_4().py_3()
            .rounded(px(12.)).border_1().border_color(border)
            .cursor_pointer().hover(move |style| style.bg(hover))
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("https://apps.awandigitals.com").build(window, cx))
            .on_click(|_, _, cx| cx.open_url("https://apps.awandigitals.com"))
            .child(icon_tile(Lucide::LayoutGrid, cyan, 32.))
            .child(v_flex().flex_1().min_w_0()
                .child(h_flex().gap_2().items_center().flex_wrap()
                    .child(div().text_sm().font_medium().child("Awan Apps"))
                    .child(Tag::secondary().small().child("apps.awandigitals.com")))
                .child(div().text_xs().text_color(muted).child(t.settings_awan_apps_desc)))
            .child(Icon::new(Lucide::ExternalLink).small().text_color(muted).flex_shrink_0());

        let contribute = h_flex().id("settings-contribute").w_full().max_w(px(652.)).gap_3().items_center().px_3p5().py_3()
            .rounded(px(12.)).border_1().border_color(border).bg(theme.background)
            .cursor_pointer().hover(move |style| style.bg(hover))
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("https://contribute.awandigitals.com").build(window, cx))
            .on_click(|_, _, cx| cx.open_url("https://contribute.awandigitals.com"))
            .child(icon_tile(Lucide::Heart, red, 32.))
            .child(v_flex().flex_1().min_w_0()
                .child(h_flex().gap_2().items_center().flex_wrap()
                    .child(div().text_sm().font_medium().child("Contribute"))
                    .child(Tag::secondary().small().child("contribute.awandigitals.com")))
                .child(div().text_xs().text_color(muted).child(t.settings_contribute_desc)))
            .child(Icon::new(Lucide::ExternalLink).small().text_color(muted).flex_shrink_0());

        let about = h_flex().id("settings-about").w_full().max_w(px(652.)).gap_3().items_center().px_4().py_3()
            .rounded(px(12.)).border_1().border_color(border)
            .cursor_pointer().hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| { this.page = Page::About; cx.notify(); }))
            .child(icon_tile(Lucide::Info, primary, 32.))
            .child(v_flex().flex_1().min_w_0()
                .child(div().text_sm().font_medium().child(t.settings_about_open))
                .child(div().text_xs().text_color(muted).child(i18n::about_version(lang, env!("CARGO_PKG_VERSION")))))
            .child(Icon::new(Lucide::ChevronRight).small().text_color(muted));

        let info_items = v_flex().w_full().max_w(px(652.)).gap_2p5()
            .child(awan_apps)
            .child(contribute)
            .child(about);

        let pad = self.layout().page_pad();
        h_flex().w_full().min_w_0().justify_center().child(
            v_flex().w_full().min_w_0().max_w(px(860.)).p(pad).gap_6()
                .child(settings_section(Lucide::Palette, primary, t.settings_appearance_heading, t.settings_appearance_desc, muted, themes))
                .child(settings_section(Lucide::Languages, blue, t.settings_language_heading, t.settings_language_desc, muted, languages))
                .child(settings_section(Lucide::Info, green, t.settings_info_heading, t.settings_info_desc, muted, info_items)),
        ).into_any_element()
    }

    fn render_about(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let theme = cx.theme();
        let (muted, border, background) = (theme.muted_foreground, theme.border, theme.background);
        let (blue, cyan, green, yellow, red, primary) = (theme.blue, theme.cyan, theme.green, theme.yellow, theme.red, theme.primary);
        let version = env!("CARGO_PKG_VERSION");
        let pill = |text: String| div().px_2().py_0p5().rounded_full().bg(white().opacity(0.2)).text_xs().font_medium().text_color(white()).child(text);

        let layout = self.layout();
        let pad = layout.page_pad();
        let hero_icon = div().size(px(68.)).flex_none().rounded(px(18.)).bg(white().opacity(0.18)).border_1().border_color(white().opacity(0.35))
            .flex().items_center().justify_center()
            .child(Icon::new(Lucide::Cloud).size(px(38.)).text_color(white()));
        let hero_text = v_flex().flex_1().min_w_0().gap_1()
            .child(div().text_2xl().font_bold().text_color(white()).child("Awan Host Manager"))
            .child(div().text_sm().text_color(white().opacity(0.9)).child(t.settings_about_text))
            .child(h_flex().pt_1().gap_2().flex_wrap()
                .child(pill(i18n::about_version(self.lang, version)))
                .child(pill(format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH))));
        let hero = if layout.is_very_narrow() {
            v_flex().w_full().min_w_0().gap_4().p_5().rounded(px(16.))
                .bg(linear_gradient(135., linear_color_stop(blue, 0.), linear_color_stop(cyan, 1.)))
                .child(hero_icon)
                .child(hero_text)
                .into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_5().items_center().p_6().rounded(px(16.))
                .bg(linear_gradient(135., linear_color_stop(blue, 0.), linear_color_stop(cyan, 1.)))
                .child(hero_icon)
                .child(hero_text)
                .into_any_element()
        };

        let stack_features = layout.content_w < 540.0;
        let mut feature_cards: Vec<AnyElement> = Vec::new();
        for (icon, color, title, desc) in [
            (Lucide::Gauge, green, "Summary", t.about_feature_summary),
            (Lucide::SquareTerminal, blue, "Terminal", t.about_feature_terminal),
            (Lucide::FileCode, yellow, "File Editor", t.about_feature_editor),
            (Lucide::Container, cyan, "Docker", t.about_feature_docker),
            (Lucide::Shield, red, "Firewall", t.about_feature_firewall),
            (Lucide::Package, primary, "Applications", t.about_feature_apps),
        ] {
            feature_cards.push(
                v_flex()
                    .when(stack_features, |el| el.w_full().min_w_0())
                    .when(!stack_features, |el| el.flex_1().min_w(px(230.)))
                    .p_4().gap_2().rounded(px(12.)).border_1().border_color(border).bg(background)
                    .child(h_flex().gap_2().items_center()
                        .child(icon_tile(icon, color, 30.))
                        .child(div().text_sm().font_semibold().child(title)))
                    .child(div().text_xs().text_color(muted).child(desc))
                    .into_any_element(),
            );
        }
        let features: AnyElement = if stack_features {
            v_flex().w_full().min_w_0().gap_2p5().children(feature_cards).into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_3().flex_wrap().children(feature_cards).into_any_element()
        };

        let mut security = v_flex().w_full().rounded(px(12.)).border_1().border_color(border).overflow_hidden();
        for (index, (icon, text)) in [
            (Lucide::KeyRound, t.about_security_keyring),
            (Lucide::ShieldCheck, t.about_security_hostkey),
            (Lucide::TriangleAlert, t.about_security_confirm),
        ].into_iter().enumerate() {
            security = security.child(
                h_flex().w_full().gap_3().items_center().px_4().py_3()
                    .when(index > 0, |row| row.border_t_1().border_color(border))
                    .child(icon_tile(icon, green, 28.))
                    .child(div().flex_1().min_w_0().text_sm().child(text)),
            );
        }

        let mut stack = h_flex().gap_2().flex_wrap();
        for name in ["Rust", "GPUI", "gpui-component", "Tokio", "russh", "alacritty_terminal"] {
            stack = stack.child(Tag::secondary().child(name));
        }

        h_flex().w_full().min_w_0().justify_center().child(
            v_flex().w_full().min_w_0().max_w(px(860.)).p(pad).gap_6()
                .child(
                    h_flex().w_full().items_center().justify_between()
                        .child(Button::new("about-back").small().ghost().icon(Lucide::ChevronLeft).label(t.about_back)
                            .on_click(cx.listener(|this, _, _, cx| { this.page = Page::Settings; cx.notify(); })))
                        .child(Button::new("about-company").small().outline().icon(Lucide::Globe).label("Company")
                            .tooltip("https://company.awandigitals.com")
                            .on_click(|_, _, cx| cx.open_url("https://company.awandigitals.com")))
                )
                .child(hero)
                .child(v_flex().gap_3().child(div().font_semibold().child(t.about_features_heading)).child(features))
                .child(v_flex().gap_3().child(div().font_semibold().child(t.about_security_heading)).child(security))
                .child(v_flex().gap_3().child(div().font_semibold().child(t.about_built_with)).child(stack))
                .child(
                    v_flex().w_full().pt_2().gap_2().items_center().justify_center()
                        .child(
                            Button::new("about-company-footer").small().ghost().icon(Lucide::ExternalLink).label("company.awandigitals.com")
                                .on_click(|_, _, cx| cx.open_url("https://company.awandigitals.com"))
                        )
                        .child(div().text_xs().text_color(muted).child(format!("Awan Host Manager {version}")))
                ),
        ).into_any_element()
    }

    fn render_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let layout = self.layout();
        let pad = layout.page_pad();
        let theme = cx.theme();
        let (muted, green, yellow, red, blue, cyan) = (
            theme.muted_foreground,
            theme.green,
            theme.yellow,
            theme.red,
            theme.blue,
            theme.cyan,
        );
        let mut list = v_flex().w_full().min_w_0().gap_3();
        if self.hosts.is_empty() {
            list = list.child(
                surface_card(cx).p_8().gap_3().items_center().justify_center()
                    .child(icon_tile(Lucide::Server, cyan, 44.))
                    .child(div().text_sm().font_semibold().text_center().child(t.hosts_empty))
                    .child(Button::new("add-host-empty").primary().small().icon(IconName::Plus).label(t.add_new_host)
                        .on_click(cx.listener(|this, _, window, cx| this.open_add_host_dialog(window, cx)))),
            );
        }
        for index in 0..self.hosts.len() {
            let host = self.hosts[index].clone();
            let session = self.sessions.get(&host.address);
            let connected = session.is_some_and(|s| s.terminal.connected);
            let live = session.is_some_and(|s| s.terminal.connected || s.terminal.busy());
            let connecting = session.filter(|s| s.terminal.busy() && !s.terminal.connected).map(|s| s.terminal.status.clone());
            let error = session.filter(|s| !s.terminal.busy() && !s.terminal.connected).and_then(|s| s.terminal.error.clone());
            let store_busy = host.saved && self.host_store.busy;
            let accent = if connected { green } else if live { yellow } else if host.saved { blue } else { cyan };

            let mut info = v_flex().flex_1().min_w_0().gap_1()
                .child(
                    h_flex().gap_2().items_center().flex_wrap()
                        .child(div().text_base().font_bold().truncate().child(host.name.clone()))
                        .when(connected, |row| row.child(status_pill(green, t.live_badge, true)))
                        .when(!connected, |row| row.child(status_pill(
                            if host.saved { green } else { yellow },
                            if host.saved { t.hosts_login_saved } else { t.hosts_login_not_saved },
                            false,
                        ))),
                )
                .child(
                    h_flex().gap_2().items_center().flex_wrap()
                        .child(
                            div().px_2().py_0p5().rounded(px(6.)).bg(cx.theme().muted.opacity(0.55))
                                .text_xs().font_family("monospace").text_color(muted).truncate()
                                .child(format!("{}@{}:{}", host.user, host.address, host.port)),
                        )
                        .child(Tag::secondary().small().child(if host.key_auth { "SSH Key" } else { "Password" })),
                );
            if let Some(status) = &connecting {
                info = info.child(
                    h_flex().gap_1p5().items_center().pt_0p5()
                        .child(Spinner::new().small().color(yellow))
                        .child(div().text_xs().text_color(yellow).child(status.clone())),
                );
            }
            if let Some(err) = &error {
                info = info.child(div().pt_0p5().child(notice_row(Lucide::TriangleAlert, red, px(8.), err.clone())));
            }

            let mut actions = h_flex().gap_2().items_center().flex_wrap().flex_shrink_0();
            if live {
                actions = actions.child(solid_danger(Button::new(("host-connect", index)).small()).label(t.terminal_disconnect)
                    .on_click(cx.listener({
                        let address = host.address.clone();
                        move |this, _, _, cx| { this.disconnect_host(&address); cx.notify(); }
                    })));
            } else {
                actions = actions
                    .child(Button::new(("host-connect", index)).small().primary().label(if host.saved { t.hosts_connect } else { t.hosts_fill_login })
                        .disabled(store_busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.select_host(index, window, cx))))
                    .child(Button::new(("host-edit", index)).small().outline().label(t.hosts_edit)
                        .disabled(store_busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.open_edit_host_dialog(index, window, cx))))
                    .child(solid_danger(Button::new(("host-delete", index)).small()).label(t.hosts_delete)
                        .disabled(store_busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_delete_host(index, window, cx))));
            }

            let card_body = if layout.is_ultra_narrow() {
                v_flex().w_full().min_w_0().gap_2p5().p_3()
                    .child(
                        h_flex().w_full().min_w_0().gap_2().items_center()
                            .child(icon_tile(Lucide::Server, accent, 30.))
                            .child(div().flex_1().min_w_0().text_sm().font_bold().truncate().child(host.name.clone())),
                    )
                    .child(
                        v_flex().w_full().min_w_0().gap_1p5()
                            .child(h_flex().gap_1p5().flex_wrap()
                                .when(connected, |row| row.child(status_pill(green, t.live_badge, true)))
                                .when(!connected, |row| row.child(status_pill(
                                    if host.saved { green } else { yellow },
                                    if host.saved { t.hosts_login_saved } else { t.hosts_login_not_saved },
                                    false,
                                )))
                                .child(Tag::secondary().small().child(if host.key_auth { "SSH Key" } else { "Password" })))
                            .child(
                                div().w_full().px_2().py_1().rounded(px(6.)).bg(cx.theme().muted.opacity(0.55))
                                    .text_xs().font_family("monospace").text_color(muted).truncate()
                                    .child(format!("{}@{}:{}", host.user, host.address, host.port)),
                            )
                            .when_some(connecting.clone(), |col, status| {
                                col.child(h_flex().gap_1p5().items_center()
                                    .child(Spinner::new().small().color(yellow))
                                    .child(div().flex_1().min_w_0().text_xs().text_color(yellow).child(status)))
                            })
                            .when_some(error.clone(), |col, err| {
                                col.child(notice_row(Lucide::TriangleAlert, red, px(8.), err))
                            }),
                    )
                    .child(actions)
                    .into_any_element()
            } else if layout.content_w < 540.0 {
                v_flex().w_full().min_w_0().gap_3().p_3p5()
                    .child(h_flex().w_full().min_w_0().gap_3().items_start()
                        .child(icon_tile(Lucide::Server, accent, 38.))
                        .child(info))
                    .child(actions)
                    .into_any_element()
            } else {
                h_flex().w_full().min_w_0().gap_3().items_center().p_3p5()
                    .child(icon_tile(Lucide::Server, accent, 40.))
                    .child(info)
                    .child(actions)
                    .into_any_element()
            };

            let card = surface_card(cx)
                .when(connected, |card| card.border_color(green.opacity(0.35)))
                .child(div().w_full().h(px(3.)).bg(linear_gradient(90., linear_color_stop(accent.opacity(0.8), 0.), linear_color_stop(accent.opacity(0.15), 1.))))
                .child(card_body);
            list = list.child(card);
        }
        let _ = (window,);
        let add_btn = Button::new("add-host").primary().small().icon(IconName::Plus).label(t.add_new_host)
            .on_click(cx.listener(|this, _, window, cx| this.open_add_host_dialog(window, cx)));
        let page_header: AnyElement = if layout.is_narrow_stack() {
            v_flex().w_full().min_w_0().gap_2p5()
                .child(
                    v_flex().w_full().min_w_0().gap_1()
                        .child(div().text_lg().font_bold().child("Hosts"))
                        .child(div().text_xs().text_color(muted).child(t.hosts_page_subtitle)),
                )
                .child(h_flex().w_full().child(add_btn))
                .into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_3().items_center().justify_between()
                .child(
                    v_flex().flex_1().min_w_0().gap_0p5()
                        .child(div().text_lg().font_bold().child("Hosts"))
                        .child(div().text_xs().text_color(muted).child(t.hosts_page_subtitle)),
                )
                .child(add_btn)
                .into_any_element()
        };
        v_flex().w_full().min_w_0().p(pad).gap_3p5()
            .child(page_header)
            .child(list)
            .into_any_element()
    }

    fn render_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let pad = self.layout().page_pad();
        let Some(host) = self.active_host().cloned() else {
            return v_flex().w_full().p(pad).gap_3()
                .child(
                    surface_card(cx).p_6().gap_3().items_center().justify_center()
                        .child(icon_tile(Lucide::SquareTerminal, cx.theme().green, 40.))
                        .child(div().text_sm().font_semibold().text_center().child(t.terminal_choose_host_first))
                        .child(Button::new("go-hosts").small().primary().label(t.terminal_open_hosts)
                            .on_click(cx.listener(|this, _, _, cx| { this.navigate_to(Page::Hosts); cx.notify(); }))),
                )
                .into_any_element();
        };

        let connected = self.terminal().connected;
        let status_color = if connected { cx.theme().green } else { cx.theme().yellow };
        let mut content = v_flex().size_full().min_w_0().gap_3().p(pad);
        content = content.child(
            surface_card(cx).px_3p5().py_2p5().child(
                h_flex().w_full().min_w_0().gap_2p5().items_center().justify_between().flex_wrap()
                    .child(
                        h_flex().gap_2().items_center().flex_wrap().min_w_0()
                            .child(div().text_sm().font_family("monospace").font_semibold().truncate().child(format!("{}@{}:{}", host.user, host.address, host.port)))
                            .child(status_pill(status_color, self.terminal().status.clone(), connected)),
                    )
                    .when(self.terminal().busy(), |row| {
                        row.child(solid_danger(Button::new("disconnect").small()).label(t.terminal_disconnect).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(address) = this.active_address() { this.disconnect_host(&address); }
                            cx.notify();
                        })))
                    }),
            ),
        );

        if !self.terminal().busy() {
            let mut form = surface_card(cx).max_w(px(520.)).p_4().gap_3();
            if host.saved {
                form = form.child(Button::new("connect-saved").small().primary().label(t.terminal_connect_saved).on_click({
                    let host = host.clone();
                    cx.listener(move |this, _, window, cx| this.start_session(&host, true, window, cx))
                }));
            }
            if host.key_auth {
                form = form.child(Field::new().label(t.terminal_key_path_label).child(Input::new(&self.key_path)));
            }
            form = form.child(Field::new().label(if host.key_auth { t.terminal_passphrase_label } else { t.terminal_password_label })
                .child(Input::new(&self.secret)
                    .content_type(gpui_kit::component::input::InputContentType::Password)
                    .mask_toggle()));
            if cfg!(any(windows, target_os = "linux")) {
                form = form.child(
                    Checkbox::new("remember-login")
                        .label(t.terminal_remember_login)
                        .checked(self.terminal().remember_login)
                        .on_change(cx.listener(|this, value, _, cx| { this.terminal_mut().remember_login = *value; cx.notify(); })),
                );
            }
            form = form.child(h_flex().child(Button::new("connect").primary().small().label(t.terminal_connect).on_click({
                let host = host.clone();
                cx.listener(move |this, _, window, cx| this.start_session(&host, false, window, cx))
            })));
            content = content.child(form);
        }

        if let Some(error) = &self.terminal().error {
            content = content.child(notice_row(Lucide::TriangleAlert, cx.theme().red, px(8.), error.clone()));
        }

        if let Some(widget) = self.terminal_widget() {
            content = content.child(
                div().flex_1().min_h_0().w_full().rounded(px(10.)).border_1().border_color(cx.theme().border).overflow_hidden()
                    .child(widget.clone()),
            );
        } else {
            content = content.child(div().text_xs().text_color(cx.theme().muted_foreground).child(t.terminal_no_shell_hint));
        }
        let _ = window;
        content.into_any_element()
    }

    fn render_trust_prompt(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.t();
        let prompt = self.terminal().trust.as_ref()?;
        let is_changed = prompt.changed_line.is_some();
        let title = if is_changed { t.trust_changed_title } else { t.trust_title };
        let text = match prompt.changed_line {
            Some(line) => i18n::trust_changed_host(self.lang, &prompt.host, &prompt.algorithm, &prompt.fingerprint, line),
            None => i18n::trust_new_host(self.lang, &prompt.host, &prompt.algorithm, &prompt.fingerprint),
        };
        let background = cx.theme().background;
        let border = if is_changed { cx.theme().danger } else { cx.theme().border };
        let accent = if is_changed { cx.theme().red } else { cx.theme().blue };
        let title_el = h_flex().gap_2p5().items_center()
            .child(icon_tile(if is_changed { Lucide::TriangleAlert } else { Lucide::Shield }, accent, 32.))
            .child(div().flex_1().min_w_0().font_bold().when(is_changed, |d| d.text_color(cx.theme().danger)).child(title));
        let accept_btn = if is_changed {
            solid_danger(Button::new("trust-yes").small()).label(t.trust_replace)
        } else {
            Button::new("trust-yes").small().primary().label(t.trust_accept)
        }
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(prompt) = this.terminal_mut().trust.take() { let _ = prompt.answer.send(true); }
            cx.notify();
        }));
        Some(
            div().absolute().inset_0().p_4().bg(gpui_kit::black().opacity(0.6)).flex().items_center().justify_center()
                .child(
                    v_flex().gap_3().p_5().w_full().max_w(px(460.)).bg(background).rounded(px(14.)).shadow_lg()
                        .border_1().border_color(border)
                        .child(title_el)
                        .child(div().text_sm().child(text))
                        .child(h_flex().gap_2().justify_end().flex_wrap()
                            .child(Button::new("trust-no").small().outline().label(t.trust_reject).on_click(cx.listener(|this, _, _, cx| {
                                if let Some(prompt) = this.terminal_mut().trust.take() { let _ = prompt.answer.send(false); }
                                cx.notify();
                            })))
                            .child(accept_btn)),
                )
                .into_any_element(),
        )
    }

    /// Summary's CPU/RAM chart: the app's own 5 s samples for `Range::Live`,
    /// or sysstat's archive on the server for 24 h / 7 d / 30 d - with an
    /// Install/Enable sysstat action when the server has nothing recorded.
    fn render_history_card(&self, muted: Hsla, cpu_color: Hsla, can_manage: bool, layout: LayoutMetrics, cx: &Context<Self>) -> AnyElement {
        use crate::live::{Kind, Range, Request};
        let t = self.t();
        let lang = self.lang;
        let live = &self.terminal().live;
        let range = live.range;
        let memory_color = cx.theme().chart_2;
        let border = cx.theme().border;
        let utc_offset = if range == Range::Live {
            None
        } else {
            Some(live.data[Kind::History.index()].as_ref().and_then(|report| report.value("utc_offset").parse::<i64>().ok())
                .or_else(|| live.data[Kind::Summary.index()].as_ref().and_then(|report| report.value("utc_offset").parse::<i64>().ok()))
                .unwrap_or(0))
        };

        let mut range_row = h_flex().gap_1().items_center().flex_wrap().p(px(2.)).rounded(px(8.))
            .bg(cx.theme().muted.opacity(0.55)).border_1().border_color(border.opacity(0.6));
        for (index, option) in Range::ALL.into_iter().enumerate() {
            let label = match option {
                Range::Live => t.summary_range_live,
                Range::Day => t.summary_range_day,
                Range::Week => t.summary_range_week,
            };
            let btn = Button::new(("history-range", index)).xsmall().label(label);
            let btn = if range == option { btn.primary() } else { btn.ghost() };
            range_row = range_row.child(btn
                .on_click(cx.listener(move |this, _, _, cx| {
                    let terminal = this.terminal_mut();
                    terminal.live.set_range(option);
                    if option != Range::Live { terminal.request_live(Request::history(option)); }
                    cx.notify();
                })));
        }
        if range != Range::Live {
            range_row = range_row.child(Button::new("history-reload").xsmall().ghost().icon(Lucide::RefreshCw)
                .tooltip(t.live_reload)
                .disabled(live.busy == Some(Kind::History))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let terminal = this.terminal_mut();
                    terminal.live.set_range(range);
                    terminal.request_live(Request::history(range));
                    cx.notify();
                })));
        }

        let points: Vec<(u64, f64, f64)> = if range == Range::Live {
            live.history.iter().map(|s| (s.at.elapsed().as_secs(), s.cpu, s.memory)).collect()
        } else {
            let read_ago = live.checked[Kind::History.index()].map_or(0, |at| at.elapsed().as_secs());
            live.archive.iter().map(|p| (p.ago + read_ago, p.cpu, p.memory)).collect()
        };
        let latest = points.last().copied();
        let legend = |color: Hsla, name: &str, value: Option<f64>| {
            h_flex().gap_1p5().items_center().px_2().py_0p5().rounded_full()
                .bg(color.opacity(0.10)).border_1().border_color(color.opacity(0.24)).text_xs()
                .child(div().size(px(7.)).rounded_full().bg(color).flex_shrink_0())
                .child(div().text_color(muted).child(name.to_string()))
                .child(div().font_bold().text_color(color).child(value.map(|v| format!("{v:.1}%")).unwrap_or_else(|| "-".into())))
        };
        let note = if range == Range::Live { t.summary_history_note } else { t.summary_archive_note };
        let chart_h = if layout.content_w < 500.0 { px(140.) } else { px(172.) };

        let history_title = h_flex().gap_2p5().items_center().min_w_0()
            .child(icon_tile(Lucide::Activity, cx.theme().blue, 28.))
            .child(v_flex().flex_1().min_w_0()
                .child(div().text_sm().font_bold().truncate().child(t.summary_history_heading))
                .child(div().text_xs().text_color(muted).truncate().child(note)));
        let history_controls = h_flex().gap_2().items_center().flex_wrap()
            .child(legend(cpu_color, t.summary_cpu_series, latest.map(|p| p.1)))
            .child(legend(memory_color, t.summary_memory_series, latest.map(|p| p.2)))
            .child(range_row);
        let history_header: AnyElement = if layout.content_w < 540.0 {
            v_flex().w_full().min_w_0().gap_2()
                .child(history_title)
                .child(history_controls)
                .into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_2p5().items_center().justify_between().flex_wrap()
                .child(history_title)
                .child(history_controls)
                .into_any_element()
        };
        let mut card = surface_card(cx).gap_3().p_3p5()
            .child(history_header);

        let placeholder = |content: AnyElement| div().h(chart_h).w_full().flex().items_center().justify_center().px_4().text_xs().text_color(muted).child(content);
        let chart = |points: Vec<(u64, f64, f64)>| {
            let area = |color: Hsla| linear_gradient(180., linear_color_stop(color.opacity(0.32), 0.), linear_color_stop(color.opacity(0.02), 1.));
            let mut chart = AreaChart::new(points.into_iter().enumerate())
                .appear_key(range.seconds())
                .x(|(i, _)| i.to_string())
                .y(|(_, p)| p.1).stroke(cpu_color).fill(area(cpu_color)).natural().name(t.summary_cpu_series)
                .y(|(_, p)| p.2).stroke(memory_color).fill(area(memory_color)).natural().name(t.summary_memory_series)
                .y_domain(0.0, 100.0)
                .y_axis(true)
                .y_tick_count(5)
                .y_tick_format(|v| format!("{v:.0}%"))
                .x_axis(false)
                .tooltip_title(move |(_, p)| i18n::time_ago(lang, p.0, utc_offset).into())
                .tooltip_value(|_, _, v| format!("{v:.1}%").into());
            if range == Range::Live { chart = chart.point_count(crate::live::HISTORY_LEN); }
            div().h(chart_h).w_full().min_w_0().overflow_hidden().child(chart)
        };

        if range == Range::Live {
            let body = if points.len() < 2 { placeholder(t.summary_history_waiting.into_any_element()) } else { chart(points) };
            return card.child(body).into_any_element();
        }

        let index = Kind::History.index();
        let (yellow, red) = (cx.theme().yellow, cx.theme().red);
        if let Some(error) = &live.errors[index] {
            return card.child(placeholder(div().text_color(red).child(error.clone()).into_any_element())).into_any_element();
        }
        let Some(report) = &live.data[index] else {
            return card.child(placeholder(h_flex().gap_2().items_center()
                .child(Spinner::new().small().color(muted))
                .child(t.summary_archive_reading)
                .into_any_element())).into_any_element();
        };

        let status = report.value("sysstat");
        let setup_running = self.terminal().update_running && self.terminal().task_title == crate::packages::Maintenance::Sysstat.title();
        if status == "missing" || status == "inactive" {
            let install = status == "missing";
            let message = if install { t.summary_sysstat_missing } else { t.summary_sysstat_inactive };
            let mut setup = v_flex().gap_2().items_center().max_w(px(560.))
                .child(div().text_center().child(message))
                .child(Button::new("history-sysstat").small().primary()
                    .label(if install { t.summary_sysstat_install } else { t.summary_sysstat_enable })
                    .disabled(!can_manage)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_sysstat(install, window, cx))));
            if setup_running {
                setup = setup.child(i18n::maintenance_running(lang, &self.terminal().task_title));
            }
            if install || points.len() < 2 {
                return card.child(placeholder(setup.into_any_element())).into_any_element();
            }
            card = card.child(div().text_xs().text_color(yellow).child(message))
                .child(Button::new("history-sysstat").small().primary().label(t.summary_sysstat_enable).disabled(!can_manage)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_sysstat(false, window, cx))));
        } else if status == "waiting" && points.len() < 2 {
            return card.child(placeholder(t.summary_sysstat_waiting.into_any_element())).into_any_element();
        }

        if points.len() < 2 {
            card = card.child(placeholder(t.summary_archive_empty.into_any_element()));
        } else {
            let stats = |values: Vec<f64>| {
                let peak = values.iter().copied().fold(0.0, f64::max);
                i18n::archive_stats(lang, values.iter().sum::<f64>() / values.len() as f64, peak)
            };
            let cpu_stats = stats(points.iter().map(|p| p.1).collect());
            let memory_stats = stats(points.iter().map(|p| p.2).collect());
            let oldest = points[0].0;
            card = card.child(chart(points))
                .child(h_flex().gap_4().flex_wrap().text_xs().text_color(muted)
                    .child(format!("{} · {cpu_stats}", t.summary_cpu_series))
                    .child(format!("{} · {memory_stats}", t.summary_memory_series)));
            if (oldest as f64) < range.seconds() as f64 * 0.9 {
                card = card.child(div().text_xs().text_color(muted).child(i18n::archive_since(lang, &i18n::time_ago(lang, oldest, utc_offset))));
            }
        }
        if let Ok(days) = report.value("retention").parse::<u64>() {
            if days * 86_400 < range.seconds() {
                card = card.child(div().text_xs().text_color(yellow).child(i18n::archive_retention(lang, days)));
            }
        }
        for row in report.rows.iter().filter(|row| row.first().is_some_and(|key| key == "history_error")) {
            card = card.child(div().text_xs().text_color(yellow).child(row.join(": ")));
        }
        card.into_any_element()
    }

    fn confirm_sysstat(&mut self, install: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let t = self.t();
        self.confirm_maintenance(
            if install { t.summary_sysstat_install_title } else { t.summary_sysstat_enable_title },
            i18n::sysstat_confirm_desc(self.lang, &host.name, &host.user, &host.address, host.port),
            if install { t.summary_sysstat_install } else { t.summary_sysstat_enable },
            false,
            crate::packages::Maintenance::Sysstat,
            window, cx,
        );
    }

    fn render_summary(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.terminal().connected
            && self.terminal().live.checked[crate::live::Kind::Summary.index()].is_none()
            && self.terminal().live.busy.is_none()
            && !self.terminal().update_running
        {
            self.terminal_mut().request_live(crate::live::Request::new(crate::live::Kind::Summary));
        }
        let t = self.t();
        let lang = self.lang;
        let layout = self.layout();
        let pad = layout.page_pad();
        let status = self.live_status_row(crate::live::Kind::Summary, cx);
        let Some(report) = self.terminal().live.data[crate::live::Kind::Summary.index()].as_ref() else {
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
        let can_manage = self.terminal().can_maintain();
        let memory = capacity(report.value("memory_used"), report.value("memory_total"), t);
        let disk = capacity(report.value("disk_used"), report.value("disk_total"), t);
        let cpu = report.value("cpu").parse::<f32>().ok().map(|v| format!("{v:.1}%")).unwrap_or_else(|| t.not_available.into());
        let uptime = report.value("uptime").parse::<u64>().ok()
            .map(|s| i18n::uptime_value(lang, s / 86400, s / 3600 % 24, s / 60 % 60))
            .unwrap_or_else(|| t.not_available.into());

        let cpu_percent = report.value("cpu").parse::<f64>().ok().map(|v| v.clamp(0.0, 100.0));
        let memory_percent = crate::live::percent(report.value("memory_used"), report.value("memory_total"));
        let disk_percent = crate::live::percent(report.value("disk_used"), report.value("disk_total"));
        let (radius, border) = (cx.theme().radius, cx.theme().border);
        let (green, yellow, red, blue, cyan) = (cx.theme().green, cx.theme().yellow, cx.theme().red, cx.theme().blue, cx.theme().cyan);
        let load_color = move |percent: f64| if percent >= 85.0 { red } else if percent >= 60.0 { yellow } else { green };
        let ring_size = if layout.is_ultra_narrow() { px(48.) } else if layout.summary_metric_cols() == 1 { px(56.) } else { px(64.) };

        let metric = |id: &'static str, icon: Lucide, accent: Hsla, label: &str, percent: Option<f64>, value: String, note: String| -> AnyElement {
            let color = percent.map(load_color).unwrap_or(accent);
            let ring = ProgressCircle::new(id).value(percent.unwrap_or(0.0) as f32).color(color).size(ring_size).flex_shrink_0()
                .child(div().text_xs().font_bold().text_color(color).child(percent.map(|p| format!("{p:.0}%")).unwrap_or_else(|| "-".into())));
            let info = v_flex().flex_1().min_w_0().gap_1()
                .child(
                    h_flex().gap_1p5().items_center().min_w_0()
                        .child(icon_tile(icon, accent, 22.))
                        .child(div().text_xs().font_semibold().text_color(muted).truncate().child(label.to_string())),
                )
                .child(div().text_base().font_bold().truncate().child(value))
                .child(div().text_xs().text_color(muted).truncate().child(note));
            surface_card(cx)
                .flex_1()
                .min_w_0()
                .border_color(color.opacity(0.28))
                .child(div().w_full().h(px(3.)).bg(linear_gradient(90., linear_color_stop(color, 0.), linear_color_stop(accent.opacity(0.55), 1.))))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2p5()
                        .items_center()
                        .p_3()
                        .bg(linear_gradient(
                            135.,
                            linear_color_stop(color.opacity(0.11), 0.),
                            linear_color_stop(cx.theme().background.opacity(0.0), 0.7),
                        ))
                        .child(ring)
                        .child(info),
                )
                .into_any_element()
        };

        let cpu_card = metric("summary-cpu", Lucide::Cpu, blue, t.summary_cpu_usage, cpu_percent, cpu, i18n::logical_cpus(lang, report.value("cores")));
        let mem_card = metric("summary-memory", Lucide::Server, cyan, t.summary_memory, memory_percent, memory, t.summary_memory_note.into());
        let disk_card = metric("summary-disk", Lucide::HardDrive, green, t.summary_storage, disk_percent, disk, t.summary_storage_note.into());

        let metrics_grid: AnyElement = match layout.summary_metric_cols() {
            3 => h_flex().w_full().min_w_0().gap_3().child(cpu_card).child(mem_card).child(disk_card).into_any_element(),
            2 => v_flex().w_full().min_w_0().gap_3()
                .child(h_flex().w_full().min_w_0().gap_3().child(cpu_card).child(mem_card))
                .child(disk_card)
                .into_any_element(),
            _ => v_flex().w_full().min_w_0().gap_2p5().child(cpu_card).child(mem_card).child(disk_card).into_any_element(),
        };

        let history_card = self.render_history_card(muted, green, can_manage, layout, cx);

        let swap = capacity(report.value("swap_used"), report.value("swap_total"), t);
        let connected_ip = self.active_host().map(|host| host.address.clone());
        let network_ips: Vec<String> = report.rows.iter()
            .find(|row| row.first().map(String::as_str) == Some("addresses"))
            .and_then(|row| row.get(1))
            .map(|value| value.split_whitespace().filter(|ip| Some(*ip) != connected_ip.as_deref()).map(str::to_owned).collect())
            .unwrap_or_default();

        let mut errors = v_flex().w_full().min_w_0().gap_1p5();
        for row in &report.rows {
            if row.first().is_some_and(|key| key.ends_with("_error")) {
                errors = errors.child(notice_row(Lucide::TriangleAlert, yellow, radius, row.join(": ")));
            }
        }

        let disk_rows: Vec<&Vec<String>> = report.rows.iter().filter(|row| row.first().map(String::as_str) == Some("disk")).collect();
        let mut disks = surface_card(cx).gap_2p5().p_3p5()
            .child(card_section_header(Lucide::HardDrive, cyan, t.summary_disks_heading, cx));

        if layout.disk_card_mode() {
            for (index, row) in disk_rows.iter().enumerate() {
                if row.len() != 6 { continue; }
                let percent = crate::live::percent(&row[4], &row[5]);
                let p_color = percent.map(load_color).unwrap_or(muted);
                disks = disks.child(
                    v_flex().w_full().min_w_0().gap_1p5().p_2p5().rounded(px(8.))
                        .bg(cx.theme().muted.opacity(0.32)).border_1().border_color(border.opacity(0.6))
                        .child(
                            h_flex().w_full().min_w_0().gap_2().items_center().justify_between()
                                .child(div().flex_1().min_w_0().text_xs().font_bold().truncate().child(row[1].clone()))
                                .child(Tag::secondary().small().child(row[3].clone())),
                        )
                        .child(
                            h_flex().w_full().min_w_0().gap_2().items_center().justify_between()
                                .child(div().flex_1().min_w_0().text_xs().font_family("monospace").text_color(muted).truncate().child(row[2].clone()))
                                .child(div().text_xs().font_semibold().flex_shrink_0().child(capacity(&row[4], &row[5], t))),
                        )
                        .children(percent.map(|p| Progress::new(("disk-usage", index)).value(p as f32).color(p_color).h(px(5.)))),
                );
            }
        } else {
            disks = disks.child(
                h_flex().w_full().min_w_0().gap_3().px_2().py_1p5().rounded(px(6.))
                    .bg(cx.theme().muted.opacity(0.45)).text_xs().font_bold().text_color(muted)
                    .child(div().flex_1().min_w_0().truncate().child(t.summary_disk_mount))
                    .child(div().w(px(120.)).flex_shrink_0().truncate().child(t.summary_disk_device))
                    .child(div().w(px(68.)).flex_shrink_0().truncate().child(t.summary_disk_fstype))
                    .child(div().w(px(136.)).flex_shrink_0().truncate().child(t.summary_disk_usage)),
            );
            for (index, row) in disk_rows.iter().enumerate() {
                if row.len() != 6 { continue; }
                let percent = crate::live::percent(&row[4], &row[5]);
                disks = disks.child(
                    h_flex().w_full().min_w_0().gap_3().px_2().py_1p5().text_xs().items_center()
                        .border_b_1().border_color(border.opacity(0.4))
                        .child(div().flex_1().min_w_0().font_medium().truncate().child(row[1].clone()))
                        .child(div().w(px(120.)).flex_shrink_0().font_family("monospace").text_color(muted).truncate().child(row[2].clone()))
                        .child(div().w(px(68.)).flex_shrink_0().child(Tag::secondary().small().child(row[3].clone())))
                        .child(v_flex().w(px(136.)).flex_shrink_0().gap_1()
                            .child(div().font_medium().truncate().child(capacity(&row[4], &row[5], t)))
                            .children(percent.map(|p| Progress::new(("disk-usage", index)).value(p as f32).color(load_color(p)).h(px(5.))))),
                );
            }
        }

        let stacked_kv = layout.stacked_kv();
        let sys_info_card = surface_card(cx).gap_1().p_3p5()
            .child(card_section_header(Lucide::Server, blue, "System Information", cx))
            .child(v_flex().w_full().min_w_0().pt_1()
                .child(labeled_row(t.summary_hostname, report.value("hostname"), muted, stacked_kv, border))
                .children(connected_ip.map(|ip| copy_values_row(t.summary_ip, vec![ip], t, muted, stacked_kv, border)))
                .when(!network_ips.is_empty(), |card| card.child(copy_values_row(t.summary_network_ips, network_ips, t, muted, stacked_kv, border)))
                .child(labeled_row(t.summary_os, report.value("os"), muted, stacked_kv, border))
                .child(labeled_row(t.summary_kernel, report.value("kernel"), muted, stacked_kv, border))
                .child(labeled_row(t.summary_cpu_model, report.value("cpu_model"), muted, stacked_kv, border))
                .child(labeled_row(t.summary_swap, &swap, muted, stacked_kv, border))
                .child(labeled_row(t.summary_uptime, &uptime, muted, stacked_kv, border))
                .child(labeled_row(t.summary_ssh, t.summary_ssh_connected, muted, stacked_kv, border)));

        let mut left_col = v_flex().flex_1().min_w_0().w_full().gap_3().child(sys_info_card);
        if !disk_rows.is_empty() { left_col = left_col.child(disks); }

        let mut right_col = v_flex().flex_1().min_w_0().w_full().gap_3();

        if let Some(count) = report.value("updates_available").parse::<u32>().ok() {
            let status_accent = if count == 0 { green } else { yellow };
            let mut updates = surface_card(cx).gap_3().p_3p5()
                .child(card_section_header(Lucide::RefreshCw, status_accent, t.summary_updates_heading, cx));
            updates = if count == 0 {
                updates.child(notice_row(Lucide::CircleCheck, green, px(8.), t.summary_updates_none))
            } else {
                updates.child(notice_row(Lucide::CircleAlert, yellow, px(8.), i18n::updates_available(lang, count)))
            };
            let mut update_actions = h_flex().w_full().gap_2().items_center().flex_wrap()
                .child(Button::new("summary-update-system").small().primary().icon(Lucide::RefreshCw).label(t.control_update_system).disabled(!can_manage)
                    .on_click(cx.listener(|this, _, window, cx| { this.confirm_system_update(window, cx); })));
            if let Some(release) = report.rows.iter()
                .find(|row| row.first().map(String::as_str) == Some("os_upgrade"))
                .and_then(|row| row.get(1))
                .map(String::as_str)
                .filter(|s| !s.is_empty())
            {
                let release_owned = release.to_owned();
                updates = updates.child(notice_row(
                    Lucide::TriangleAlert,
                    yellow,
                    px(8.),
                    format!("{}: {release}", i18n::tr_lang(lang, "OS release upgrade available", "Pembaruan rilis OS tersedia")),
                ));
                update_actions = update_actions.child(
                    solid_danger(Button::new("summary-upgrade-os").small()).label("Upgrade OS").disabled(!can_manage)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_os_upgrade(release_owned.clone(), window, cx);
                        })),
                );
            }
            updates = updates.child(update_actions);
            if self.terminal().update_running {
                let (pct, stage) = self.terminal().update_progress.clone().unwrap_or((5, String::new()));
                let status_line = if stage.is_empty() {
                    format!("{} ({pct}%)", i18n::maintenance_running(lang, &self.terminal().task_title))
                } else {
                    format!("{} · {pct}% · {stage}", self.terminal().task_title)
                };
                updates = updates.child(
                    v_flex().gap_1().w_full().min_w_0()
                        .child(
                            h_flex().gap_2().items_center().min_w_0()
                                .child(Spinner::new().small().color(muted))
                                .child(div().flex_1().min_w_0().text_xs().text_color(muted).truncate().child(status_line)),
                        )
                        .child(Progress::new("summary-update-progress").value(pct as f32).color(green).h(px(6.))),
                );
            } else if let Some(result) = &self.terminal().update_result {
                if self.terminal().update_ok {
                    updates = updates.child(notice_row(Lucide::Check, green, px(8.), result.clone()));
                } else {
                    updates = updates
                        .child(notice_row(Lucide::TriangleAlert, red, px(8.), result.clone()))
                        .child(
                            h_flex().gap_2().items_center().flex_wrap().child(
                                Button::new("summary-fix-packages").small().outline().icon(Lucide::RefreshCw)
                                    .label(i18n::tr_lang(lang, "Fix Packages (dpkg & apt -f)", "Perbaiki Paket (dpkg & apt -f)"))
                                    .disabled(!can_manage)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_fix_packages(window, cx);
                                    })),
                            ),
                        );
                }
            }
            if report.value("reboot_required") == "1" {
                updates = updates.child(notice_row(Lucide::TriangleAlert, red, px(8.), t.summary_reboot_required));
            }
            right_col = right_col.child(updates);
        }

        right_col = right_col.child(
            surface_card(cx)
                .border_color(red.opacity(0.28))
                .gap_3()
                .p_3p5()
                .child(card_section_header(Lucide::Power, red, t.summary_power_heading, cx))
                .child(
                    h_flex().w_full().gap_2().flex_wrap()
                        .child(solid_danger(Button::new("summary-reboot").small()).icon(Lucide::RotateCw).label(t.control_reboot).disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| { this.confirm_power_action(true, window, cx); })))
                        .child(solid_danger(Button::new("summary-shutdown").small()).icon(Lucide::Power).label(t.control_shutdown).disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| { this.confirm_power_action(false, window, cx); }))),
                ),
        );

        let columns: AnyElement = if layout.summary_two_col() {
            h_flex().w_full().min_w_0().gap_3().items_start().child(left_col).child(right_col).into_any_element()
        } else {
            v_flex().w_full().min_w_0().gap_3().child(left_col).child(right_col).into_any_element()
        };

        v_flex().w_full().min_w_0().p(pad).gap_3p5()
            .child(status)
            .child(metrics_grid)
            .child(history_card)
            .child(columns)
            .child(errors)
            .child(div().text_xs().text_color(muted).child(t.summary_refresh_note))
            .into_any_element()
    }

    fn render_firewall(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.terminal().connected
            && self.terminal().live.checked[crate::live::Kind::Ports.index()].is_none()
            && self.terminal().live.busy.is_none()
            && !self.terminal().update_running
        {
            self.terminal_mut().request_live(crate::live::Request::new(crate::live::Kind::Ports));
        }
        let t = self.t();
        let lang = self.lang;
        let layout = self.layout();
        let pad = layout.page_pad();
        let status = self.live_status_row(crate::live::Kind::Ports, cx);
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let can_manage = self.terminal().can_maintain();

        let mut content = v_flex().w_full().min_w_0().p(pad).gap_3p5().child(status);

        let ufw_inactive = self.firewall_engine == "ufw" && self.terminal().live.data[crate::live::Kind::Ports.index()].as_ref().is_some_and(|report| {
            report.rows.iter().any(|row| row.len() == 3 && row[0] == "firewall" && row[1] == "ufw" && !row[2].trim_start().starts_with("Status: active"))
        });
        if ufw_inactive {
            content = content.child(
                surface_card(cx).p_4().gap_3()
                    .child(card_section_header(Lucide::Shield, cx.theme().yellow, "UFW", cx))
                    .child(notice_row(Lucide::TriangleAlert, cx.theme().yellow, px(8.), t.firewall_inactive_warning))
                    .child(h_flex().child(
                        Button::new("fw-enable").primary().small().label(t.firewall_enable_button).disabled(!can_manage)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_firewall_toggle(true, window, cx))),
                    )),
            );
            return content.into_any_element();
        }

        let detected = self.terminal().live.data[crate::live::Kind::Ports.index()].as_ref().is_some_and(|report| {
            report.rows.iter().any(|row| row.len() == 3 && row[0] == "firewall" && row[1] == self.firewall_engine)
        });
        let mut engine_row = h_flex().w_full().gap_2().items_center().flex_wrap()
            .child(Button::new("fw-ufw").small().selected(self.firewall_engine == "ufw").label("UFW")
                .on_click(cx.listener(|this, _, _, cx| { this.firewall_engine = "ufw".into(); cx.notify(); })))
            .child(Button::new("fw-firewalld").small().selected(self.firewall_engine == "firewalld").label("firewalld (runtime)")
                .on_click(cx.listener(|this, _, _, cx| { this.firewall_engine = "firewalld".into(); cx.notify(); })));
        if detected {
            let reload_label = SharedString::from(format!("{} {}", if self.firewall_engine == "ufw" { "UFW" } else { "firewalld" }, t.firewall_reload_button));
            engine_row = engine_row.child(
                Button::new("fw-reload").small().outline().icon(Lucide::RefreshCw).label(reload_label).disabled(!can_manage)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_firewall_reload(window, cx))),
            );
            engine_row = engine_row.child(
                solid_danger(Button::new("fw-disable")).small().label(t.firewall_disable_button).disabled(!can_manage)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_firewall_toggle(false, window, cx))),
            );
        }
        let port_value = self.firewall_port.read(cx).value().to_string().parse::<u16>().ok().filter(|port| *port != 0);
        let allow_label = t.ports_allow_label;
        let deny_label = if self.firewall_engine == "ufw" { t.ports_deny_label_ufw } else { t.ports_deny_label_other };

        let manage_card = surface_card(cx).p_3p5().gap_3()
            .child(card_section_header(Lucide::Shield, cx.theme().red, t.ports_manage_heading, cx))
            .child(engine_row)
            .child(
                h_flex().w_full().gap_2p5().items_center().flex_wrap()
                    .child(Input::new(&self.firewall_port).w(px(110.)))
                    .child(Checkbox::new("fw-udp").label(t.ports_udp_checkbox).checked(self.firewall_udp)
                        .on_change(cx.listener(|this, value, _, cx| { this.firewall_udp = *value; cx.notify(); })))
                    .child(Button::new("fw-allow").small().primary().label(allow_label).disabled(!(detected && port_value.is_some() && can_manage))
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_firewall_action(port_value, true, window, cx))))
                    .child(solid_danger(Button::new("fw-deny")).small().label(deny_label).disabled(!(detected && port_value.is_some() && can_manage))
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_firewall_action(port_value, false, window, cx)))),
            )
            .child(div().text_xs().text_color(muted).child(t.ports_footnote));
        content = content.child(manage_card);

        if let Some(report) = self.terminal().live.data[crate::live::Kind::Ports.index()].as_ref() {
            let mut found = false;
            for row in &report.rows {
                if row.first().is_some_and(|key| key == "firewall_error") {
                    content = content.child(notice_row(Lucide::TriangleAlert, cx.theme().yellow, px(8.), row[1..].join(": ")));
                } else if row.first().is_some_and(|key| key == "firewall") && row.len() == 3 {
                    found = true;
                    if row[1] == "ufw" {
                        let rules = parse_ufw_rules(&row[2]);
                        let mut card = surface_card(cx).gap_2().p_3p5()
                            .child(card_section_header(Lucide::Shield, cx.theme().blue, i18n::firewall_rules_heading(lang, &row[1]), cx));
                        if rules.is_empty() {
                            card = card.child(div().text_xs().text_color(muted).child(t.firewall_no_rules));
                        } else {
                            let green = cx.theme().green;
                            let red = cx.theme().red;
                            let delete_label = t.firewall_delete_rule_button;
                            let compact_rules = layout.content_w < 540.0;
                            card = card.children(rules.into_iter().map(|(number, to, action, from)| {
                                let action_color = if action.to_uppercase().starts_with("ALLOW") { green } else { red };
                                let to_for_click = to.clone();
                                let action_for_click = action.clone();
                                let del_btn = solid_danger(Button::new(("fw-rule-delete", number as usize))).small().label(delete_label).disabled(!can_manage)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_firewall_delete_rule(number, to_for_click.clone(), action_for_click.clone(), window, cx);
                                    }));
                                if compact_rules {
                                    v_flex().w_full().min_w_0().gap_1p5().p_2p5().rounded(px(8.))
                                        .bg(cx.theme().muted.opacity(0.3)).border_1().border_color(border.opacity(0.6))
                                        .child(
                                            h_flex().w_full().min_w_0().gap_2().items_center().justify_between()
                                                .child(div().flex_1().min_w_0().text_xs().font_family("monospace").font_bold().truncate().child(to))
                                                .child(status_pill(action_color, action, false)),
                                        )
                                        .child(
                                            h_flex().w_full().min_w_0().gap_2().items_center().justify_between()
                                                .child(div().flex_1().min_w_0().text_xs().text_color(muted).truncate().child(from))
                                                .child(del_btn),
                                        )
                                        .into_any_element()
                                } else {
                                    h_flex().w_full().min_w_0().gap_3().items_center().text_xs().px_2().py_1p5()
                                        .border_b_1().border_color(border.opacity(0.45))
                                        .child(div().w(px(160.)).flex_shrink_0().font_family("monospace").font_medium().truncate().child(to))
                                        .child(div().w(px(100.)).flex_shrink_0().child(status_pill(action_color, action, false)))
                                        .child(div().flex_1().min_w_0().text_color(muted).truncate().child(from))
                                        .child(del_btn)
                                        .into_any_element()
                                }
                            }));
                        }
                        content = content.child(card);
                    } else {
                        content = content.child(
                            surface_card(cx).gap_2().p_3p5()
                                .child(card_section_header(Lucide::Shield, cx.theme().blue, i18n::firewall_rules_heading(lang, &row[1]), cx))
                                .child(div().w_full().p_2p5().rounded(px(8.)).bg(cx.theme().muted.opacity(0.4)).text_xs().font_family("monospace").child(row[2].clone())),
                        );
                    }
                }
            }
            if !found && report.rows.iter().all(|row| row.first().is_none_or(|key| key != "firewall_error")) {
                content = content.child(div().text_xs().text_color(muted).child(t.firewall_none_detected));
            }
        }

        content.into_any_element()
    }

    fn handle_caddy_result(&mut self, result: Result<crate::caddy::Reply, String>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(crate::caddy::Reply::Listed(status)) => {
                self.terminal_mut().caddy.status = Some(status);
                self.terminal_mut().caddy.error = None;
            }
            Ok(crate::caddy::Reply::Read { filename, text }) => {
                self.terminal_mut().caddy.selected_file = Some(filename.clone());
                self.terminal_mut().caddy.error = None;
                self.terminal_mut().caddy.notice = None;
                self.caddy_filename.update(cx, |input, cx| input.set_value(&filename, window, cx));
                self.caddy_raw_text.update(cx, |state, cx| state.set_value(&text, window, cx));
                self.caddy_original_text = text.clone();
                if let Some(form) = crate::caddy::parse_caddyfile_to_form(&filename, &text) {
                    self.caddy_apply_form_to_ui(&form, window, cx);
                } else {
                    let lang = self.lang;
                    self.caddy_raw_mode = true;
                    self.terminal_mut().caddy.notice = Some(i18n::tr_lang(
                        lang,
                        "This configuration uses custom directives; opened in Raw Editor.",
                        "Konfigurasi ini menggunakan directive custom; dibuka di Raw Editor.",
                    ).into());
                    self.terminal_mut().caddy.notice_is_error = false;
                }
            }
            Ok(crate::caddy::Reply::Saved { filename, message }) => {
                self.terminal_mut().caddy.selected_file = Some(filename.clone());
                self.terminal_mut().caddy.notice = Some(message);
                self.terminal_mut().caddy.notice_is_error = false;
                self.caddy_original_text = self.caddy_raw_text.read(cx).value().to_string();
                let _ = self.terminal_mut().request_caddy(crate::caddy::Request::List);
            }
            Ok(crate::caddy::Reply::Deleted { filename, message }) => {
                if self.terminal().caddy.selected_file.as_deref() == Some(filename.as_str()) {
                    self.caddy_new_site(window, cx);
                }
                self.terminal_mut().caddy.notice = Some(message);
                self.terminal_mut().caddy.notice_is_error = false;
                let _ = self.terminal_mut().request_caddy(crate::caddy::Request::List);
            }
            Err(error) => {
                self.terminal_mut().caddy.notice = Some(error);
                self.terminal_mut().caddy.notice_is_error = true;
            }
        }
        cx.notify();
    }

    fn caddy_current_form(&self, cx: &Context<Self>) -> crate::caddy::SiteFormConfig {
        crate::caddy::SiteFormConfig {
            filename: self.caddy_filename.read(cx).value().to_string(),
            domains: self.caddy_domains.read(cx).value().to_string(),
            mode: self.caddy_site_mode,
            upstream: self.caddy_upstream.read(cx).value().to_string(),
            root_path: self.caddy_root_path.read(cx).value().to_string(),
            spa_fallback: self.caddy_spa_fallback,
            redirect_target: self.caddy_redirect_target.read(cx).value().to_string(),
            redirect_permanent: self.caddy_redirect_permanent,
            enable_encode: self.caddy_encode,
            tls_mode: self.caddy_tls_mode,
            tls_email: self.caddy_tls_email.read(cx).value().to_string(),
        }
    }

    fn caddy_apply_form_to_ui(&mut self, form: &crate::caddy::SiteFormConfig, window: &mut Window, cx: &mut Context<Self>) {
        self.caddy_filename.update(cx, |input, cx| input.set_value(&form.filename, window, cx));
        self.caddy_domains.update(cx, |input, cx| input.set_value(&form.domains, window, cx));
        self.caddy_site_mode = form.mode;
        self.caddy_upstream.update(cx, |input, cx| input.set_value(&form.upstream, window, cx));
        self.caddy_root_path.update(cx, |input, cx| input.set_value(&form.root_path, window, cx));
        self.caddy_spa_fallback = form.spa_fallback;
        self.caddy_redirect_target.update(cx, |input, cx| input.set_value(&form.redirect_target, window, cx));
        self.caddy_redirect_permanent = form.redirect_permanent;
        self.caddy_encode = form.enable_encode;
        self.caddy_tls_mode = form.tls_mode;
        self.caddy_tls_email.update(cx, |input, cx| input.set_value(&form.tls_email, window, cx));
    }

    fn caddy_new_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_mut().caddy.selected_file = None;
        self.terminal_mut().caddy.notice = None;
        let def = crate::caddy::SiteFormConfig::default();
        self.caddy_apply_form_to_ui(&def, window, cx);
        self.caddy_raw_text.update(cx, |state, cx| state.set_value("", window, cx));
        self.caddy_original_text.clear();
        self.caddy_raw_mode = false;
        self.narrow_pane_open = false;
        cx.notify();
    }

    fn caddy_sync_form_to_raw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let form = self.caddy_current_form(cx);
        let generated = crate::caddy::generate_caddyfile(&form).map_err(|e| format!("{e:#}"))?;
        self.caddy_raw_text.update(cx, |state, cx| state.set_value(&generated, window, cx));
        Ok(generated)
    }

    fn caddy_save_and_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_filename = self.caddy_filename.read(cx).value().to_string();
        let filename = match crate::caddy::normalize_site_filename(&raw_filename) {
            Ok(name) => name,
            Err(err) => {
                self.terminal_mut().caddy.notice = Some(format!("{err:#}"));
                self.terminal_mut().caddy.notice_is_error = true;
                cx.notify();
                return;
            }
        };
        self.caddy_filename.update(cx, |input, cx| input.set_value(&filename, window, cx));

        let text = if self.caddy_raw_mode {
            self.caddy_raw_text.read(cx).value().to_string()
        } else {
            match self.caddy_sync_form_to_raw(window, cx) {
                Ok(t) => t,
                Err(err) => {
                    self.terminal_mut().caddy.notice = Some(err);
                    self.terminal_mut().caddy.notice_is_error = true;
                    cx.notify();
                    return;
                }
            }
        };

        self.terminal_mut().caddy.notice = None;
        if let Err(err) = self.terminal_mut().request_caddy(crate::caddy::Request::Save { filename, text }) {
            self.terminal_mut().caddy.notice = Some(err);
            self.terminal_mut().caddy.notice_is_error = true;
        }
        cx.notify();
    }

    fn confirm_caddy_delete(&mut self, filename: String, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        let display_name = filename.clone();
        let lang = self.lang;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let filename_confirm = filename.clone();
            let app_confirm = app.clone();
            alert
                .title(format!("{} {display_name}?", i18n::tr_lang(lang, "Delete site", "Hapus site")))
                .description(match lang {
                    Language::English => format!(
                        "File /etc/caddy/sites/{display_name} will be deleted, then caddy validate and systemctl reload caddy will run (with auto-rollback on failure)."
                    ),
                    Language::Indonesian => format!(
                        "File /etc/caddy/sites/{display_name} akan dihapus, lalu caddy validate dan systemctl reload caddy akan dijalankan (auto-rollback jika gagal)."
                    ),
                })
                .confirm()
                .ok_text(i18n::tr_lang(lang, "Delete", "Hapus"))
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    app_confirm.update(cx, |this, cx| {
                        let _ = this.terminal_mut().request_caddy(crate::caddy::Request::Delete {
                            filename: filename_confirm.clone(),
                        });
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn render_caddy(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let connected = self.terminal().connected;
        if connected && self.terminal().caddy.status.is_none() && !self.terminal().caddy.busy && self.terminal().caddy.error.is_none() {
            let _ = self.terminal_mut().request_caddy(crate::caddy::Request::List);
        }

        if !self.terminal().is_caddy_installed() {
            let muted = cx.theme().muted_foreground;
            let border = cx.theme().border;
            let radius = cx.theme().radius;
            let busy = self.terminal().caddy.busy;
            return v_flex().flex_1().min_h_0().size_full().p_6().items_center().justify_center()
                .child(
                    v_flex().max_w(px(460.)).p_5().gap_3().rounded(radius).border_1().border_color(border)
                        .child(div().text_sm().font_bold().child(i18n::tr_lang(lang, "Caddy is not installed", "Caddy belum terpasang")))
                        .child(div().text_xs().text_color(muted).child(
                            if busy {
                                i18n::tr_lang(lang, "Checking Caddy availability on the server...", "Sedang memeriksa ketersediaan Caddy di server...")
                            } else {
                                i18n::tr_lang(lang, "Caddy was not detected on this server. Please install Caddy from the Applications page first.", "Caddy belum terdeteksi di server ini. Silakan install Caddy terlebih dahulu melalui halaman Applications.")
                            }
                        ))
                        .child(
                            h_flex().gap_2()
                                .child(
                                    Button::new("caddy-goto-apps").primary().small().icon(Lucide::Package)
                                        .label(i18n::tr_lang(lang, "Open Applications", "Buka Applications"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.page = Page::Tools;
                                            this.package_tab = 0;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("caddy-recheck").small().icon(Lucide::RefreshCw)
                                        .label(i18n::tr_lang(lang, "Check Again", "Periksa Ulang"))
                                        .disabled(!(connected && !busy))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let _ = this.terminal_mut().request_caddy(crate::caddy::Request::List);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .into_any_element();
        }

        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let radius = cx.theme().radius;
        let busy = self.terminal().caddy.busy;
        let can_manage = self.terminal().can_maintain() && !busy;

        let layout = self.layout();
        let stacked = layout.split_stacked();

        // Header status bar
        let mut header = h_flex().w_full().min_w_0().items_center().justify_between().gap_2p5().px(layout.page_pad()).py_2p5()
            .border_b_1().border_color(border).flex_wrap();

        let mut status_badges = h_flex().gap_2().items_center().flex_wrap();
        if let Some(status) = &self.terminal().caddy.status {
            if status.installed {
                status_badges = status_badges.child(Tag::success().small().child(format!("Caddy {}", if status.version.is_empty() { "installed" } else { &status.version })));
            } else {
                status_badges = status_badges.child(Tag::danger().small().child(i18n::tr_lang(lang, "Caddy not installed", "Caddy belum terpasang")));
            }
            if status.service_active == "active" {
                status_badges = status_badges.child(Tag::success().small().child("service: active"));
            } else {
                status_badges = status_badges.child(Tag::warning().small().child(format!("service: {}", status.service_active)));
            }
            if status.caddyfile_exists && !status.imports_sites {
                status_badges = status_badges.child(Tag::warning().small().child(i18n::tr_lang(
                    lang,
                    "/etc/caddy/Caddyfile does not import /etc/caddy/sites/*.caddy yet",
                    "/etc/caddy/Caddyfile belum import /etc/caddy/sites/*.caddy",
                )));
            }
        } else if !connected {
            status_badges = status_badges.child(Tag::secondary().small().child("Offline"));
        }

        let mut right_actions = h_flex().gap_2().items_center();
        if busy {
            right_actions = right_actions.child(Spinner::new().small().color(muted));
        }
        right_actions = right_actions.child(
            Button::new("caddy-refresh").small().icon(Lucide::RefreshCw)
                .label(i18n::tr_lang(lang, "Reload", "Muat Ulang"))
                .disabled(!(connected && !busy))
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.terminal_mut().request_caddy(crate::caddy::Request::List);
                    cx.notify();
                })),
        );
        header = header.child(status_badges).child(right_actions);

        // Left panel: /etc/caddy/sites/*.caddy list
        let selected_file = self.terminal().caddy.selected_file.clone();
        let sites = self.terminal().caddy.status.as_ref().map(|s| s.sites.clone()).unwrap_or_default();

        let sites_count = sites.len();
        let mut site_list = if stacked {
            v_flex().flex_1().min_h_0().w_full().p_3().gap_2().bg(cx.theme().background)
        } else {
            v_flex().w(px(248.)).h_full().min_h_0().border_r_1().border_color(border).p_3().gap_2().bg(cx.theme().background)
        }
            .child(
                h_flex().w_full().items_center().justify_between().gap_2()
                    .child(div().text_xs().font_bold().text_color(muted).truncate().child("/etc/caddy/sites/"))
                    .child(
                        Button::new("caddy-new").xsmall().primary().icon(Lucide::Plus)
                            .label(i18n::tr_lang(lang, "New Site", "Site Baru"))
                            .disabled(!connected)
                            .on_click(cx.listener(|this, _, window, cx| this.caddy_new_site(window, cx))),
                    ),
            );

        let mut list_scroll = v_flex().flex_1().min_h_0().gap_1().overflow_y_scrollbar();
        if sites.is_empty() {
            list_scroll = list_scroll.child(
                div().p_2().text_xs().text_color(muted).child(
                    if connected {
                        i18n::tr_lang(lang, "No *.caddy files in /etc/caddy/sites/ yet.", "Belum ada file *.caddy di /etc/caddy/sites/.")
                    } else {
                        i18n::tr_lang(lang, "Connect SSH to view the sites list.", "Hubungkan SSH untuk melihat daftar site.")
                    }
                ),
            );
        } else {
            for (idx, site) in sites.into_iter().enumerate() {
                let is_selected = selected_file.as_deref() == Some(site.filename.as_str());
                let fname = site.filename.clone();
                let mut row = Button::new(("caddy-site", idx)).small().w_full().justify_start()
                    .label(format!("{} ({})", site.filename, format_bytes(site.bytes)))
                    .disabled(busy);
                if is_selected {
                    row = row.primary();
                } else {
                    row = row.ghost();
                }
                list_scroll = list_scroll.child(row.on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.terminal_mut().request_caddy(crate::caddy::Request::Read { filename: fname.clone() });
                    this.narrow_pane_open = false;
                    cx.notify();
                })));
            }
        }
        site_list = site_list.child(list_scroll);

        // Right panel: Toolbar + Notice + Form / Raw Editor
        let mut editor_panel = v_flex().flex_1().min_w_0().h_full().min_h_0().p_4().gap_3();

        let delete_target = selected_file.clone();
        let mode_switch = h_flex().gap_1()
            .child(
                Button::new("caddy-mode-form").small().label("Form")
                    .selected(!self.caddy_raw_mode)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.caddy_raw_mode {
                            let fname = this.caddy_filename.read(cx).value().to_string();
                            let raw = this.caddy_raw_text.read(cx).value().to_string();
                            if !raw.trim().is_empty() {
                                if let Some(form) = crate::caddy::parse_caddyfile_to_form(&fname, &raw) {
                                    this.caddy_apply_form_to_ui(&form, window, cx);
                                } else {
                                    let lang = this.lang;
                                    this.terminal_mut().caddy.notice = Some(i18n::tr_lang(
                                        lang,
                                        "Raw Caddyfile contains custom directives not represented in the Form; saving from Form will overwrite the block.",
                                        "Raw Caddyfile memiliki directive custom yang tidak terwakili Form; perubahan di Form akan menimpa blok saat disimpan.",
                                    ).into());
                                    this.terminal_mut().caddy.notice_is_error = false;
                                }
                            }
                            this.caddy_raw_mode = false;
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("caddy-mode-raw").small().label("Raw Editor")
                    .selected(self.caddy_raw_mode)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !this.caddy_raw_mode {
                            let _ = this.caddy_sync_form_to_raw(window, cx);
                            this.caddy_raw_mode = true;
                            cx.notify();
                        }
                    })),
            );

        let file_and_mode = if layout.is_narrow_stack() {
            v_flex().w_full().min_w_0().gap_2()
                .child(h_flex().w_full().min_w_0().items_center().gap_2()
                    .child(div().text_xs().text_color(muted).flex_shrink_0().child("File:"))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.caddy_filename))))
                .child(mode_switch)
                .into_any_element()
        } else {
            h_flex().items_center().gap_2().flex_1().min_w_0().flex_wrap()
                .child(div().text_xs().text_color(muted).child("File:"))
                .child(div().flex_1().min_w(px(140.)).max_w(px(280.)).child(Input::new(&self.caddy_filename)))
                .child(mode_switch)
                .into_any_element()
        };

        let mut action_btns = h_flex().gap_2().items_center().flex_wrap();
        if let Some(fname) = delete_target {
            action_btns = action_btns.child(
                solid_danger(Button::new("caddy-delete")).small().icon(Lucide::Trash)
                    .label(i18n::tr_lang(lang, "Delete", "Hapus"))
                    .disabled(!can_manage)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_caddy_delete(fname.clone(), window, cx))),
            );
        }
        action_btns = action_btns.child(
            Button::new("caddy-save").primary().small().icon(Lucide::Check).label("Validate, Save & Reload")
                .disabled(!can_manage)
                .on_click(cx.listener(|this, _, window, cx| this.caddy_save_and_reload(window, cx))),
        );
        let toolbar: AnyElement = if layout.is_narrow_stack() {
            v_flex().w_full().min_w_0().gap_2().child(file_and_mode).child(action_btns).into_any_element()
        } else {
            h_flex().w_full().min_w_0().items_center().justify_between().gap_2().flex_wrap().child(file_and_mode).child(action_btns).into_any_element()
        };
        editor_panel = editor_panel.child(toolbar);

        if let Some(notice) = &self.terminal().caddy.notice {
            let color = if self.terminal().caddy.notice_is_error { cx.theme().red } else { cx.theme().green };
            let icon = if self.terminal().caddy.notice_is_error { Lucide::TriangleAlert } else { Lucide::Check };
            editor_panel = editor_panel.child(notice_row(icon, color, radius, notice.clone()));
        }

        if self.caddy_raw_mode {
            editor_panel = editor_panel.child(
                div().flex_1().min_h_0().w_full().rounded(radius).border_1().border_color(border)
                    .child(gpui_kit::component::input::Editor::new(&self.caddy_raw_text)),
            );
        } else {
            let mut form_scroll = v_flex().flex_1().min_h_0().w_full().gap_3().overflow_y_scrollbar();

            form_scroll = form_scroll.child(
                v_flex().gap_1()
                    .child(div().text_xs().font_semibold().child(i18n::tr_lang(
                        lang,
                        "Domain / Site Address (comma-separated for multiple)",
                        "Domain / Site Address (pisahkan dengan koma jika lebih dari satu)",
                    )))
                    .child(Input::new(&self.caddy_domains)),
            );

            let mut mode_row = h_flex().gap_2().items_center().flex_wrap();
            for (idx, mode) in crate::caddy::SiteMode::ALL.into_iter().enumerate() {
                mode_row = mode_row.child(
                    Button::new(("caddy-site-mode", idx)).small()
                        .selected(self.caddy_site_mode == mode)
                        .label(mode.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.caddy_site_mode = mode;
                            cx.notify();
                        })),
                );
            }
            form_scroll = form_scroll.child(
                v_flex().gap_1()
                    .child(div().text_xs().font_semibold().child(i18n::tr_lang(lang, "Configuration Type", "Tipe Konfigurasi")))
                    .child(mode_row),
            );

            match self.caddy_site_mode {
                crate::caddy::SiteMode::ReverseProxy => {
                    form_scroll = form_scroll.child(
                        v_flex().gap_1()
                            .child(div().text_xs().font_semibold().child("Upstream Target (host:port)"))
                            .child(Input::new(&self.caddy_upstream)),
                    );
                }
                crate::caddy::SiteMode::StaticFiles => {
                    form_scroll = form_scroll.child(
                        v_flex().gap_2()
                            .child(div().text_xs().font_semibold().child(i18n::tr_lang(lang, "Root Directory (absolute path on server)", "Root Directory (path absolut di server)")))
                            .child(Input::new(&self.caddy_root_path))
                            .child(
                                Checkbox::new("caddy-spa-fallback").label("SPA Fallback (try_files {path} /index.html)")
                                    .checked(self.caddy_spa_fallback)
                                    .on_change(cx.listener(|this, val, _, cx| {
                                        this.caddy_spa_fallback = *val;
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                crate::caddy::SiteMode::Redirect => {
                    form_scroll = form_scroll.child(
                        v_flex().gap_2()
                            .child(div().text_xs().font_semibold().child(i18n::tr_lang(lang, "Redirect Target URL", "Target URL Redirect")))
                            .child(Input::new(&self.caddy_redirect_target))
                            .child(
                                Checkbox::new("caddy-redir-perm").label("Permanent Redirect (301)")
                                    .checked(self.caddy_redirect_permanent)
                                    .on_change(cx.listener(|this, val, _, cx| {
                                        this.caddy_redirect_permanent = *val;
                                        cx.notify();
                                    })),
                            ),
                    );
                }
            }

            if self.caddy_site_mode != crate::caddy::SiteMode::Redirect {
                form_scroll = form_scroll.child(
                    Checkbox::new("caddy-encode")
                        .label(i18n::tr_lang(lang, "Enable compression (encode gzip zstd)", "Aktifkan kompresi (encode gzip zstd)"))
                        .checked(self.caddy_encode)
                        .on_change(cx.listener(|this, val, _, cx| {
                            this.caddy_encode = *val;
                            cx.notify();
                        })),
                );
            }

            let mut tls_row = h_flex().gap_2().items_center().flex_wrap();
            for (idx, tls) in crate::caddy::TlsMode::ALL.into_iter().enumerate() {
                tls_row = tls_row.child(
                    Button::new(("caddy-tls", idx)).small()
                        .selected(self.caddy_tls_mode == tls)
                        .label(tls.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.caddy_tls_mode = tls;
                            cx.notify();
                        })),
                );
            }
            let mut tls_section = v_flex().gap_2()
                .child(div().text_xs().font_semibold().child(i18n::tr_lang(lang, "TLS / HTTPS Settings", "Pengaturan TLS / HTTPS")))
                .child(tls_row);
            if self.caddy_tls_mode == crate::caddy::TlsMode::Email {
                tls_section = tls_section.child(Input::new(&self.caddy_tls_email));
            }
            form_scroll = form_scroll.child(tls_section);

            form_scroll = form_scroll.child(
                h_flex().pt_2().gap_2().items_center()
                    .child(
                        Button::new("caddy-preview-raw").small().icon(Lucide::FileCode)
                            .label(i18n::tr_lang(lang, "Generate & Open in Raw Editor", "Generate & Buka di Raw Editor"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                match this.caddy_sync_form_to_raw(window, cx) {
                                    Ok(_) => {
                                        this.caddy_raw_mode = true;
                                        this.terminal_mut().caddy.notice = None;
                                    }
                                    Err(err) => {
                                        this.terminal_mut().caddy.notice = Some(err);
                                        this.terminal_mut().caddy.notice_is_error = true;
                                    }
                                }
                                cx.notify();
                            })),
                    ),
            );

            editor_panel = editor_panel.child(form_scroll);
        }

        let body_split: AnyElement = if stacked {
            let show_sites = self.narrow_pane_open;
            let sites_label = format!("{} ({sites_count})", i18n::tr_lang(lang, "Sites", "Sites"));
            let editor_label: SharedString = selected_file.clone().unwrap_or_else(|| "Editor".to_string()).into();
            let sites_btn = Button::new("caddy-tab-sites").small().flex_1().icon(Lucide::FolderOpen).label(sites_label);
            let sites_btn = if show_sites { sites_btn.primary() } else { sites_btn.ghost() };
            let editor_btn = Button::new("caddy-tab-editor").small().flex_1().icon(Lucide::FileCode).label(editor_label);
            let editor_btn = if !show_sites { editor_btn.primary() } else { editor_btn.ghost() };
            let switcher = div().w_full().px(layout.page_pad()).pt_2p5().child(
                h_flex().w_full().min_w_0().gap_1().p_1().rounded(px(10.))
                    .bg(cx.theme().background).border_1().border_color(border)
                    .child(sites_btn.on_click(cx.listener(|this, _, _, cx| {
                        this.narrow_pane_open = true;
                        cx.notify();
                    })))
                    .child(editor_btn.on_click(cx.listener(|this, _, _, cx| {
                        this.narrow_pane_open = false;
                        cx.notify();
                    }))),
            );
            v_flex().flex_1().min_h_0().w_full().min_w_0()
                .child(switcher)
                .child(if show_sites { site_list.into_any_element() } else { editor_panel.into_any_element() })
                .into_any_element()
        } else {
            h_flex().flex_1().min_h_0().w_full().min_w_0()
                .child(site_list)
                .child(editor_panel)
                .into_any_element()
        };

        v_flex().flex_1().min_h_0().size_full().min_w_0()
            .child(header)
            .child(body_split)
            .into_any_element()
    }

    fn render_tools(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.terminal().connected
            && self.terminal().inventory.is_none()
            && !self.terminal().inventory_scanning
            && self.terminal().package_error.is_none()
            && self.terminal().can_maintain()
        {
            self.terminal_mut().refresh_packages();
        }
        let t = self.t();
        let lang = self.lang;
        let layout = self.layout();
        let pad = layout.page_pad();
        let muted = cx.theme().muted_foreground;
        let connected = self.terminal().connected;
        let can_manage = self.terminal().can_maintain();

        let mut content = v_flex().w_full().min_w_0().p(pad).gap_3p5().when(self.package_tab == 1, |content| content.size_full()).child(
            h_flex().w_full().min_w_0().gap_2p5().items_center().flex_wrap()
                .child(status_pill(if connected { cx.theme().green } else { muted }, if connected { t.live_badge } else { t.offline_badge }, true))
                .child(Button::new("reload-packages").small().outline().icon(Lucide::RefreshCw).label(t.tools_reload_status).disabled(!can_manage)
                    .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().refresh_packages(); cx.notify(); }))),
        );

        if !connected {
            content = content.child(div().text_xs().text_color(muted).child(t.tools_offline_hint));
            let mut list = v_flex().w_full().min_w_0().gap_2();
            for app in crate::packages::Software::ALL {
                list = list.child(
                    surface_card(cx).p_3().child(
                        h_flex().w_full().min_w_0().gap_2p5().items_center().flex_wrap()
                            .child(icon_tile(Lucide::Package, muted, 28.))
                            .child(div().flex_1().min_w_0().text_sm().font_semibold().truncate().child(app.name()))
                            .child(status_pill(muted, t.tools_unknown, false))
                            .child(Button::new(SharedString::from(format!("install-{}", app.id()))).small().label(t.tools_install).disabled(true)),
                    ),
                );
            }
            content = content.child(list);
            return content.into_any_element();
        }

        if self.terminal().update_running {
            content = content.child(notice_row(Lucide::RefreshCw, cx.theme().yellow, px(8.), i18n::maintenance_running(lang, &self.terminal().task_title)));
        }
        if self.terminal().inventory_scanning {
            content = content.child(h_flex().gap_2().items_center()
                .child(Spinner::new().small().color(cx.theme().blue))
                .child(div().text_xs().text_color(muted).child(t.tools_scanning)));
        }
        if let Some(error) = &self.terminal().package_error {
            content = content.child(notice_row(Lucide::TriangleAlert, cx.theme().red, px(8.), error.clone()));
        }
        if let Some(result) = &self.terminal().update_result {
            content = content.child(notice_row(Lucide::Info, cx.theme().blue, px(8.), result.clone()));
        }

        let Some(inventory) = self.terminal().inventory.as_ref() else { return content.into_any_element(); };
        content = content.child(div().text_xs().text_color(muted).child(i18n::inventory_summary(lang, &inventory.manager, inventory.packages.len())));
        content = content.child(
            h_flex().gap_2().flex_wrap()
                .child(Button::new("tab-catalog").small().selected(self.package_tab == 0).label(t.tools_catalog_tab)
                    .on_click(cx.listener(|this, _, _, cx| { this.package_tab = 0; cx.notify(); })))
                .child(Button::new("tab-installed").small().selected(self.package_tab == 1).label(t.tools_installed_tab)
                    .on_click(cx.listener(|this, _, _, cx| { this.package_tab = 1; cx.notify(); }))),
        );

        if self.package_tab == 0 {
            let mut list = v_flex().w_full().min_w_0().gap_2p5();
            for app in crate::packages::Software::ALL {
                let installed = app.installed(inventory);
                let manual = installed.is_empty() && inventory.binaries.iter().any(|id| *id == app.id());
                let (status_label, status_color) = if !installed.is_empty() {
                    (t.tools_status_installed, cx.theme().green)
                } else if manual {
                    (t.tools_status_detected_path, cx.theme().yellow)
                } else {
                    (t.tools_status_not_installed, muted)
                };
                let mut card = surface_card(cx).gap_2().p_3p5();
                let mut status_actions = h_flex().gap_2().items_center().flex_wrap()
                    .child(status_pill(status_color, status_label, !installed.is_empty()));
                if installed.is_empty() {
                    status_actions = status_actions.child(
                        Button::new(SharedString::from(format!("install-{}", app.id()))).small().primary().label(t.tools_install).disabled(!can_manage || manual)
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_install(app, window, cx))),
                    );
                }
                let header: AnyElement = if layout.is_narrow_stack() {
                    v_flex().w_full().min_w_0().gap_2()
                        .child(h_flex().w_full().min_w_0().gap_2().items_center()
                            .child(icon_tile(Lucide::Package, status_color, 28.))
                            .child(div().flex_1().min_w_0().text_sm().font_bold().truncate().child(app.name())))
                        .child(status_actions)
                        .into_any_element()
                } else {
                    h_flex().w_full().min_w_0().gap_2p5().items_center()
                        .child(icon_tile(Lucide::Package, status_color, 30.))
                        .child(div().text_sm().font_bold().flex_1().min_w_0().truncate().child(app.name()))
                        .child(status_actions)
                        .into_any_element()
                };
                card = card.child(header);
                card = card.child(div().text_xs().text_color(muted).child(app.description()));
                for package in &installed {
                    let name = package.name.clone();
                    let label_el = div().text_xs().font_family("monospace").flex_1().min_w_0().truncate().child(format!("{} · {}", package.name, package.version));
                    let uninstall_btn = solid_danger(Button::new(SharedString::from(format!("uninstall-{name}"))).small()).label(t.tools_uninstall).disabled(!can_manage)
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_uninstall(name.clone(), window, cx)));
                    let pkg_row: AnyElement = if layout.content_w < 420.0 {
                        v_flex().w_full().min_w_0().gap_1p5().px_2p5().py_2().rounded(px(8.)).bg(cx.theme().muted.opacity(0.35))
                            .child(label_el)
                            .child(h_flex().child(uninstall_btn))
                            .into_any_element()
                    } else {
                        h_flex().w_full().min_w_0().gap_2().items_center().px_2p5().py_1p5().rounded(px(8.)).bg(cx.theme().muted.opacity(0.35))
                            .child(label_el)
                            .child(uninstall_btn)
                            .into_any_element()
                    };
                    card = card.child(pkg_row);
                }
                if manual {
                    card = card.child(div().text_xs().text_color(muted).child(t.tools_manual_detect_note));
                }
                if app == crate::packages::Software::Nginx && (!installed.is_empty() || manual) {
                    card = card.child(self.render_nginx_sites(&inventory.nginx_sites, can_manage, cx));
                }
                if app == crate::packages::Software::Caddy && (!installed.is_empty() || manual) {
                    card = card.child(
                        h_flex().pt_1().child(
                            Button::new("apps-open-caddy").small().icon(Lucide::Settings2)
                                .label(i18n::tr_lang(lang, "Manage Caddy Sites", "Kelola Caddy Sites"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = Page::Caddy;
                                    let _ = this.terminal_mut().request_caddy(crate::caddy::Request::List);
                                    cx.notify();
                                })),
                        ),
                    );
                }
                list = list.child(card);
            }
            content = content.child(list);
            content = content.child(div().text_xs().text_color(muted).child(t.tools_installed_note));
        } else {
            content = content.child(Input::new(&self.package_search));
            content = content.child(div().text_xs().text_color(muted).child(t.tools_package_search_note));
            let needle = self.package_search.read(cx).value().to_string().to_lowercase();
            let rows: Vec<(SharedString, SharedString)> = inventory.packages.iter()
                .filter(|package| needle.is_empty() || package.name.to_lowercase().contains(&needle) || package.version.to_lowercase().contains(&needle))
                .map(|package| (package.name.clone().into(), package.version.clone().into()))
                .collect();
            content = content.child(div().text_xs().text_color(muted).child(i18n::matching_packages(lang, rows.len())));
            // Virtualized: only the rows in view are built each frame, so
            // hundreds of packages (each with its own button) scroll smoothly.
            let count = rows.len();
            let rows = std::rc::Rc::new(rows);
            let entity = cx.entity();
            let uninstall = t.tools_uninstall;
            let divider = cx.theme().border;
            let compact_pkgs = layout.content_w < 420.0;
            let version_w = if layout.content_w < 540.0 { px(108.) } else { px(200.) };
            let btn_w = if layout.content_w < 540.0 { px(80.) } else { px(96.) };
            let list = uniform_list("installed-packages", count, move |range, _, _| {
                range.filter_map(|index| rows.get(index).cloned()).map(|(name, version)| {
                    let entity = entity.clone();
                    let target = name.to_string();
                    let uninstall_btn = solid_danger(Button::new(SharedString::from(format!("uninstall-{name}"))).small()).label(uninstall).disabled(!can_manage)
                        .on_click(move |_, window, cx| entity.update(cx, |this, cx| this.confirm_uninstall(target.clone(), window, cx)));
                    if compact_pkgs {
                        h_flex().w_full().h(px(46.)).gap_2().items_center().text_xs().px_2p5()
                            .border_b_1().border_color(divider)
                            .child(v_flex().flex_1().min_w_0().gap_0()
                                .child(div().font_medium().truncate().child(name.clone()))
                                .child(div().font_family("monospace").text_color(muted).truncate().child(version)))
                            .child(div().flex_shrink_0().child(uninstall_btn))
                    } else {
                        h_flex().w_full().h(px(36.)).gap_2p5().items_center().text_xs().px_2p5()
                            .border_b_1().border_color(divider)
                            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                            .child(div().w(version_w).flex_shrink_0().font_family("monospace").text_color(muted).truncate().child(version))
                            .child(div().w(btn_w).flex_shrink_0().flex().justify_end().child(uninstall_btn))
                    }
                }).collect::<Vec<_>>()
            })
            .size_full()
            .track_scroll(&self.package_list_scroll);
            let header = h_flex().w_full().h(px(32.)).flex_shrink_0().gap_2p5().items_center().px_2p5().text_xs().font_bold().text_color(muted)
                .bg(cx.theme().muted).border_b_1().border_color(divider)
                .child(div().flex_1().min_w_0().child(t.tools_column_package))
                .when(!compact_pkgs, |row| row.child(div().w(version_w).flex_shrink_0().child(t.tools_column_version)))
                .child(div().w(btn_w).flex_shrink_0());
            content = content.child(
                surface_card(cx).flex_1().min_h_0().w_full()
                    .child(header)
                    .child(
                        div().relative().flex_1().min_h_0().w_full()
                            .child(list)
                            .vertical_scrollbar(&self.package_list_scroll),
                    ),
            );
        }

        content.into_any_element()
    }

    fn confirm_install(&mut self, app: crate::packages::Software, window: &mut Window, cx: &mut Context<Self>) {
        let description = if let Some(inventory) = &self.terminal().inventory {
            i18n::install_desc_with_candidates(self.lang, &inventory.manager, app.candidates(&inventory.manager))
        } else {
            self.t().tools_install_desc_fallback.into()
        };
        self.confirm_maintenance(
            i18n::install_title(self.lang, app.name()),
            description,
            self.t().tools_install_ok,
            false,
            crate::packages::Maintenance::Install(app),
            window, cx,
        );
    }

    fn confirm_uninstall(&mut self, package: String, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_maintenance(
            i18n::uninstall_title(self.lang, &package),
            self.t().tools_uninstall_desc,
            self.t().tools_uninstall_ok,
            true,
            crate::packages::Maintenance::Remove(package),
            window, cx,
        );
    }

    /// The Nginx card's Domains section: counts, search, Setup button, and a
    /// virtualized table capped at `MAX_ROWS` high, so hundreds of domains
    /// scroll inside the card instead of stretching the page.
    fn render_nginx_sites(&self, sites: &[crate::packages::NginxSite], can_manage: bool, cx: &mut Context<Self>) -> AnyElement {
        const ROW: f32 = 40.;
        const MAX_ROWS: usize = 8;
        const SEARCH_FROM: usize = 6;
        let t = self.t();
        let theme = cx.theme();
        let (muted, border, green, yellow, chip_bg, radius) =
            (theme.muted_foreground, theme.border, theme.green, theme.yellow, theme.muted, theme.radius);
        let secure = sites.iter().filter(|site| site.https).count();
        // A hidden search box must not keep filtering.
        let searchable = sites.len() >= SEARCH_FROM;
        let needle = if searchable { self.nginx_site_search.read(cx).value().trim().to_lowercase() } else { String::new() };
        let rows: Vec<crate::packages::NginxSite> = sites.iter()
            .filter(|site| needle.is_empty() || [&site.names, &site.targets, &site.file].iter().any(|field| field.to_lowercase().contains(&needle)))
            .cloned().collect();

        let dot = |color: Hsla, text: String| h_flex().gap_1p5().items_center()
            .child(div().size(px(6.)).rounded(px(3.)).bg(color))
            .child(text);
        let header = h_flex().gap_3().items_center()
            .child(h_flex().gap_2().items_center()
                .child(div().text_sm().font_semibold().child(t.nginx_sites_heading))
                .child(div().px_1p5().rounded(radius).bg(chip_bg).text_xs().text_color(muted).child(sites.len().to_string())))
            .child(h_flex().gap_3().text_xs().text_color(muted)
                .child(dot(green, format!("{secure} HTTPS")))
                .child(dot(yellow, format!("{} HTTP", sites.len() - secure))))
            .child(div().flex_1())
            .when(searchable, |header| header.child(
                div().w(px(240.)).child(Input::new(&self.nginx_site_search).small().cleanable(true)
                    .prefix(Icon::new(Lucide::Search).small().text_color(muted))),
            ))
            .child(Button::new("nginx-setup-site").small().primary().icon(Lucide::ShieldCheck).label(t.nginx_setup_button).disabled(!can_manage)
                .on_click(cx.listener(|this, _, window, cx| this.open_nginx_site_dialog(window, cx))));

        let mut section = v_flex().gap_2().mt_1().pt_3().border_t_1().border_color(border).child(header);
        if rows.is_empty() {
            let text = if sites.is_empty() { t.nginx_sites_empty } else { t.nginx_sites_no_match };
            return section.child(
                h_flex().p_4().justify_center().rounded(radius).border_1().border_color(border)
                    .child(icon_note(Lucide::Globe, muted, text)),
            ).into_any_element();
        }

        let count = rows.len();
        let rows = std::rc::Rc::new(rows);
        let no_proxy = t.nginx_sites_no_proxy;
        let hover = cx.theme().sidebar_accent;
        let list = uniform_list("nginx-sites", count, move |range, _, _| {
            range.filter_map(|ix| rows.get(ix).map(|site| (ix, site.clone()))).map(|(ix, site)| {
                let (lock, color) = if site.https { (Lucide::Lock, green) } else { (Lucide::LockOpen, yellow) };
                let mut names = site.names.split_whitespace();
                let primary = names.next().unwrap_or_default().to_owned();
                let extra = names.count();
                let mut targets = site.targets.split_whitespace();
                let target = match (targets.next(), targets.count()) {
                    (None, _) => no_proxy.to_owned(),
                    (Some(first), 0) => proxy_short(first).to_owned(),
                    (Some(first), more) => format!("{} +{more}", proxy_short(first)),
                };
                let file = site.file.rsplit('/').next().unwrap_or(&site.file).to_owned();
                let chip = |text: String| div().flex_none().px_1p5().rounded(radius).bg(chip_bg).text_xs().text_color(muted).child(text);
                h_flex().w_full().h(px(ROW)).px_3().gap_3().items_center()
                    .when(ix > 0, |row| row.border_t_1().border_color(border))
                    .hover(move |style| style.bg(hover))
                    .child(Icon::new(lock).small().text_color(color).flex_shrink_0())
                    .child(h_flex().flex_1().min_w_0().gap_2().items_center()
                        .child(div().min_w_0().truncate().text_sm().child(primary))
                        .when(extra > 0, |name| name.child(chip(format!("+{extra}"))))
                        .when(site.managed, |name| name.child(chip("Awan".into()))))
                    // h_flex: the pill hugs its text, aligned in a fixed column.
                    .child(h_flex().w(px(200.)).flex_shrink_0().child(
                        div().min_w_0().px_2().py_0p5().rounded(radius).bg(chip_bg)
                            .font_family("monospace").text_xs().truncate().child(target),
                    ))
                    .child(div().w(px(160.)).flex_shrink_0().text_xs().text_color(muted).truncate().child(file))
            }).collect::<Vec<_>>()
        })
        .size_full()
        .track_scroll(&self.nginx_site_scroll);
        section = section.child(
            div().w_full().rounded(radius).border_1().border_color(border).overflow_hidden().child(
                div().relative().w_full().h(px(ROW * count.min(MAX_ROWS) as f32))
                    .child(list)
                    .vertical_scrollbar(&self.nginx_site_scroll),
            ),
        );
        section.into_any_element()
    }

    /// Nginx reverse proxy + Let's Encrypt for an app already listening on
    /// this server. The dialog doubles as the confirmation: it names the
    /// target host and what will (and will not) change.
    fn open_nginx_site_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let domain = self.nginx_domain.clone();
        let port = self.nginx_port.clone();
        let email = self.nginx_email.clone();
        // Not listed in full (it can be hundreds long): checked against what
        // is typed, so only a domain or port already in use is called out.
        let sites = self.terminal().inventory.as_ref().map(|inventory| inventory.nginx_sites.clone()).unwrap_or_default();
        let t = self.t();
        let lang = self.lang;
        let entity = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let https = entity.read(cx).nginx_https;
            let theme = cx.theme();
            let (muted, yellow, chip_bg, radius) = (theme.muted_foreground, theme.yellow, theme.muted, theme.radius);
            let typed_domain = domain.read(cx).value().trim().trim_end_matches('.').to_ascii_lowercase();
            let domain_taken = (!typed_domain.is_empty()).then(|| sites.iter()
                .find(|site| site.names.split_whitespace().any(|name| name == typed_domain))).flatten();
            let typed_port = port.read(cx).value().trim().parse::<u16>().ok();
            let port_taken = typed_port.and_then(|typed| sites.iter().find(|site| {
                site.targets.split_whitespace().any(|target| proxy_port(target) == Some(typed))
                    && !site.names.split_whitespace().any(|name| name == typed_domain)
            }).map(|site| (typed, site)));
            let entity_for_checkbox = entity.clone();
            let entity_for_submit = entity.clone();
            dialog
                .title(t.nginx_setup_title)
                .child(
                    v_flex().gap_3()
                        .child(
                            h_flex().gap_2().items_center().px_3().py_2().rounded(radius).bg(chip_bg).text_xs()
                                .child(Icon::new(Lucide::Server).small().text_color(muted))
                                .child(div().text_color(muted).child(t.nginx_setup_target))
                                .child(div().font_semibold().child(host.name.clone()))
                                .child(div().flex_1().min_w_0().truncate().text_right().font_family("monospace").text_color(muted)
                                    .child(format!("{}@{}:{}", host.user, host.address, host.port))),
                        )
                        .child(
                            Form::new()
                                .child(Field::new().label(t.nginx_field_domain).child(Input::new(&domain)))
                                .child(Field::new().label(t.nginx_field_port).child(Input::new(&port)))
                                .child(Field::new().label(t.nginx_field_email).child(Input::new(&email)))
                                .child(Field::new().child(
                                    Checkbox::new("nginx-https").label(t.nginx_https_checkbox).checked(https)
                                        .on_change(move |value: &bool, _, cx| {
                                            let value = *value;
                                            entity_for_checkbox.update(cx, |this, cx| { this.nginx_https = value; cx.notify(); });
                                        }),
                                )),
                        )
                        .children(domain_taken.map(|site| icon_note(Lucide::CircleAlert, yellow, i18n::nginx_domain_taken(lang, &typed_domain, &site.file))))
                        .children(port_taken.map(|(typed, site)| icon_note(Lucide::CircleAlert, yellow,
                            i18n::nginx_port_taken(lang, typed, site.names.split_whitespace().next().unwrap_or_default()))))
                        .child(icon_note(Lucide::Info, muted, t.nginx_setup_note)),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("nginx-setup-cancel").label(t.add_host_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("nginx-setup-submit").primary().icon(Lucide::ShieldCheck).label(t.nginx_setup_submit).on_click(
                                move |_, window, cx| {
                                    entity_for_submit.update(cx, |this, cx| this.submit_nginx_site(window, cx));
                                },
                            ),
                        )),
                )
        });
    }

    fn submit_nginx_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let action = crate::packages::Maintenance::NginxSite {
            domain: self.nginx_domain.read(cx).value().trim().trim_end_matches('.').to_ascii_lowercase(),
            port: self.nginx_port.read(cx).value().trim().parse().unwrap_or(0),
            email: self.nginx_email.read(cx).value().trim().to_string(),
            https: self.nginx_https,
        };
        if let Err(error) = action.command() {
            window.push_notification(error.to_string(), cx);
            return;
        }
        if self.terminal_mut().start_maintenance(action) {
            // Progress streams into the terminal panel, which starts closed.
            self.terminal_footer_open = true;
        } else {
            window.push_notification(self.t().nginx_setup_busy, cx);
        }
        cx.notify();
    }

    fn editor_host_string(&self) -> Option<String> {
        self.active_host().map(|host| format!("{}@[{}]:{}", host.user, host.address, host.port))
    }

    /// Routes a finished file operation to the explorer (directory listing)
    /// or the editor (read/save), based on which one is waiting - mirrors
    /// the old `Editor::finish`.
    fn handle_file_result(&mut self, result: Result<crate::remote_file::Reply, String>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::remote_file::Reply;
        let was_browsing = self.explorer_browsing;
        let was_saving = self.editor_saving;
        self.explorer_browsing = false;
        self.editor_saving = false;
        match result {
            Ok(Reply::Directory(directory)) => {
                self.explorer_error = None;
                if self.explorer_pending.take().as_deref() == Some("~") {
                    self.explorer_expanded.remove("~");
                    self.explorer_expanded.insert(directory.path.clone());
                    self.explorer_root = directory.path.clone();
                }
                self.explorer_nodes.insert(directory.path.clone(), directory);
                self.continue_tree_fetch(window, cx);
            }
            Ok(Reply::Read { path, revision, text }) => {
                let language = language_for_path(&path);
                self.editor_path = path.clone();
                self.editor_path_input.update(cx, |state, cx| state.set_value(path.clone(), window, cx));
                self.editor_host = self.editor_pending_host.clone();
                let is_four_space_lang = path.ends_with(".rs")
                    || path.ends_with(".go")
                    || path.ends_with(".py")
                    || path.ends_with(".c")
                    || path.ends_with(".cpp")
                    || path.ends_with(".h")
                    || path.ends_with(".java");
                let tab_replacement = if is_four_space_lang { "    " } else { "  " };
                let display_text = if text.contains('\t') {
                    text.replace('\t', tab_replacement)
                } else {
                    text
                };
                let indent_size = detect_indent_size(&display_text, if is_four_space_lang { 4 } else { 2 });
                self.editor_original = display_text.clone();
                self.editor_text.update(cx, |state, cx| {
                    state.set_value(display_text, window, cx);
                    state.set_highlighter(language, cx);
                    state.set_indent_guides(true, window, cx);
                    state.set_tab_size(gpui_kit::component::input::TabSize { tab_size: indent_size, hard_tabs: false }, cx);
                });
                self.editor_revision = Some(revision);
                self.editor_message = Some(self.t().editor_opened_success.into());
                self.editor_failed = false;
            }
            Ok(Reply::Saved { revision }) => {
                self.editor_original = self.editor_text.read(cx).value().to_string();
                self.editor_revision = Some(revision);
                self.editor_message = Some(self.t().editor_saved_success.into());
                self.editor_failed = false;
            }
            Err(error) => {
                if was_browsing {
                    if let Some(path) = self.explorer_pending.take() {
                        self.explorer_expanded.remove(&path);
                        // Else `continue_tree_fetch` would retry it forever.
                        if let Some(picker) = self.move_picker.as_mut() { picker.expanded.remove(&path); }
                    }
                    self.explorer_error = Some(error);
                    self.continue_tree_fetch(window, cx);
                } else {
                    if was_saving { self.editor_revision = None; }
                    self.editor_message = Some(error);
                    self.editor_failed = true;
                }
            }
        }
        cx.notify();
    }

    /// Sends a `Request::List` for one tree node. Only one file operation
    /// can be in flight at a time (shared SSH exec channel with the editor
    /// read/save flow), so callers that need several nodes refreshed queue
    /// through [`Self::continue_tree_fetch`] instead of firing in parallel.
    fn fetch_tree_node(&mut self, path: String, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal().connected || self.terminal().file_busy { return; }
        let show_hidden = self.explorer_show_hidden;
        match self.terminal_mut().request_file(crate::remote_file::Request::List { path: path.clone(), query, show_hidden }) {
            Ok(()) => { self.explorer_error = None; self.explorer_browsing = true; self.explorer_pending = Some(path); }
            Err(error) => self.explorer_error = Some(error),
        }
        let _ = window;
        cx.notify();
    }

    /// After a listing finishes, fetches the next expanded-but-uncached
    /// branch (if any and the channel is free), so toggling "tampilkan file
    /// tersembunyi" or Refresh fills back in already-expanded branches
    /// one at a time instead of leaving them stuck on "Memuat...".
    fn continue_tree_fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal().connected || self.terminal().file_busy { return; }
        // Folders opened in the Move picker load the same way, so one that
        // was opened while the channel was busy still fills in.
        let picker = self.move_picker.iter().flat_map(|picker| picker.expanded.iter());
        if let Some(path) = self.explorer_expanded.iter().chain(picker).find(|p| !self.explorer_nodes.contains_key(p.as_str())).cloned() {
            self.fetch_tree_node(path, String::new(), window, cx);
        }
    }

    fn toggle_tree_node(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer_expanded.remove(&path) {
            cx.notify();
            return;
        }
        self.explorer_expanded.insert(path.clone());
        if self.explorer_nodes.contains_key(&path) {
            cx.notify();
        } else {
            self.fetch_tree_node(path, String::new(), window, cx);
        }
    }

    /// Clears the whole cache and re-fetches the root with the current
    /// search query; branches the user had expanded before refill lazily
    /// afterwards via `continue_tree_fetch`.
    fn refresh_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal().connected || self.terminal().file_busy { return; }
        self.explorer_nodes.clear();
        let query = self.explorer_query.read(cx).value().to_string();
        let root = if self.explorer_root.is_empty() { "~".to_string() } else { self.explorer_root.clone() };
        self.explorer_expanded.insert(root.clone());
        self.fetch_tree_node(root, query, window, cx);
    }

    fn open_remote_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(host) = self.editor_host_string() else { return; };
        match self.terminal_mut().request_file(crate::remote_file::Request::Read { path }) {
            Ok(()) => {
                self.editor_pending_host = host;
                self.editor_saving = false;
                self.explorer_browsing = false;
                self.editor_message = None;
                self.narrow_pane_open = false;
            }
            Err(error) => { self.editor_message = Some(error); self.editor_failed = true; }
        }
        cx.notify();
    }

    fn select_remote_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal().file_busy { return; }
        let dirty = self.editor_text.read(cx).value().to_string() != self.editor_original;
        if !dirty {
            self.open_remote_file(path, cx);
            return;
        }
        let entity = cx.entity();
        let lang = self.lang;
        let t = self.t();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let path = path.clone();
            alert
                .title(t.editor_discard_draft_title)
                .description(i18n::discard_draft_desc(lang, &path))
                .confirm()
                .ok_text(t.editor_discard_draft_ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.open_remote_file(path.clone(), cx));
                    true
                })
        });
    }

    fn save_draft(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.editor_revision.clone() else { return; };
        let text = self.editor_text.read(cx).value().to_string();
        let request = crate::remote_file::Request::Save { path: self.editor_path.clone(), revision, text };
        match self.terminal_mut().request_file(request) {
            Ok(()) => { self.editor_saving = true; self.editor_message = None; }
            Err(error) => { self.editor_message = Some(error); self.editor_failed = true; }
        }
        cx.notify();
    }

    /// Folder the Explorer toolbar acts on: the selected folder, the selected
    /// file's folder, or the tree root when nothing is selected.
    fn explorer_target_dir(&self) -> String {
        match &self.explorer_selected {
            Some((path, true)) => path.clone(),
            Some((path, false)) => match path.rsplit_once('/') {
                Some(("", _)) => "/".into(),
                Some((parent, _)) => parent.into(),
                None => path.clone(),
            },
            None if self.explorer_root.is_empty() => "~".into(),
            None => self.explorer_root.clone(),
        }
    }

    fn set_fs_info(&mut self, text: impl Into<String>) {
        self.fs_message = Some(text.into());
        self.fs_message_error = false;
    }

    fn set_fs_error(&mut self, text: impl Into<String>) {
        self.fs_message = Some(text.into());
        self.fs_message_error = true;
    }

    /// Routes a finished file-manager operation (or one step of an Import
    /// batch) back into the Explorer. An Import batch only refreshes the
    /// tree once, when the whole batch finishes - not per item - both to
    /// avoid dozens of redundant listings for one multi-file import and so
    /// the tree does not visibly flicker/reset while it is still running.
    fn handle_fs_result(&mut self, result: Result<crate::remote_fs::Reply, String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.import_total > 0 {
            if result.is_err() { self.import_failed += 1; }
            if self.import_queue.is_empty() {
                let done = self.import_total.saturating_sub(self.import_failed);
                let summary = i18n::import_summary(self.lang, done, self.import_failed);
                if self.import_failed > 0 { self.set_fs_error(summary); } else { self.set_fs_info(summary); }
                self.import_total = 0;
                self.import_failed = 0;
                // Expand the import's destination and every newly created
                // top-level folder so the result is immediately visible
                // instead of sitting collapsed in a long listing.
                for path in self.import_reveal.drain(..) {
                    self.explorer_expanded.insert(path);
                }
                self.refresh_tree(window, cx);
            } else {
                self.advance_import_queue(cx);
            }
            return;
        }
        if let Ok(crate::remote_fs::Reply::Stat(info)) = &result {
            if let Some(ui) = self.file_info_ui.as_mut() {
                if ui.path == info.path {
                    ui.loading = false;
                    ui.info = Some(info.clone());
                    cx.notify();
                }
            }
            return;
        }
        // A selected path that was just deleted/renamed (or sits inside one)
        // no longer exists; drop it so the toolbar doesn't target it.
        if let Ok(crate::remote_fs::Reply::Deleted { path } | crate::remote_fs::Reply::Renamed { from: path, .. }) = &result {
            let inside = format!("{}/", path.trim_end_matches('/'));
            if self.explorer_selected.as_ref().is_some_and(|(selected, _)| selected == path || selected.starts_with(&inside)) {
                self.explorer_selected = None;
            }
        }
        match result {
            Ok(reply) => {
                self.fs_last_delete = None;
                self.set_fs_info(i18n::fs_success_message(self.lang, &reply));
            }
            Err(error) => {
                if let Some(ui) = self.file_info_ui.as_mut() {
                    if ui.loading {
                        ui.loading = false;
                        ui.error = Some(error.clone());
                        cx.notify();
                        return;
                    }
                }
                if let Some(pos) = error.find("PERMISSION_DENIED\t") {
                    let payload = &error[pos + "PERMISSION_DENIED\t".len()..];
                    let parts: Vec<&str> = payload.trim().split('\t').collect();
                    if parts.len() >= 4 {
                        let owner = parts[0].to_string();
                        let user = parts[1].to_string();
                        let path = parts[2].to_string();
                        let is_dir = parts[3] == "1";
                        self.prompt_sudo_delete(path, is_dir, owner, user, window, cx);
                        return;
                    }
                }
                if error.contains("password is required") || error.contains("terminal is required") {
                    if let Some((path, _)) = self.fs_last_delete.take() {
                        self.prompt_terminal_sudo_delete(path, window, cx);
                        return;
                    }
                }
                self.set_fs_error(error);
            }
        }
        self.refresh_tree(window, cx);
    }

    /// Sends the next queued Import step (a remote `mkdir` or one local
    /// file's bytes), one at a time - the fs channel only runs a single
    /// operation at once. A local file that fails to read is skipped
    /// (tallied in `import_failed`) rather than aborting the whole batch;
    /// a request that fails to even start (disconnected, queue full) aborts
    /// the remaining queue with a visible error instead of silently dropping it.
    fn advance_import_queue(&mut self, cx: &mut Context<Self>) {
        while !self.import_queue.is_empty() && !self.terminal().fs_busy {
            let task = self.import_queue.remove(0);
            let request = match task {
                ImportTask::EnsureDir(path) => crate::remote_fs::Request::CreateFolder { path },
                ImportTask::UploadFile { remote, local } => match std::fs::read(&local) {
                    Ok(data) => crate::remote_fs::Request::Upload { path: remote, data },
                    Err(_) => { self.import_failed += 1; continue; }
                },
            };
            match self.terminal_mut().request_fs(request) {
                Ok(()) => { cx.notify(); return; }
                Err(error) => {
                    self.import_queue.clear();
                    self.import_total = 0;
                    self.import_failed = 0;
                    self.import_reveal.clear();
                    self.set_fs_error(error);
                    break;
                }
            }
        }
        cx.notify();
    }

    /// Opens the native OS file/folder picker and, once the user confirms a
    /// selection, hands the chosen local path(s) to [`Self::begin_import`].
    fn start_import(&mut self, parent: String, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.terminal().connected || self.terminal().fs_busy || !self.import_queue.is_empty() { return; }
        let options = gpui_kit::PathPromptOptions {
            files: !folder, directories: folder, multiple: !folder, prompt: None,
        };
        let receiver = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return; };
            let _ = this.update_in(cx, |app, window, cx| app.begin_import(parent, folder, paths, window, cx));
        }).detach();
    }

    /// Builds the Import queue: for a folder, walks it recursively (local
    /// metadata only - file bytes are read lazily, one at a time, by
    /// `advance_import_queue`) so a large tree never holds more than one
    /// file's content in memory at once. Unreadable local entries are
    /// skipped (counted, not silently dropped) rather than aborting.
    fn begin_import(&mut self, parent: String, folder: bool, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        const MAX_IMPORT_ENTRIES: usize = 2000;
        let mut queue = Vec::new();
        let mut skipped = 0usize;
        // Expanded once the batch finishes so the import's own result is
        // immediately visible instead of sitting collapsed in a long listing.
        let mut reveal = vec![parent.clone()];
        if folder {
            for root in paths {
                let Some(root_name) = root.file_name().and_then(|n| n.to_str()) else { skipped += 1; continue; };
                let remote_root = child_path(&parent, root_name);
                reveal.push(remote_root.clone());
                queue.push(ImportTask::EnsureDir(remote_root.clone()));
                let mut stack = vec![(root.clone(), remote_root)];
                while let Some((local_dir, remote_dir)) = stack.pop() {
                    if queue.len() >= MAX_IMPORT_ENTRIES { break; }
                    let Ok(entries) = std::fs::read_dir(&local_dir) else { skipped += 1; continue; };
                    for entry in entries.flatten() {
                        if queue.len() >= MAX_IMPORT_ENTRIES { break; }
                        let Ok(file_type) = entry.file_type() else { skipped += 1; continue; };
                        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { skipped += 1; continue; };
                        let remote_path = child_path(&remote_dir, &name);
                        if file_type.is_dir() {
                            queue.push(ImportTask::EnsureDir(remote_path.clone()));
                            stack.push((entry.path(), remote_path));
                        } else if file_type.is_file() {
                            queue.push(ImportTask::UploadFile { remote: remote_path, local: entry.path() });
                        } else {
                            skipped += 1;
                        }
                    }
                }
            }
        } else {
            for path in paths {
                if queue.len() >= MAX_IMPORT_ENTRIES { skipped += 1; continue; }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else { skipped += 1; continue; };
                queue.push(ImportTask::UploadFile { remote: child_path(&parent, name), local: path });
            }
        }
        if queue.is_empty() {
            let t = self.t();
            self.set_fs_info(if skipped > 0 { t.fs_import_nothing } else { t.fs_import_cancelled });
            cx.notify();
            return;
        }
        self.import_total = queue.len();
        self.import_failed = 0;
        self.import_queue = queue;
        self.import_reveal = reveal;
        self.set_fs_info(i18n::import_started(self.lang, self.import_total, skipped));
        self.advance_import_queue(cx);
        let _ = window;
    }

    fn copy_entry(&mut self, path: String, is_dir: bool, cx: &mut Context<Self>) {
        self.fs_clipboard = Some(FsClipboardEntry { path, is_dir });
        cx.notify();
    }

    /// Copies the clipboard entry into `parent`, auto-renaming to "name
    /// (copy)", "name (copy 2)", ... if that exact name is already cached
    /// for the destination folder (the common case: paste into the same
    /// folder as the original). The server still refuses an existing
    /// destination either way if the cache is stale.
    fn paste_into(&mut self, parent: String, cx: &mut Context<Self>) {
        let Some(entry) = &self.fs_clipboard else { return; };
        let name = entry.path.rsplit('/').next().unwrap_or(&entry.path).to_string();
        let is_dir = entry.is_dir;
        let from = entry.path.clone();
        let mut destination = child_path(&parent, &name);
        if let Some(existing) = self.explorer_nodes.get(&parent) {
            let taken: std::collections::HashSet<&str> = existing.entries.iter().map(|e| e.name.as_str()).collect();
            if taken.contains(name.as_str()) {
                let (stem, ext) = if is_dir { (name.as_str(), "") } else {
                    name.rsplit_once('.').unwrap_or((name.as_str(), ""))
                };
                let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
                let mut candidate_name = format!("{stem} (copy){ext}");
                let mut attempt = 2;
                while taken.contains(candidate_name.as_str()) {
                    candidate_name = format!("{stem} (copy {attempt}){ext}");
                    attempt += 1;
                }
                destination = child_path(&parent, &candidate_name);
            }
        }
        let request = crate::remote_fs::Request::Copy { from, to: destination, recursive: is_dir };
        match self.terminal_mut().request_fs(request) {
            Ok(()) => self.fs_message = None,
            Err(error) => self.set_fs_error(error),
        }
        cx.notify();
    }

    fn confirm_delete_entry(&mut self, path: String, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let path = path.clone();
            alert
                .title(t.fs_delete_title)
                .description(i18n::fs_delete_desc(lang, &path, is_dir))
                .confirm()
                .ok_text(t.fs_delete_ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        this.fs_last_delete = Some((path.clone(), is_dir));
                        let request = crate::remote_fs::Request::Delete { path: path.clone(), recursive: is_dir, sudo: false };
                        match this.terminal_mut().request_fs(request) {
                            Ok(()) => this.fs_message = None,
                            Err(error) => this.set_fs_error(error),
                        }
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn prompt_sudo_delete(&mut self, path: String, is_dir: bool, owner: String, user: String, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        self.fs_last_delete = Some((path.clone(), is_dir));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let path = path.clone();
            alert
                .title(t.fs_delete_sudo_title)
                .description(i18n::fs_delete_sudo_desc(lang, &path, &owner, &user, is_dir))
                .confirm()
                .ok_text(t.fs_delete_sudo_ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        let request = crate::remote_fs::Request::Delete { path: path.clone(), recursive: is_dir, sudo: true };
                        match this.terminal_mut().request_fs(request) {
                            Ok(()) => this.fs_message = None,
                            Err(error) => this.set_fs_error(error),
                        }
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn prompt_terminal_sudo_delete(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let path = path.clone();
            alert
                .title(t.fs_delete_sudo_terminal_title)
                .description(i18n::fs_delete_sudo_terminal_desc(lang, &path))
                .confirm()
                .ok_text(t.fs_delete_sudo_terminal_ok)
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| {
                        this.run_in_terminal(format!("sudo rm -rf -- {}", shell_quote(&path)), window, cx);
                    });
                    true
                })
        });
    }

    fn open_new_file_dialog(&mut self, parent: String, window: &mut Window, cx: &mut Context<Self>) {
        self.fs_pending = Some(FsPending::NewFile { parent: parent.clone() });
        let value = String::new();
        self.fs_name_input.update(cx, |state, cx| state.set_value(value, window, cx));
        let t = self.t();
        self.open_fs_name_dialog(t.fs_new_file_title, t.fs_new_file_label, t.fs_new_file_submit, Some(parent), window, cx);
    }

    fn open_new_folder_dialog(&mut self, parent: String, window: &mut Window, cx: &mut Context<Self>) {
        self.fs_pending = Some(FsPending::NewFolder { parent: parent.clone() });
        let value = String::new();
        self.fs_name_input.update(cx, |state, cx| state.set_value(value, window, cx));
        let t = self.t();
        self.open_fs_name_dialog(t.fs_new_folder_title, t.fs_new_folder_label, t.fs_new_folder_submit, Some(parent), window, cx);
    }

    fn open_rename_dialog(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        self.fs_pending = Some(FsPending::Rename { from: path });
        self.fs_name_input.update(cx, |state, cx| state.set_value(name, window, cx));
        let t = self.t();
        self.open_fs_name_dialog(t.fs_rename_title, t.fs_rename_label, t.fs_rename_submit, None, window, cx);
    }

    /// Move opens a folder picker over the Explorer's own cached tree: click
    /// the destination folder, then Move. Typing a path stays available
    /// ("Type a path") for places outside the tree, e.g. /var/www.
    fn open_move_dialog(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let root = if self.explorer_root.is_empty() { "~".to_string() } else { self.explorer_root.clone() };
        let parent = parent_dir(&path);
        // Opens down to the item's current folder (where already listed).
        let mut expanded = std::collections::HashSet::from([root.clone()]);
        let mut folder = parent.clone();
        while folder.len() > root.len() && folder.starts_with(&root) {
            if self.explorer_nodes.contains_key(&folder) { expanded.insert(folder.clone()); }
            folder = parent_dir(&folder);
        }
        self.move_picker = Some(MovePicker { from: path, dest: parent, expanded });
        let entity = cx.entity();
        let t = self.t();
        window.open_dialog(cx, move |dialog, _, cx| {
            let app = entity.read(cx);
            let Some(picker) = app.move_picker.as_ref() else { return dialog.title(t.fs_move_title); };
            let theme = cx.theme();
            let (muted, radius, active, hover) = (theme.muted_foreground, theme.radius, theme.list_active, theme.sidebar_accent);
            let name = picker.from.rsplit('/').next().unwrap_or(&picker.from).to_string();
            let current = parent_dir(&picker.from);
            let target = child_path(&picker.dest, &name);
            let unchanged = target == picker.from;
            let mut list = v_flex().gap_0p5();
            for row in app.move_picker_rows() {
                list = list.child(match row {
                    MoveRow::Folder { path, name, depth, expanded } => {
                        let selected = picker.dest == path;
                        let indent = px(4. + depth as f32 * 16.);
                        let select_entity = entity.clone();
                        let toggle_entity = entity.clone();
                        let select_path = path.clone();
                        let toggle_path = path.clone();
                        h_flex().id(SharedString::from(format!("move-{path}"))).w_full().gap_1().items_center().pl(indent).pr_2().py_0p5()
                            .rounded(radius).cursor_pointer()
                            .when(selected, |row| row.bg(active))
                            .when(!selected, |row| row.hover(move |style| style.bg(hover)))
                            .on_click(move |_, window, cx| {
                                select_entity.update(cx, |this, cx| this.move_picker_select(select_path.clone(), window, cx));
                            })
                            .child(
                                div().id(SharedString::from(format!("move-chevron-{path}"))).flex_shrink_0()
                                    .child(Icon::new(if expanded { Lucide::ChevronDown } else { Lucide::ChevronRight }).small().text_color(muted))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        toggle_entity.update(cx, |this, cx| this.move_picker_toggle(toggle_path.clone(), window, cx));
                                    }),
                            )
                            .child(Icon::new(if expanded { Lucide::FolderOpen } else { Lucide::Folder }).small().text_color(cx.theme().blue).flex_shrink_0())
                            .child(div().flex_1().min_w_0().text_sm().truncate().child(name))
                            .when(path == current, |row| row.child(div().flex_shrink_0().text_xs().text_color(muted).child(t.fs_move_current)))
                            .into_any_element()
                    }
                    MoveRow::Note { depth, loading } => div().pl(px(28. + depth as f32 * 16.)).text_xs().text_color(muted)
                        .child(if loading { t.fs_move_loading } else { t.fs_move_no_folders })
                        .into_any_element(),
                });
            }
            let submit_entity = entity.clone();
            let manual_entity = entity.clone();
            let manual_from = picker.from.clone();
            dialog
                .title(i18n::fs_move_picker_title(app.lang, &name))
                .w(px(460.))
                .child(
                    v_flex().gap_2()
                        .child(div().text_xs().text_color(muted).child(t.fs_move_pick_hint))
                        .child(div().h(px(280.)).w_full().p_1().rounded(radius).border_1().border_color(theme.border).overflow_y_scrollbar().child(list))
                        .child(icon_note(Lucide::FolderInput, if unchanged { muted } else { theme.foreground }, format!("{} {target}", t.fs_move_target)))
                        .child(h_flex().child(Button::new("move-manual").small().ghost().icon(Lucide::TextCursorInput).label(t.fs_move_type_path)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                manual_entity.update(cx, |this, cx| this.open_move_path_dialog(manual_from.clone(), window, cx));
                            }))),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("move-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("move-submit").primary().icon(Lucide::FolderInput).label(t.fs_move_submit).disabled(unchanged)
                                .on_click(move |_, window, cx| {
                                    submit_entity.update(cx, |this, cx| this.submit_move_picker(cx));
                                    window.close_dialog(cx);
                                }),
                        )),
                )
        });
    }

    /// Permissions as a clickable Owner/Group/Others × Read/Write/Execute
    /// grid with presets, so nobody has to know octal to use it.
    fn open_chmod_dialog(&mut self, path: String, is_dir: bool, mode: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.chmod_ui = Some(ChmodUi { path, is_dir, original: mode, mode, recursive: false });
        let entity = cx.entity();
        let t = self.t();
        window.open_dialog(cx, move |dialog, _, cx| {
            let app = entity.read(cx);
            let Some(ui) = app.chmod_ui.as_ref() else { return dialog.title(t.fs_chmod_title); };
            let theme = cx.theme();
            let (muted, radius, border) = (theme.muted_foreground, theme.radius, theme.border);
            let name = ui.path.rsplit('/').next().unwrap_or(&ui.path).to_string();
            let mode = ui.mode;

            let mut grid = v_flex().w_full().rounded(radius).border_1().border_color(border).overflow_hidden()
                .child(
                    h_flex().w_full().px_3().py_1p5().gap_2().bg(theme.muted).text_xs().font_bold().text_color(muted)
                        .child(div().flex_1())
                        .children([t.fs_chmod_read, t.fs_chmod_write, t.fs_chmod_execute].map(|label| div().w(px(80.)).flex().justify_center().child(label))),
                );
            for (row, who) in [t.fs_chmod_owner, t.fs_chmod_group, t.fs_chmod_others].into_iter().enumerate() {
                let mut line = h_flex().w_full().px_3().py_1p5().gap_2().items_center().border_t_1().border_color(border)
                    .child(div().flex_1().text_sm().child(who));
                for column in 0..3 {
                    let bit = 1u32 << (8 - (row * 3 + column));
                    let entity = entity.clone();
                    line = line.child(div().w(px(80.)).flex().justify_center().child(
                        Checkbox::new(SharedString::from(format!("chmod-{row}-{column}"))).checked(mode & bit != 0)
                            .on_change(move |value: &bool, _, cx| {
                                let value = *value;
                                entity.update(cx, |this, cx| {
                                    if let Some(ui) = this.chmod_ui.as_mut() { if value { ui.mode |= bit } else { ui.mode &= !bit } }
                                    cx.notify();
                                });
                            }),
                    ));
                }
                grid = grid.child(line);
            }

            let mut presets = h_flex().flex_wrap().gap_1();
            for (preset, hint) in [(0o644, t.fs_chmod_preset_644), (0o755, t.fs_chmod_preset_755), (0o600, t.fs_chmod_preset_600), (0o700, t.fs_chmod_preset_700)] {
                let entity = entity.clone();
                presets = presets.child(
                    Button::new(SharedString::from(format!("chmod-preset-{preset:o}"))).small().label(format!("{preset:o}")).tooltip(hint)
                        .selected(mode == preset)
                        .on_click(move |_, _, cx| entity.update(cx, |this, cx| {
                            if let Some(ui) = this.chmod_ui.as_mut() { ui.mode = preset; }
                            cx.notify();
                        })),
                );
            }

            let mut body = v_flex().gap_3()
                .child(div().text_xs().font_family("monospace").text_color(muted).truncate().child(ui.path.clone()))
                .child(
                    h_flex().gap_3().items_center()
                        .child(div().text_xl().font_bold().font_family("monospace").child(format!("{mode:03o}")))
                        .child(div().text_sm().font_family("monospace").text_color(muted).child(mode_symbolic(mode)))
                        .when(mode != ui.original, |row| row.child(div().text_xs().text_color(muted).child(i18n::fs_chmod_was(app.lang, ui.original)))),
                )
                .child(grid)
                .child(h_flex().gap_2().items_center().flex_wrap().child(div().text_xs().text_color(muted).child(t.fs_chmod_presets)).child(presets));
            if ui.is_dir {
                let recursive_entity = entity.clone();
                body = body.child(
                    v_flex().gap_1()
                        .child(Checkbox::new("chmod-recursive").label(t.fs_chmod_recursive).checked(ui.recursive)
                            .on_change(move |value: &bool, _, cx| {
                                let value = *value;
                                recursive_entity.update(cx, |this, cx| {
                                    if let Some(ui) = this.chmod_ui.as_mut() { ui.recursive = value; }
                                    cx.notify();
                                });
                            }))
                        .child(div().pl_6().text_xs().text_color(muted).child(t.fs_chmod_recursive_note)),
                );
                // Without execute a folder cannot be entered, even by its owner.
                if mode & 0o100 == 0 {
                    body = body.child(notice_row(Lucide::TriangleAlert, theme.yellow, radius, t.fs_chmod_dir_no_exec));
                }
            }
            if mode & 0o002 != 0 {
                body = body.child(notice_row(Lucide::TriangleAlert, theme.yellow, radius, t.fs_chmod_world_writable));
            }

            let unchanged = mode == ui.original && !ui.recursive;
            let submit_entity = entity.clone();
            dialog
                .title(i18n::fs_chmod_dialog_title(app.lang, &name))
                .w(px(480.))
                .child(body)
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("chmod-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("chmod-apply").primary().icon(Lucide::ShieldCheck).label(t.fs_chmod_apply).disabled(unchanged)
                                .on_click(move |_, window, cx| {
                                    submit_entity.update(cx, |this, cx| this.submit_chmod(cx));
                                    window.close_dialog(cx);
                                }),
                        )),
                )
        });
    }

    fn submit_chmod(&mut self, cx: &mut Context<Self>) {
        let Some(ui) = self.chmod_ui.take() else { return; };
        let request = crate::remote_fs::Request::Chmod { path: ui.path, mode: ui.mode, recursive: ui.is_dir && ui.recursive };
        match self.terminal_mut().request_fs(request) {
            Ok(()) => self.fs_message = None,
            Err(error) => self.set_fs_error(error),
        }
        cx.notify();
    }

    fn open_info_dialog(&mut self, path: String, is_dir: bool, current_mode: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.file_info_ui = Some(FileInfoUi {
            path: path.clone(),
            is_dir,
            current_mode,
            loading: true,
            error: None,
            info: None,
        });
        if let Err(error) = self.terminal_mut().request_fs(crate::remote_fs::Request::Stat { path: path.clone() }) {
            if let Some(ui) = self.file_info_ui.as_mut() {
                ui.loading = false;
                ui.error = Some(error);
            }
        }
        let entity = cx.entity();
        let t = self.t();
        window.open_dialog(cx, move |dialog, _, cx| {
            let app = entity.read(cx);
            let Some(ui) = app.file_info_ui.as_ref() else {
                return dialog.title(t.fs_info_title);
            };
            let theme = cx.theme();
            let (muted, radius, border) = (theme.muted_foreground, theme.radius, theme.border);
            let name = ui.path.rsplit('/').next().unwrap_or(&ui.path).to_string();
            let is_dir = ui.is_dir;
            let current_mode = ui.current_mode;
            let path_for_chmod = ui.path.clone();
            let path_for_terminal = ui.path.clone();

            let title = if is_dir { t.fs_info_folder_title } else { t.fs_info_file_title };

            let content: AnyElement = if let Some(error) = &ui.error {
                notice_row(Lucide::TriangleAlert, theme.red, radius, error.clone()).into_any_element()
            } else if let Some(info) = &ui.info {
                let ext = info.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
                let (type_icon, type_color) = if is_dir {
                    (Lucide::Folder, theme.blue)
                } else if info.kind == "Symbolic Link" {
                    (Lucide::FileSymlink, theme.magenta)
                } else {
                    match ext.as_deref() {
                        Some("txt" | "md" | "markdown" | "log" | "csv" | "tsv" | "rst") => (Lucide::FileText, muted),
                        Some(_) => (Lucide::FileCode, theme.cyan),
                        None => (Lucide::File, muted),
                    }
                };

                let mut body = v_flex().gap_2p5();

                // Header banner
                let header = h_flex().gap_3().items_center().p_2().rounded(radius).bg(theme.muted.opacity(0.4))
                    .child(
                        div().size(px(38.)).rounded(radius).bg(theme.background).border_1().border_color(border)
                            .flex().items_center().justify_center()
                            .child(Icon::new(type_icon).size(px(20.)).text_color(type_color))
                    )
                    .child(
                        v_flex().flex_1().min_w_0().gap_0p5()
                            .child(
                                h_flex().gap_2().items_center()
                                    .child(div().text_sm().font_bold().truncate().child(info.name.clone()))
                                    .child(Tag::secondary().small().child(info.kind.clone()))
                            )
                            .child(div().text_xs().font_family("monospace").text_color(muted).truncate().child(info.path.clone()))
                    );
                body = body.child(header);

                // Section: Umum / General
                let mut general = v_flex().w_full().gap_1().p_2().rounded(radius).border_1().border_color(border);
                general = general.child(div().text_xs().font_bold().text_color(muted).child(t.fs_info_general));
                general = general.child(info_detail_row(t.fs_info_name, info.name.clone(), false, muted));
                general = general.child(info_detail_row(t.fs_info_path, info.path.clone(), true, muted));
                general = general.child(info_detail_row(t.fs_info_kind, info.kind.clone(), false, muted));

                if is_dir {
                    if let Some(items) = &info.item_count {
                        general = general.child(info_detail_row(t.fs_info_items, format!("{items} item"), false, muted));
                    }
                }
                let size_str = format!("{} ({} byte)", format_bytes(info.size), format_thousands(info.size));
                general = general.child(info_detail_row(t.fs_info_size, size_str, false, muted));

                if info.blocks > 0 {
                    let disk_usage = format!("{} blok (~{})", info.blocks, format_bytes(info.blocks * 512));
                    general = general.child(info_detail_row(t.fs_info_blocks, disk_usage, false, muted));
                }

                if let Some(target) = &info.target {
                    let target_status = if info.target_valid { "Valid" } else { "Broken / Tidak ditemukan" };
                    general = general.child(info_detail_row(t.fs_info_target, format!("{target} ({target_status})"), true, muted));
                }
                body = body.child(general);

                // Section: Kepemilikan & Izin / Ownership & Permissions
                let mut perm = v_flex().w_full().gap_1().p_2().rounded(radius).border_1().border_color(border);
                perm = perm.child(div().text_xs().font_bold().text_color(muted).child(t.fs_info_ownership));
                perm = perm.child(info_detail_row(t.fs_info_owner, info.owner.clone(), false, muted));
                perm = perm.child(info_detail_row(t.fs_info_group, info.group.clone(), false, muted));
                perm = perm.child(info_detail_row(t.fs_info_permissions, format!("{}  ·  {}", info.mode_octal, info.permissions), true, muted));
                body = body.child(perm);

                // Section: Waktu & Tanggal / Timestamps
                let mut times = v_flex().w_full().gap_1().p_2().rounded(radius).border_1().border_color(border);
                times = times.child(div().text_xs().font_bold().text_color(muted).child(t.fs_info_timestamps));
                if info.created != "-" && !info.created.is_empty() {
                    times = times.child(info_detail_row(t.fs_info_created, info.created.clone(), false, muted));
                }
                times = times.child(info_detail_row(t.fs_info_modified, info.modified.clone(), false, muted));
                times = times.child(info_detail_row(t.fs_info_changed, info.changed.clone(), false, muted));
                times = times.child(info_detail_row(t.fs_info_accessed, info.accessed.clone(), false, muted));
                body = body.child(times);

                // Section: Detail Sistem File / Filesystem Inode
                let mut fs_info = v_flex().w_full().gap_1().p_2().rounded(radius).border_1().border_color(border);
                fs_info = fs_info.child(div().text_xs().font_bold().text_color(muted).child(t.fs_info_filesystem));
                fs_info = fs_info.child(info_detail_row(t.fs_info_inode, info.inode.to_string(), true, muted));
                fs_info = fs_info.child(info_detail_row(t.fs_info_links, info.links.to_string(), true, muted));
                fs_info = fs_info.child(info_detail_row(t.fs_info_device, info.device.to_string(), true, muted));
                body = body.child(fs_info);

                body.into_any_element()
            } else {
                v_flex().py_10().items_center().justify_center().gap_3()
                    .child(Spinner::new().color(muted))
                    .child(div().text_sm().text_color(muted).child(t.fs_info_loading))
                    .into_any_element()
            };

            let is_link = ui.info.as_ref().is_some_and(|i| i.kind == "Symbolic Link");
            let chmod_entity = entity.clone();
            let terminal_entity = entity.clone();

            dialog
                .title(format!("{title}: {name}"))
                .w(px(520.))
                .child(content)
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .children((!is_link).then(|| {
                            Button::new("info-chmod").small().outline().icon(Lucide::ShieldCheck).label(t.fs_info_open_chmod)
                                .on_click(move |_, window, cx| {
                                    chmod_entity.update(cx, |this, cx| this.open_chmod_dialog(path_for_chmod.clone(), is_dir, current_mode, window, cx));
                                })
                        }))
                        .children(is_dir.then(|| {
                            Button::new("info-terminal").small().outline().icon(Lucide::SquareTerminal).label(t.fs_menu_open_terminal)
                                .on_click(move |_, window, cx| {
                                    terminal_entity.update(cx, |this, cx| this.open_folder_in_terminal(path_for_terminal.clone(), window, cx));
                                })
                        }))
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("info-close").label(t.fs_info_close)))
                )
        });
    }

    /// Picker rows: folders only (depth-first, expanded branches inline),
    /// leaving out the item being moved so a folder can't go into itself.
    fn move_picker_rows(&self) -> Vec<MoveRow> {
        let Some(picker) = &self.move_picker else { return Vec::new(); };
        let root = if self.explorer_root.is_empty() { "~".to_string() } else { self.explorer_root.clone() };
        let mut rows = Vec::new();
        let expanded = picker.expanded.contains(&root);
        rows.push(MoveRow::Folder { path: root.clone(), name: root.clone(), depth: 0, expanded });
        if expanded { push_move_rows(&self.explorer_nodes, picker, &root, 1, &mut rows); }
        rows
    }

    /// Clicking a folder makes it the destination and opens it, so its
    /// subfolders can be picked next.
    fn move_picker_select(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.move_picker.as_mut() else { return; };
        picker.dest = path.clone();
        if picker.expanded.insert(path.clone()) && !self.explorer_nodes.contains_key(&path) {
            self.fetch_tree_node(path, String::new(), window, cx);
        }
        cx.notify();
    }

    fn move_picker_toggle(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.move_picker.as_mut() else { return; };
        if !picker.expanded.remove(&path) {
            picker.expanded.insert(path.clone());
            if !self.explorer_nodes.contains_key(&path) { self.fetch_tree_node(path, String::new(), window, cx); }
        }
        cx.notify();
    }

    fn submit_move_picker(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.move_picker.take() else { return; };
        let t = self.t();
        if picker.dest == picker.from || picker.dest.starts_with(&format!("{}/", picker.from)) {
            self.set_fs_error(t.fs_move_into_self);
            cx.notify();
            return;
        }
        let name = picker.from.rsplit('/').next().unwrap_or(&picker.from).to_string();
        let to = child_path(&picker.dest, &name);
        if to == picker.from { return; }
        match self.terminal_mut().request_fs(crate::remote_fs::Request::Rename { from: picker.from, to }) {
            Ok(()) => self.fs_message = None,
            Err(error) => self.set_fs_error(error),
        }
        cx.notify();
    }

    fn open_move_path_dialog(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.move_picker = None;
        self.fs_pending = Some(FsPending::Move { from: path.clone() });
        self.fs_name_input.update(cx, |state, cx| state.set_value(path, window, cx));
        let t = self.t();
        self.open_fs_name_dialog(t.fs_move_title, t.fs_move_label, t.fs_move_submit, None, window, cx);
    }

    /// Shared single-field dialog (New File/New Folder/Rename/Move all just
    /// need one text value) - which request submitting it builds is decided
    /// by `self.fs_pending`, set by the caller right before this opens.
    /// `location`, for New File/Folder, is shown so the user can see which
    /// folder the new entry goes into before creating it.
    fn open_fs_name_dialog(&mut self, title: &'static str, label: &'static str, submit: &'static str, location: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let input = self.fs_name_input.clone();
        let cancel_label = self.t().fs_dialog_cancel;
        let location = location.map(|path| format!("{} {path}", self.t().fs_dialog_location));
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            dialog
                .title(title)
                .children(location.clone().map(|text| {
                    icon_note(Lucide::FolderOpen, muted, text).into_any_element()
                }))
                .child(Form::new().child(Field::new().label(label).child(Input::new(&input))))
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("fs-dialog-cancel").label(cancel_label)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("fs-dialog-submit").primary().label(submit).on_click(move |_, window, cx| {
                                entity.update(cx, |this, cx| this.submit_fs_name(window, cx));
                                window.close_dialog(cx);
                            }),
                        )),
                )
        });
    }

    fn submit_fs_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.fs_pending.take() else { return; };
        let value = self.fs_name_input.read(cx).value().to_string();
        let t = self.t();
        let request = match pending {
            FsPending::NewFile { parent } => match validate_fs_name(&value) {
                Ok(name) => Some(crate::remote_fs::Request::CreateFile { path: child_path(&parent, &name) }),
                Err(()) => { self.set_fs_error(t.fs_invalid_name); None }
            },
            FsPending::NewFolder { parent } => match validate_fs_name(&value) {
                Ok(name) => Some(crate::remote_fs::Request::CreateFolder { path: child_path(&parent, &name) }),
                Err(()) => { self.set_fs_error(t.fs_invalid_name); None }
            },
            FsPending::Rename { from } => match validate_fs_name(&value) {
                Ok(name) => {
                    let parent = from.rsplit_once('/').map(|(p, _)| p).filter(|p| !p.is_empty()).unwrap_or("/").to_string();
                    let to = child_path(&parent, &name);
                    Some(crate::remote_fs::Request::Rename { from, to })
                }
                Err(()) => { self.set_fs_error(t.fs_invalid_name); None }
            },
            FsPending::Move { from } => {
                let to = value.trim().to_string();
                if to.is_empty() || !to.starts_with('/') || to.chars().any(char::is_control) {
                    self.set_fs_error(t.fs_invalid_path);
                    None
                } else {
                    Some(crate::remote_fs::Request::Rename { from, to })
                }
            }
        };
        if let Some(request) = request {
            match self.terminal_mut().request_fs(request) {
                Ok(()) => self.fs_message = None,
                Err(error) => self.set_fs_error(error),
            }
        }
        let _ = window;
        cx.notify();
    }

    fn open_git_clone_dialog(&mut self, parent: String, window: &mut Window, cx: &mut Context<Self>) {
        self.git_url_input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.git_dir_input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.ensure_git_auth_checked(cx);
        let entity = cx.entity();
        let url_input = self.git_url_input.clone();
        let dir_input = self.git_dir_input.clone();
        let t = self.t();
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, cx| {
            // Live: the account line updates once the background check and
            // any wizard steps finish, without reopening this dialog.
            let account = git_account_line(&entity, t, lang, cx);
            // Only Git SSH URLs are allowed; if an HTTPS GitHub/GitLab URL is
            // pasted, show a warning and offer a one-click conversion to SSH.
            let typed_url = url_input.read(cx).value().to_string();
            let trimmed_url = typed_url.trim();
            let url_valid = crate::packages::valid_git_url(trimmed_url);
            let danger = cx.theme().danger;
            let radius = cx.theme().radius;
            let url_warning: Option<AnyElement> = if trimmed_url.is_empty() || url_valid {
                None
            } else if let Some(ssh_url) = crate::packages::https_to_ssh_url(trimmed_url) {
                let input = url_input.clone();
                let replacement = ssh_url.clone();
                Some(
                    v_flex().gap_2().p_2().rounded(radius).border_1().border_color(danger)
                        .child(icon_note(Lucide::TriangleAlert, danger, t.git_clone_https_hint))
                        .child(div().text_xs().font_family("monospace").child(ssh_url))
                        .child(
                            Button::new("git-clone-use-ssh").small().primary().icon(Lucide::KeyRound).label(t.git_clone_use_ssh)
                                .on_click(move |_, window, cx| {
                                    input.update(cx, |state, cx| state.set_value(replacement.clone(), window, cx));
                                }),
                        )
                        .into_any_element(),
                )
            } else {
                Some(notice_row(Lucide::TriangleAlert, danger, radius, t.git_clone_invalid_url).into_any_element())
            };
            let entity = entity.clone();
            let parent = parent.clone();
            dialog
                .title(t.git_clone_title)
                .child(
                    v_flex().gap_3()
                        .child(account)
                        .child(
                            Form::new()
                                .child(Field::new().label(t.git_clone_url_label).child(Input::new(&url_input)))
                                .child(Field::new().label(t.git_clone_dir_label).child(Input::new(&dir_input))),
                        )
                        .children(url_warning)
                        .child(div().text_xs().text_color(muted).child(t.git_clone_note)),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("git-clone-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("git-clone-submit").primary().icon(Lucide::GitBranch).label(t.git_clone_submit).disabled(!url_valid).on_click(move |_, window, cx| {
                                entity.update(cx, |this, cx| this.submit_git_clone(parent.clone(), cx));
                                window.close_dialog(cx);
                            }),
                        )),
                )
        });
    }

    fn submit_git_clone(&mut self, parent: String, cx: &mut Context<Self>) {
        let t = self.t();
        let url = self.git_url_input.read(cx).value().trim().to_string();
        let typed_dir = self.git_dir_input.read(cx).value().to_string();
        if !crate::packages::valid_git_url(&url) {
            self.set_fs_error(t.git_clone_invalid_url);
            cx.notify();
            return;
        }
        let dir = if typed_dir.trim().is_empty() {
            crate::packages::git_repo_name(&url)
        } else {
            validate_fs_name(&typed_dir).ok()
        };
        let Some(dir) = dir else {
            self.set_fs_error(t.fs_invalid_name);
            cx.notify();
            return;
        };
        if !parent.starts_with('/') {
            self.set_fs_error(t.fs_invalid_path);
            cx.notify();
            return;
        }
        let target = child_path(&parent, &dir);
        let action = crate::packages::Maintenance::GitClone { url, parent: parent.clone(), dir };
        if self.terminal_mut().start_maintenance(action) {
            self.git_clone_target = Some((parent, target));
            self.fs_message = None;
            // Progress streams into the terminal panel, which starts closed.
            self.terminal_footer_open = true;
        } else {
            self.set_fs_error(t.git_clone_busy);
        }
        cx.notify();
    }

    /// Moves the interactive shell into `path` and shows/focuses the terminal.
    fn open_folder_in_terminal(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.run_in_terminal(format!("cd -- {}", shell_quote(&path)), window, cx);
    }

    /// Types `command_line` + Enter into the interactive shell (so its output
    /// is visible and Ctrl+C works), then shows and focuses the terminal.
    fn run_in_terminal(&mut self, command_line: String, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.t();
        let Some(widget) = self.terminal_widget().cloned() else {
            self.set_fs_error(t.terminal_not_ready);
            cx.notify();
            return;
        };
        // The text is typed into whatever owns the screen; inside vim/htop
        // it would become editor/program commands instead of a shell line.
        if widget.read(cx).in_alternate_screen() {
            self.set_fs_error(t.terminal_fullscreen_app);
            cx.notify();
            return;
        }
        // Ctrl+U first clears anything half-typed at the prompt, so it
        // can't be glued onto the front of the command.
        let typed = format!("\x15{command_line}\r");
        if !widget.read(cx).send_input(typed.into_bytes()) {
            self.set_fs_error(t.terminal_not_ready);
            cx.notify();
            return;
        }
        self.terminal_footer_open = true;
        self.terminal_footer_fullscreen = false;
        let focus = widget.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Runs `git <subcommand>` in repository `path` through the interactive
    /// shell, so its output shows and any credential prompt can be answered.
    fn run_git_in(&mut self, path: String, subcommand: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.run_in_terminal(format!("cd -- {} && git {subcommand}", shell_quote(&path)), window, cx);
    }

    /// Push publishes commits to a shared remote, so it is confirmed first.
    fn confirm_git_push(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.active_host().map(|host| format!("{} ({}@{})", host.name, host.user, host.address)).unwrap_or_default();
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let path = path.clone();
            alert
                .title(t.git_push_title)
                .description(i18n::git_push_desc(lang, &host, &path))
                .confirm()
                .ok_text(t.git_push)
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| this.run_git_in(path.clone(), "push", window, cx));
                    true
                })
        });
    }

    /// First step of "Run docker compose up": checks Docker access in the
    /// background; `handle_docker_result` then opens the right dialog.
    fn start_compose_up(&mut self, path: String, cx: &mut Context<Self>) {
        match self.terminal_mut().request_docker_check() {
            Ok(()) => {
                self.compose_pending = Some(path);
                self.set_fs_info(self.t().compose_checking);
            }
            Err(error) => self.set_fs_error(error),
        }
        cx.notify();
    }

    fn handle_docker_result(&mut self, result: Result<crate::docker_access::Access, String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.compose_pending.take() else { return; };
        let t = self.t();
        self.fs_message = None;
        match result {
            Err(error) => self.set_fs_error(error),
            Ok(access) if !access.installed => self.set_fs_error(t.docker_missing),
            Ok(access) if !access.compose => self.set_fs_error(t.compose_missing),
            Ok(access) if access.member => self.confirm_compose_up(path, None, window, cx),
            Ok(access) => self.confirm_compose_up(path, Some(access.user), window, cx),
        }
        cx.notify();
    }

    /// Asks before running `docker compose up -d --build` for `path`:
    /// `--build` can recreate running containers (a brief outage), so the
    /// target host and the exact command are shown first. With
    /// `setup_for = Some(user)`, the account isn't in the `docker` group yet,
    /// so the one-time setup is explained and run in the same step.
    fn confirm_compose_up(&mut self, path: String, setup_for: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((folder, file)) = path.rsplit_once('/') else { return; };
        let folder = if folder.is_empty() { "/" } else { folder };
        let compose = format!("docker compose -f {} up -d --build", shell_quote(file));
        // `sg docker -c` applies the docker group to this one command, so it
        // works right away - even in a shell that logged in before the user
        // was added (where `docker info` still fails), with no reconnect.
        let command_line = match &setup_for {
            Some(_) => format!("cd -- {} && sudo usermod -aG docker \"$USER\" && sg docker -c {}", shell_quote(folder), shell_quote(&compose)),
            None => format!("cd -- {} && if docker info >/dev/null 2>&1; then {compose}; else sg docker -c {}; fi", shell_quote(folder), shell_quote(&compose)),
        };
        let shown = format!("cd -- {} && {compose}", shell_quote(folder));
        let host = self.active_host().map(|host| format!("{} ({}@{})", host.name, host.user, host.address)).unwrap_or_default();
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let command_line = command_line.clone();
            let (title, description, ok) = match &setup_for {
                Some(user) => (t.compose_setup_title, i18n::compose_setup_desc(lang, &host, user, &shown), t.compose_setup_ok),
                None => (t.compose_up_title, i18n::compose_up_desc(lang, &host, &shown), t.compose_up_ok),
            };
            alert
                .title(title)
                .description(description)
                .confirm()
                .ok_text(ok)
                .on_ok(move |_, window, cx| {
                    entity.update(cx, |this, cx| this.run_in_terminal(command_line.clone(), window, cx));
                    true
                })
        });
    }

    fn run_docker_action(&mut self, action: crate::docker::Action, cx: &mut Context<Self>) {
        let title = action.title();
        if let Err(error) = self.terminal_mut().run_docker(action) {
            let docker = &mut self.terminal_mut().docker;
            if !docker.running {
                docker.begin(title);
                docker.running = false;
                docker.result = Some(Err(error));
            }
        }
        cx.notify();
    }

    /// Actions that can interrupt a service (restart/stop/rebuild/down) show
    /// the target host and command first; read-only ones run directly.
    fn confirm_docker_action(&mut self, action: crate::docker::Action, window: &mut Window, cx: &mut Context<Self>) {
        if !action.disruptive() {
            self.run_docker_action(action, cx);
            return;
        }
        use gpui_kit::component::button::ButtonVariant;
        let t = self.t();
        // Stop/Down take the service offline until started again, so their
        // button is red; restart/rebuild only interrupt it briefly.
        let (ok, variant) = match &action {
            crate::docker::Action::Restart(_) => (t.docker_restart_ok, ButtonVariant::Warning),
            crate::docker::Action::Stop(_) => (t.docker_stop_ok, ButtonVariant::Danger),
            crate::docker::Action::ComposeDown(_) => (t.docker_down_ok, ButtonVariant::Danger),
            crate::docker::Action::ImageRemove(_) | crate::docker::Action::ImagePrune { .. }
            | crate::docker::Action::VolumeRemove(_) | crate::docker::Action::VolumePrune
            | crate::docker::Action::ContainerRemove(_) => (t.docker_delete_ok, ButtonVariant::Danger),
            _ => (t.docker_rebuild_ok, ButtonVariant::Warning),
        };
        let title = i18n::docker_confirm_title(self.lang, &action);
        let host = self.active_host().map(|host| format!("{} ({}@{})", host.name, host.user, host.address)).unwrap_or_default();
        let description = i18n::docker_confirm_desc(self.lang, &host, &action);
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let action = action.clone();
            alert
                .title(title.clone())
                .description(description.clone())
                .confirm()
                .ok_text(ok)
                .ok_variant(variant.clone())
                .cancel_text(t.fs_dialog_cancel)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.run_docker_action(action.clone(), cx));
                    true
                })
        });
    }

    /// Asks where to save the dump on this computer (the native Save dialog,
    /// starting in Downloads), then streams it there over SSH. Nothing is
    /// written on the server. The dump runs inside the container with its
    /// own root password variable, so no password passes through this app.
    fn start_docker_backup(&mut self, container: crate::docker::Container, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = container.db_kind() else { return; };
        if self.terminal().docker.running { return; }
        let file_name = crate::docker::backup_file_name(&container.name);
        let receiver = cx.prompt_for_new_path(&downloads_dir(), Some(&file_name));
        let action = crate::docker::Action::Backup { container: container.name.clone(), kind };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return; };
            let _ = this.update_in(cx, |app, _, cx| {
                let title = action.title();
                if let Err(error) = app.terminal_mut().download_docker(action, path) {
                    let docker = &mut app.terminal_mut().docker;
                    if !docker.running {
                        docker.begin(title);
                        docker.running = false;
                        docker.result = Some(Err(error));
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn open_docker_exec_dialog(&mut self, container: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.docker_exec_input.clone();
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            let input = input.clone();
            let container = container.clone();
            let submit_input = input.clone();
            dialog
                .title(i18n::docker_exec_title(lang, &container))
                .child(
                    v_flex().gap_2()
                        .child(Form::new().child(Field::new().label(t.docker_exec_label).child(Input::new(&input))))
                        .child(div().text_xs().text_color(muted).child(t.docker_exec_note)),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("docker-exec-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("docker-exec-run").primary().icon(Lucide::Play).label(t.docker_exec_run).on_click(move |_, window, cx| {
                                let command = submit_input.read(cx).value().trim().to_string();
                                if command.is_empty() { return; }
                                let action = crate::docker::Action::Exec { container: container.clone(), command };
                                entity.update(cx, |this, cx| this.run_docker_action(action, cx));
                                window.close_dialog(cx);
                            }),
                        )),
                )
        });
    }

    fn open_docker_network_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.docker_network_input.clone();
        let entity = cx.entity();
        let t = self.t();
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            let submit_input = input.clone();
            dialog
                .title(t.docker_network_title)
                .child(
                    v_flex().gap_2()
                        .child(Form::new().child(Field::new().label(t.docker_network_label).child(Input::new(&input))))
                        .child(div().text_xs().text_color(muted).child(t.docker_network_note)),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("docker-network-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("docker-network-create").primary().icon(Lucide::Network).label(t.docker_network_create).on_click(move |_, window, cx| {
                                let name = submit_input.read(cx).value().trim().to_string();
                                if name.is_empty() { return; }
                                entity.update(cx, |this, cx| this.run_docker_action(crate::docker::Action::NetworkCreate(name), cx));
                                window.close_dialog(cx);
                            }),
                        )),
                )
        });
    }

    /// Pull image (`volume == false`) or Create volume: one name field, then
    /// the action runs with its output in the Docker page's panel.
    fn open_docker_resource_dialog(&mut self, volume: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = if volume { self.docker_volume_input.clone() } else { self.docker_pull_input.clone() };
        let entity = cx.entity();
        let t = self.t();
        let (title, label, note, ok, icon) = if volume {
            (t.docker_volume_title, t.docker_volume_label, t.docker_volume_note, t.docker_volume_create, Lucide::HardDrive)
        } else {
            (t.docker_image_pull_title, t.docker_image_pull_label, t.docker_image_pull_note, t.docker_image_pull, Lucide::Download)
        };
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let entity = entity.clone();
            let submit_input = input.clone();
            dialog
                .title(title)
                .child(
                    v_flex().gap_2()
                        .child(Form::new().child(Field::new().label(label).child(Input::new(&input))))
                        .child(div().text_xs().text_color(muted).child(note)),
                )
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .gap_2()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("docker-resource-cancel").label(t.fs_dialog_cancel)))
                        .child(gpui_kit::component::dialog::DialogAction::new().child(
                            Button::new("docker-resource-ok").primary().icon(icon).label(ok).on_click(move |_, window, cx| {
                                let name = submit_input.read(cx).value().trim().to_string();
                                if name.is_empty() { return; }
                                let action = if volume { crate::docker::Action::VolumeCreate(name) } else { crate::docker::Action::ImagePull(name) };
                                entity.update(cx, |this, cx| this.run_docker_action(action, cx));
                                window.close_dialog(cx);
                            }),
                        )),
                )
        });
    }

    fn open_stalwart(&mut self, container: String, cx: &mut Context<Self>) {
        self.terminal_mut().stalwart.open(container);
        self.page = Page::Stalwart;
        cx.notify();
    }

    /// Saves the Cloudflare import file to a path the user picks.
    fn save_stalwart_zone(&mut self, text: String, file_name: String, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_new_path(&downloads_dir(), Some(&file_name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return; };
            let result = std::fs::write(&path, text).map(|()| path).map_err(|error| error.to_string());
            let _ = this.update_in(cx, |app, _, cx| { app.stalwart_export = Some(result); cx.notify(); });
        }).detach();
    }

    fn run_stalwart_check(&mut self, cx: &mut Context<Self>) {
        let t = self.t();
        let hostname = self.stalwart_hostname.read(cx).value().trim().trim_end_matches('.').to_ascii_lowercase();
        let Some(container) = self.terminal().stalwart.container.clone() else { return; };
        let address = self.active_host().map(|host| host.address.clone()).unwrap_or_default();
        let result = match crate::stalwart::domain_of(&hostname).map(str::to_owned) {
            Some(domain) if crate::stalwart::valid_hostname(&hostname) => {
                self.terminal_mut().request_stalwart_check(crate::stalwart::Request { container, hostname, domain, address })
            }
            _ => Err(t.stalwart_hostname_invalid.into()),
        };
        if let Err(error) = result { self.terminal_mut().stalwart.error = Some(error); }
        cx.notify();
    }

    /// Guided setup for a Stalwart container: read-only checks, the DNS to
    /// create by hand, Stalwart's own wizard through an SSH tunnel, the
    /// restart, and the final HTTPS/certificate check.
    fn render_stalwart(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::stalwart::{Phase, Status};
        let t = self.t();
        let lang = self.lang;
        // The tunnel reports its port asynchronously; open the browser on
        // the first render after it is listening, once.
        if let (true, Some(port)) = (self.terminal().tunnel_open_browser, self.terminal().tunnel) {
            self.terminal_mut().tunnel_open_browser = false;
            cx.open_url(&format!("http://127.0.0.1:{port}/admin"));
        }
        let theme = cx.theme();
        let (muted, border, radius, green, yellow, red) = (theme.muted_foreground, theme.border, theme.radius, theme.green, theme.yellow, theme.red);
        let back = Button::new("stalwart-back").small().ghost().icon(Lucide::ArrowLeft).label(t.stalwart_back)
            .on_click(cx.listener(|this, _, _, cx| { this.page = Page::Docker; cx.notify(); }));
        let page = v_flex().w_full().p_4().gap_3().child(h_flex().child(back));
        if !self.terminal().connected {
            return page.child(notice_row(Lucide::Info, muted, radius, t.docker_offline_hint)).into_any_element();
        }
        let Some(container) = self.terminal().stalwart.container.clone() else {
            return page.child(notice_row(Lucide::Info, muted, radius, t.stalwart_no_container)).into_any_element();
        };

        let state = &self.terminal().stalwart;
        let status_style = |status: Status| match status {
            Status::Ok => (Lucide::CircleCheck, green),
            Status::Warn => (Lucide::TriangleAlert, yellow),
            Status::Fail => (Lucide::CircleX, red),
            Status::Unknown => (Lucide::Circle, muted),
        };
        let check_row = |icon: Lucide, color: Hsla, label: String, detail: String| {
            h_flex().w_full().gap_2().items_start()
                .child(Icon::new(icon).small().text_color(color).flex_shrink_0().mt(px(2.)))
                .child(v_flex().flex_1().min_w_0()
                    .child(div().text_sm().child(label))
                    .child(div().text_xs().text_color(muted).child(detail)))
        };
        let section = |title: &'static str, done: bool| {
            v_flex().w_full().gap_2().p_3().rounded(radius).border_1().border_color(if done { green.opacity(0.5) } else { border })
                .child(h_flex().gap_2().items_center()
                    .when(done, |row| row.child(Icon::new(Lucide::CircleCheck).small().text_color(green)))
                    .child(div().text_sm().font_bold().child(title)))
        };

        // Header: the hostname to set up and the Check button.
        let (hostname, domain) = state.checked_for.clone().unwrap_or_default();
        let server_ip = state.value("server_ip").unwrap_or("").to_string();
        let mut header = v_flex().w_full().gap_2().p_3().rounded(radius).border_1().border_color(border)
            .child(h_flex().gap_2().items_center()
                .child(Icon::new(Lucide::Mail).small().text_color(muted))
                .child(div().text_sm().font_bold().child(i18n::stalwart_heading(lang, &container))))
            .child(div().text_xs().text_color(muted).child(t.stalwart_hostname_label))
            .child(h_flex().gap_2().items_center().flex_wrap()
                .child(div().flex_1().min_w(px(180.)).max_w(px(320.)).child(Input::new(&self.stalwart_hostname)))
                .child(Button::new("stalwart-check").small().primary().icon(Lucide::RefreshCw).label(t.stalwart_check).disabled(state.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.run_stalwart_check(cx))))
                .when(state.busy, |row| row.child(Spinner::new().small().color(muted)).child(div().text_xs().text_color(muted).child(t.stalwart_checking))))
            .child(div().text_xs().text_color(muted).child(t.stalwart_hostname_hint));
        if state.report.is_some() {
            header = header.child(div().text_xs().child(i18n::stalwart_domain(lang, &domain, if server_ip.is_empty() { "-" } else { &server_ip })));
        }
        if let Some(error) = &state.error {
            header = header.child(notice_row(Lucide::CircleAlert, red, radius, error.clone()));
        }
        let mut page = page.child(header);
        if state.report.is_none() {
            return page.child(div().text_xs().text_color(muted).child(t.stalwart_first_check)).into_any_element();
        }
        let ok = |key: &str| state.check(key).is_some_and(|check| check.status == Status::Ok);

        // 1. Server & container.
        let server_keys = ["container", "mounts", "port_25", "port_465", "port_993", "port_443", "port_8080", "outbound_25", "ptr"];
        let mut server = section(t.stalwart_step_server, server_keys.iter().all(|key| ok(key)));
        for key in server_keys {
            if let Some(check) = state.check(key) {
                let (icon, color) = status_style(check.status);
                let detail = i18n::stalwart_check_detail(lang, key, check.status == Status::Ok, &check.detail, &hostname);
                server = server.child(check_row(icon, color, i18n::stalwart_check_label(lang, key), detail));
            }
        }
        server = server.child(div().text_xs().text_color(muted).child(t.stalwart_ptr_note));

        // 2. DNS records to create by hand in Cloudflare.
        let records = crate::stalwart::records(&hostname, &domain, &server_ip);
        let before_ready = records.iter().filter(|r| r.phase == Phase::BeforeRestart).all(|r| r.key.is_none_or(|key| ok(key) || key == "spf_host"));
        let mut dns = section(t.stalwart_step_dns, records.iter().all(|r| r.key.is_none_or(|key| ok(key))))
            .child(notice_row(Lucide::Info, yellow, radius, t.stalwart_dns_note));

        // One import in Cloudflare instead of typing each record. An import
        // only adds, so records that would conflict are listed for deletion.
        let mut stale: Vec<(&str, String, String)> = Vec::new();
        if let Some(check) = state.check("mx").filter(|check| check.status == Status::Fail && check.detail != "missing") {
            for target in check.detail.split(", ").filter(|target| *target != hostname) {
                stale.push(("MX", domain.clone(), target.to_owned()));
            }
        }
        if let Some(value) = state.check("spf_domain").and_then(|check| check.detail.strip_prefix("unauthorized:").map(str::to_owned)) {
            stale.push(("TXT", domain.clone(), value));
        }
        if let Some(check) = state.check("a_record").filter(|check| check.status == Status::Fail && !matches!(check.detail.as_str(), "missing" | "proxied")) {
            stale.push(("A", hostname.clone(), check.detail.clone()));
        }
        let zone = crate::stalwart::zone_file(&records, &domain);
        let file_name = format!("{domain}-stalwart-cloudflare.txt");
        let mut import = v_flex().w_full().gap_1().p_2().rounded(radius).bg(theme.secondary)
            .child(div().text_xs().font_bold().child(t.stalwart_import_heading));
        for (number, line) in [t.stalwart_import_1, t.stalwart_import_2, t.stalwart_import_3, t.stalwart_import_4].into_iter().enumerate() {
            import = import.child(h_flex().gap_2().items_start().text_xs()
                .child(div().w(px(16.)).flex_shrink_0().font_bold().child(format!("{}.", number + 1)))
                .child(div().flex_1().min_w_0().child(line)));
        }
        for (kind, name, value) in &stale {
            import = import.child(h_flex().gap_2().items_start().pl(px(24.)).text_xs().font_family("monospace").text_color(red)
                .child(Icon::new(Lucide::Trash).small().text_color(red).flex_shrink_0().mt(px(2.)))
                .child(div().flex_1().min_w_0().child(i18n::stalwart_remove_record(lang, kind, name, value))));
        }
        let mut export_row = h_flex().gap_2().items_center().flex_wrap().pt_1()
            .child(Button::new("stalwart-export").small().primary().icon(Lucide::Upload).label(t.stalwart_export_zone).disabled(server_ip.is_empty())
                .on_click(cx.listener(move |this, _, window, cx| this.save_stalwart_zone(zone.clone(), file_name.clone(), window, cx))));
        match &self.stalwart_export {
            _ if server_ip.is_empty() => export_row = export_row.child(div().text_xs().text_color(red).child(t.stalwart_export_no_ip)),
            Some(Ok(path)) => {
                let reveal = path.clone();
                export_row = export_row
                    .child(div().text_xs().text_color(green).child(i18n::stalwart_export_saved(lang, &path.display().to_string())))
                    .child(Button::new("stalwart-reveal").small().ghost().icon(Lucide::FolderOpen).label(t.stalwart_show_file)
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal)));
            }
            Some(Err(error)) => export_row = export_row.child(div().text_xs().text_color(red).child(format!("{}: {error}", t.stalwart_export_failed))),
            None => {}
        }
        dns = dns.child(import.child(export_row));
        for (index, record) in records.iter().enumerate() {
            if index == 0 { dns = dns.child(div().pt_1().text_xs().font_bold().child(t.stalwart_dns_before)); }
            if record.phase == Phase::FromZoneFile && records[index - 1].phase == Phase::BeforeRestart {
                dns = dns.child(div().pt_2().text_xs().font_bold().child(t.stalwart_dns_zone));
            }
            let check = record.key.and_then(|key| state.check(key));
            let (icon, color) = match &check { Some(check) => status_style(check.status), None => (Lucide::Info, muted) };
            let detail = match (&check, record.key) {
                (Some(check), _) => i18n::stalwart_dns_detail(lang, check.status == Status::Ok, &check.detail),
                (None, None) => t.stalwart_dkim_note.to_string(),
                (None, Some(_)) => String::new(),
            };
            let value = record.value.clone();
            dns = dns.child(
                h_flex().w_full().gap_2().items_start()
                    .child(Icon::new(icon).small().text_color(color).flex_shrink_0().mt(px(2.)))
                    .child(div().w(px(52.)).flex_shrink_0().text_xs().font_bold().font_family("monospace").child(record.kind))
                    .child(v_flex().flex_1().min_w_0()
                        .child(div().text_xs().font_family("monospace").child(record.name.clone()))
                        .child(div().text_xs().font_family("monospace").text_color(if value.is_some() { theme.foreground } else { muted })
                            .child(value.clone().unwrap_or_else(|| t.stalwart_from_zone_file.into())))
                        .when(!detail.is_empty(), |col| col.child(div().text_xs().text_color(color).child(detail))))
                    .when_some(value, |row, value| row.child(
                        Button::new(("stalwart-copy", index)).xsmall().ghost().icon(Lucide::Copy).tooltip(t.summary_copy)
                            .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(value.clone()))),
                    )),
            );
        }

        // 3. Stalwart's own wizard, through an SSH tunnel to port 8080.
        let mode = state.value("state").unwrap_or("down");
        let mut wizard = section(t.stalwart_step_wizard, matches!(mode, "needs_restart" | "running"))
            .child(div().text_xs().text_color(if mode == "down" { red } else { muted }).child(match mode {
                "bootstrap" => t.stalwart_state_bootstrap,
                "needs_restart" => t.stalwart_state_needs_restart,
                "running" => t.stalwart_state_running,
                _ => t.stalwart_state_down,
            }));
        if let Some(block) = state.value("bootstrap").map(str::to_owned) {
            let password = block.lines().find(|line| line.to_ascii_lowercase().contains("password"))
                .and_then(|line| line.rsplit_once(':')).map(|(_, value)| value.trim().to_owned()).filter(|value| !value.is_empty());
            let copy = password.unwrap_or_else(|| block.clone());
            wizard = wizard
                .child(div().text_xs().font_bold().child(t.stalwart_password_heading))
                .child(div().w_full().p_2().rounded(radius).bg(theme.secondary).text_xs().font_family("monospace").child(block))
                .child(h_flex().gap_2().items_center()
                    .child(Button::new("stalwart-copy-password").small().icon(Lucide::KeyRound).label(t.stalwart_copy_password)
                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copy.clone()))))
                    .child(div().flex_1().min_w_0().text_xs().text_color(muted).child(t.stalwart_password_note)));
        }
        let target = state.value("wizard_target").map(str::to_owned);
        let tunnel = self.terminal().tunnel;
        let tunnel_target = self.terminal().tunnel_target.clone();
        let mut tunnel_row = h_flex().gap_2().items_center().flex_wrap();
        match (tunnel, &tunnel_target, &target) {
            (Some(port), Some(open_target), _) => {
                tunnel_row = tunnel_row
                    .child(Button::new("stalwart-browser").small().primary().icon(Lucide::ExternalLink).label(t.stalwart_open_browser)
                        .on_click(move |_, _, cx| cx.open_url(&format!("http://127.0.0.1:{port}/admin"))))
                    .child(Button::new("stalwart-close-tunnel").small().icon(Lucide::Unplug).label(t.stalwart_close_tunnel)
                        .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().close_tunnel(); cx.notify(); })))
                    .child(div().text_xs().text_color(muted).child(i18n::stalwart_tunnel_open(lang, port, open_target)));
            }
            (None, Some(_), _) => {
                tunnel_row = tunnel_row.child(Spinner::new().small().color(muted)).child(div().text_xs().text_color(muted).child(t.stalwart_tunnel_opening));
            }
            (_, _, Some(target)) => {
                let target = target.clone();
                tunnel_row = tunnel_row.child(Button::new("stalwart-open-wizard").small().primary().icon(Lucide::ExternalLink).label(t.stalwart_open_wizard)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(error) = this.terminal_mut().open_tunnel(&target) { this.terminal_mut().tunnel_error = Some(error); }
                        cx.notify();
                    })));
            }
            _ => tunnel_row = tunnel_row.child(div().text_xs().text_color(red).child(t.stalwart_no_wizard_target)),
        }
        wizard = wizard.child(tunnel_row);
        if let Some(error) = &self.terminal().tunnel_error {
            wizard = wizard.child(notice_row(Lucide::CircleAlert, red, radius, error.clone()));
        }
        for (number, line) in [t.stalwart_guide_1, t.stalwart_guide_2, t.stalwart_guide_3, t.stalwart_guide_4, t.stalwart_guide_5].into_iter().enumerate() {
            wizard = wizard.child(h_flex().gap_2().items_start().text_xs()
                .child(div().w(px(16.)).flex_shrink_0().font_bold().child(format!("{}.", number + 1)))
                .child(div().flex_1().min_w_0().child(line)));
        }

        // 4. Restart, through the Docker page's confirmed action.
        let docker = &self.terminal().docker;
        let restart_action = crate::docker::Action::Restart(container.clone());
        let restart_title = restart_action.title();
        let can_restart = mode == "running" || (ok("a_record") && ok("port_443"));
        let mut restart = section(t.stalwart_step_restart, mode == "running")
            .child(div().text_xs().text_color(muted).child(t.stalwart_restart_hint));
        if !can_restart {
            restart = restart.child(notice_row(Lucide::TriangleAlert, red, radius, t.stalwart_restart_required));
        } else if !before_ready {
            restart = restart.child(notice_row(Lucide::TriangleAlert, yellow, radius, t.stalwart_dns_pending));
        }
        let mut restart_row = h_flex().gap_2().items_center()
            .child(Button::new("stalwart-restart").small().when(mode == "needs_restart", |button| button.primary()).icon(Lucide::RotateCw).label(t.stalwart_restart)
                .disabled(docker.running || !can_restart)
                .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(restart_action.clone(), window, cx))));
        if docker.title == restart_title {
            restart_row = match &docker.result {
                _ if docker.running => restart_row.child(Spinner::new().small().color(muted)).child(div().text_xs().text_color(muted).child(t.docker_running)),
                Some(Ok(())) => restart_row.child(Tag::success().small().child(t.docker_done)),
                Some(Err(error)) => restart_row.child(div().text_xs().text_color(red).child(error.clone())),
                None => restart_row,
            };
        }
        restart = restart.child(restart_row);

        // 5. HTTPS and certificate, then the WebUI.
        let mut verify = section(t.stalwart_step_verify, ok("https") && ok("certificate"));
        for key in ["https", "certificate"] {
            if let Some(check) = state.check(key) {
                let (icon, color) = status_style(check.status);
                let detail = i18n::stalwart_check_detail(lang, key, check.status == Status::Ok, &check.detail, &hostname);
                verify = verify.child(check_row(icon, color, i18n::stalwart_check_label(lang, key), detail));
            }
        }
        let webui = format!("https://{hostname}/admin");
        verify = verify
            .child(h_flex().gap_2().items_center()
                .child(Button::new("stalwart-webui").small().icon(Lucide::ExternalLink).label(t.stalwart_open_webui).disabled(!ok("https"))
                    .on_click(move |_, _, cx| cx.open_url(&webui)))
                .child(div().text_xs().font_family("monospace").text_color(muted).child(format!("https://{hostname}/admin"))))
            .child(div().text_xs().text_color(muted).child(t.stalwart_verify_note));

        page = page.child(server).child(dns).child(wizard).child(restart).child(verify);
        page.into_any_element()
    }

    fn open_db_browser(&mut self, container: String, kind: crate::docker::DbKind, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.open(crate::docker_db::Target { container, kind });
        if terminal.db_browser.databases.is_none() {
            terminal.request_db(crate::docker_db::Query::Databases);
        }
        self.page = Page::DbBrowser;
        cx.notify();
    }

    fn db_toggle_database(&mut self, db: String, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.sql_db = Some(db.clone());
        if !terminal.db_browser.expanded.remove(&db) {
            terminal.db_browser.expanded.insert(db.clone());
            if !terminal.db_browser.tables.contains_key(&db) {
                terminal.request_db(crate::docker_db::Query::Tables(db));
            }
        }
        cx.notify();
    }

    fn db_open_page(&mut self, db: String, table: crate::docker_db::Table, offset: usize, cx: &mut Context<Self>) {
        self.db_tab = 0;
        self.narrow_pane_open = false;
        let is_same_table = self.terminal().db_browser.selected.as_ref().is_some_and(|(sel_db, sel_table)| sel_db == &db && sel_table.same(&table));
        if !is_same_table {
            self.terminal_mut().db_browser.sort = None;
        }
        let sort = self.terminal().db_browser.sort.clone();
        let terminal = self.terminal_mut();
        terminal.db_browser.sql_db = Some(db.clone());
        terminal.db_browser.selected = Some((db.clone(), table.clone()));
        terminal.db_browser.offset = offset;
        terminal.request_db(crate::docker_db::Query::Rows { db, table, offset, sort });
        cx.notify();
    }

    fn db_open_last_page(&mut self, db: String, table: crate::docker_db::Table, cx: &mut Context<Self>) {
        self.db_tab = 0;
        let sort = self.terminal().db_browser.sort.clone();
        let terminal = self.terminal_mut();
        terminal.db_browser.sql_db = Some(db.clone());
        terminal.db_browser.selected = Some((db.clone(), table.clone()));
        terminal.request_db(crate::docker_db::Query::LastPage { db, table, sort });
        cx.notify();
    }

    fn db_sort_column(&mut self, column: String, cx: &mut Context<Self>) {
        let Some((db, table)) = self.terminal().db_browser.selected.clone() else { return; };
        let current_sort = self.terminal().db_browser.sort.clone();
        let new_sort = match current_sort {
            Some(s) if s.column == column && !s.desc => {
                // ASC -> DESC
                Some(crate::docker_db::Sort { column, desc: true })
            }
            Some(s) if s.column == column && s.desc => {
                // DESC -> None (default order)
                None
            }
            _ => {
                // None or other column -> ASC
                Some(crate::docker_db::Sort { column, desc: false })
            }
        };
        let terminal = self.terminal_mut();
        terminal.db_browser.sort = new_sort.clone();
        terminal.db_browser.offset = 0;
        terminal.request_db(crate::docker_db::Query::Rows {
            db,
            table,
            offset: 0,
            sort: new_sort,
        });
        cx.notify();
    }

    fn confirm_db_truncate(&mut self, db: String, table: crate::docker_db::Table, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::button::ButtonVariant;
        let t = self.t();
        let entity = cx.entity();
        let table_label = table.label();
        let title = format!("{} - {}", t.db_truncate_dialog_title, table_label);
        let warning = format!("{} ({}.{})", t.db_truncate_dialog_warning, db, table_label);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let (db, table) = (db.clone(), table.clone());
            alert
                .title(title.clone())
                .description(warning.clone())
                .confirm()
                .ok_text(t.db_truncate_dialog_ok)
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(t.fs_dialog_cancel)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        this.db_truncate_table(db.clone(), table.clone(), cx);
                    });
                    true
                })
        });
    }

    fn db_truncate_table(&mut self, db: String, table: crate::docker_db::Table, cx: &mut Context<Self>) {
        let Some(target) = self.terminal().db_browser.target.clone() else { return; };
        let sql = crate::docker_db::truncate_sql(target.kind, &db, &table);
        if self.terminal().db_browser.selected.as_ref().is_some_and(|(sel_db, sel_table)| sel_db == &db && sel_table.same(&table)) {
            self.terminal_mut().db_browser.offset = 0;
        }
        self.terminal_mut().request_db(crate::docker_db::Query::Sql { db: Some(db), sql, write: true });
        cx.notify();
    }

    fn start_db_table_backup(&mut self, db: String, table: crate::docker_db::Table, format: crate::docker::TableFormat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.terminal().db_browser.target.clone() else { return; };
        if self.terminal().docker.running { return; }
        let ext = match format {
            crate::docker::TableFormat::Sql => "sql",
            crate::docker::TableFormat::Csv => "csv",
        };
        let file_name = crate::docker::table_backup_file_name(&db, &table.name, ext);
        let receiver = cx.prompt_for_new_path(&downloads_dir(), Some(&file_name));
        let action = crate::docker::Action::BackupTable {
            container: target.container,
            kind: target.kind,
            db,
            schema: table.schema,
            table: table.name,
            format,
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return; };
            let _ = this.update_in(cx, |app, _, cx| {
                let title = action.title();
                if let Err(error) = app.terminal_mut().download_docker(action, path) {
                    let docker = &mut app.terminal_mut().docker;
                    if !docker.running {
                        docker.begin(title);
                        docker.running = false;
                        docker.result = Some(Err(error));
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    /// Puts a starter statement in the SQL editor, using the selected
    /// table (and its columns, when a page is loaded) where it fits.
    fn db_insert_template(&mut self, which: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let browser = &self.terminal().db_browser;
        let Some(target) = &browser.target else { return; };
        let columns: Vec<String> = browser.rows.as_ref().filter(|_| browser.rows_current()).map(|rows| rows.columns.clone()).unwrap_or_default();
        let table = browser.selected.as_ref().map(|(_, table)| table.clone());
        let text = crate::docker_db::template(target.kind, which, table.as_ref().map(|table| (table, columns.as_slice())));
        self.db_sql_editor.update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    /// Read statements run straight away (read-only session). Anything else
    /// changes the database, so it is confirmed first with the target and
    /// the SQL shown, and a stronger warning for DROP/TRUNCATE/DELETE/ALTER.
    fn db_run_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::button::ButtonVariant;
        let sql = self.db_sql_editor.read(cx).value().to_string();
        if sql.trim().is_empty() { return; }
        let db = self.terminal().db_browser.sql_db.clone();
        if crate::docker_db::is_read_query(&sql) {
            self.terminal_mut().request_db(crate::docker_db::Query::Sql { db, sql, write: false });
            cx.notify();
            return;
        }
        let Some(container) = self.terminal().db_browser.target.as_ref().map(|target| target.container.clone()) else { return; };
        let t = self.t();
        let destructive = crate::docker_db::is_destructive(&sql);
        let host = self.active_host().map(|host| format!("{} ({}@{})", host.name, host.user, host.address)).unwrap_or_default();
        let shown: String = if sql.chars().count() > 600 { sql.chars().take(600).collect::<String>() + "…" } else { sql.clone() };
        let description = i18n::db_sql_confirm_desc(self.lang, &host, &container, db.as_deref(), destructive, shown.trim());
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let (db, sql) = (db.clone(), sql.clone());
            alert
                .title(if destructive { t.db_sql_confirm_destructive_title } else { t.db_sql_confirm_title })
                .description(description.clone())
                .confirm()
                .ok_text(t.db_sql_run)
                .ok_variant(if destructive { ButtonVariant::Danger } else { ButtonVariant::Warning })
                .cancel_text(t.fs_dialog_cancel)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        this.terminal_mut().request_db(crate::docker_db::Query::Sql { db: db.clone(), sql: sql.clone(), write: true });
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn db_back_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("db-back").small().ghost().icon(Lucide::ArrowLeft).label(self.t().db_browser_back)
            .on_click(cx.listener(|this, _, _, cx| { this.page = Page::Docker; cx.notify(); }))
    }

    fn db_browser_empty(&self, description: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let (border, radius) = (cx.theme().border, cx.theme().radius);
        v_flex().size_full().p_4().gap_3().child(h_flex().child(self.db_back_button(cx))).child(
            div().w_full().p_4().rounded(radius).border_1().border_color(border).child(
                Empty::new().header(
                    EmptyHeader::new()
                        .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(Lucide::Database)))
                        .title(EmptyTitle::new().child(self.t().db_browser_heading))
                        .description(EmptyDescription::new().child(description)),
                ),
            ),
        ).into_any_element()
    }

    fn render_db_browser(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::docker::DbKind;
        let t = self.t();
        let lang = self.lang;
        let theme = cx.theme();
        let (muted, border, radius, blue, red, accent, active) =
            (theme.muted_foreground, theme.border, theme.radius, theme.blue, theme.red, theme.sidebar_accent, theme.list_active);
        if !self.terminal().connected {
            return self.db_browser_empty(t.docker_offline_hint, cx);
        }
        let Some(target) = self.terminal().db_browser.target.clone() else {
            return self.db_browser_empty(t.db_browser_pick_container, cx);
        };

        // New page of rows → reload the grid once (not every frame).
        let revision = self.terminal().db_browser.revision;
        if revision != self.db_grid_revision {
            self.db_grid_revision = revision;
            let entity = cx.entity();
            let grid = self.terminal().db_browser.rows.as_ref().map(|rows| DbGrid::from_rows(rows, Some(entity))).unwrap_or_default();
            self.db_grid.update(cx, |state, cx| {
                let has_rows = !grid.rows.is_empty();
                // A selected cell from the previous page may be out of range.
                state.clear_selection(cx);
                *state.delegate_mut() = grid;
                state.refresh(cx);
                if has_rows { state.scroll_to_row(0, cx); }
                cx.notify();
            });
        }
        let sql_revision = self.terminal().db_browser.sql_revision;
        if sql_revision != self.db_sql_revision {
            self.db_sql_revision = sql_revision;
            let grid = match &self.terminal().db_browser.sql_result {
                Some(crate::docker_db::SqlResult::Grid { columns, rows, .. }) => DbGrid::from_parts(columns, rows, None),
                _ => DbGrid::default(),
            };
            self.db_sql_grid.update(cx, |state, cx| {
                let has_rows = !grid.rows.is_empty();
                state.clear_selection(cx);
                *state.delegate_mut() = grid;
                state.refresh(cx);
                if has_rows { state.scroll_to_row(0, cx); }
                cx.notify();
            });
        }

        let browser = &self.terminal().db_browser;
        let loading = browser.loading;
        let engine = match target.kind { DbKind::MySql => "MariaDB / MySQL", DbKind::Postgres => "PostgreSQL" };
        let header = h_flex().w_full().gap_2().items_center().flex_wrap()
            .child(self.db_back_button(cx))
            .child(Icon::new(Lucide::Database).small().text_color(blue))
            .child(div().text_sm().font_bold().child(target.container.clone()))
            .child(Tag::secondary().small().child(engine))
            .child(Tag::success().small().child(t.db_browser_read_only))
            .child(div().flex_1())
            .when(loading, |row| row.child(Spinner::new().small().color(muted)))
            .child(Button::new("db-reload").small().icon(Lucide::RefreshCw).label(t.live_reload).disabled(loading)
                .on_click(cx.listener(|this, _, _, cx| {
                    let terminal = this.terminal_mut();
                    terminal.db_browser.databases = None;
                    terminal.db_browser.tables.clear();
                    terminal.request_db(crate::docker_db::Query::Databases);
                    if let Some((db, table)) = terminal.db_browser.selected.clone() {
                        let offset = terminal.db_browser.offset;
                        let sort = terminal.db_browser.sort.clone();
                        terminal.request_db(crate::docker_db::Query::Tables(db.clone()));
                        terminal.request_db(crate::docker_db::Query::Rows { db, table, offset, sort });
                    }
                    cx.notify();
                })));

        // Left: databases, each opening to its tables.
        let mut tree = v_flex().w_full().gap_0p5().p_2();
        match &browser.databases {
            None => tree = tree.child(div().p_2().text_xs().text_color(muted).child(t.db_browser_loading)),
            Some(databases) if databases.is_empty() => tree = tree.child(div().p_2().text_xs().text_color(muted).child(t.db_browser_no_databases)),
            Some(databases) => {
                for db in databases {
                    let expanded = browser.expanded.contains(db);
                    let system = matches!(db.as_str(), "information_schema" | "performance_schema" | "mysql" | "sys" | "postgres");
                    let toggle = db.clone();
                    tree = tree.child(
                        h_flex().id(SharedString::from(format!("db-{db}"))).w_full().gap_1p5().items_center().px_1().py_0p5().rounded(radius)
                            .cursor_pointer().hover(move |style| style.bg(accent))
                            .on_click(cx.listener(move |this, _, _, cx| this.db_toggle_database(toggle.clone(), cx)))
                            .child(Icon::new(if expanded { Lucide::ChevronDown } else { Lucide::ChevronRight }).small().text_color(muted))
                            .child(Icon::new(Lucide::Database).small().text_color(if system { muted } else { blue }))
                            .child(div().flex_1().min_w_0().truncate().text_sm().when(system, |el| el.text_color(muted)).child(db.clone())),
                    );
                    if !expanded { continue; }
                    match browser.tables.get(db) {
                        None => tree = tree.child(div().pl(px(34.)).py_0p5().text_xs().text_color(muted).child(t.db_browser_loading)),
                        Some(tables) if tables.is_empty() => tree = tree.child(div().pl(px(34.)).py_0p5().text_xs().text_color(muted).child(t.db_browser_no_tables)),
                        Some(tables) => {
                            for table in tables {
                                let selected = browser.selected.as_ref().is_some_and(|(sel_db, sel)| sel_db == db && sel.schema == table.schema && sel.name == table.name);
                                let (open_db, open_table) = (db.clone(), table.clone());
                                let menu_entity = cx.entity();
                                let (menu_db, menu_table) = (db.clone(), table.clone());
                                let menu_builder = move |menu: PopupMenu, _window: &mut Window, _cx: &mut Context<PopupMenu>| -> PopupMenu {
                                    let mut menu = menu;
                                    if !menu_table.view {
                                        menu = menu.item(
                                            PopupMenuItem::new(t.db_menu_truncate)
                                                .icon(Lucide::Trash)
                                                .on_click({
                                                    let entity = menu_entity.clone();
                                                    let db = menu_db.clone();
                                                    let table = menu_table.clone();
                                                    move |_, window, cx| entity.update(cx, |this, cx| this.confirm_db_truncate(db.clone(), table.clone(), window, cx))
                                                })
                                        ).item(PopupMenuItem::separator());
                                    }
                                    menu = menu
                                        .item(
                                            PopupMenuItem::new(t.db_menu_backup_sql)
                                                .icon(Lucide::FileCode)
                                                .on_click({
                                                    let entity = menu_entity.clone();
                                                    let db = menu_db.clone();
                                                    let table = menu_table.clone();
                                                    move |_, window, cx| entity.update(cx, |this, cx| this.start_db_table_backup(db.clone(), table.clone(), crate::docker::TableFormat::Sql, window, cx))
                                                })
                                        )
                                        .item(
                                            PopupMenuItem::new(t.db_menu_export_csv)
                                                .icon(Lucide::FileText)
                                                .on_click({
                                                    let entity = menu_entity.clone();
                                                    let db = menu_db.clone();
                                                    let table = menu_table.clone();
                                                    move |_, window, cx| entity.update(cx, |this, cx| this.start_db_table_backup(db.clone(), table.clone(), crate::docker::TableFormat::Csv, window, cx))
                                                })
                                        );
                                    menu
                                };
                                let row = h_flex().id(SharedString::from(format!("db-{db}-{}", table.label()))).w_full().gap_1p5().items_center().pl(px(30.)).pr_1().py_0p5()
                                    .rounded(radius).cursor_pointer()
                                    .when(selected, |el| el.bg(active))
                                    .when(!selected, |el| el.hover(move |style| style.bg(accent)))
                                    .on_click(cx.listener(move |this, _, _, cx| this.db_open_page(open_db.clone(), open_table.clone(), 0, cx)))
                                    .child(Icon::new(if table.view { Lucide::Eye } else { Lucide::Table }).small().text_color(muted))
                                    .child(div().flex_1().min_w_0().truncate().text_sm().child(table.label()))
                                    .children(table.estimate.map(|rows| div().flex_shrink_0().text_xs().text_color(muted).child(compact_count(rows))));
                                tree = tree.child(row.context_menu(menu_builder).into_any_element());
                            }
                        }
                    }
                }
            }
        }

        // Right: the selected table's current page.
        let data: AnyElement = match &browser.selected {
            None => div().size_full().p_4().child(
                Empty::new().header(
                    EmptyHeader::new()
                        .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(Lucide::Table)))
                        .title(EmptyTitle::new().child(t.db_browser_pick_table))
                        .description(EmptyDescription::new().child(t.db_browser_pick_table_desc)),
                ),
            ).into_any_element(),
            Some((db, table)) => {
                let current = browser.rows_current();
                let page = browser.rows.as_ref().filter(|_| current);
                let offset = browser.offset;
                let count = page.map_or(0, |page| page.rows.len());
                let more = page.is_some_and(|page| page.more);
                let (first_db, first_table) = (db.clone(), table.clone());
                let (prev_db, prev_table) = (db.clone(), table.clone());
                let (next_db, next_table) = (db.clone(), table.clone());
                let (last_db, last_table) = (db.clone(), table.clone());
                let bar = h_flex().w_full().gap_2().items_center().flex_wrap().px_3().py_2().border_b_1().border_color(border)
                    .child(Icon::new(if table.view { Lucide::Eye } else { Lucide::Table }).small().text_color(muted))
                    .child(div().text_sm().font_bold().child(format!("{db} › {}", table.label())))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(muted).child(if page.is_some() {
                        i18n::db_browser_range(lang, offset, count)
                    } else {
                        t.db_browser_loading.to_string()
                    }))
                    .child(Button::new("db-first").small().icon(Lucide::ChevronsLeft).disabled(offset == 0 || loading)
                        .tooltip(t.db_browser_first_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.db_open_page(first_db.clone(), first_table.clone(), 0, cx);
                        })))
                    .child(Button::new("db-prev").small().icon(Lucide::ChevronLeft).disabled(offset == 0 || loading)
                        .tooltip(t.db_browser_prev_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let offset = offset.saturating_sub(crate::docker_db::PAGE);
                            this.db_open_page(prev_db.clone(), prev_table.clone(), offset, cx);
                        })))
                    .child(Button::new("db-next").small().icon(Lucide::ChevronRight).disabled(!more || loading)
                        .tooltip(t.db_browser_next_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.db_open_page(next_db.clone(), next_table.clone(), offset + crate::docker_db::PAGE, cx);
                        })))
                    .child(Button::new("db-last").small().icon(Lucide::ChevronsRight).disabled(!more || loading)
                        .tooltip(t.db_browser_last_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.db_open_last_page(last_db.clone(), last_table.clone(), cx);
                        })));
                let body: AnyElement = match page {
                    Some(page) if page.columns.is_empty() || page.rows.is_empty() => div().p_4().text_sm().text_color(muted).child(t.db_browser_no_rows).into_any_element(),
                    Some(_) => grid_with_shift_scroll("db-grid-hscroll", &self.db_grid, cx),
                    None => div().p_4().child(Spinner::new().small().color(muted)).into_any_element(),
                };
                v_flex().size_full().min_w_0()
                    .child(bar)
                    .child(div().flex_1().min_h_0().min_w_0().w_full().child(body))
                    .child(div().px_3().py_1().border_t_1().border_color(border).text_xs().text_color(muted).child(t.db_browser_shift_hint))
                    .into_any_element()
            }
        };

        // SQL tab: an editor for any statement, with starters.
        let sql_panel: AnyElement = {
            let db_label = browser.sql_db.clone();
            let running = browser.sql_running;
            let mut templates = h_flex().gap_1().flex_wrap();
            for (id, label, which) in [("db-tpl-select", "SELECT", "select"), ("db-tpl-create", "CREATE TABLE", "create"), ("db-tpl-insert", "INSERT", "insert"), ("db-tpl-update", "UPDATE", "update"), ("db-tpl-delete", "DELETE", "delete")] {
                templates = templates.child(Button::new(id).xsmall().ghost().label(label).tooltip(t.db_sql_template_tooltip)
                    .on_click(cx.listener(move |this, _, window, cx| this.db_insert_template(which, window, cx))));
            }
            let bar = h_flex().w_full().gap_2().items_center().flex_wrap().px_3().py_2().border_b_1().border_color(border)
                .child(Icon::new(Lucide::Database).small().text_color(muted))
                .child(match &db_label {
                    Some(db) => Tag::info().small().child(db.clone()).into_any_element(),
                    None => div().text_xs().text_color(muted).child(t.db_sql_no_database).into_any_element(),
                })
                .child(templates)
                .child(div().flex_1())
                .when(running, |row| row.child(Spinner::new().small().color(muted)))
                .child(Button::new("db-sql-run").small().primary().icon(Lucide::Play).label(t.db_sql_run).disabled(running)
                    .on_click(cx.listener(|this, _, window, cx| this.db_run_sql(window, cx))));
            let result: AnyElement = match (&browser.sql_error, &browser.sql_result) {
                _ if running => h_flex().p_4().gap_2().items_center().child(Spinner::new().small().color(muted))
                    .child(div().text_sm().text_color(muted).child(t.db_sql_running)).into_any_element(),
                (Some(error), _) => div().p_3().child(notice_row(Lucide::TriangleAlert, red, radius, error.clone())).into_any_element(),
                (None, Some(crate::docker_db::SqlResult::Message(message))) => div().p_3()
                    .child(notice_row(Lucide::CircleCheck, cx.theme().green, radius, message.clone())).into_any_element(),
                (None, Some(crate::docker_db::SqlResult::Grid { columns, rows, truncated })) if !columns.is_empty() => v_flex().size_full().min_w_0()
                    .child(div().px_3().py_1().text_xs().text_color(muted).child(i18n::db_sql_rows(lang, rows.len(), *truncated)))
                    .child(div().flex_1().min_h_0().min_w_0().w_full().child(grid_with_shift_scroll("db-sql-hscroll", &self.db_sql_grid, cx)))
                    .into_any_element(),
                (None, Some(_)) => div().p_4().text_sm().text_color(muted).child(t.db_sql_no_result).into_any_element(),
                (None, None) => div().p_4().text_xs().text_color(muted).child(t.db_sql_hint).into_any_element(),
            };
            v_flex().size_full().min_w_0()
                .child(bar)
                .child(div().h(px(200.)).flex_shrink_0().w_full().border_b_1().border_color(border)
                    .child(gpui_kit::component::input::Editor::new(&self.db_sql_editor).h_full()))
                .child(div().flex_1().min_h_0().min_w_0().w_full().child(result))
                .into_any_element()
        };

        let tabs = h_flex().w_full().gap_1().px_2().pt_2()
            .child(Button::new("db-tab-data").small().ghost().icon(Lucide::Table).label(t.db_tab_data).selected(self.db_tab == 0)
                .on_click(cx.listener(|this, _, _, cx| { this.db_tab = 0; cx.notify(); })))
            .child(Button::new("db-tab-sql").small().ghost().icon(Lucide::SquareTerminal).label(t.db_tab_sql).selected(self.db_tab == 1)
                .on_click(cx.listener(|this, _, _, cx| { this.db_tab = 1; cx.notify(); })));
        let right = v_flex().size_full().min_w_0()
            .child(tabs)
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(if self.db_tab == 0 { data } else { sql_panel }));

        let layout = self.layout();
        let pad = layout.page_pad();
        let stacked = layout.split_stacked();
        let mut content = v_flex().size_full().min_w_0().p(pad).gap_3().child(header);
        if let Some(error) = browser.error.as_ref().or(if self.db_tab == 0 { browser.sql_error.as_ref() } else { None }) {
            content = content.child(notice_row(Lucide::TriangleAlert, red, radius, error.clone()));
        }
        if stacked {
            let show_tree = self.narrow_pane_open;
            let data_label: SharedString = browser.selected.as_ref()
                .map(|(_, tbl)| tbl.name.clone().into())
                .unwrap_or_else(|| SharedString::from(i18n::tr_lang(lang, "Data & SQL", "Data & SQL")));
            let tree_btn = Button::new("db-tab-pane-tree").small().flex_1().icon(Lucide::Database)
                .label(i18n::tr_lang(lang, "Databases", "Database"));
            let tree_btn = if show_tree { tree_btn.primary() } else { tree_btn.ghost() };
            let data_btn = Button::new("db-tab-pane-data").small().flex_1().icon(Lucide::Table).label(data_label);
            let data_btn = if !show_tree { data_btn.primary() } else { data_btn.ghost() };

            let switcher = h_flex().w_full().min_w_0().gap_1().p_1().rounded(px(10.))
                .bg(cx.theme().background).border_1().border_color(border)
                .child(tree_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.narrow_pane_open = true;
                    cx.notify();
                })))
                .child(data_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.narrow_pane_open = false;
                    cx.notify();
                })));

            let active_pane: AnyElement = if show_tree {
                surface_card(cx).flex_1().min_h_0().w_full().overflow_y_scrollbar().child(tree).into_any_element()
            } else {
                surface_card(cx).flex_1().min_h_0().w_full().child(right).into_any_element()
            };
            content = content.child(switcher).child(active_pane);
        } else {
            content = content.child(
                div().flex_1().min_h_0().w_full().child(
                    h_resizable("db-browser-split")
                        .child(resizable_panel().size(px(264.)).size_range(px(190.)..px(520.)).child(
                            surface_card(cx).size_full().overflow_y_scrollbar().child(tree),
                        ))
                        .child(resizable_panel().child(
                            surface_card(cx).size_full().child(right),
                        )),
                ),
            );
        }
        if let Some(output) = self.render_docker_output(cx) {
            content = content.child(output);
        }
        content.into_any_element()
    }

    fn render_docker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        let radius = cx.theme().radius;
        let connected = self.terminal().connected;
        if !connected {
            return v_flex().size_full().p_4().child(
                div().w_full().p_4().rounded(radius).border_1().border_color(cx.theme().border).child(
                    Empty::new().header(
                        EmptyHeader::new()
                            .media(EmptyMedia::new().with_variant(EmptyMediaVariant::Icon).child(Icon::new(Lucide::Container)))
                            .title(EmptyTitle::new().child(t.docker_heading))
                            .description(EmptyDescription::new().child(t.docker_offline_hint)),
                    ),
                ),
            ).into_any_element();
        }
        let revision = self.terminal().docker.revision;
        if revision != self.docker_seen_revision {
            self.docker_seen_revision = revision;
            let text = if self.terminal().docker.output.is_empty() {
                t.docker_no_output.to_string()
            } else {
                self.terminal().docker.output.clone()
            };
            self.docker_output_editor.update(cx, |state, cx| {
                state.set_value(&text, window, cx);
            });
        }
        let mut tabs = h_flex().w_full().min_w_0().gap_1().flex_wrap();
        for (value, label, icon) in [(0u8, t.docker_tab_containers, Lucide::Container), (1, t.docker_tab_images, Lucide::Layers), (2, t.docker_tab_volumes, Lucide::HardDrive)] {
            tabs = tabs.child(Button::new(SharedString::from(format!("docker-tab-{value}"))).small().icon(icon).label(label)
                .selected(self.docker_tab == value)
                .on_click(cx.listener(move |this, _, _, cx| { this.docker_tab = value; cx.notify(); })));
        }
        if self.docker_tab != 0 {
            return self.render_docker_resources(tabs.into_any_element(), cx);
        }
        {
            let docker = &self.terminal().docker;
            let need_list = docker.containers.is_none() && docker.list_error.is_none() && !docker.listing;
            let need_stats = docker.stats_at.is_none() && !docker.stats_loading;
            if need_list { self.terminal_mut().request_docker_list(); }
            // One sample when the page opens; Auto-refresh keeps it current.
            if need_stats { self.terminal_mut().request_docker_stats(); }
        }

        let docker = &self.terminal().docker;
        let busy = docker.running;
        let listing = docker.listing;
        let stats = docker.stats.clone();
        let needle = self.docker_search.read(cx).value().trim().to_lowercase();

        let layout = self.layout();
        let pad = layout.page_pad();
        let mut header = h_flex().w_full().min_w_0().gap_2().items_center().flex_wrap()
            .child(status_pill(cx.theme().green, t.live_badge, true))
            .child(Button::new("docker-refresh").small().outline().icon(Lucide::RefreshCw).label(t.live_reload).disabled(listing)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.terminal_mut().request_docker_list();
                    this.terminal_mut().request_docker_stats();
                    cx.notify();
                })))
            .when(listing || docker.stats_loading, |row| row.child(Spinner::new().small().color(muted)))
            .child(div().flex_1().min_w(px(160.)).max_w(px(280.)).child(Input::new(&self.docker_search)))
            .child(Button::new("docker-network").small().outline().icon(Lucide::Network).label(t.docker_network_create).disabled(busy)
                .tooltip(t.docker_network_tooltip)
                .on_click(cx.listener(|this, _, window, cx| this.open_docker_network_dialog(window, cx))));
        if let Some(containers) = &docker.containers {
            let running = containers.iter().filter(|c| c.running()).count();
            header = header.child(div().text_xs().text_color(muted).child(i18n::docker_count(lang, containers.len(), running)));
        }

        // Totals and ordering, so the heaviest containers stand out.
        let mut usage_bar = h_flex().w_full().gap_2().items_center().flex_wrap();
        let mut sort = h_flex().gap_1().items_center().child(div().text_xs().text_color(muted).child(t.docker_sort_label));
        for (value, label) in [(0u8, t.docker_sort_project), (1, "CPU"), (2, "RAM")] {
            sort = sort.child(Button::new(SharedString::from(format!("docker-sort-{value}"))).xsmall().ghost().label(label)
                .selected(self.docker_sort == value)
                .on_click(cx.listener(move |this, _, _, cx| { this.docker_sort = value; cx.notify(); })));
        }
        usage_bar = usage_bar.child(sort);
        if let Some(stats) = &stats {
            let cpu: f32 = stats.usage.values().map(|usage| usage.cpu).sum();
            let mem: u64 = stats.usage.values().map(|usage| usage.mem_bytes).sum();
            usage_bar = usage_bar.child(div().text_xs().text_color(muted).child(
                i18n::docker_usage_total(lang, cpu, stats.cores * 100, &crate::docker::size_text(mem)),
            ));
        }
        if let Some(error) = &docker.stats_error {
            usage_bar = usage_bar.child(div().flex_1().min_w_0().text_xs().text_color(cx.theme().red).truncate().child(error.clone()));
        } else if !self.live_auto_refresh {
            usage_bar = usage_bar.child(div().text_xs().text_color(muted).child(t.docker_stats_manual));
        }

        let mut list = v_flex().w_full().gap_3();
        if docker.permission_denied() {
            list = list.child(
                v_flex().gap_2()
                    .child(notice_row(Lucide::CircleAlert, cx.theme().yellow, radius, t.docker_permission_hint))
                    .child(h_flex().child(Button::new("docker-setup-group").small().icon(Lucide::KeyRound).label(t.docker_permission_setup)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let msg = i18n::tr_lang(this.lang, "Docker access is ready. Click Reload on the Docker page.", "Akses Docker siap. Klik Muat ulang di halaman Docker.");
                            this.run_in_terminal(format!("sudo usermod -aG docker \"$USER\" && echo '{msg}'"), window, cx);
                        })))),
            );
        } else if let Some(error) = &docker.list_error {
            list = list.child(notice_row(Lucide::CircleAlert, cx.theme().red, radius, error.clone()));
        }

        match &docker.containers {
            None if listing => list = list.child(div().text_sm().text_color(muted).child(t.docker_loading)),
            None => {}
            Some(containers) if containers.is_empty() => list = list.child(div().text_sm().text_color(muted).child(t.docker_empty)),
            Some(containers) => {
                let containers: Vec<_> = containers.iter()
                    .filter(|c| needle.is_empty() || [&c.name, &c.image, &c.project, &c.service].iter().any(|v| v.to_lowercase().contains(&needle)))
                    .cloned().collect();
                if containers.is_empty() {
                    list = list.child(div().text_sm().text_color(muted).child(t.docker_no_match));
                }
                if self.docker_sort == 0 {
                    // Already sorted by project, so each group is one contiguous run.
                    let mut start = 0;
                    while start < containers.len() {
                        let project = containers[start].project.clone();
                        let end = containers[start..].iter().position(|c| c.project != project).map_or(containers.len(), |n| start + n);
                        list = list.child(self.render_docker_group(&containers[start..end], busy, stats.as_ref(), cx));
                        start = end;
                    }
                } else if !containers.is_empty() {
                    // One flat list, heaviest first (stopped containers last).
                    let mut sorted = containers;
                    let usage = |c: &crate::docker::Container| stats.as_ref().and_then(|stats| stats.usage.get(&c.name));
                    if self.docker_sort == 1 {
                        sorted.sort_by(|a, b| usage(b).map_or(-1., |u| u.cpu).total_cmp(&usage(a).map_or(-1., |u| u.cpu)));
                    } else {
                        sorted.sort_by_key(|c| std::cmp::Reverse(usage(c).map_or(0, |u| u.mem_bytes)));
                    }
                    let mut card = v_flex().w_full().gap_2().p_3().rounded(radius).border_1().border_color(cx.theme().border)
                        .child(h_flex().gap_2().items_center()
                            .child(Icon::new(Lucide::Activity).small().text_color(muted))
                            .child(div().text_sm().font_bold().child(if self.docker_sort == 1 { t.docker_sorted_cpu } else { t.docker_sorted_ram })));
                    for container in &sorted {
                        card = card.child(self.render_docker_container(container, busy, stats.as_ref(), true, cx));
                    }
                    list = list.child(card);
                }
            }
        }

        let output = self.render_docker_output(cx);
        v_flex().size_full().min_w_0().p(pad).gap_3()
            .child(tabs)
            .child(header)
            .child(usage_bar)
            .child(div().flex_1().min_h_0().w_full().overflow_y_scrollbar().child(list))
            .children(output)
            .into_any_element()
    }

    /// The Images and Volumes tabs: one list each, read together on first
    /// open, with the same output panel as container actions.
    fn render_docker_resources(&mut self, tabs: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        use crate::docker::Action;
        {
            let docker = &self.terminal().docker;
            if docker.resources.is_none() && docker.resources_error.is_none() && !docker.resources_loading {
                self.terminal_mut().request_docker_resources();
            }
        }
        let t = self.t();
        let lang = self.lang;
        let volumes_tab = self.docker_tab == 2;
        let muted = cx.theme().muted_foreground;
        let radius = cx.theme().radius;
        let docker = &self.terminal().docker;
        let busy = docker.running;
        let loading = docker.resources_loading;
        let needle = self.docker_search.read(cx).value().trim().to_lowercase();
        let matches = |values: &[&str]| needle.is_empty() || values.iter().any(|value| value.to_lowercase().contains(&needle));

        let layout = self.layout();
        let pad = layout.page_pad();
        let stack_res_row = layout.is_narrow_stack();
        let mut header = h_flex().w_full().min_w_0().gap_2().items_center().flex_wrap()
            .child(Button::new("docker-res-refresh").small().outline().icon(Lucide::RefreshCw).label(t.live_reload).disabled(loading)
                .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().request_docker_resources(); cx.notify(); })))
            .when(loading, |row| row.child(Spinner::new().small().color(muted)))
            .child(div().when(layout.is_ultra_narrow(), |d| d.w_full()).when(!layout.is_ultra_narrow(), |d| d.flex_1().min_w(px(140.)).max_w(px(280.))).child(Input::new(&self.docker_search)));
        header = if volumes_tab {
            header
                .child(Button::new("docker-volume-create").small().icon(Lucide::Plus).label(t.docker_volume_create).disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_docker_resource_dialog(true, window, cx))))
                .child(Button::new("docker-volume-prune").small().icon(Lucide::BrushCleaning).label(t.docker_volume_prune).disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_docker_action(Action::VolumePrune, window, cx))))
        } else {
            header
                .child(Button::new("docker-image-pull").small().icon(Lucide::Download).label(t.docker_image_pull).disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_docker_resource_dialog(false, window, cx))))
                .child(Button::new("docker-image-prune").small().icon(Lucide::BrushCleaning).label(t.docker_prune_dangling).disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_docker_action(Action::ImagePrune { all: false }, window, cx))))
                .child(Button::new("docker-image-prune-all").small().icon(Lucide::Trash).label(t.docker_prune_unused).disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_docker_action(Action::ImagePrune { all: true }, window, cx))))
        };

        let disk = docker.resources.as_ref().and_then(|resources| if volumes_tab { resources.volume_disk.clone() } else { resources.image_disk.clone() });
        let summary = h_flex().w_full().gap_2().items_center().flex_wrap()
            .when_some(disk, |row, disk| row.child(Icon::new(Lucide::HardDrive).small().text_color(muted))
                .child(div().text_xs().text_color(muted).child(i18n::docker_disk_usage(lang, &disk))));

        let mut list = v_flex().w_full().gap_2();
        if docker.permission_denied() {
            list = list.child(
                v_flex().gap_2()
                    .child(notice_row(Lucide::CircleAlert, cx.theme().yellow, radius, t.docker_permission_hint))
                    .child(h_flex().child(Button::new("docker-res-setup-group").small().icon(Lucide::KeyRound).label(t.docker_permission_setup)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let msg = i18n::tr_lang(this.lang, "Docker access is ready. Click Reload on the Docker page.", "Akses Docker siap. Klik Muat ulang di halaman Docker.");
                            this.run_in_terminal(format!("sudo usermod -aG docker \"$USER\" && echo '{msg}'"), window, cx);
                        })))),
            );
        } else if let Some(error) = &docker.resources_error {
            list = list.child(notice_row(Lucide::CircleAlert, cx.theme().red, radius, error.clone()));
        }

        let theme = cx.theme();
        let row_bg = theme.muted.opacity(0.35);
        let green = theme.green;
        match &docker.resources {
            None if loading => list = list.child(div().text_sm().text_color(muted).child(t.docker_images_loading)),
            None => {}
            Some(resources) if volumes_tab => {
                let shown: Vec<_> = resources.volumes.iter()
                    .filter(|volume| matches(&[volume.name.as_str(), volume.project.as_str(), volume.used_by.join(" ").as_str()]))
                    .collect();
                list = list.child(div().text_xs().text_color(muted).child(i18n::docker_resource_count(lang, shown.len(), resources.volumes.len())));
                if resources.volumes.is_empty() {
                    list = list.child(div().text_sm().text_color(muted).child(t.docker_volumes_empty));
                } else if shown.is_empty() {
                    list = list.child(div().text_sm().text_color(muted).child(t.docker_resources_no_match));
                }
                for (index, volume) in shown.into_iter().enumerate() {
                    let in_use = !volume.used_by.is_empty();
                    let mountpoint = volume.mountpoint.clone();
                    let remove = Action::VolumeRemove(volume.name.clone());
                    let details = v_flex().flex_1().min_w_0().gap_0p5()
                        .child(h_flex().gap_2().items_center().flex_wrap()
                            .child(Icon::new(Lucide::HardDrive).small().text_color(if in_use { green } else { muted }))
                            .child(div().min_w_0().text_sm().font_bold().truncate().child(volume.name.clone()))
                            .when(volume.anonymous(), |row| row.child(Tag::secondary().small().child(t.docker_volume_anonymous)))
                            .when(!volume.project.is_empty(), |row| row.child(Tag::info().small().child(volume.project.clone())))
                            .when(!in_use, |row| row.child(Tag::warning().small().child(t.docker_image_unused))))
                        .child(div().text_xs().font_family("monospace").text_color(muted).truncate().child(format!("{} · {}", volume.driver, volume.mountpoint)))
                        .when(in_use, |details| details.child(div().text_xs().text_color(muted).truncate().child(i18n::docker_used_by(lang, &volume.used_by))));
                    let actions = h_flex().gap_1().flex_shrink_0()
                        .child(Button::new(("volume-copy", index)).small().ghost().icon(Lucide::Copy).tooltip(t.docker_copy_mountpoint)
                            .on_click(move |_, window, cx| {
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(mountpoint.clone()));
                                window.push_notification(t.docker_copied, cx);
                            }))
                        .child(Button::new(("volume-remove", index)).small().ghost().icon(Lucide::Trash).disabled(busy || in_use)
                            .tooltip(if in_use { i18n::docker_in_use_delete(lang, &volume.used_by) } else { t.docker_volume_remove.to_string() })
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(remove.clone(), window, cx))));
                    let row_el: AnyElement = if stack_res_row {
                        v_flex().w_full().min_w_0().gap_2().p_2p5().rounded(radius).bg(row_bg).child(details).child(actions).into_any_element()
                    } else {
                        h_flex().w_full().min_w_0().gap_3().items_start().p_2().rounded(radius).bg(row_bg).child(details).child(actions).into_any_element()
                    };
                    list = list.child(row_el);
                }
            }
            Some(resources) => {
                let shown: Vec<_> = resources.images.iter()
                    .filter(|image| matches(&[image.repository.as_str(), image.tag.as_str(), image.id.as_str(), image.used_by.join(" ").as_str()]))
                    .collect();
                list = list.child(div().text_xs().text_color(muted).child(i18n::docker_resource_count(lang, shown.len(), resources.images.len())));
                if resources.images.is_empty() {
                    list = list.child(div().text_sm().text_color(muted).child(t.docker_images_empty));
                } else if shown.is_empty() {
                    list = list.child(div().text_sm().text_color(muted).child(t.docker_resources_no_match));
                }
                for (index, image) in shown.into_iter().enumerate() {
                    let in_use = !image.used_by.is_empty();
                    let reference = image.reference();
                    let remove = Action::ImageRemove(reference.clone());
                    let details = v_flex().flex_1().min_w_0().gap_0p5()
                        .child(h_flex().gap_2().items_center().flex_wrap()
                            .child(Icon::new(Lucide::Layers).small().text_color(if in_use { green } else { muted }))
                            .child(div().min_w_0().text_sm().font_bold().truncate().child(if image.dangling() { t.docker_image_untagged.to_string() } else { reference.clone() }))
                            .when(!in_use, |row| row.child(Tag::warning().small().child(t.docker_image_unused))))
                        .child(div().text_xs().text_color(muted).child(format!("{} · {} · {}", image.short_id(), image.created, image.size)))
                        .when(in_use, |details| details.child(div().text_xs().text_color(muted).truncate().child(i18n::docker_used_by(lang, &image.used_by))));
                    let mut actions = h_flex().gap_1().flex_shrink_0();
                    if !image.dangling() {
                        let pull = Action::ImagePull(reference.clone());
                        actions = actions.child(Button::new(("image-pull", index)).small().ghost().icon(Lucide::Download).tooltip(t.docker_image_update).disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.run_docker_action(pull.clone(), cx))));
                    }
                    actions = actions.child(Button::new(("image-remove", index)).small().ghost().icon(Lucide::Trash).disabled(busy || in_use)
                        .tooltip(if in_use { i18n::docker_in_use_delete(lang, &image.used_by) } else { t.docker_image_remove.to_string() })
                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(remove.clone(), window, cx))));
                    let row_el: AnyElement = if stack_res_row {
                        v_flex().w_full().min_w_0().gap_2().p_2p5().rounded(radius).bg(row_bg).child(details).child(actions).into_any_element()
                    } else {
                        h_flex().w_full().min_w_0().gap_3().items_start().p_2().rounded(radius).bg(row_bg).child(details).child(actions).into_any_element()
                    };
                    list = list.child(row_el);
                }
            }
        }

        let output = self.render_docker_output(cx);
        v_flex().size_full().min_w_0().p(pad).gap_3()
            .child(tabs)
            .child(header)
            .child(summary)
            .child(div().flex_1().min_h_0().w_full().overflow_y_scrollbar().child(list))
            .children(output)
            .into_any_element()
    }

    /// One Compose project (or the standalone containers) as a card.
    #[inline(never)]
    fn render_docker_group(&self, containers: &[crate::docker::Container], busy: bool, stats: Option<&crate::docker::Stats>, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let muted = cx.theme().muted_foreground;
        let cyan = cx.theme().cyan;
        let project = containers.iter().find_map(|c| c.project());
        let mut card = surface_card(cx).gap_2p5().p_3p5();
        let mut title = h_flex().w_full().min_w_0().gap_2().items_center().flex_wrap()
            .child(icon_tile(if project.is_some() { Lucide::Layers } else { Lucide::Container }, cyan, 26.))
            .child(div().text_sm().font_bold().child(match &project {
                Some(project) => project.name.clone(),
                None if containers[0].project.is_empty() => t.docker_standalone.to_string(),
                None => containers[0].project.clone(),
            }));
        if let Some(project) = project {
            title = title.child(div().flex_1().min_w_0().text_xs().font_family("monospace").text_color(muted).truncate().child(project.working_dir.clone()));
            let up = crate::docker::Action::ComposeUp { project: project.clone(), service: None };
            let down = crate::docker::Action::ComposeDown(project.clone());
            title = title
                .child(Button::new(SharedString::from(format!("dk-up-{}", project.name))).small().icon(Lucide::Hammer).label(t.docker_rebuild).disabled(busy)
                    .tooltip(t.docker_rebuild_tooltip)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(up.clone(), window, cx))))
                .child(Button::new(SharedString::from(format!("dk-down-{}", project.name))).small().danger().icon(Lucide::PowerOff).label(t.docker_down).disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(down.clone(), window, cx))));
        }
        card = card.child(title);
        for container in containers {
            card = card.child(self.render_docker_container(container, busy, stats, false, cx));
        }
        card.into_any_element()
    }

    /// `show_project`: in the flat CPU/RAM-sorted list, each row names its
    /// Compose project since the project cards are not shown.
    #[inline(never)]
    fn render_docker_container(&self, container: &crate::docker::Container, busy: bool, stats: Option<&crate::docker::Stats>, show_project: bool, cx: &mut Context<Self>) -> AnyElement {
        use crate::docker::Action;
        let t = self.t();
        let muted = cx.theme().muted_foreground;
        let theme = cx.theme();
        let color = match container.state.as_str() {
            "running" => theme.green,
            "restarting" | "paused" | "created" => theme.yellow,
            "exited" | "dead" => theme.red,
            _ => muted,
        };
        let name = container.name.clone();
        let running = container.running();
        let id = |action: &str| SharedString::from(format!("dk-{action}-{name}"));

        let mut actions = h_flex().gap_1().flex_wrap().flex_shrink_0();
        let logs = Action::Logs(name.clone());
        actions = actions.child(Button::new(id("logs")).small().ghost().icon(Lucide::ScrollText).tooltip(t.docker_logs).disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| this.run_docker_action(logs.clone(), cx))));
        if running {
            let restart = Action::Restart(name.clone());
            let stop = Action::Stop(name.clone());
            let exec_name = name.clone();
            actions = actions
                .child(Button::new(id("restart")).small().ghost().icon(Lucide::RotateCw).tooltip(t.docker_restart).disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(restart.clone(), window, cx))))
                .child(Button::new(id("stop")).small().ghost().icon(Lucide::Square).tooltip(t.docker_stop).disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(stop.clone(), window, cx))))
                .child(Button::new(id("exec")).small().ghost().icon(Lucide::SquareTerminal).tooltip(t.docker_exec).disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_docker_exec_dialog(exec_name.clone(), window, cx))));
            if let Some(command) = container.reload_command() {
                let reload = Action::Exec { container: name.clone(), command: command.into() };
                actions = actions.child(Button::new(id("reload")).small().ghost().icon(Lucide::RefreshCw).tooltip(i18n::docker_reload_tooltip(self.lang, command)).disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.run_docker_action(reload.clone(), cx))));
            }
            if let Some(kind) = container.db_kind() {
                let browse_name = name.clone();
                actions = actions.child(Button::new(id("browse")).small().ghost().icon(Lucide::Table).tooltip(t.docker_browse_data)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_db_browser(browse_name.clone(), kind, cx))));
                let target = container.clone();
                actions = actions.child(Button::new(id("backup")).small().ghost().icon(Lucide::DatabaseBackup).tooltip(t.docker_backup).disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.start_docker_backup(target.clone(), window, cx))));
            }
        } else {
            let start = Action::Start(name.clone());
            actions = actions.child(Button::new(id("start")).small().ghost().icon(Lucide::Play).tooltip(t.docker_start).disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.run_docker_action(start.clone(), cx))));
            let remove = Action::ContainerRemove(name.clone());
            actions = actions.child(Button::new(id("remove")).small().ghost().danger().icon(Lucide::Trash).tooltip(t.docker_delete_container).disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(remove.clone(), window, cx))));
        }
        if container.is_stalwart() {
            let setup_name = name.clone();
            actions = actions.child(Button::new(id("stalwart")).small().ghost().icon(Lucide::Mail).tooltip(t.stalwart_open)
                .on_click(cx.listener(move |this, _, _, cx| this.open_stalwart(setup_name.clone(), cx))));
        }
        if let (Some(project), false) = (container.project(), container.service.is_empty()) {
            let rebuild = Action::ComposeUp { project, service: Some(container.service.clone()) };
            actions = actions.child(Button::new(id("rebuild")).small().ghost().icon(Lucide::Hammer).tooltip(i18n::docker_rebuild_service(self.lang, &container.service)).disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.confirm_docker_action(rebuild.clone(), window, cx))));
        }

        let mut details = v_flex().flex_1().min_w_0().gap_0p5()
            .child(h_flex().gap_2().items_center().flex_wrap()
                .child(div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(color).flex_shrink_0())
                .child(div().text_sm().font_bold().child(container.name.clone()))
                .when(show_project && !container.project.is_empty(), |row| row.child(Tag::secondary().small().child(container.project.clone())))
                .child(div().text_xs().text_color(color).child(container.status.clone())))
            .child(div().text_xs().font_family("monospace").text_color(muted).truncate().child(container.image.clone()));
        let mappings = container.port_mappings();
        if !mappings.is_empty() {
            details = details.child(port_groups(&mappings, t, cx));
        }
        // CPU is per core in Docker (up to 100% × cores), so its bar is
        // scaled to the whole host; RAM is against the container's limit.
        if let (true, Some(stats)) = (running, stats) {
            if let Some(usage) = stats.usage.get(&container.name) {
                let capacity = (stats.cores * 100) as f32;
                details = details.child(
                    h_flex().pt_1().gap_4().items_center().flex_wrap()
                        .child(usage_meter("CPU", usage.cpu / capacity, format!("{:.1}%", usage.cpu), cx))
                        .child(usage_meter("RAM", usage.mem_percent / 100., format!("{} ({:.1}%)", usage.mem_text, usage.mem_percent), cx))
                        .child(div().text_xs().text_color(muted).child(i18n::docker_io(self.lang, &usage.net, &usage.block))),
                );
            }
        }
        let stacked_row = self.layout().content_w < 540.0;
        let row_bg = theme.muted.opacity(0.32);
        let row_border = theme.border.opacity(0.6);
        if stacked_row {
            v_flex().w_full().min_w_0().gap_2().p_2p5().rounded(px(9.)).bg(row_bg).border_1().border_color(row_border)
                .child(details)
                .child(actions)
                .into_any_element()
        } else {
            h_flex().w_full().min_w_0().gap_3().items_start().p_2p5().rounded(px(9.)).bg(row_bg).border_1().border_color(row_border)
                .child(details)
                .child(actions)
                .into_any_element()
        }
    }

    /// Docked output of the current/last action; hidden until one runs.
    fn render_docker_output(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.t();
        let docker = &self.terminal().docker;
        if docker.title.is_empty() { return None; }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut bar = h_flex().w_full().gap_2().items_center()
            .child(Icon::new(Lucide::SquareTerminal).small().text_color(muted))
            .child(div().flex_1().min_w_0().text_xs().font_family("monospace").truncate().child(docker.title.clone()));
        bar = match &docker.result {
            // Logs: tampilkan toggle switch Follow (ON/OFF) dan tombol Close.
            _ if docker.follow && docker.log_container.is_some() => {
                let is_following = docker.running && !docker.stopping;
                let container = docker.log_container.clone().unwrap_or_default();
                let toggle_color = if is_following { theme.green } else { theme.muted_foreground };
                let toggle_track = h_flex().flex_none().w(px(32.)).h(px(16.)).p(px(2.)).rounded(px(8.))
                    .bg(toggle_color)
                    .when(is_following, |track| track.justify_end())
                    .child(div().size(px(12.)).rounded(px(6.)).bg(white()));
                let follow_toggle = h_flex().id("docker-follow-toggle").gap_2().items_center().cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.terminal().docker.running {
                            this.terminal_mut().stop_docker();
                        } else if !container.is_empty() {
                            let _ = this.terminal_mut().run_docker(crate::docker::Action::Logs(container.clone()));
                        }
                        cx.notify();
                    }))
                    .when(is_following, |row| row.child(Spinner::new().small().color(muted)))
                    .child(div().text_xs().font_semibold().text_color(toggle_color)
                        .child(if is_following { t.docker_following } else { "Follow: Off" }))
                    .child(toggle_track);
                bar.child(follow_toggle)
                    .child(Button::new("docker-close-logs").small().icon(Lucide::X).label(t.docker_close)
                        .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().close_docker_output(); cx.notify(); })))
            }
            _ if docker.running => bar
                .child(Spinner::new().small().color(muted))
                .child(div().text_xs().text_color(muted).child(match (docker.stopping, docker.downloaded) {
                    (true, _) => t.docker_stopping.to_string(),
                    (false, Some(bytes)) => i18n::docker_downloading(self.lang, &crate::docker::size_text(bytes)),
                    (false, None) => t.docker_running.to_string(),
                }))
                .child(Button::new("docker-stop-task").small().danger().icon(Lucide::CircleStop).label(t.docker_stop_task).disabled(docker.stopping)
                    .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().stop_docker(); cx.notify(); }))),
            // A finished backup: open its folder in the system file manager.
            Some(Ok(())) if docker.saved_to.is_some() => {
                let path = docker.saved_to.clone().unwrap_or_default();
                bar.child(Tag::success().small().child(t.docker_done))
                    .child(Button::new("docker-reveal-backup").small().icon(Lucide::FolderOpen).label(t.docker_show_backup)
                        .on_click(move |_, _, cx| cx.reveal_path(&path)))
            }
            Some(Ok(())) => bar.child(Tag::success().small().child(t.docker_done)),
            Some(Err(error)) => bar.child(div().max_w(px(360.)).text_xs().text_color(theme.red).truncate().child(error.clone())),
            None => bar,
        };
        if !docker.output.is_empty() {
            let copied = docker.output.clone();
            bar = bar.child(
                Button::new("docker-copy-output").small().ghost().icon(Lucide::Copy).label("Copy")
                    .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()))),
            );
        }
        if !docker.running && !(docker.follow && docker.log_container.is_some()) {
            bar = bar.child(Button::new("docker-clear-output").small().ghost().icon(Lucide::X).tooltip(t.docker_close_output)
                .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().close_docker_output(); cx.notify(); })));
        }
        Some(
            v_flex().w_full().h(px(300.)).flex_shrink_0().gap_2().p_3().rounded(theme.radius).border_1().border_color(theme.border).bg(theme.secondary)
                .child(bar)
                .child(
                    div().flex_1().min_h_0().w_full().rounded(theme.radius).border_1().border_color(theme.border).overflow_hidden()
                        .child(
                            gpui_kit::component::input::Editor::new(&self.docker_output_editor)
                                .font_family(theme.mono_font_family.clone())
                                .h_full(),
                        ),
                )
                .into_any_element(),
        )
    }

    fn request_git_auth(&mut self, request: crate::git_auth::Request, cx: &mut Context<Self>) {
        self.git_auth.error = None;
        if let Err(error) = self.terminal_mut().request_git(request) {
            self.git_auth.error = Some(error);
        }
        cx.notify();
    }

    fn handle_git_result(&mut self, result: Result<crate::git_auth::Reply, String>, cx: &mut Context<Self>) {
        use crate::git_auth::Reply;
        match result {
            // A reply for a provider the user has since switched away from is
            // stale and would show the wrong account.
            Ok(Reply::Status(status)) if status.provider == self.git_auth.provider => {
                if status.known_host { self.git_auth.fingerprint = None; }
                self.git_auth.status = Some(status);
                self.git_auth.error = None;
            }
            Ok(Reply::Fingerprint(provider, fingerprint)) if provider == self.git_auth.provider => {
                self.git_auth.fingerprint = Some(fingerprint);
                self.git_auth.error = None;
            }
            Ok(_) => {}
            Err(error) => self.git_auth.error = Some(error),
        }
        cx.notify();
    }

    fn set_git_provider(&mut self, provider: crate::git_auth::Provider, cx: &mut Context<Self>) {
        if self.git_auth.provider == provider { return; }
        self.git_auth = GitAuthUi { provider, ..GitAuthUi::default() };
        self.request_git_auth(crate::git_auth::Request::Status(provider), cx);
    }

    /// Checks the current provider's login once per host (the result is
    /// cached in `git_auth` until the host changes or the user re-checks).
    fn ensure_git_auth_checked(&mut self, cx: &mut Context<Self>) {
        if self.git_auth.status.is_none() && self.git_auth.error.is_none() && !self.terminal().git_busy && self.terminal().connected {
            let provider = self.git_auth.provider;
            self.request_git_auth(crate::git_auth::Request::Status(provider), cx);
        }
    }

    fn open_git_account_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_git_auth_checked(cx);
        let entity = cx.entity();
        let t = self.t();
        let lang = self.lang;
        window.open_dialog(cx, move |dialog, _, cx| {
            // Rebuilt every frame while open, so it follows each wizard step
            // (scan → trust → keygen → test) as the server replies arrive.
            let body = git_account_body(&entity, t, lang, cx);
            dialog
                .title(t.git_account_title)
                .width(px(580.))
                .child(body)
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .child(gpui_kit::component::dialog::DialogClose::new().child(Button::new("git-account-close").label(t.git_account_close))),
                )
        });
    }

    fn render_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let host = self.editor_host_string();
        let online = self.terminal().connected && host.is_some();
        let owner = host.clone().unwrap_or_default();
        if online {
            if self.explorer_owner != owner {
                self.explorer_initialized = false;
                self.explorer_nodes.clear();
                self.explorer_expanded.clear();
                self.explorer_error = None;
                self.explorer_owner = owner;
                self.fs_clipboard = None;
                self.fs_message = None;
                self.import_queue.clear();
                self.import_total = 0;
                self.import_reveal.clear();
                self.git_clone_target = None;
                self.git_auth = GitAuthUi::default();
                self.explorer_selected = None;
                self.compose_pending = None;
            }
            if !self.explorer_initialized && !self.terminal().file_busy {
                self.explorer_initialized = true;
                self.explorer_expanded.insert("~".into());
                self.fetch_tree_node("~".into(), String::new(), window, cx);
            }
        } else {
            self.explorer_initialized = false;
            self.explorer_nodes.clear();
            self.explorer_expanded.clear();
        }

        // `start_maintenance` sets `update_running` synchronously, so this
        // only fires once the clone's channel has actually ended (success,
        // failure, or disconnect); waits for the listing channel to be free
        // so the refresh below is not silently skipped.
        if self.git_clone_target.is_some() && !self.terminal().update_running && !self.terminal().file_busy {
            if let Some((parent, target)) = self.git_clone_target.take() {
                let result = self.terminal().update_result.clone().unwrap_or_default();
                if self.terminal().update_ok {
                    self.set_fs_info(result);
                    self.explorer_expanded.insert(target);
                } else {
                    // Only the success path expands the target: on failure
                    // the folder usually does not exist, and listing it
                    // surfaced as a confusing "No such file" Explorer error.
                    self.set_fs_error(format!("{result} {}", self.t().git_clone_failed_hint));
                }
                self.explorer_expanded.insert(parent);
                self.refresh_tree(window, cx);
            }
        }

        // The Move/Chmod dialog was closed (Cancel, X, or overlay click).
        if (self.move_picker.is_some() || self.chmod_ui.is_some()) && !window.has_active_dialog(cx) {
            self.move_picker = None;
            self.chmod_ui = None;
        }

        let panel = self.render_explorer_panel(cx);
        let document = self.render_editor_document(online, host.as_deref(), window, cx);
        let layout = self.layout();
        let pad = layout.page_pad();
        let lang = self.lang;

        if layout.split_stacked() {
            let show_explorer = self.narrow_pane_open;
            let dirty = !self.editor_path.is_empty() && self.editor_text.read(cx).value().to_string() != self.editor_original;
            let editor_tab_label: SharedString = if self.editor_path.is_empty() {
                i18n::tr_lang(lang, "Editor", "Editor").into()
            } else {
                let fname = self.editor_path.rsplit('/').next().unwrap_or(&self.editor_path);
                if dirty { format!("{fname} •").into() } else { fname.to_string().into() }
            };
            let explorer_btn = Button::new("editor-tab-explorer").small().flex_1().icon(Lucide::FolderTree).label(self.t().editor_explorer_heading);
            let explorer_btn = if show_explorer { explorer_btn.primary() } else { explorer_btn.ghost() };
            let editor_btn = Button::new("editor-tab-document").small().flex_1().icon(Lucide::FileCode).label(editor_tab_label);
            let editor_btn = if !show_explorer { editor_btn.primary() } else { editor_btn.ghost() };

            let switcher = h_flex().w_full().min_w_0().gap_1().p_1().rounded(px(10.))
                .bg(cx.theme().background).border_1().border_color(cx.theme().border)
                .child(explorer_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.narrow_pane_open = true;
                    cx.notify();
                })))
                .child(editor_btn.on_click(cx.listener(|this, _, _, cx| {
                    this.narrow_pane_open = false;
                    cx.notify();
                })));

            let active_view: AnyElement = if show_explorer {
                surface_card(cx).flex_1().min_h_0().w_full().overflow_y_scrollbar().child(panel).into_any_element()
            } else {
                div().flex_1().min_h_0().min_w_0().w_full().child(document).into_any_element()
            };

            return v_flex().size_full().min_w_0().p(pad).gap_2p5()
                .child(switcher)
                .child(active_view)
                .into_any_element();
        }

        v_flex().size_full().min_w_0().p(pad).gap_3()
            .child(
                div().flex_1().min_h_0().min_w_0().w_full().child(
                    h_resizable("file-editor-split")
                        .child(resizable_panel().size(px(300.)).size_range(px(210.)..px(540.)).child(
                            surface_card(cx).h_full().overflow_y_scrollbar().child(panel),
                        ))
                        .child(resizable_panel().child(div().flex_1().min_w_0().h_full().pl_2().child(document))),
                ),
            )
            .into_any_element()
    }

    fn render_explorer_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let radius = cx.theme().radius;
        if !self.terminal().connected {
            return div().w_full().p_4()
                .child(
                    Empty::new().header(
                        EmptyHeader::new()
                            .media(
                                EmptyMedia::new().with_variant(EmptyMediaVariant::Icon)
                                    .child(Icon::new(Lucide::FolderOpen)),
                            )
                            .title(EmptyTitle::new().child(t.editor_explorer_heading))
                            .description(EmptyDescription::new().child(t.editor_connect_hint)),
                    ),
                )
                .into_any_element();
        }
        let enabled = !self.terminal().file_busy;
        // The file-manager toolbar/context menu run on their own SSH channel
        // (`Terminal::fs_busy`), independent of the tree-navigation/open-file
        // channel above, so they get their own enabled flag rather than
        // blocking on (or being blocked by) an unrelated read/save.
        let fs_enabled = !self.terminal().fs_busy;
        // Git clone runs on the maintenance channel (Update System, app
        // installs), which allows only one operation at a time.
        let can_clone = self.terminal().can_maintain();
        let root_path = if self.explorer_root.is_empty() { "~".to_string() } else { self.explorer_root.clone() };
        let header = h_flex().items_center().gap_2()
            .child(Icon::new(Lucide::FolderTree).text_color(cx.theme().blue))
            .child(div().flex_1().text_sm().font_bold().child(t.editor_explorer_heading))
            .child(Button::new("exp-refresh").small().ghost().disabled(!enabled).icon(Lucide::RefreshCw).tooltip(t.live_reload)
                .on_click(cx.listener(|this, _, window, cx| this.refresh_tree(window, cx))));
        // Where New file / New folder / Import / Git clone / Paste will land.
        // Shown in the breadcrumb (last 3 segments, so deep paths still fit);
        // clicking it goes back to targeting the root.
        let target_dir = self.explorer_target_dir();
        let segments: Vec<&str> = target_dir.split('/').filter(|segment| !segment.is_empty()).collect();
        let shown: Vec<SharedString> = if segments.len() > 3 {
            std::iter::once(SharedString::from("…"))
                .chain(segments[segments.len() - 3..].iter().map(|segment| SharedString::from(segment.to_string())))
                .collect()
        } else {
            segments.iter().map(|segment| SharedString::from(segment.to_string())).collect()
        };
        let target_tooltip = i18n::explorer_target_tooltip(self.lang, &target_dir);
        let root_row = h_flex().id("explorer-target").gap_2().items_center().px_2().py_1().rounded(radius).bg(cx.theme().muted)
            .cursor_pointer()
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(target_tooltip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| { this.explorer_selected = None; cx.notify(); }))
            .child(Icon::new(if self.explorer_selected.is_some() { Lucide::FolderOpen } else { Lucide::HardDrive }).small().text_color(muted))
            .child(
                div().flex_1().min_w_0().child(
                    Breadcrumb::new().text_xs().font_family("monospace").children(shown.into_iter().map(BreadcrumbItem::new)),
                ),
            );
        let toolbar_root = target_dir.clone();
        let paste_root = target_dir.clone();
        // Icon-only with tooltips so all actions fit on one line of a narrow
        // panel; `flex_wrap` still lets them flow if it gets narrower still.
        let mut toolbar = h_flex().w_full().flex_wrap().items_center().gap_1()
            .child(Button::new("exp-new-file").small().ghost().icon(Lucide::FilePlus).tooltip(t.fs_toolbar_new_file).disabled(!fs_enabled)
                .on_click(cx.listener({
                    let parent = toolbar_root.clone();
                    move |this, _, window, cx| this.open_new_file_dialog(parent.clone(), window, cx)
                })))
            .child(Button::new("exp-new-folder").small().ghost().icon(Lucide::FolderPlus).tooltip(t.fs_toolbar_new_folder).disabled(!fs_enabled)
                .on_click(cx.listener({
                    let parent = toolbar_root.clone();
                    move |this, _, window, cx| this.open_new_folder_dialog(parent.clone(), window, cx)
                })))
            .child(Button::new("exp-import-file").small().ghost().icon(Lucide::Upload).tooltip(t.fs_toolbar_import_file).disabled(!fs_enabled)
                .on_click(cx.listener({
                    let parent = toolbar_root.clone();
                    move |this, _, window, cx| this.start_import(parent.clone(), false, window, cx)
                })))
            .child(Button::new("exp-import-folder").small().ghost().icon(Lucide::FolderUp).tooltip(t.fs_toolbar_import_folder).disabled(!fs_enabled)
                .on_click(cx.listener({
                    let parent = toolbar_root.clone();
                    move |this, _, window, cx| this.start_import(parent.clone(), true, window, cx)
                })))
            .child(Button::new("exp-git-clone").small().ghost().icon(Lucide::GitBranch).tooltip(t.git_clone_toolbar).disabled(!can_clone)
                .on_click(cx.listener({
                    let parent = toolbar_root.clone();
                    move |this, _, window, cx| this.open_git_clone_dialog(parent.clone(), window, cx)
                })));
        if self.fs_clipboard.is_some() {
            toolbar = toolbar.child(
                Button::new("exp-paste").small().ghost().icon(Lucide::ClipboardPaste).tooltip(t.fs_toolbar_paste).disabled(!fs_enabled)
                    .on_click(cx.listener(move |this, _, _, cx| this.paste_into(paste_root.clone(), cx))),
            );
        }
        let search_row = h_flex().gap_2()
            .child(div().flex_1().min_w_0().child(Input::new(&self.explorer_query).prefix(Icon::new(Lucide::Search).small().text_color(muted))))
            .child(Button::new("exp-search").small().disabled(!enabled).icon(Lucide::Search).label(t.editor_search)
                .on_click(cx.listener(|this, _, window, cx| this.refresh_tree(window, cx))));
        let hidden_row = Checkbox::new("exp-hidden").label(t.editor_show_hidden).checked(self.explorer_show_hidden)
            .on_change(cx.listener(|this, value, window, cx| {
                this.explorer_show_hidden = *value;
                this.refresh_tree(window, cx);
            }));

        // `flex_1` (inside the flex-column scroll content, which is at least
        // as tall as the column) stretches the panel down to the bottom, so
        // the blank space under the tree is part of the clickable tree area.
        // A percentage height (`min_h_full`) does not resolve there.
        let mut panel = v_flex().w_full().flex_1().gap_3().p_3()
            .child(header).child(root_row)
            .child(toolbar)
            .child(search_row).child(hidden_row);

        if self.git_clone_target.is_some() && self.terminal().update_running {
            panel = panel.child(
                h_flex().gap_1().items_center()
                    .child(Spinner::new().small().color(muted))
                    .child(div().flex_1().min_w_0().text_xs().text_color(muted).child(i18n::maintenance_running(self.lang, &self.terminal().task_title))),
            );
        }
        if let Some(message) = &self.fs_message {
            panel = panel.child(if self.fs_message_error {
                notice_row(Lucide::TriangleAlert, cx.theme().red, radius, message.clone()).into_any_element()
            } else {
                icon_note(Lucide::Info, muted, message.clone()).into_any_element()
            });
        }
        if let Some(error) = &self.explorer_error {
            panel = panel.child(notice_row(Lucide::TriangleAlert, cx.theme().red, radius, error.clone()));
        }

        let rows = self.render_tree_node(&root_path, 0, enabled, muted, cx);
        // Clicking empty space (not a row) drops the selection, so New
        // file/folder, Import and Git clone target the root folder again.
        panel = panel.child(
            v_flex().id("explorer-tree").flex_1().gap_1().pt_2().border_t_1().border_color(border)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.explorer_selected.take().is_some() { cx.notify(); }
                }))
                .children(rows),
        );
        panel.into_any_element()
    }

    /// Renders one tree branch: the cached listing at `path` (or a few
    /// skeleton bars if its `Request::List` hasn't come back yet) plus, for
    /// each expanded subfolder, its own branch recursively.
    ///
    /// Deliberately thin: this is the only function that recurses (once per
    /// open folder level), so every row's element building lives in
    /// `render_tree_row`/`tree_note_row`, which return before the next level
    /// is visited. With the row code inlined here, each level's frame was
    /// large enough in a debug build that three open levels overflowed the
    /// 1 MB Windows main-thread stack.
    fn render_tree_node(&mut self, path: &str, depth: usize, enabled: bool, muted: Hsla, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(directory) = self.explorer_nodes.get(path).cloned() else {
            return tree_loading_rows(depth);
        };
        let t = self.t();
        let lang = self.lang;
        let mut rows: Vec<AnyElement> = Vec::new();
        if !directory.query.is_empty() {
            rows.push(tree_note_row(depth, Lucide::Search, muted, i18n::search_query_note(lang, &directory.query)));
        }
        if directory.entries.is_empty() {
            rows.push(tree_note_row(depth, Lucide::FolderOpen, muted, t.editor_empty_folder));
        }
        for entry in &directory.entries {
            let target_path = child_path(&directory.path, &entry.name);
            let expanded = entry.directory() && self.explorer_expanded.contains(&target_path);
            rows.push(self.render_tree_row(entry, &target_path, depth, expanded, enabled, muted, cx));
            if expanded {
                rows.extend(self.render_tree_node(&target_path, depth + 1, enabled, muted, cx));
            }
        }
        if directory.truncated {
            rows.push(tree_note_row(depth, Lucide::TriangleAlert, cx.theme().yellow, t.editor_truncated_note));
        }
        if directory.skipped > 0 {
            rows.push(tree_note_row(depth, Lucide::Info, muted, i18n::non_utf8_skipped(lang, directory.skipped)));
        }
        rows
    }

    /// One Explorer row (icon, name, size/kind, click + right-click menu).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn render_tree_row(&mut self, entry: &crate::remote_directory::Entry, target_path: &str, depth: usize, expanded: bool, enabled: bool, muted: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let fs_enabled = !self.terminal().fs_busy;
        let can_clone = self.terminal().can_maintain();
        let indent = px(depth as f32 * 20.0 + 4.0);
        let target_path = target_path.to_string();
        {
            let is_dir = entry.directory();
            let openable = entry.openable();
            let size = size_label(entry, t);
            let kind = entry.kind.clone();
            let detail = i18n::entry_detail(lang, &entry.permissions, &size, &entry.modified, if entry.target.is_empty() { "-" } else { &entry.target });
            let row_id = SharedString::from(format!("tree-{target_path}"));
            let is_open_file = !is_dir && self.editor_path == target_path;
            let is_open_dirty = is_open_file && self.editor_text.read(cx).value().to_string() != self.editor_original;
            let ext = entry.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            let (type_icon, type_color) = if is_dir {
                (if expanded { Lucide::FolderOpen } else { Lucide::Folder }, cx.theme().blue)
            } else if entry.kind == "link" {
                (Lucide::FileSymlink, cx.theme().magenta)
            } else {
                match ext.as_deref() {
                    Some("txt" | "md" | "markdown" | "log" | "csv" | "tsv" | "rst") => (Lucide::FileText, muted),
                    Some(_) => (Lucide::FileCode, cx.theme().cyan),
                    None => (Lucide::File, muted),
                }
            };
            let chevron = is_dir.then_some(if expanded { Lucide::ChevronDown } else { Lucide::ChevronRight });
            let is_selected = self.explorer_selected.as_ref().is_some_and(|(selected, _)| *selected == target_path);
            let mut row = h_flex().id(row_id).gap_2().items_center().pl(indent).pr_1().rounded(cx.theme().radius)
                .when(is_open_file, |el| el.bg(cx.theme().blue.opacity(0.12)))
                .when(is_selected, |el| el.bg(cx.theme().list_active))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx));
            row = row.when(openable && enabled, |el| {
                let target_path = target_path.clone();
                el.cursor_pointer().hover(|s| s.bg(cx.theme().sidebar_accent)).on_click(cx.listener(move |this, _, window, cx| {
                    // Keeps the tree area's "click empty space = root" handler
                    // from clearing the selection this click just made.
                    cx.stop_propagation();
                    this.explorer_selected = Some((target_path.clone(), is_dir));
                    if is_dir { this.toggle_tree_node(target_path.clone(), window, cx); } else { this.select_remote_file(target_path.clone(), window, cx); }
                    cx.notify();
                }))
            });
            let menu_path = target_path.clone();
            let menu_entity = cx.entity();
            let clipboard_set = self.fs_clipboard.is_some();
            let is_compose = !is_dir && entry.kind == "file" && is_compose_file(&entry.name);
            let is_git = is_dir && entry.git;
            let is_link = entry.kind == "link" || entry.kind == "dirlink";
            let current_mode = mode_from_filemode(&entry.permissions);
            // A plain `let` closure (not inlined into `.context_menu(...)`)
            // because `ContextMenuExt::context_menu` returns a wrapper type
            // (`ContextMenu<_>`, not `Self`), which `row = row.when(...)`
            // reassignment cannot accept - this builder is applied once,
            // last, right when `row` turns into `AnyElement` below.
            let menu_builder = move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| -> PopupMenu {
                let mut menu = menu;
                if is_dir {
                    menu = menu
                        .item(PopupMenuItem::new(t.fs_menu_open_terminal).icon(Lucide::SquareTerminal).on_click({
                            let entity = menu_entity.clone();
                            let path = menu_path.clone();
                            move |_, window, cx| entity.update(cx, |this, cx| this.open_folder_in_terminal(path.clone(), window, cx))
                        }));
                    // Only on repository roots (the listing reports `.git`).
                    if is_git {
                        let git_entity = menu_entity.clone();
                        let git_path = menu_path.clone();
                        menu = menu.submenu_with_icon(Some(Icon::new(Lucide::GitBranch)), t.git_menu, window, cx, move |submenu, _, _| {
                            submenu
                                .item(PopupMenuItem::new(t.git_status).icon(Lucide::Info).on_click({
                                    let entity = git_entity.clone();
                                    let path = git_path.clone();
                                    move |_, window, cx| entity.update(cx, |this, cx| this.run_git_in(path.clone(), "status", window, cx))
                                }))
                                .item(PopupMenuItem::new(t.git_pull).icon(Lucide::ArrowDown).on_click({
                                    let entity = git_entity.clone();
                                    let path = git_path.clone();
                                    move |_, window, cx| entity.update(cx, |this, cx| this.run_git_in(path.clone(), "pull", window, cx))
                                }))
                                .item(PopupMenuItem::new(t.git_push).icon(Lucide::ArrowUp).on_click({
                                    let entity = git_entity.clone();
                                    let path = git_path.clone();
                                    move |_, window, cx| entity.update(cx, |this, cx| this.confirm_git_push(path.clone(), window, cx))
                                }))
                        });
                    }
                    menu = menu
                        .item(PopupMenuItem::separator())
                        .item(PopupMenuItem::new(t.fs_menu_new_file).icon(Lucide::FilePlus).disabled(!fs_enabled).on_click({
                            let entity = menu_entity.clone();
                            let parent = menu_path.clone();
                            move |_, window, cx| entity.update(cx, |this, cx| this.open_new_file_dialog(parent.clone(), window, cx))
                        }))
                        .item(PopupMenuItem::new(t.fs_menu_new_folder).icon(Lucide::FolderPlus).disabled(!fs_enabled).on_click({
                            let entity = menu_entity.clone();
                            let parent = menu_path.clone();
                            move |_, window, cx| entity.update(cx, |this, cx| this.open_new_folder_dialog(parent.clone(), window, cx))
                        }))
                        .item(PopupMenuItem::new(t.git_clone_menu).icon(Lucide::GitBranch).disabled(!can_clone).on_click({
                            let entity = menu_entity.clone();
                            let parent = menu_path.clone();
                            move |_, window, cx| entity.update(cx, |this, cx| this.open_git_clone_dialog(parent.clone(), window, cx))
                        }));
                    if clipboard_set {
                        menu = menu.item(PopupMenuItem::new(t.fs_menu_paste).icon(Lucide::ClipboardPaste).disabled(!fs_enabled).on_click({
                            let entity = menu_entity.clone();
                            let parent = menu_path.clone();
                            move |_, _, cx| entity.update(cx, |this, cx| this.paste_into(parent.clone(), cx))
                        }));
                    }
                    menu = menu.item(PopupMenuItem::separator());
                } else if is_compose {
                    menu = menu
                        .item(PopupMenuItem::new(t.compose_up_menu).icon(Lucide::Container).on_click({
                            let entity = menu_entity.clone();
                            let path = menu_path.clone();
                            move |_, _, cx| entity.update(cx, |this, cx| this.start_compose_up(path.clone(), cx))
                        }))
                        .item(PopupMenuItem::separator());
                }
                menu.item(PopupMenuItem::new(t.fs_menu_copy).icon(Lucide::Copy).disabled(!fs_enabled).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, _, cx| entity.update(cx, |this, cx| this.copy_entry(path.clone(), is_dir, cx))
                    }))
                    .item(PopupMenuItem::new(t.fs_menu_rename).icon(Lucide::PencilLine).disabled(!fs_enabled).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, window, cx| entity.update(cx, |this, cx| this.open_rename_dialog(path.clone(), window, cx))
                    }))
                    .item(PopupMenuItem::new(t.fs_menu_move).icon(Lucide::Move).disabled(!fs_enabled).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, window, cx| entity.update(cx, |this, cx| this.open_move_dialog(path.clone(), window, cx))
                    }))
                    // A symlink's own bits are always rwxrwxrwx and chmod
                    // would change its target instead, so links are excluded.
                    .item(PopupMenuItem::new(t.fs_menu_chmod).icon(Lucide::ShieldCheck).disabled(!fs_enabled || is_link).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, window, cx| entity.update(cx, |this, cx| this.open_chmod_dialog(path.clone(), is_dir, current_mode, window, cx))
                    }))
                    .item(PopupMenuItem::new(t.fs_menu_info).icon(Lucide::Info).disabled(!fs_enabled).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, window, cx| entity.update(cx, |this, cx| this.open_info_dialog(path.clone(), is_dir, current_mode, window, cx))
                    }))
                    .item(PopupMenuItem::separator())
                    .item(PopupMenuItem::new(t.fs_menu_delete).icon(Lucide::Trash).disabled(!fs_enabled).on_click({
                        let entity = menu_entity.clone();
                        let path = menu_path.clone();
                        move |_, window, cx| entity.update(cx, |this, cx| this.confirm_delete_entry(path.clone(), is_dir, window, cx))
                    }))
            };
            row = row
                .child(div().w(px(12.)).flex_shrink_0().children(chevron.map(|c| Icon::new(c).small().text_color(muted))))
                .child(Icon::new(type_icon).small().text_color(type_color).flex_shrink_0())
                .child(div().flex_1().min_w_0().truncate().when(is_open_file, |el| el.font_bold()).child(entry.name.clone()))
                .when(is_open_dirty, |el| el.child(Icon::new(Lucide::CircleDot).small().text_color(cx.theme().yellow)))
                .child(div().text_xs().text_color(muted).child(format!("{size} · {kind}")));
            row.context_menu(menu_builder).into_any_element()
        }
    }

    /// Kept compact on purpose: one unified toolbar row (input path, reload,
    /// status badge, byte count, search with tooltip, markdown preview, copy, save)
    /// so the code editor itself keeps maximum vertical space.
    fn render_editor_document(&mut self, online: bool, host: Option<&str>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let radius = cx.theme().radius;
        let busy = self.terminal().file_busy;

        let open_icon = if self.editor_path.is_empty() { Lucide::FolderOpen } else { Lucide::RefreshCw };

        if self.editor_path.is_empty() {
            let mut toolbar = h_flex().items_center().gap_2().px_3().py_2().rounded(radius).border_1().border_color(border)
                .child(div().flex_1().min_w_0().child(Input::new(&self.editor_path_input).prefix(Icon::new(Lucide::File).small().text_color(muted))))
                .child(Button::new("editor-open").small().disabled(!(online && !busy)).icon(open_icon).label(t.editor_open_button)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let path = this.editor_path_input.read(cx).value().to_string();
                        this.select_remote_file(path, window, cx);
                    })));
            if busy && !self.explorer_browsing {
                toolbar = toolbar.child(
                    h_flex().gap_1().items_center()
                        .child(Spinner::new().small().color(muted))
                        .child(div().text_xs().text_color(muted).child(if self.editor_saving { t.editor_saving_note } else { t.editor_reading_note })),
                );
            }
            let mut doc = v_flex().size_full().gap_3().child(toolbar);
            if let Some(message) = &self.editor_message {
                if self.editor_failed {
                    doc = doc.child(notice_row(Lucide::TriangleAlert, cx.theme().red, radius, message.clone()));
                }
            }
            return doc
                .child(
                    div().flex_1().min_h_0().p_4().rounded(radius).border_1().border_color(border)
                        .child(
                            Empty::new().header(
                                EmptyHeader::new()
                                    .media(
                                        EmptyMedia::new().with_variant(EmptyMediaVariant::Icon)
                                            .child(Icon::new(Lucide::FileCode)),
                                    )
                                    .title(EmptyTitle::new().child(t.editor_no_file_heading))
                                    .description(EmptyDescription::new().child(t.editor_no_file_desc)),
                            ),
                        ),
                )
                .into_any_element();
        }

        let same_host = host == Some(self.editor_host.as_str());
        let current_text = self.editor_text.read(cx).value().to_string();
        let dirty = current_text != self.editor_original;
        let text_len = current_text.len();
        let can_save = online && same_host && !busy && dirty && self.editor_revision.is_some() && text_len <= crate::remote_file::MAX_BYTES;
        let status_chip = if dirty {
            Tag::warning().small().child(t.editor_unsaved_badge)
        } else {
            Tag::success().small().child(t.editor_saved_badge)
        };
        let markdown = is_markdown_file(&self.editor_path);
        let preview = markdown && self.editor_preview;
        let search_open = self.editor_text.read(cx).search_session().open;

        // Group left: Input path, reload button, status chip, byte count, and busy spinner.
        let narrow_editor = self.layout().content_w < 540.0;
        let mut left = h_flex().items_center().gap_2().min_w_0().flex_wrap()
            .when(narrow_editor, |el| el.w_full())
            .when(!narrow_editor, |el| el.flex_1())
            .child(
                div().flex_1().min_w(px(100.)).max_w(px(480.)).child(
                    Input::new(&self.editor_path_input)
                        .prefix(Icon::new(Lucide::File).small().text_color(muted))
                )
            )
            .child(
                Button::new("editor-open").small().disabled(!(online && !busy)).icon(open_icon).label(t.editor_reload_button)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let path = this.editor_path_input.read(cx).value().to_string();
                        this.select_remote_file(path, window, cx);
                    }))
            )
            .child(status_chip)
            .child(div().text_xs().text_color(muted).flex_shrink_0().child(i18n::byte_count(self.lang, text_len)));

        if busy && !self.explorer_browsing {
            left = left.child(
                h_flex().gap_1().items_center().flex_shrink_0()
                    .child(Spinner::new().small().color(muted))
                    .child(div().text_xs().text_color(muted).child(if self.editor_saving { t.editor_saving_note } else { t.editor_reading_note })),
            );
        }

        let actions = h_flex().gap_1().items_center().flex_wrap()
            .child(
                Button::new("editor-search")
                    .small()
                    .ghost()
                    .icon(Lucide::Search)
                    .label(t.editor_search)
                    .tooltip(t.editor_search_tooltip)
                    .selected(search_open)
                    .disabled(preview)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.editor_text.update(cx, |state, cx| {
                            if state.search_session().open {
                                state.close_search(cx);
                            } else {
                                state.open_search(false, cx);
                            }
                        });
                    }))
            )
            .when(markdown, |toolbar| toolbar.child(
                Button::new("editor-preview").small().ghost().icon(if preview { Lucide::Pencil } else { Lucide::Eye })
                    .label(if preview { t.editor_edit } else { t.editor_preview }).selected(preview)
                    .on_click(cx.listener(|this, _, _, cx| { this.editor_preview = !this.editor_preview; cx.notify(); })),
            ))
            .child(Button::new("editor-copy").small().ghost().icon(Lucide::Copy).label(t.editor_copy)
                .on_click(cx.listener(|this, _, _, cx| {
                    let text = this.editor_text.read(cx).value().to_string();
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                })))
            .child(Button::new("editor-save").small().primary().icon(Lucide::Save).label(t.editor_save).disabled(!can_save)
                .on_click(cx.listener(|this, _, _, cx| this.save_draft(cx))));

        let row: AnyElement = if narrow_editor {
            surface_card(cx).gap_2().px_2p5().py_2().child(left).child(actions).into_any_element()
        } else {
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .px_3()
                .py_1p5()
                .rounded(radius)
                .border_1()
                .border_color(border)
                .bg(cx.theme().background)
                .child(left)
                .child(actions)
                .into_any_element()
        };

        let mut doc = v_flex().size_full().gap_2().child(row);

        if let Some(message) = &self.editor_message {
            if self.editor_failed {
                doc = doc.child(notice_row(Lucide::TriangleAlert, cx.theme().red, radius, message.clone()));
            }
        }

        let mut warnings = h_flex().flex_wrap().gap_2();
        let mut has_warnings = false;
        if !same_host {
            has_warnings = true;
            warnings = warnings.child(notice_row(Lucide::TriangleAlert, cx.theme().yellow, radius, t.editor_wrong_host_warning));
        }
        if self.editor_revision.is_none() {
            has_warnings = true;
            warnings = warnings.child(notice_row(Lucide::TriangleAlert, cx.theme().yellow, radius, t.editor_no_revision_warning));
        }
        if text_len > crate::remote_file::MAX_BYTES {
            has_warnings = true;
            warnings = warnings.child(notice_row(Lucide::TriangleAlert, cx.theme().yellow, radius, t.editor_oversized_warning));
        }
        if has_warnings {
            doc = doc.child(warnings);
        }

        doc = doc.child(if preview {
            // Rendered from the current draft, so unsaved edits show too.
            // Keyed by path so each file keeps its own parse/scroll state.
            div().flex_1().min_h_0().rounded(radius).border_1().border_color(border).overflow_hidden().bg(cx.theme().background)
                .child(
                    gpui_kit::component::text::TextView::markdown(SharedString::from(format!("md-preview-{}", self.editor_path)), current_text)
                        .selectable(true)
                        .scrollable(true)
                        .size_full()
                        .px_6()
                        .py_4(),
                )
                .into_any_element()
        } else {
            div().flex_1().min_h_0().rounded(radius).border_1().border_color(border).overflow_hidden()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let mods = event.keystroke.modifiers;
                    if (mods.control || mods.platform) && !mods.alt && event.keystroke.key == "/" {
                        this.toggle_editor_comment(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    gpui_kit::component::input::Editor::new(&self.editor_text)
                        .font_family(cx.theme().mono_font_family.clone())
                        .h_full(),
                )
                .into_any_element()
        });
        let _ = window;
        doc.into_any_element()
    }

    fn toggle_editor_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_path.is_empty() { return; }
        let prefix = line_comment_prefix(&self.editor_path);
        self.editor_text.update(cx, |state, cx| {
            let text = state.value().to_string();
            let range = state.selected_range();
            let pos = state.cursor_position();
            let (updated, new_line, new_char) = toggle_line_comments(
                &text,
                range,
                pos.line as usize,
                pos.character as usize,
                prefix,
            );
            state.replace_all(updated, window, cx);
            state.set_cursor_position(
                gpui_kit::component::input::Position::new(new_line as u32, new_char as u32),
                window,
                cx,
            );
        });
        cx.notify();
    }

    /// `Action::Server`/`Action::Firewall`/`Action::Power` run and report
    /// pass/fail through `self.terminal.update_result`; their live output
    /// streams into the terminal widget as it runs (`ssh::Event::UpdateOutput`,
    /// see `terminal.rs::handle_ssh_event`), same as an interactive shell.
    fn confirm_maintenance(
        &mut self,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        ok_text: impl Into<SharedString>,
        danger: bool,
        action: crate::packages::Maintenance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.entity();
        let title = title.into();
        let description = description.into();
        let ok_text = ok_text.into();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let action = action.clone();
            let mut alert = alert.title(title.clone()).description(description.clone()).confirm().ok_text(ok_text.clone());
            if danger {
                alert = alert.ok_variant(gpui_kit::component::button::ButtonVariant::Danger);
            }
            alert.on_ok(move |_, _, cx| {
                entity.update(cx, |this, cx| {
                    this.terminal_mut().start_maintenance(action.clone());
                    cx.notify();
                });
                true
            })
        });
    }

    fn confirm_system_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let t = self.t();
        self.confirm_maintenance(
            t.confirm_update_title,
            i18n::update_confirm_desc(self.lang, &host.name, &host.user, &host.address, host.port),
            t.confirm_update_ok,
            false,
            crate::packages::Maintenance::SystemUpdate,
            window, cx,
        );
    }

    fn confirm_os_upgrade(&mut self, release: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let lang = self.lang;
        self.confirm_maintenance(
            i18n::tr_lang(lang, "Upgrade OS to New Release?", "Upgrade OS ke Rilis Baru?"),
            match lang {
                Language::English => format!(
                    "Server {} ({}@{}:{}) will run an OS release upgrade to {} (do-release-upgrade). This takes a while and creating a backup beforehand is recommended.",
                    host.name, host.user, host.address, host.port, release
                ),
                Language::Indonesian => format!(
                    "Server {} ({}@{}:{}) akan menjalankan upgrade rilis OS ke {} (do-release-upgrade). Proses ini memakan waktu lama dan disarankan melakukan backup terlebih dahulu.",
                    host.name, host.user, host.address, host.port, release
                ),
            },
            i18n::tr_lang(lang, "Start OS Upgrade", "Mulai Upgrade OS"),
            true,
            crate::packages::Maintenance::OsUpgrade,
            window, cx,
        );
    }

    fn confirm_fix_packages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let lang = self.lang;
        self.confirm_maintenance(
            i18n::tr_lang(lang, "Fix System Packages?", "Perbaiki Paket Sistem?"),
            match lang {
                Language::English => format!(
                    "Server {} ({}@{}:{}) will run dpkg --configure -a, apt-get -f install, and apt-get dist-upgrade non-interactively to repair broken packages.",
                    host.name, host.user, host.address, host.port
                ),
                Language::Indonesian => format!(
                    "Server {} ({}@{}:{}) akan menjalankan dpkg --configure -a, apt-get -f install, dan apt-get dist-upgrade secara non-interaktif untuk memperbaiki paket yang gagal dikonfigurasi.",
                    host.name, host.user, host.address, host.port
                ),
            },
            i18n::tr_lang(lang, "Run Repair", "Jalankan Perbaikan"),
            false,
            crate::packages::Maintenance::FixPackages,
            window, cx,
        );
    }

    /// Reboot/shutdown gets its own dialog instead of going through
    /// `confirm_maintenance`: the SSH connection is about to die along with
    /// the server, so waiting on the usual `update_running`/`UpdateEnd`
    /// flow for a pass/fail would mean sitting there until the connection
    /// eventually times out (what was happening before - the UI looked like
    /// nothing was happening, then got stuck). Instead this fires a
    /// notification right away and proactively disconnects the session
    /// itself shortly after, so the host visibly goes back to "not
    /// connected" instead of hanging.
    fn confirm_power_action(&mut self, reboot: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.active_host().cloned() else { return; };
        let t = self.t();
        let lang = self.lang;
        let entity = cx.entity();
        let address = host.address.clone();
        let title = if reboot { t.confirm_reboot_title } else { t.confirm_shutdown_title };
        let description = i18n::power_confirm_desc(lang, &host.name, &host.user, &host.address, host.port);
        let ok_text = if reboot { t.confirm_reboot_ok } else { t.confirm_shutdown_ok };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let address = address.clone();
            alert
                .title(title)
                .description(description.clone())
                .confirm()
                .ok_text(ok_text)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    window.push_notification(i18n::power_action_notice(lang, reboot), cx);
                    entity.update(cx, |app, cx| {
                        app.terminal_mut().start_maintenance(crate::packages::Maintenance::Server(crate::live::Action::Power { reboot }));
                        let address = address.clone();
                        // A couple of seconds to let the command actually
                        // reach the server before we tear our own side
                        // down - we are not waiting for it to answer back,
                        // since by design it won't.
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                            let _ = this.update(cx, |app, cx| {
                                app.disconnect_host(&address);
                                cx.notify();
                            });
                        }).detach();
                        cx.notify();
                    });
                    true
                })
        });
    }

    fn confirm_firewall_action(&mut self, port: Option<u16>, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(port) = port else { return; };
        let t = self.t();
        let protocol = if self.firewall_udp { "udp" } else { "tcp" }.to_string();
        let engine = self.firewall_engine.clone();
        let warn_ssh_port = !open && self.active_host().is_some_and(|host| host.port == port);
        let action_label = if open { t.confirm_firewall_action_allow } else { t.confirm_firewall_action_close };
        let mut description = i18n::firewall_confirm_desc(self.lang, action_label, port, &protocol, &engine);
        if warn_ssh_port {
            description.push_str(t.confirm_firewall_ssh_warning);
        }
        self.confirm_maintenance(
            if open { t.confirm_firewall_open_title } else if engine == "ufw" { t.confirm_firewall_deny_title_ufw } else { t.confirm_firewall_deny_title_other },
            description,
            if open { t.confirm_firewall_allow_ok } else { t.confirm_firewall_apply_ok },
            !open,
            crate::packages::Maintenance::Server(crate::live::Action::Firewall { engine, port, protocol, open }),
            window, cx,
        );
    }

    fn confirm_firewall_delete_rule(&mut self, number: u32, to: String, action: String, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.t();
        let lang = self.lang;
        let warn_ssh_port = action.to_uppercase().starts_with("ALLOW")
            && to.split('/').next().and_then(|port| port.trim().parse::<u16>().ok())
                .is_some_and(|port| self.active_host().is_some_and(|host| host.port == port));
        let mut description = i18n::firewall_delete_rule_desc(lang, &action, &to);
        if warn_ssh_port {
            description.push_str(t.confirm_firewall_ssh_warning);
        }
        self.confirm_maintenance(
            t.confirm_firewall_delete_title,
            description,
            t.confirm_firewall_delete_ok,
            true,
            crate::packages::Maintenance::Server(crate::live::Action::FirewallDeleteRule { number }),
            window, cx,
        );
    }

    fn confirm_firewall_toggle(&mut self, enable: bool, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        let engine = self.firewall_engine.clone();
        self.confirm_maintenance(
            i18n::firewall_toggle_title(lang, &engine, enable),
            i18n::firewall_toggle_warning(lang, enable),
            i18n::firewall_toggle_ok(lang, enable),
            true,
            crate::packages::Maintenance::Server(crate::live::Action::FirewallToggle { engine, enable }),
            window, cx,
        );
    }

    fn confirm_firewall_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.t();
        let lang = self.lang;
        let engine = self.firewall_engine.clone();
        self.confirm_maintenance(
            t.confirm_firewall_reload_title,
            i18n::firewall_reload_desc(lang, &engine),
            t.confirm_firewall_reload_ok,
            false,
            crate::packages::Maintenance::Server(crate::live::Action::FirewallReload { engine }),
            window, cx,
        );
    }

    /// Whether there is a persistent terminal panel to show at all - a live
    /// session for the active host, and not already on the full Terminal
    /// page (which shows the same widget by itself).
    fn has_terminal_footer(&self) -> bool {
        self.page != Page::Terminal && self.terminal_widget().is_some()
    }

    /// Tab strip (one per connected host, so switching which one's shell
    /// you're looking at doesn't require leaving the current page) plus
    /// fullscreen/close controls. Shared by the docked and fullscreen
    /// terminal panel renderers.
    fn render_terminal_tabs(&self, cx: &Context<Self>) -> AnyElement {
        let t = self.t();
        let border = cx.theme().border;
        let mut tabs = h_flex().id("terminal-footer-tabs").gap_1().items_center().flex_1().min_w_0().overflow_x_scrollbar();
        for (index, host) in self.hosts.iter().enumerate() {
            let Some(session) = self.sessions.get(&host.address) else { continue; };
            if !(session.terminal.connected || session.terminal.busy()) { continue; }
            let is_active = self.active == Some(index);
            tabs = tabs.child(
                Button::new(("terminal-tab", index)).small().label(host.name.clone())
                    .selected(is_active)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let page = this.page;
                        this.switch_to(index, page, window, cx);
                    })),
            );
        }
        h_flex().items_center().justify_between().gap_2().px_3().py_1().border_t_1().border_b_1().border_color(border).bg(cx.theme().background)
            // The tab bar itself is the resize handle (no separate divider,
            // which would add a padded band above it). Buttons inside keep
            // their own pointer cursor and clicks.
            .when(!self.terminal_footer_fullscreen, |el| {
                el.cursor_row_resize().on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.terminal_footer_drag = Some((event.position.y, this.terminal_footer_height));
                    cx.notify();
                }))
            })
            .child(tabs)
            .child(
                h_flex().gap_1().items_center()
                    .child(Button::new("footer-terminal-expand").small().ghost().icon(IconName::ExternalLink)
                        .tooltip(t.editor_open_terminal)
                        .on_click(cx.listener(|this, _, _, cx| { this.page = Page::Terminal; this.terminal_footer_fullscreen = false; cx.notify(); })))
                    .child(Button::new("footer-fullscreen-toggle").small().ghost()
                        .icon(if self.terminal_footer_fullscreen { IconName::Minimize } else { IconName::Maximize })
                        .tooltip(if self.terminal_footer_fullscreen { t.terminal_footer_restore_tooltip } else { t.terminal_footer_fullscreen_tooltip })
                        .on_click(cx.listener(|this, _, _, cx| { this.terminal_footer_fullscreen = !this.terminal_footer_fullscreen; cx.notify(); })))
                    .child(Button::new("footer-close").small().ghost().icon(IconName::Close)
                        .tooltip(t.terminal_footer_close_tooltip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.terminal_footer_open = false;
                            this.terminal_footer_fullscreen = false;
                            cx.notify();
                        }))),
            )
            .into_any_element()
    }

    /// Tabs + the active host's live terminal widget, filling whatever
    /// space the caller gives it - used both docked (inside the resizable
    /// split) and fullscreen (filling the whole content area).
    fn render_terminal_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tabs = self.render_terminal_tabs(cx);
        let mut panel = v_flex().size_full().child(tabs);
        if let Some(widget) = self.terminal_widget().cloned() {
            panel = panel.child(div().flex_1().min_h_0().w_full().child(widget));
        }
        panel.into_any_element()
    }

    /// The slim strip shown instead of the terminal panel once the user has
    /// closed it - click it (or the chevron) to bring it back, rather than
    /// losing track of the session entirely.
    fn render_terminal_reopen_strip(&self, cx: &Context<Self>) -> AnyElement {
        let t = self.t();
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        h_flex().id("terminal-footer-reopen").items_center().justify_between()
            .px_3p5().py_1p5().border_t_1().border_color(border).bg(cx.theme().background).cursor_pointer()
            .hover(|s| s.bg(cx.theme().sidebar_accent))
            .on_click(cx.listener(|this, _, _, cx| { this.terminal_footer_open = true; cx.notify(); }))
            .child(
                h_flex().gap_2().items_center()
                    .child(Icon::new(Lucide::SquareTerminal).xsmall().text_color(cx.theme().green))
                    .child(div().text_xs().font_medium().text_color(muted).child(t.terminal_footer_reopen)),
            )
            .child(div().text_color(muted).child(IconName::ChevronUp))
            .into_any_element()
    }
}

impl Render for AwanApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.viewport_width = f32::from(window.viewport_size().width);
        let layout = self.layout();
        if !layout.compact_sidebar && self.sidebar_drawer_open {
            self.sidebar_drawer_open = false;
        }

        if let Some(message) = self.host_store_message.take() { window.push_notification(message, cx); }
        if self.host_form_error.is_some() && self.page != Page::Hosts { /* shown via notification already */ }
        // The terminal's right-click menu labels follow the app language.
        if let Some(widget) = self.terminal_widget().cloned() {
            let t = self.t();
            widget.update(cx, |widget, _| widget.set_menu_labels(t.terminal_copy, t.terminal_paste));
        }

        let trust_overlay = self.render_trust_prompt(cx);
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let background = theme.background;
        let canvas_bg = if is_dark { theme.background } else { theme.muted.opacity(0.32) };
        let border = theme.border;
        let page_title = self.page.title(self.lang);
        let page_subtitle = self.page.subtitle(self.lang);
        let muted = theme.muted_foreground;
        let accent = page_accent(self.page, cx);

        let show_docked_sidebar = !layout.compact_sidebar && !self.sidebar_collapsed;
        let docked_sidebar = show_docked_sidebar.then(|| self.render_sidebar(false, layout.sidebar_px(), cx));

        let menu_toggle = if layout.compact_sidebar {
            Some(
                Button::new("toolbar-menu-drawer").small().ghost().icon(Lucide::Menu)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_drawer_open = !this.sidebar_drawer_open;
                        cx.notify();
                    })),
            )
        } else if self.sidebar_collapsed {
            Some(
                Button::new("toolbar-sidebar-expand").small().ghost().icon(Lucide::PanelLeftOpen)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_collapsed = false;
                        cx.notify();
                    })),
            )
        } else {
            None
        };

        let active_pill = layout.show_active_pill().then(|| {
            self.active_host().map(|host| {
                let online = self.terminal().connected;
                let dot_color = if online { cx.theme().green } else { muted };
                h_flex()
                    .gap_2()
                    .items_center()
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .flex_shrink_0()
                    .max_w(if layout.is_very_narrow() { px(130.) } else { px(280.) })
                    .border_1()
                    .border_color(if online { dot_color.opacity(0.35) } else { border })
                    .bg(if online { dot_color.opacity(0.08) } else { cx.theme().secondary.opacity(0.5) })
                    .child(div().size(px(7.)).rounded_full().bg(dot_color).flex_shrink_0())
                    .child(div().text_xs().font_semibold().truncate().child(host.name.clone()))
                    .when(!layout.hide_pill_ip(), |pill| {
                        pill.child(div().text_xs().font_family("monospace").text_color(muted).truncate().child(host.address.clone()))
                    })
            })
        }).flatten();

        let toolbar = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_2()
            .px(layout.page_pad())
            .py_2p5()
            .border_b_1()
            .border_color(border)
            .bg(linear_gradient(
                90.,
                linear_color_stop(accent.opacity(if is_dark { 0.08 } else { 0.05 }), 0.),
                linear_color_stop(background, 1.0),
            ))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2p5()
                    .items_center()
                    .children(menu_toggle)
                    .child(icon_tile(page_icon(self.page), accent, if layout.is_very_narrow() { 30. } else { 36. }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0()
                            .child(div().text_base().font_bold().truncate().child(page_title))
                            .when(!layout.is_very_narrow(), |col| {
                                col.child(div().text_xs().text_color(muted).truncate().child(page_subtitle))
                            }),
                    ),
            )
            .children(active_pill);

        let has_terminal = self.has_terminal_footer();
        let content = if has_terminal && self.terminal_footer_fullscreen {
            self.render_terminal_panel(cx)
        } else if has_terminal && self.terminal_footer_open {
            let body = self.render_body(window, cx);
            let panel = self.render_terminal_panel(cx);
            v_flex().size_full().min_w_0()
                .child(div().flex_1().min_h_0().min_w_0().w_full().child(body))
                .child(div().h(self.terminal_footer_height).w_full().child(panel))
                .into_any_element()
        } else if has_terminal {
            let body = self.render_body(window, cx);
            let reopen = self.render_terminal_reopen_strip(cx);
            v_flex().size_full().min_w_0()
                .child(div().flex_1().min_h_0().min_w_0().w_full().child(body))
                .child(reopen)
                .into_any_element()
        } else {
            let body = self.render_body(window, cx);
            div().size_full().min_w_0().child(body).into_any_element()
        };

        let main = v_flex().flex_1().min_w_0().size_full().bg(canvas_bg)
            .child(toolbar)
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(content));
        let shell = h_flex().size_full().min_w_0().bg(background).children(docked_sidebar).child(main);
        let drag_tracker = self.terminal_drag_tracker(cx);

        let drawer_overlay = (layout.compact_sidebar && self.sidebar_drawer_open).then(|| {
            let drawer_w = px((layout.viewport_w - 28.0).clamp(180.0, 272.0));
            let drawer_sidebar = self.render_sidebar(true, drawer_w, cx);
            h_flex()
                .id("sidebar-drawer-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui_kit::black().opacity(0.45))
                .child(
                    div()
                        .id("sidebar-drawer-panel")
                        .h_full()
                        .bg(background)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(drawer_sidebar),
                )
                .child(
                    div()
                        .id("sidebar-drawer-dismiss")
                        .flex_1()
                        .h_full()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            this.sidebar_drawer_open = false;
                            cx.notify();
                        })),
                )
                .into_any_element()
        });

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(shell)
            .when_some(drawer_overlay, |this, drawer| this.child(drawer))
            .when_some(trust_overlay, |this, overlay| this.child(overlay))
            .children(drag_tracker)
    }
}

impl AwanApp {
    /// While the terminal tab bar is being dragged, a zero-size canvas that
    /// registers window-level mouse listeners - the same technique the
    /// component library's own resize handle uses - so the drag keeps
    /// tracking when the cursor moves over the terminal or editor below
    /// (an element-level listener would stop at whatever is under it).
    fn terminal_drag_tracker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (start_y, start_height) = self.terminal_footer_drag?;
        let entity = cx.entity();
        let tracker = canvas(|_, _, _| {}, move |_, _, window, _| {
            window.on_mouse_event({
                let entity = entity.clone();
                move |event: &MouseMoveEvent, phase, window, cx| {
                    if !phase.bubble() { return; }
                    // Released outside the window: no mouse-up arrives, but
                    // the next move reports no pressed button.
                    if event.pressed_button != Some(MouseButton::Left) {
                        entity.update(cx, |this, cx| { this.terminal_footer_drag = None; cx.notify(); });
                        return;
                    }
                    let max = (window.viewport_size().height - px(160.)).max(px(120.));
                    let height = (start_height + (start_y - event.position.y)).max(px(120.)).min(max);
                    entity.update(cx, |this, cx| {
                        if this.terminal_footer_height != height {
                            this.terminal_footer_height = height;
                            cx.notify();
                        }
                    });
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase.bubble() {
                    entity.update(cx, |this, cx| { this.terminal_footer_drag = None; cx.notify(); });
                }
            });
        });
        Some(tracker.absolute().size_0().into_any_element())
    }
}

/// The component library's own `.danger()` variant renders as a soft,
/// low-contrast tint in this theme - too weak to read as clearly destructive
/// for actions like Disconnect/Delete/Reboot/Uninstall. `ButtonVariant::Custom`
/// looks even softer: the library always mixes 20% transparency into a
/// custom background (and fades it further still when disabled), so it was
/// never actually going to come out solid. Overriding `.bg()`/`.text_color()`
/// directly on top of `.danger()` does work - those calls refine the
/// button's style *after* the variant's own colors are computed, so they win.
fn solid_danger(button: Button) -> Button {
    button.danger().bg(rgb(0xDC2626)).text_color(white())
}

/// Parses `ufw status numbered` output into (rule number, to, action, from)
/// rows, so the Firewall page can show a scannable list of configured ports
/// (and delete a specific one by number) instead of a raw text blob. Columns
/// after the "[ N]" prefix are separated by runs of 2+ spaces (see
/// `split_columns`); everything before the "--  ------  ----" header
/// separator (title/logging/default-policy lines) is not a rule and is
/// skipped.
fn parse_ufw_rules(text: &str) -> Vec<(u32, String, String, String)> {
    let mut rules = Vec::new();
    let mut in_table = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim_start().starts_with("--") {
            in_table = true;
            continue;
        }
        if !in_table || line.trim().is_empty() {
            continue;
        }
        let Some(rest) = line.trim_start().strip_prefix('[') else { continue; };
        let Some(bracket_end) = rest.find(']') else { continue; };
        let Ok(number) = rest[..bracket_end].trim().parse::<u32>() else { continue; };
        let columns = split_columns(&rest[bracket_end + 1..]);
        if columns.len() >= 2 {
            rules.push((number, columns[0].clone(), columns[1].clone(), columns.get(2).cloned().unwrap_or_default()));
        }
    }
    rules
}

/// Splits a line on runs of 2+ spaces, keeping single spaces inside a
/// column's text intact (e.g. the "ALLOW IN" action column).
fn split_columns(line: &str) -> Vec<String> {
    let mut columns = Vec::new();
    let mut current = String::new();
    let mut gap = 0u32;
    for ch in line.chars() {
        if ch == ' ' {
            gap += 1;
            if gap < 2 { current.push(ch); }
            else if gap == 2 && !current.trim().is_empty() { columns.push(std::mem::take(&mut current)); }
        } else {
            gap = 0;
            current.push(ch);
        }
    }
    if !current.trim().is_empty() { columns.push(current); }
    columns.into_iter().map(|c| c.trim().to_string()).collect()
}

fn capacity(used: &str, total: &str, t: &'static i18n::Strings) -> String {
    match (used.parse::<f64>(), total.parse::<f64>()) {
        (Ok(used), Ok(total)) if total > 0.0 => format!("{:.1} / {:.1} GiB", used / 1_073_741_824.0, total / 1_073_741_824.0),
        _ => t.not_available.into(),
    }
}

/// Returns a distinct, harmonious accent color for each page so headers,
/// sidebar highlights, and cards have a lively visual identity.
fn page_accent(page: Page, cx: &App) -> Hsla {
    let t = cx.theme();
    match page {
        Page::Summary => t.blue,
        Page::Hosts => t.cyan,
        Page::Terminal => t.green,
        Page::Editor => t.yellow,
        Page::Docker | Page::DbBrowser | Page::Stalwart => t.cyan,
        Page::Firewall => t.red,
        Page::Caddy => t.green,
        Page::Tools => t.magenta,
        Page::Settings | Page::About => t.primary,
    }
}

/// Elevated card container with crisp border, soft surface contrast, and
/// `overflow_hidden` so inner content can never bleed across neighboring cards.
fn surface_card(cx: &App) -> Div {
    let theme = cx.theme();
    let is_dark = theme.mode.is_dark();
    let bg = if is_dark {
        theme.secondary.opacity(0.32)
    } else {
        theme.background
    };
    v_flex()
        .w_full()
        .min_w_0()
        .rounded(px(12.))
        .border_1()
        .border_color(if is_dark { theme.border.opacity(0.85) } else { theme.border })
        .bg(bg)
        .overflow_hidden()
        .shadow_xs()
}

/// Compact pill badge with an optional glowing indicator dot.
fn status_pill(color: Hsla, text: impl Into<SharedString>, dot: bool) -> Div {
    h_flex()
        .gap_1p5()
        .items_center()
        .px_2p5()
        .py_0p5()
        .rounded_full()
        .flex_shrink_0()
        .border_1()
        .border_color(color.opacity(0.32))
        .bg(color.opacity(0.11))
        .when(dot, |pill| pill.child(div().size(px(7.)).rounded_full().bg(color).flex_shrink_0()))
        .child(div().text_xs().font_semibold().text_color(color).child(text.into()))
}

/// Uniform card header bar with an accent icon badge and title.
fn card_section_header(icon: impl Into<Icon>, color: Hsla, title: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2p5()
        .items_center()
        .pb_2p5()
        .border_b_1()
        .border_color(cx.theme().border.opacity(0.65))
        .child(icon_tile(icon, color, 28.))
        .child(div().flex_1().min_w_0().text_sm().font_bold().truncate().child(title.into()))
}

fn labeled_row(label: &str, value: &str, muted: Hsla, stacked: bool, divider: Hsla) -> impl IntoElement {
    let value_el = div().flex_1().min_w_0().text_sm().font_medium().overflow_hidden().child(value.to_string());
    if stacked {
        v_flex()
            .w_full()
            .min_w_0()
            .gap_0p5()
            .py_1p5()
            .border_b_1()
            .border_color(divider.opacity(0.45))
            .child(div().text_xs().font_medium().text_color(muted).child(label.to_string()))
            .child(value_el)
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .items_start()
            .py_1()
            .border_b_1()
            .border_color(divider.opacity(0.38))
            .child(div().w(px(104.)).flex_shrink_0().text_xs().font_medium().text_color(muted).child(label.to_string()))
            .child(value_el)
            .into_any_element()
    }
}

/// A [`labeled_row`] whose values (IP addresses) each get a Copy button.
fn copy_values_row(label: &str, values: Vec<String>, t: &'static i18n::Strings, muted: Hsla, stacked: bool, divider: Hsla) -> impl IntoElement {
    let chips = h_flex().flex_1().min_w_0().gap_2().flex_wrap().items_center().children(values.into_iter().map(|value| {
        let copied = value.clone();
        h_flex().gap_1().items_center().max_w_full().min_w_0()
            .child(div().text_sm().font_family("monospace").font_medium().truncate().child(value.clone()))
            .child(Button::new(SharedString::from(format!("copy-{value}"))).xsmall().ghost().icon(Lucide::Copy).tooltip(t.summary_copy)
                .on_click(move |_, window, cx| {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()));
                    window.push_notification(t.summary_copied, cx);
                }))
    }));
    if stacked {
        v_flex()
            .w_full()
            .min_w_0()
            .gap_0p5()
            .py_1p5()
            .border_b_1()
            .border_color(divider.opacity(0.45))
            .child(div().text_xs().font_medium().text_color(muted).child(label.to_string()))
            .child(chips)
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .items_center()
            .py_1()
            .border_b_1()
            .border_color(divider.opacity(0.38))
            .child(div().w(px(104.)).flex_shrink_0().text_xs().font_medium().text_color(muted).child(label.to_string()))
            .child(chips)
            .into_any_element()
    }
}

/// A bordered, icon-led notice line so warnings/errors stand out from the
/// surrounding text instead of blending in as just another colored line.
fn notice_row(icon: impl Into<Icon>, color: Hsla, radius: Pixels, text: impl Into<SharedString>) -> impl IntoElement {
    // `min_w_0` lets the text shrink below its one-line width so it wraps
    // inside a narrow panel instead of running past the card's edge.
    h_flex().w_full().min_w_0().items_start().gap_2().p_2p5().rounded(radius).bg(color.opacity(0.09))
        .border_1().border_color(color.opacity(0.32))
        .child(Icon::new(icon).small().text_color(color).flex_shrink_0().mt(px(1.)))
        .child(div().flex_1().min_w_0().text_xs().text_color(color).child(text.into()))
}

/// An icon on a soft gradient tinted square with a crisp accent border.
fn icon_tile(icon: impl Into<Icon>, color: Hsla, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.3))
        .bg(linear_gradient(
            135.,
            linear_color_stop(color.opacity(0.22), 0.),
            linear_color_stop(color.opacity(0.08), 1.),
        ))
        .border_1()
        .border_color(color.opacity(0.26))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).small().text_color(color))
}

/// A Settings group: icon, title and description above its controls.
fn settings_section(icon: impl Into<Icon>, color: Hsla, title: &'static str, desc: &'static str, muted: Hsla, body: impl IntoElement) -> Div {
    v_flex().w_full().gap_3()
        .child(h_flex().gap_3().items_center()
            .child(icon_tile(icon, color, 36.))
            .child(v_flex().min_w_0()
                .child(div().font_semibold().child(title))
                .child(div().text_xs().text_color(muted).child(desc))))
        .child(body)
}

/// A small inline icon + muted/colored note, for lighter-weight tree/status
/// annotations (loading, empty, truncated, search) that don't need
/// `notice_row`'s bordered card treatment.
/// Placeholder rows for a tree branch whose listing hasn't arrived yet. Kept
/// out of the recursive `render_tree_node` (see there) to keep its frame small.
#[inline(never)]
fn tree_loading_rows(depth: usize) -> Vec<AnyElement> {
    let indent = px(depth as f32 * 20.0 + 4.0);
    vec![
        div().pl(indent).child(Skeleton::new().h_4().w(relative(0.7))).into_any_element(),
        div().pl(indent).child(Skeleton::new().secondary().h_4().w(relative(0.5))).into_any_element(),
        div().pl(indent).child(Skeleton::new().h_4().w(relative(0.6))).into_any_element(),
    ]
}

/// An indented icon + text note inside the tree (empty folder, truncated
/// listing, ...). Kept out of the recursive `render_tree_node` for the same reason.
#[inline(never)]
fn tree_note_row(depth: usize, icon: Lucide, color: Hsla, text: impl Into<SharedString>) -> AnyElement {
    div().pl(px(depth as f32 * 20.0 + 4.0)).child(icon_note(icon, color, text)).into_any_element()
}

/// One numbered card of the Git login wizard, with a done/pending marker.
fn git_step(title: &'static str, done: bool, ok: Hsla, muted: Hsla, border: Hsla, radius: Pixels) -> Div {
    v_flex().w_full().gap_2().p_3().rounded(radius).border_1().border_color(border)
        .child(
            h_flex().gap_2().items_center()
                .child(Icon::new(if done { Lucide::CircleCheck } else { Lucide::Circle }).small().text_color(if done { ok } else { muted }))
                .child(div().text_sm().font_bold().child(title)),
        )
}

/// One-line Git login status for the Git clone dialog: the connected
/// account, or a prompt to set it up, plus a button into the wizard.
fn git_account_line(entity: &Entity<AwanApp>, t: &'static i18n::Strings, lang: Language, cx: &mut App) -> AnyElement {
    let (state, busy) = {
        let app = entity.read(cx);
        (app.git_auth.clone(), app.terminal().git_busy)
    };
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let radius = cx.theme().radius;
    let green = cx.theme().green;
    let user = state.status.as_ref().and_then(|status| match &status.auth {
        Some(crate::git_auth::Auth::Connected(user)) => Some(user.clone()),
        _ => None,
    });
    let (icon, color, text, action): (Lucide, Hsla, SharedString, &'static str) = match (&user, busy) {
        (Some(user), _) => (Lucide::CircleCheck, green, i18n::git_connected_as(lang, state.provider.name(), user).into(), t.git_account_manage),
        (None, true) => (Lucide::RefreshCw, muted, t.git_account_checking.into(), t.git_account_button),
        (None, false) => (Lucide::KeyRound, muted, t.git_account_missing.into(), t.git_account_button),
    };
    h_flex().w_full().items_center().gap_2().p_2().rounded(radius).border_1().border_color(border)
        .child(Icon::new(icon).small().text_color(color).flex_shrink_0())
        .child(div().flex_1().min_w_0().text_xs().text_color(color).child(text))
        .child(
            Button::new("git-account-open").small().icon(Lucide::KeyRound).label(action)
                .on_click({
                    let entity = entity.clone();
                    move |_, window, cx| entity.update(cx, |this, cx| this.open_git_account_dialog(window, cx))
                }),
        )
        .into_any_element()
}

/// Body of the Git login wizard. Reads the live `git_auth` state on every
/// call so the open dialog tracks each server reply.
fn git_account_body(entity: &Entity<AwanApp>, t: &'static i18n::Strings, lang: Language, cx: &mut App) -> AnyElement {
    use crate::git_auth::{Auth, Provider, Request};
    let (state, busy) = {
        let app = entity.read(cx);
        (app.git_auth.clone(), app.terminal().git_busy)
    };
    let muted = cx.theme().muted_foreground;
    let muted_bg = cx.theme().muted;
    let border = cx.theme().border;
    let radius = cx.theme().radius;
    let green = cx.theme().green;
    let red = cx.theme().red;
    let provider = state.provider;

    let mut providers = h_flex().gap_1();
    for option in Provider::ALL {
        providers = providers.child(
            Button::new(SharedString::from(format!("git-provider-{}", option.name()))).small()
                .label(option.name()).selected(option == provider).disabled(busy)
                .on_click({
                    let entity = entity.clone();
                    move |_, _, cx| entity.update(cx, |this, cx| this.set_git_provider(option, cx))
                }),
        );
    }
    let recheck = Button::new("git-recheck").small().ghost().icon(Lucide::RefreshCw).tooltip(t.git_account_recheck).disabled(busy)
        .on_click({
            let entity = entity.clone();
            move |_, _, cx| entity.update(cx, |this, cx| this.request_git_auth(Request::Status(provider), cx))
        });

    let mut body = v_flex().w_full().gap_3()
        .child(div().text_xs().text_color(muted).child(t.git_account_intro))
        .child(h_flex().items_center().gap_2().child(providers).child(div().flex_1()).child(recheck));
    if busy {
        body = body.child(
            h_flex().gap_1().items_center()
                .child(Spinner::new().small().color(muted))
                .child(div().text_xs().text_color(muted).child(t.git_account_checking)),
        );
    }
    if let Some(error) = &state.error {
        body = body.child(notice_row(Lucide::TriangleAlert, red, radius, error.clone()));
    }
    let Some(status) = state.status else { return body.into_any_element(); };

    body = body.child(match &status.auth {
        Some(Auth::Connected(user)) => notice_row(Lucide::CircleCheck, green, radius, i18n::git_connected_as(lang, provider.name(), user)).into_any_element(),
        _ => icon_note(Lucide::Info, muted, t.git_account_not_connected).into_any_element(),
    });

    // 1. Provider host key, confirmed by the user before it is trusted.
    let mut host_step = git_step(t.git_step_host_title, status.known_host, green, muted, border, radius);
    if status.known_host {
        host_step = host_step.child(div().text_xs().text_color(muted).child(t.git_step_host_done));
    } else if let Some(fingerprint) = state.fingerprint {
        host_step = host_step
            .child(div().text_xs().text_color(muted).child(i18n::git_compare_fingerprint(lang, provider.name())))
            .child(div().p_2().rounded(radius).bg(muted_bg).text_xs().font_family("monospace").child(fingerprint.clone()))
            .child(
                Button::new("git-trust").small().primary().icon(Lucide::ShieldCheck).label(t.git_step_host_trust).disabled(busy)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| entity.update(cx, |this, cx| this.request_git_auth(Request::Trust(provider, fingerprint.clone()), cx))
                    }),
            );
    } else {
        host_step = host_step
            .child(div().text_xs().text_color(muted).child(t.git_step_host_pending))
            .child(
                Button::new("git-scan").small().icon(Lucide::Search).label(t.git_step_host_scan).disabled(busy)
                    .on_click({
                        let entity = entity.clone();
                        move |_, _, cx| entity.update(cx, |this, cx| this.request_git_auth(Request::Scan(provider), cx))
                    }),
            );
    }

    // 2. The server's SSH key, which the user adds to their provider account.
    let mut key_step = git_step(t.git_step_key_title, status.key.is_some(), green, muted, border, radius);
    match status.key.clone() {
        Some(key) => {
            let public = key.public.clone();
            key_step = key_step
                .child(div().text_xs().text_color(muted).font_family("monospace").child(key.path))
                .child(div().w_full().min_w_0().p_2().rounded(radius).bg(muted_bg).text_xs().font_family("monospace").child(key.public))
                .child(
                    Button::new("git-copy-key").small().icon(Lucide::Copy).label(t.git_step_key_copy)
                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(public.clone()))),
                )
                .child(div().text_xs().text_color(muted).child(i18n::git_add_key_hint(lang, provider)));
        }
        None => {
            key_step = key_step
                .child(div().text_xs().text_color(muted).child(t.git_step_key_none))
                .child(
                    Button::new("git-keygen").small().primary().icon(Lucide::KeyRound).label(t.git_step_key_generate).disabled(busy)
                        .on_click({
                            let entity = entity.clone();
                            move |_, _, cx| entity.update(cx, |this, cx| this.request_git_auth(Request::Keygen(provider), cx))
                        }),
                );
        }
    }

    // 3. Test: re-checks status, which runs `ssh -T` once the host is trusted.
    let connected = matches!(status.auth, Some(Auth::Connected(_)));
    let mut test_step = git_step(t.git_step_test_title, connected, green, muted, border, radius);
    match &status.auth {
        Some(Auth::Denied) => test_step = test_step.child(notice_row(Lucide::TriangleAlert, red, radius, i18n::git_denied(lang, provider.name()))),
        Some(Auth::Failed(message)) if !message.is_empty() => test_step = test_step.child(notice_row(Lucide::TriangleAlert, red, radius, message.clone())),
        _ => {}
    }
    let can_test = status.known_host && status.key.is_some();
    test_step = test_step.child(
        Button::new("git-test").small().icon(Lucide::LogIn).label(t.git_step_test_button).disabled(busy || !can_test)
            .on_click({
                let entity = entity.clone();
                move |_, _, cx| entity.update(cx, |this, cx| this.request_git_auth(Request::Status(provider), cx))
            }),
    );

    body.child(host_step).child(key_step).child(test_step).into_any_element()
}

fn icon_note(icon: impl Into<Icon>, color: Hsla, text: impl Into<SharedString>) -> impl IntoElement {
    h_flex().gap_1().items_start()
        .child(Icon::new(icon).small().text_color(color).flex_shrink_0())
        .child(div().flex_1().min_w_0().text_xs().text_color(color).child(text.into()))
}

fn detect_indent_size(text: &str, default_size: usize) -> usize {
    for line in text.lines().take(150) {
        let spaces = line.chars().take_while(|&c| c == ' ').count();
        if spaces == 4 {
            return 4;
        } else if spaces == 2 {
            return 2;
        }
    }
    default_size
}

/// Maps a remote file's extension (or well-known filename) to a tree-sitter
/// language name for the editor's syntax highlighter. Most extensions are
/// passed straight through: gpui-component's own `language_name()` already
/// resolves common aliases (`rs`→rust, `py`→python, `md`→markdown, `yml`→yaml,
/// `sh`→bash, ...); only the handful it doesn't cover are mapped here. An
/// unrecognized name simply renders without syntax colors.
fn language_for_path(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.eq_ignore_ascii_case("Makefile") { return "make".into(); }
    if name.eq_ignore_ascii_case("CMakeLists.txt") { return "cmake".into(); }
    let Some((_, ext)) = name.rsplit_once('.') else { return "plaintext".into(); };
    match ext.to_ascii_lowercase().as_str() {
        "jsx" | "mjs" | "cjs" => "javascript".into(),
        "mts" | "cts" => "typescript".into(),
        "h" | "hh" | "hpp" | "cc" | "cxx" => "cpp".into(),
        "htm" => "html".into(),
        "zsh" => "bash".into(),
        "patch" => "diff".into(),
        "exs" => "elixir".into(),
        "gql" => "graphql".into(),
        "mk" => "make".into(),
        other => other.into(),
    }
}

fn child_path(folder: &str, name: &str) -> String {
    format!("{}/{}", folder.trim_end_matches('/'), name)
}

/// Compares two database cell values for sorting:
/// - Handles NULL (None is placed last in ascending order)
/// - Numeric values (integers, floats) are compared numerically
/// - Text is compared case-insensitively
fn compare_db_cells(a: &Option<SharedString>, b: &Option<SharedString>) -> std::cmp::Ordering {
    match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(sa), Some(sb)) => {
            let num_a = sa.trim().parse::<f64>();
            let num_b = sb.trim().parse::<f64>();
            match (num_a, num_b) {
                (Ok(na), Ok(nb)) if !na.is_nan() && !nb.is_nan() => na.total_cmp(&nb),
                _ => sa.to_lowercase().cmp(&sb.to_lowercase()),
            }
        }
    }
}

/// One page of table rows for the Database Browser's `DataTable`. Cells are
/// stored ready to display (one line); `cell_text` serves copy.
#[derive(Default)]
struct DbGrid {
    columns: Vec<(SharedString, Pixels)>,
    original_rows: Vec<Vec<Option<SharedString>>>,
    rows: Vec<Vec<Option<SharedString>>>,
    sort_col: Option<usize>,
    sort_order: ColumnSort,
    app: Option<Entity<AwanApp>>,
}

impl DbGrid {
    fn from_rows(page: &crate::docker_db::Rows, app: Option<Entity<AwanApp>>) -> Self {
        let mut grid = Self::from_parts(&page.columns, &page.rows, app);
        if let Some(sort) = &page.sort {
            if let Some(index) = page.columns.iter().position(|c| c == &sort.column) {
                grid.sort_col = Some(index);
                grid.sort_order = if sort.desc { ColumnSort::Descending } else { ColumnSort::Ascending };
            }
        }
        grid
    }

    fn from_parts(names: &[String], source: &[Vec<Option<String>>], app: Option<Entity<AwanApp>>) -> Self {
        let display = |value: &Option<String>| value.as_ref().map(|text| SharedString::from(text.replace(['\n', '\r'], " ")));
        let rows: Vec<Vec<Option<SharedString>>> = source.iter().map(|row| row.iter().map(display).collect()).collect();
        // Width from the header and the first rows' text, within sane bounds.
        let columns = names.iter().enumerate().map(|(index, name)| {
            let widest = rows.iter().take(30)
                .filter_map(|row| row.get(index).cloned().flatten())
                .map(|cell| cell.chars().count())
                .chain(std::iter::once(name.chars().count() + 4))
                .max().unwrap_or(4);
            (SharedString::from(name.clone()), px((widest as f32 * 7.5 + 32.).clamp(90., 380.)))
        }).collect();
        let original_rows = rows.clone();
        Self {
            columns,
            original_rows,
            rows,
            sort_col: None,
            sort_order: ColumnSort::Default,
            app,
        }
    }

    fn apply_local_sort(&mut self) {
        match (self.sort_col, self.sort_order) {
            (Some(col), ColumnSort::Ascending) => {
                self.rows.sort_by(|ra, rb| {
                    let ca = ra.get(col).cloned().flatten();
                    let cb = rb.get(col).cloned().flatten();
                    compare_db_cells(&ca, &cb)
                });
            }
            (Some(col), ColumnSort::Descending) => {
                self.rows.sort_by(|ra, rb| {
                    let ca = ra.get(col).cloned().flatten();
                    let cb = rb.get(col).cloned().flatten();
                    compare_db_cells(&ca, &cb).reverse()
                });
            }
            _ => {
                self.rows = self.original_rows.clone();
            }
        }
    }

    fn toggle_local_sort(&mut self, col_ix: usize) {
        if self.sort_col == Some(col_ix) {
            self.sort_order = match self.sort_order {
                ColumnSort::Default => ColumnSort::Ascending,
                ColumnSort::Ascending => ColumnSort::Descending,
                ColumnSort::Descending => ColumnSort::Default,
            };
            if self.sort_order == ColumnSort::Default {
                self.sort_col = None;
            }
        } else {
            self.sort_col = Some(col_ix);
            self.sort_order = ColumnSort::Ascending;
        }
        self.apply_local_sort();
    }
}

impl TableDelegate for DbGrid {
    fn columns_count(&self, _: &App) -> usize { self.columns.len() }

    fn rows_count(&self, _: &App) -> usize { self.rows.len() }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let (name, width) = self.columns[col_ix].clone();
        let col = Column::new(SharedString::from(format!("col-{col_ix}")), name).width(width).sortable();
        if self.sort_col == Some(col_ix) {
            match self.sort_order {
                ColumnSort::Ascending => col.ascending(),
                ColumnSort::Descending => col.descending(),
                ColumnSort::Default => col,
            }
        } else {
            col
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let (name, _) = &self.columns[col_ix];
        let col_name = name.to_string();
        if let Some(app) = &self.app {
            app.update(cx, |this, cx| this.db_sort_column(col_name, cx));
        } else {
            if sort == ColumnSort::Default {
                self.sort_col = None;
                self.sort_order = ColumnSort::Default;
            } else {
                self.sort_col = Some(col_ix);
                self.sort_order = sort;
            }
            self.apply_local_sort();
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (name, _) = &self.columns[col_ix];
        let name = name.clone();
        let col_name = name.to_string();
        let app = self.app.clone();
        h_flex()
            .id(("col-th-title", col_ix))
            .h_full()
            .flex_1()
            .items_center()
            .cursor_pointer()
            .on_click(cx.listener(move |table, _, _, cx| {
                cx.stop_propagation();
                if let Some(app) = &app {
                    app.update(cx, |this, cx| this.db_sort_column(col_name.clone(), cx));
                } else {
                    table.delegate_mut().toggle_local_sort(col_ix);
                    table.refresh(cx);
                    cx.notify();
                }
            }))
            .child(name)
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        match self.rows.get(row_ix).and_then(|row| row.get(col_ix)).cloned().flatten() {
            Some(text) => div().w_full().truncate().font_family("monospace").text_xs().child(text).into_any_element(),
            None => div().italic().font_family("monospace").text_xs().text_color(cx.theme().muted_foreground).child("NULL").into_any_element(),
        }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.rows.get(row_ix).and_then(|row| row.get(col_ix)).cloned().flatten().map(|text| text.to_string()).unwrap_or_else(|| "NULL".into())
    }
}

/// A data grid that also scrolls sideways with Shift + mouse wheel and provides
/// a dedicated, always-visible horizontal scrollbar that can be dragged directly.
fn grid_with_shift_scroll(
    id: impl Into<ElementId>,
    grid: &Entity<TableState<DbGrid>>,
    cx: &App,
) -> AnyElement {
    let grid_for_wheel = grid.clone();
    let tracker = canvas(|_, _, _| {}, move |bounds, _, window, _| {
        let grid = grid_for_wheel.clone();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if !phase.capture() || !event.modifiers.shift || !bounds.contains(&event.position) { return; }
            let delta = event.delta.pixel_delta(window.line_height());
            let step = if delta.x != px(0.) { delta.x } else { delta.y };
            grid.update(cx, |state, cx| {
                let handle = &state.horizontal_scroll_handle;
                let max = handle.max_offset().x.max(px(0.));
                let mut offset = handle.offset();
                offset.x = (offset.x + step).max(-max).min(px(0.));
                handle.set_offset(offset);
                cx.notify();
            });
            cx.stop_propagation();
        });
    });

    let handle = grid.read(cx).horizontal_scroll_handle.clone();
    let theme = cx.theme();
    let border = theme.border;

    v_flex().size_full().min_w_0()
        .child(
            div().flex_1().min_h_0().min_w_0().relative()
                .child(DataTable::new(grid).stripe(true).bordered(false).scrollbar_visible(true, false))
                .child(tracker.absolute().top_0().left_0().size_full())
        )
        .child(
            div().w_full().h(px(14.)).bg(theme.tokens.table_head)
                .border_t_1().border_color(border)
                .child(
                    Scrollbar::horizontal(&handle)
                        .id(id)
                        .mode(ScrollbarMode::Always)
                        .viewport_from_layout()
                )
        )
        .into_any_element()
}

/// A small labelled bar: green under 50%, yellow under 80%, red above.
fn usage_meter(label: &'static str, fraction: f32, text: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let fraction = fraction.clamp(0., 1.);
    let color = if fraction >= 0.8 { theme.red } else if fraction >= 0.5 { theme.yellow } else { theme.green };
    h_flex().gap_1p5().items_center()
        .child(div().w(px(28.)).text_xs().font_bold().text_color(theme.muted_foreground).child(label))
        .child(div().w(px(90.)).h(px(6.)).rounded(px(3.)).bg(theme.muted).overflow_hidden()
            .child(div().h_full().w(relative(fraction)).rounded(px(3.)).bg(color)))
        .child(div().text_xs().font_family("monospace").child(text))
}

/// A container's ports as chips, one row per reach (Public / Local /
/// Internal): `25 SMTP`, `8443 → 443 HTTPS`, `53 udp DNS`. Replaces Docker's
/// raw Ports text, which repeats each port for IPv4 and IPv6.
fn port_groups(mappings: &[crate::docker::PortMapping], t: &'static i18n::Strings, cx: &App) -> AnyElement {
    use crate::docker::PortScope;
    let theme = cx.theme();
    let (muted, chip_bg, radius) = (theme.muted_foreground, theme.background, theme.radius);
    let mut groups = v_flex().pt_1().gap_1();
    for (scope, label, color) in [
        (PortScope::Public, t.docker_ports_public, theme.green),
        (PortScope::Local, t.docker_ports_local, theme.blue),
        (PortScope::Internal, t.docker_ports_internal, muted),
    ] {
        let chips: Vec<_> = mappings.iter().filter(|mapping| mapping.scope == scope).map(|mapping| {
            let main = match (&mapping.address, &mapping.host) {
                (Some(address), Some(host)) => format!("{address}:{host}"),
                (None, Some(host)) => host.clone(),
                (_, None) => mapping.container.clone(),
            };
            let forwarded = mapping.host.as_ref().is_some_and(|host| *host != mapping.container);
            h_flex().gap_1().items_center().px_1p5().py_0p5().rounded(radius).bg(chip_bg)
                .border_1().border_color(theme.border).text_xs()
                .child(div().font_family("monospace").font_semibold().child(main))
                .when(forwarded, |chip| chip.child(div().font_family("monospace").text_color(muted).child(format!("→ {}", mapping.container))))
                .when(mapping.protocol != "tcp", |chip| chip.child(div().text_color(muted).child(mapping.protocol.clone())))
                .children(crate::docker::port_service(&mapping.container).map(|service| div().text_color(muted).child(service)))
        }).collect();
        if chips.is_empty() { continue; }
        groups = groups.child(
            h_flex().gap_2().items_start()
                .child(h_flex().w(px(64.)).flex_shrink_0().pt_0p5().gap_1p5().items_center().text_xs().text_color(muted)
                    .child(div().size(px(6.)).rounded(px(3.)).bg(color))
                    .child(label))
                .child(h_flex().flex_1().min_w_0().gap_1().flex_wrap().children(chips)),
        );
    }
    groups.into_any_element()
}

/// `http://127.0.0.1:5001/` → `127.0.0.1:5001`: the part of a `proxy_pass`
/// target worth showing in a narrow column.
fn proxy_short(target: &str) -> &str {
    target.split_once("://").map_or(target, |(_, rest)| rest).trim_end_matches('/')
}

/// The port of a `proxy_pass` target, if it names one explicitly.
fn proxy_port(target: &str) -> Option<u16> {
    let authority = proxy_short(target).split('/').next()?;
    authority.rsplit_once(':')?.1.parse().ok()
}

/// Where the backup Save dialog starts: the user's Downloads folder, or
/// their home folder when there is none.
fn downloads_dir() -> std::path::PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from);
    match home {
        Some(home) if home.join("Downloads").is_dir() => home.join("Downloads"),
        Some(home) => home,
        None => std::path::PathBuf::from("."),
    }
}

/// Row estimates in the table tree: 950, 12.4k, 3.1M.
fn compact_count(count: u64) -> String {
    match count {
        0..=999 => count.to_string(),
        1_000..=999_999 => format!("{:.1}k", count as f64 / 1_000.),
        _ => format!("{:.1}M", count as f64 / 1_000_000.),
    }
}

/// The 9 rwx bits from `ls -l`-style text such as `drwxr-sr-x`; `s`/`t`
/// count as executable, `S`/`T` as not. Unreadable text gives 0.
fn mode_from_filemode(text: &str) -> u32 {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() != 10 { return 0; }
    chars[1..].iter().enumerate().fold(0, |mode, (index, c)| {
        let set = match index % 3 { 0 => *c == 'r', 1 => *c == 'w', _ => matches!(c, 'x' | 's' | 't') };
        if set { mode | (1 << (8 - index)) } else { mode }
    })
}

fn mode_symbolic(mode: u32) -> String {
    (0..9).map(|index| if mode & (1 << (8 - index)) != 0 { ['r', 'w', 'x'][index % 3] } else { '-' }).collect()
}

fn is_markdown_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown" | "mkd"))
}

/// Folder containing `path` (`/` for a top-level entry).
fn parent_dir(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((parent, _)) => parent.into(),
    }
}

/// Appends the subfolders of `path` (and, for open ones, their own
/// subfolders) to the Move picker's rows. Recursion depth is how many
/// folders the user has opened, and each frame is small.
fn push_move_rows(
    nodes: &std::collections::HashMap<String, crate::remote_directory::Directory>,
    picker: &MovePicker, path: &str, depth: usize, rows: &mut Vec<MoveRow>,
) {
    let Some(directory) = nodes.get(path) else {
        rows.push(MoveRow::Note { depth, loading: true });
        return;
    };
    let mut any = false;
    for entry in directory.entries.iter().filter(|entry| entry.directory()) {
        let child = child_path(path, &entry.name);
        if child == picker.from { continue; }
        any = true;
        let expanded = picker.expanded.contains(&child);
        rows.push(MoveRow::Folder { path: child.clone(), name: entry.name.clone(), depth, expanded });
        if expanded { push_move_rows(nodes, picker, &child, depth + 1, rows); }
    }
    if !any { rows.push(MoveRow::Note { depth, loading: false }); }
}

/// Docker Compose file names: `compose.yaml`, `docker-compose.yml`, and the
/// usual variants like `docker-compose.prod.yml` / `compose.override.yaml`.
fn is_compose_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some(stem) = name.strip_suffix(".yml").or_else(|| name.strip_suffix(".yaml")) else { return false; };
    ["docker-compose", "compose"].iter().any(|base| stem == *base || stem.strip_prefix(base).is_some_and(|rest| rest.starts_with('.')))
}

/// POSIX single-quoting, so a path is passed to the shell as one literal word.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn page_icon(page: Page) -> Lucide {
    match page {
        Page::Summary => Lucide::Activity,
        Page::Terminal => Lucide::SquareTerminal,
        Page::Editor => Lucide::FileCode,
        Page::Docker => Lucide::Container,
        Page::Firewall => Lucide::Shield,
        Page::Caddy => Lucide::Globe,
        Page::Tools => Lucide::Package,
        Page::Hosts => Lucide::Server,
        Page::DbBrowser => Lucide::Database,
        Page::Stalwart => Lucide::Mail,
        Page::Settings => Lucide::Settings,
        Page::About => Lucide::Info,
    }
}

/// Validates a user-typed file/folder NAME (not a full path), for the New
/// File/New Folder/Rename dialogs: non-empty, no path separator, no control
/// characters, and not `.`/`..`.
fn validate_fs_name(name: &str) -> Result<String, ()> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.chars().any(char::is_control) {
        return Err(());
    }
    Ok(name.to_string())
}

fn line_comment_prefix(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile" || lower == "caddyfile" || lower == "makefile" || lower.starts_with(".env") {
        return "#";
    }
    match lower.rsplit_once('.').map(|(_, ext)| ext) {
        Some("rs" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "go" | "c" | "h" | "cpp" | "hpp" | "cc" | "java" | "kt" | "swift" | "cs" | "php" | "jsonc" | "scss" | "less") => "//",
        Some("sql" | "lua") => "--",
        _ => "#",
    }
}

fn toggle_line_comments(
    text: &str,
    range: std::ops::Range<usize>,
    cursor_line: usize,
    cursor_char: usize,
    prefix: &str,
) -> (String, usize, usize) {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    if lines.is_empty() {
        lines.push(String::new());
    }
    let byte_to_line = |offset: usize| -> usize {
        let clamped = offset.min(text.len());
        text.as_bytes()[..clamped].iter().filter(|&&b| b == b'\n').count()
    };
    let start_line = byte_to_line(range.start).min(lines.len() - 1);
    let mut end_line = byte_to_line(range.end).min(lines.len() - 1);
    if range.end > range.start && range.end <= text.len() && text.as_bytes().get(range.end - 1) == Some(&b'\n') && end_line > start_line {
        end_line -= 1;
    }

    let non_empty: Vec<usize> = (start_line..=end_line)
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    let all_commented = !non_empty.is_empty()
        && non_empty.iter().all(|&i| lines[i].trim_start().starts_with(prefix));

    let prefix_space = format!("{prefix} ");
    let mut new_char = cursor_char;

    if all_commented {
        for &i in &non_empty {
            let indent = lines[i].len() - lines[i].trim_start().len();
            let rest = &lines[i][indent..];
            let remove_len = if rest.starts_with(&prefix_space) {
                prefix_space.len()
            } else {
                prefix.len()
            };
            lines[i].replace_range(indent..indent + remove_len, "");
            if i == cursor_line {
                let indent_chars = lines[i][..indent].chars().count();
                let removed_chars = if remove_len == prefix_space.len() { prefix_space.chars().count() } else { prefix.chars().count() };
                if new_char > indent_chars {
                    new_char = new_char.saturating_sub(removed_chars).max(indent_chars);
                }
            }
        }
    } else if non_empty.is_empty() {
        lines[start_line].insert_str(0, &prefix_space);
        if start_line == cursor_line {
            new_char += prefix_space.chars().count();
        }
    } else {
        let min_indent = non_empty
            .iter()
            .map(|&i| lines[i].len() - lines[i].trim_start().len())
            .min()
            .unwrap_or(0);
        for &i in &non_empty {
            lines[i].insert_str(min_indent, &prefix_space);
            if i == cursor_line {
                let indent_chars = lines[i][..min_indent].chars().count();
                if new_char >= indent_chars {
                    new_char += prefix_space.chars().count();
                }
            }
        }
    }

    let final_line = cursor_line.min(lines.len() - 1);
    (lines.join("\n"), final_line, new_char)
}

fn size_label(entry: &crate::remote_directory::Entry, t: &'static i18n::Strings) -> String {
    if entry.directory() { return "Folder".into(); }
    match entry.size {
        Some(size) if size >= 1024 * 1024 => format!("{:.1} MiB", size as f64 / 1_048_576.0),
        Some(size) if size >= 1024 => format!("{:.1} KiB", size as f64 / 1024.0),
        Some(size) => format!("{size} B"),
        None => t.not_available.into(),
    }
}

fn info_detail_row(label: impl Into<SharedString>, value: impl Into<SharedString>, mono: bool, muted: Hsla) -> impl IntoElement {
    h_flex().w_full().py_0p5().gap_2().items_start().text_xs()
        .child(div().w(px(130.)).flex_shrink_0().text_color(muted).child(label.into()))
        .child(
            div().flex_1().min_w_0()
                .when(mono, |el| el.font_family("monospace"))
                .child(value.into())
        )
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut result = String::new();
    let len = s.len();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            result.push(',');
        }
        result.push(c);
    }
    result
}
