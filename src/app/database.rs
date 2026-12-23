//! The Database Browser page: databases and tables on the left; the open
//! table's rows, structure, and a SQL editor on the right. It starts
//! read-only; in Edit mode databases, tables, columns, indexes, keys, and
//! rows are changed through forms that show the SQL before it runs.
use super::*;
use crate::db_sql::{self, ColumnDraft, IndexKind};
use crate::docker::DbKind;
use crate::docker_db::{ColumnInfo, Query, Structure, Table};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::table::TableEvent;

const DATA: usize = 0;
const STRUCTURE: usize = 1;
const SQL: usize = 2;

/// Width of the column-name part of a row form.
const FIELD_LABEL: f32 = 170.;

/// A form shown in the right panel in place of the table.
pub(super) struct DbForm {
    /// Host address and container it was opened for.
    owner: (String, String),
    body: FormBody,
    /// `writes_done` when its statement was sent; it closes once that grows.
    sent: Option<u64>,
    /// Keeps the inputs refreshing the SQL preview.
    _subscriptions: Vec<Subscription>,
}

struct ColumnRow {
    id: usize,
    name: Entity<InputState>,
    data_type: Entity<InputState>,
    default: Entity<InputState>,
    not_null: bool,
    primary: bool,
    auto_increment: bool,
    unique: bool,
}

impl ColumnRow {
    fn draft(&self, cx: &App) -> ColumnDraft {
        ColumnDraft {
            name: self.name.read(cx).value().to_string(),
            data_type: self.data_type.read(cx).value().to_string(),
            default: self.default.read(cx).value().to_string(),
            not_null: self.not_null,
            primary: self.primary,
            auto_increment: self.auto_increment,
            unique: self.unique,
        }
    }
}

#[derive(Clone, Copy)]
enum ColumnFlag {
    NotNull,
    Primary,
    AutoIncrement,
    Unique,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldMode {
    Value,
    Null,
    Default,
}

/// Long and multi-line values get a text area, so line breaks survive.
#[derive(Clone)]
enum FieldInput {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}

impl FieldInput {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::Line(state) => state.read(cx).value().to_string(),
            Self::Area(state) => state.read(cx).value().to_string(),
        }
    }

    fn set(&self, value: String, window: &mut Window, cx: &mut App) {
        match self {
            Self::Line(state) => state.update(cx, |state, cx| state.set_value(value, window, cx)),
            Self::Area(state) => state.update(cx, |state, cx| state.set_value(value, window, cx)),
        }
    }
}

struct FieldRow {
    column: ColumnInfo,
    input: FieldInput,
    mode: FieldMode,
    /// What the input and mode started as; an edit writes only differences.
    initial: String,
    initial_mode: FieldMode,
}

enum FormBody {
    CreateDatabase { name: Entity<InputState>, charset: Entity<InputState> },
    DropDatabase { db: String, confirm: Entity<InputState> },
    CreateTable { db: String, schema: Entity<InputState>, name: Entity<InputState>, columns: Vec<ColumnRow>, next_id: usize },
    CreateView { db: String, schema: Entity<InputState>, name: Entity<InputState>, query: Entity<EditorState> },
    RenameTable { db: String, table: Table, name: Entity<InputState> },
    DropTable { db: String, table: Table, confirm: Entity<InputState> },
    /// `old` is the column being changed; `None` adds one.
    Column { db: String, table: Table, old: Option<ColumnInfo>, row: ColumnRow },
    Index { db: String, table: Table, name: Entity<InputState>, available: Vec<String>, picked: Vec<String>, kind: IndexKind, has_primary: bool },
    ForeignKey {
        db: String,
        table: Table,
        name: Entity<InputState>,
        available: Vec<String>,
        picked: Vec<String>,
        tables: Vec<Table>,
        references: Option<Table>,
        referenced: Entity<InputState>,
        on_delete: usize,
        on_update: usize,
    },
    /// `keys` (column, SQL literal) name the row being edited; `None` inserts.
    Row { db: String, table: Table, fields: Vec<FieldRow>, skipped: Vec<String>, keys: Option<Vec<(String, String)>> },
}

fn column_types(kind: DbKind) -> &'static [&'static str] {
    match kind {
        DbKind::MySql => &["INT", "BIGINT", "BIGINT UNSIGNED", "VARCHAR(255)", "CHAR(36)", "TEXT", "LONGTEXT", "BOOLEAN", "DECIMAL(10,2)", "DOUBLE", "DATE", "DATETIME", "TIMESTAMP", "JSON", "ENUM('a','b')", "BLOB"],
        DbKind::Postgres => &["INTEGER", "BIGINT", "VARCHAR(255)", "TEXT", "BOOLEAN", "NUMERIC(10,2)", "DOUBLE PRECISION", "DATE", "TIMESTAMP", "TIMESTAMPTZ", "JSONB", "UUID", "BYTEA"],
    }
}

/// A labelled form control.
fn labelled(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    v_flex().w_full().gap_1()
        .child(div().text_xs().font_semibold().text_color(cx.theme().muted_foreground).child(label.into()))
        .child(control)
}

/// The tinted banner on top of the right panel. Rounded like the card around
/// it, which doesn't clip its children.
fn banner(accent: Hsla) -> Div {
    h_flex().w_full().flex_shrink_0().gap_3().items_center().px_4().py_3().rounded_t(px(11.))
        .bg(linear_gradient(90., linear_color_stop(accent.opacity(0.18), 0.), linear_color_stop(accent.opacity(0.03), 1.)))
        .border_b_1().border_color(accent.opacity(0.3))
}

/// A read-only flag in the style of the forms' chips.
fn flag_tag(icon: Lucide, text: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex().flex_shrink_0().gap_1().items_center().px_2().py_0p5().rounded_full().border_1()
        .border_color(color.opacity(0.35)).bg(color.opacity(0.1)).text_color(color).text_xs().font_semibold()
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(text.into())
}

/// The dashed "add one more" row at the foot of a list.
fn add_button(id: &'static str, label: &'static str, color: Hsla) -> Stateful<Div> {
    h_flex().id(id).w_full().justify_center().items_center().gap_1p5().py_2().rounded(px(10.)).border_1().border_dashed()
        .border_color(color.opacity(0.45)).text_color(color).cursor_pointer().text_sm().font_semibold()
        .hover(move |style| style.bg(color.opacity(0.07)))
        .child(Icon::new(Lucide::Plus).small().text_color(color))
        .child(label)
}

/// The colour family of a column type: numbers, text, dates, and the rest.
fn type_color(data_type: &str, cx: &App) -> Hsla {
    let base = data_type.split(['(', ' ', '[']).next().unwrap_or_default().to_ascii_lowercase();
    match base.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "decimal" | "numeric" | "float" | "double" | "real" => tone(0x1D4ED8, 0x60A5FA, cx),
        "date" | "datetime" | "timestamp" | "time" | "year" | "interval" => tone(0x6D28D9, 0xA78BFA, cx),
        "char" | "varchar" | "character" | "text" | "tinytext" | "mediumtext" | "longtext" | "enum" | "set" => tone(0x15803D, 0x4ADE80, cx),
        "boolean" | "bool" => tone(0x0E7490, 0x22D3EE, cx),
        _ => tone(0xB45309, 0xFBBF24, cx),
    }
}

/// Numbers and dates get their own colour in the grid, so rows scan faster.
pub(super) fn cell_color(text: &str, cx: &App) -> Option<Hsla> {
    let bytes = text.as_bytes();
    if bytes.len() >= 10 && bytes[..4].iter().all(u8::is_ascii_digit) && bytes[4] == b'-' && bytes[7] == b'-' {
        return Some(tone(0x6D28D9, 0xA78BFA, cx));
    }
    let number = bytes.first().is_some_and(|c| c.is_ascii_digit() || *c == b'-') && text.parse::<f64>().is_ok();
    number.then(|| tone(0x1D4ED8, 0x60A5FA, cx))
}

/// A small label such as PRIMARY or NOT NULL.
fn badge(text: impl Into<SharedString>, color: Hsla) -> Div {
    div().flex_shrink_0().px_1p5().rounded(px(5.)).bg(color.opacity(0.12)).text_color(color).text_xs().child(text.into())
}

/// A colour that stays readable on both light and dark cards.
pub(super) fn tone(light: u32, dark: u32, cx: &App) -> Hsla {
    rgb(if cx.theme().mode.is_dark() { dark } else { light }).into()
}

/// A pill that switches something on or off.
fn toggle_chip(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Lucide, color: Hsla, on: bool, cx: &App) -> Stateful<Div> {
    let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
    h_flex().id(id).flex_shrink_0().gap_1().items_center().px_2p5().py_0p5().rounded_full().border_1().cursor_pointer()
        .text_xs().font_semibold()
        .when(on, |chip| chip.border_color(color.opacity(0.55)).bg(color.opacity(0.13)).text_color(color))
        .when(!on, |chip| chip.border_color(border).text_color(muted)
            .hover(move |style| style.border_color(color.opacity(0.55)).text_color(color)))
        .child(Icon::new(if on { Lucide::Check } else { icon }).xsmall())
        .child(label.into())
}

/// One titled block of a form.
fn form_card(icon: Lucide, color: Hsla, title: &'static str, note: impl Into<SharedString>, content: Div, cx: &App) -> Div {
    let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
    surface_card(cx).flex_shrink_0()
        .child(h_flex().w_full().min_w_0().gap_2().items_center().px_3().py_2().border_b_1().border_color(border.opacity(0.7))
            .child(icon_tile(icon, color, 26.))
            .child(div().flex_shrink_0().text_sm().font_bold().child(title))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(note.into())))
        .child(v_flex().w_full().min_w_0().p_3().child(content))
}

/// Keywords, names, text, and numbers coloured for the dark preview box.
fn highlight_sql(sql: &str) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    const KEYWORDS: &[&str] = &[
        "ACTION", "ADD", "ALTER", "AND", "AS", "AUTO_INCREMENT", "BY", "CASCADE", "CHANGE", "CHARACTER", "COLLATE", "COLUMN", "COMMENT",
        "CONSTRAINT", "CREATE", "DATABASE", "DEFAULT", "DELETE", "DROP", "FOREIGN", "FROM", "GENERATED", "IDENTITY", "INDEX", "INSERT", "INTO",
        "KEY", "LIMIT", "NO", "NOT", "NULL", "ON", "PRIMARY", "REFERENCES", "RENAME", "RESTRICT", "SELECT", "SET", "TABLE", "TO", "TRUNCATE",
        "TYPE", "UNIQUE", "UPDATE", "USING", "VALUES", "VIEW", "WHERE",
    ];
    let bytes = sql.as_bytes();
    let mut highlights = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let (start, first) = (at, bytes[at]);
        at += 1;
        // Ranges only start and end next to ASCII, so never inside a character.
        let color = match first {
            b'\'' | b'"' | b'`' => {
                while at < bytes.len() {
                    if first == b'\'' && bytes[at] == b'\\' {
                        at += 2;
                    } else if bytes[at] != first {
                        at += 1;
                    } else if bytes.get(at + 1) == Some(&first) {
                        at += 2;
                    } else {
                        at += 1;
                        break;
                    }
                }
                at = at.min(bytes.len());
                Some(if first == b'\'' { 0xFCD34D } else { 0x6EE7B7 })
            }
            b'0'..=b'9' => {
                while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.') { at += 1; }
                Some(0xFDA4AF)
            }
            _ if first.is_ascii_alphabetic() || first == b'_' => {
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') { at += 1; }
                KEYWORDS.contains(&sql[start..at].to_ascii_uppercase().as_str()).then_some(0x93C5FD)
            }
            _ => None,
        };
        if let Some(color) = color {
            highlights.push((start..at, HighlightStyle { color: Some(rgb(color).into()), ..Default::default() }));
        }
    }
    highlights
}

impl AwanApp {
    fn db_tr(&self, en: &'static str, id: &'static str) -> &'static str {
        i18n::tr_lang(self.lang, en, id)
    }

    /// The host and container the page is showing.
    fn db_owner(&self) -> Option<(String, String)> {
        let container = self.terminal().db_browser.target.as_ref()?.container.clone();
        Some((self.active_address()?, container))
    }

    /// Edit mode is per host and container, so it never carries over.
    pub(super) fn db_write_enabled(&self) -> bool {
        self.db_write.is_some() && self.db_write == self.db_owner()
    }

    fn db_kind(&self) -> Option<DbKind> {
        self.terminal().db_browser.target.as_ref().map(|target| target.kind)
    }

    /// Table double-click edits the row; selection changes refresh the toolbar.
    pub(super) fn subscribe_db_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let grid = cx.subscribe_in(&self.db_grid, window, |this, _, event: &TableEvent, window, cx| match event {
            TableEvent::DoubleClickedCell(row, _) | TableEvent::DoubleClickedRow(row) => this.db_form_row(Some(*row), false, window, cx),
            _ => cx.notify(),
        });
        self._subscriptions.push(grid);
    }

    pub(super) fn open_db_browser(&mut self, container: String, kind: DbKind, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.open(crate::docker_db::Target { container, kind });
        terminal.db_browser.notice = None;
        if terminal.db_browser.databases.is_none() {
            terminal.request_db(Query::Databases);
        }
        self.db_write = None;
        self.db_form = None;
        self.page = Page::DbBrowser;
        cx.notify();
    }

    fn db_toggle_database(&mut self, db: String, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.sql_db = Some(db.clone());
        if !terminal.db_browser.expanded.remove(&db) {
            terminal.db_browser.expanded.insert(db.clone());
            if !terminal.db_browser.tables.contains_key(&db) {
                terminal.request_db(Query::Tables(db));
            }
        }
        cx.notify();
    }

    fn db_open_page(&mut self, db: String, table: Table, offset: usize, cx: &mut Context<Self>) {
        if self.db_tab == SQL { self.db_tab = DATA; }
        self.narrow_pane_open = false;
        self.db_form = None;
        self.db_grid.update(cx, |state, cx| state.clear_selection(cx));
        let terminal = self.terminal_mut();
        let same = terminal.db_browser.selected.as_ref().is_some_and(|(open_db, open)| *open_db == db && open.same(&table));
        if !same {
            terminal.db_browser.sort = None;
            terminal.db_browser.notice = None;
        }
        let sort = terminal.db_browser.sort.clone();
        terminal.db_browser.sql_db = Some(db.clone());
        terminal.db_browser.selected = Some((db.clone(), table.clone()));
        terminal.db_browser.offset = offset;
        terminal.request_db(Query::Rows { db: db.clone(), table: table.clone(), offset, sort });
        if terminal.db_browser.structure_current().is_none() {
            terminal.request_db(Query::Structure { db, table });
        }
        cx.notify();
    }

    fn db_open_last_page(&mut self, db: String, table: Table, cx: &mut Context<Self>) {
        self.db_tab = DATA;
        self.db_grid.update(cx, |state, cx| state.clear_selection(cx));
        let terminal = self.terminal_mut();
        let sort = terminal.db_browser.sort.clone();
        terminal.db_browser.sql_db = Some(db.clone());
        terminal.db_browser.selected = Some((db.clone(), table.clone()));
        terminal.request_db(Query::LastPage { db, table, sort });
        cx.notify();
    }

    /// Server-side sort from a column header: ascending, descending, none.
    pub(super) fn db_sort_column(&mut self, column: String, cx: &mut Context<Self>) {
        let Some((db, table)) = self.terminal().db_browser.selected.clone() else { return; };
        let sort = match self.terminal().db_browser.sort.clone() {
            Some(sort) if sort.column == column && !sort.desc => Some(crate::docker_db::Sort { column, desc: true }),
            Some(sort) if sort.column == column => None,
            _ => Some(crate::docker_db::Sort { column, desc: false }),
        };
        let terminal = self.terminal_mut();
        terminal.db_browser.sort = sort.clone();
        terminal.db_browser.offset = 0;
        terminal.request_db(Query::Rows { db, table, offset: 0, sort });
        cx.notify();
    }

    fn db_reload(&mut self, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.error = None;
        terminal.db_browser.structure = None;
        terminal.request_db(Query::Databases);
        let selected = terminal.db_browser.selected.clone();
        if let Some((db, table)) = selected.clone() {
            let offset = terminal.db_browser.offset;
            let sort = terminal.db_browser.sort.clone();
            terminal.request_db(Query::Tables(db.clone()));
            terminal.request_db(Query::Rows { db: db.clone(), table: table.clone(), offset, sort });
            terminal.request_db(Query::Structure { db, table });
        }
        let others: Vec<String> = terminal.db_browser.expanded.iter()
            .filter(|db| selected.as_ref().is_none_or(|(open, _)| open != *db))
            .take(4).cloned().collect();
        for db in others { terminal.request_db(Query::Tables(db)); }
        cx.notify();
    }

    fn db_execute(&mut self, db: Option<String>, sql: String, cx: &mut Context<Self>) {
        let terminal = self.terminal_mut();
        terminal.db_browser.notice = None;
        terminal.request_db(Query::Sql { db, sql, write: true });
        cx.notify();
    }

    /// Shows the target and the SQL, and runs it only if confirmed.
    #[allow(clippy::too_many_arguments)]
    fn db_confirm(&mut self, title: String, ok: &'static str, db: Option<String>, sql: String, destructive: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.db_owner() else { return; };
        let t = self.t();
        let host = self.active_host().map(|host| format!("{} ({}@{})", host.name, host.user, host.address)).unwrap_or_default();
        let shown: String = if sql.chars().count() > 600 { sql.chars().take(600).collect::<String>() + "…" } else { sql.clone() };
        let description = i18n::db_sql_confirm_desc(self.lang, &host, &owner.1, db.as_deref(), destructive, shown.trim());
        let entity = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let (owner, db, sql) = (owner.clone(), db.clone(), sql.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .confirm()
                .ok_text(ok)
                .ok_variant(if destructive { ButtonVariant::Danger } else { ButtonVariant::Warning })
                .cancel_text(t.fs_dialog_cancel)
                .on_ok(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        if this.db_owner() == Some(owner.clone()) { this.db_execute(db.clone(), sql.clone(), cx); }
                    });
                    true
                })
        });
    }

    fn db_confirm_truncate(&mut self, db: String, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.db_kind() else { return; };
        let t = self.t();
        let sql = format!("TRUNCATE TABLE {};", db_sql::table_name(kind, &db, &table));
        let title = format!("{} - {}", t.db_truncate_dialog_title, table.label());
        self.db_confirm(title, t.db_truncate_dialog_ok, Some(db), sql, true, window, cx);
    }

    fn start_db_table_backup(&mut self, db: String, table: Table, format: crate::docker::TableFormat, window: &mut Window, cx: &mut Context<Self>) {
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
    /// needs Edit mode and a confirmation.
    fn db_run_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.db_sql_editor.read(cx).value().to_string();
        if sql.trim().is_empty() { return; }
        let db = self.terminal().db_browser.sql_db.clone();
        if crate::docker_db::is_read_query(&sql) {
            self.terminal_mut().request_db(Query::Sql { db, sql, write: false });
        } else if !self.db_write_enabled() {
            let message = self.db_tr("Read-only mode: switch to Edit mode (top right) to run statements that change data.", "Mode hanya baca: pindah ke Mode edit (kanan atas) untuk menjalankan statement yang mengubah data.");
            let browser = &mut self.terminal_mut().db_browser;
            browser.sql_error = Some(message.into());
            browser.sql_result = None;
            browser.sql_revision += 1;
        } else {
            let t = self.t();
            let destructive = crate::docker_db::is_destructive(&sql);
            let title = if destructive { t.db_sql_confirm_destructive_title } else { t.db_sql_confirm_title };
            self.db_confirm(title.to_string(), t.db_sql_run, db, sql, destructive, window, cx);
        }
        cx.notify();
    }

    // ---- Forms -------------------------------------------------------------

    fn db_input(placeholder: &str, value: &str, subscriptions: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let (placeholder, value) = (placeholder.to_string(), value.to_string());
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
        subscriptions.push(cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) { cx.notify(); }
        }));
        input
    }

    #[allow(clippy::too_many_arguments)]
    fn db_column_row(&self, id: usize, name: &str, data_type: &str, default: &str, subscriptions: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Self>) -> ColumnRow {
        ColumnRow {
            id,
            name: Self::db_input(self.db_tr("column name", "nama kolom"), name, subscriptions, window, cx),
            data_type: Self::db_input(self.db_tr("type", "tipe"), data_type, subscriptions, window, cx),
            default: Self::db_input(self.db_tr("default (SQL)", "default (SQL)"), default, subscriptions, window, cx),
            not_null: false,
            primary: false,
            auto_increment: false,
            unique: false,
        }
    }

    fn db_show_form(&mut self, body: FormBody, subscriptions: Vec<Subscription>, cx: &mut Context<Self>) {
        let Some(owner) = self.db_owner() else { return; };
        let browser = &mut self.terminal_mut().db_browser;
        browser.sql_error = None;
        browser.error = None;
        browser.notice = None;
        self.db_form = Some(DbForm { owner, body, sent: None, _subscriptions: subscriptions });
        self.narrow_pane_open = false;
        cx.notify();
    }

    fn db_form_create_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let name = Self::db_input(self.db_tr("database name", "nama database"), "", &mut subscriptions, window, cx);
        let charset = Self::db_input("utf8mb4", "utf8mb4", &mut subscriptions, window, cx);
        self.db_show_form(FormBody::CreateDatabase { name, charset }, subscriptions, cx);
    }

    fn db_form_drop_database(&mut self, db: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let confirm = Self::db_input(&db, "", &mut subscriptions, window, cx);
        self.db_show_form(FormBody::DropDatabase { db, confirm }, subscriptions, cx);
    }

    fn db_form_create_table(&mut self, db: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.db_kind() else { return; };
        let mut subscriptions = Vec::new();
        let schema = Self::db_input("public", "public", &mut subscriptions, window, cx);
        let name = Self::db_input(self.db_tr("table name", "nama tabel"), "", &mut subscriptions, window, cx);
        let id_type = match kind { DbKind::MySql => "BIGINT UNSIGNED", DbKind::Postgres => "BIGINT" };
        let mut id = self.db_column_row(0, "id", id_type, "", &mut subscriptions, window, cx);
        (id.not_null, id.primary, id.auto_increment) = (true, true, true);
        let blank = self.db_column_row(1, "", "", "", &mut subscriptions, window, cx);
        self.db_show_form(FormBody::CreateTable { db, schema, name, columns: vec![id, blank], next_id: 2 }, subscriptions, cx);
    }

    fn db_form_add_table_column(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut form) = self.db_form.take() else { return; };
        if let FormBody::CreateTable { columns, next_id, .. } = &mut form.body {
            let row = self.db_column_row(*next_id, "", "", "", &mut form._subscriptions, window, cx);
            columns.push(row);
            *next_id += 1;
        }
        self.db_form = Some(form);
        cx.notify();
    }

    fn db_form_create_view(&mut self, db: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let schema = Self::db_input("public", "public", &mut subscriptions, window, cx);
        let name = Self::db_input(self.db_tr("view name", "nama view"), "", &mut subscriptions, window, cx);
        let start = match &self.terminal().db_browser.selected {
            Some((open_db, table)) if *open_db == db => self.db_kind().map(|kind| format!("SELECT *\nFROM {}", db_sql::table_name(kind, &db, table))),
            _ => None,
        }.unwrap_or_else(|| "SELECT ".into());
        let query = cx.new(|cx| EditorState::new(window, cx).language("sql").default_value(start));
        subscriptions.push(cx.subscribe(&query, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) { cx.notify(); }
        }));
        self.db_show_form(FormBody::CreateView { db, schema, name, query }, subscriptions, cx);
    }

    fn db_form_rename(&mut self, db: String, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let name = Self::db_input(&table.name, &table.name, &mut subscriptions, window, cx);
        self.db_show_form(FormBody::RenameTable { db, table, name }, subscriptions, cx);
    }

    fn db_form_drop_table(&mut self, db: String, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let confirm = Self::db_input(&table.name, "", &mut subscriptions, window, cx);
        self.db_show_form(FormBody::DropTable { db, table, confirm }, subscriptions, cx);
    }

    fn db_form_column(&mut self, db: String, table: Table, old: Option<ColumnInfo>, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let row = match &old {
            Some(old) => {
                let mut row = self.db_column_row(0, &old.name, &old.data_type, old.default.as_deref().unwrap_or_default(), &mut subscriptions, window, cx);
                row.not_null = !old.nullable;
                row
            }
            None => self.db_column_row(0, "", "VARCHAR(255)", "", &mut subscriptions, window, cx),
        };
        self.db_show_form(FormBody::Column { db, table, old, row }, subscriptions, cx);
    }

    fn db_form_index(&mut self, db: String, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let Some(structure) = self.terminal().db_browser.structure_current() else { return; };
        let available = structure.columns.iter().map(|c| c.name.clone()).collect();
        let has_primary = structure.indexes.iter().any(|index| index.primary);
        let mut subscriptions = Vec::new();
        let suggested: String = format!("idx_{}", table.name).chars().take(63).collect();
        let name = Self::db_input(self.db_tr("index name", "nama index"), &suggested, &mut subscriptions, window, cx);
        self.db_show_form(FormBody::Index { db, table, name, available, picked: Vec::new(), kind: IndexKind::Plain, has_primary }, subscriptions, cx);
    }

    fn db_form_foreign_key(&mut self, db: String, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let browser = &self.terminal().db_browser;
        let Some(structure) = browser.structure_current() else { return; };
        let available = structure.columns.iter().map(|c| c.name.clone()).collect();
        let tables = browser.tables.get(&db).map(|list| list.iter().filter(|t| !t.view).cloned().collect()).unwrap_or_default();
        let mut subscriptions = Vec::new();
        let suggested: String = format!("fk_{}", table.name).chars().take(63).collect();
        let name = Self::db_input(self.db_tr("constraint name", "nama constraint"), &suggested, &mut subscriptions, window, cx);
        let referenced = Self::db_input("id", "id", &mut subscriptions, window, cx);
        self.db_show_form(FormBody::ForeignKey { db, table, name, available, picked: Vec::new(), tables, references: None, referenced, on_delete: 0, on_update: 0 }, subscriptions, cx);
    }

    /// The key columns (with SQL literals) naming row `row` of the page.
    fn db_row_keys(&self, row: usize) -> Result<Vec<(String, String)>, String> {
        let browser = &self.terminal().db_browser;
        let loading = || self.db_tr("The table is still loading; try again.", "Tabel masih dimuat; coba lagi.").to_string();
        let kind = self.db_kind().ok_or_else(loading)?;
        let structure = browser.structure_current().ok_or_else(loading)?;
        let page = browser.rows.as_ref().filter(|_| browser.rows_current()).ok_or_else(loading)?;
        let values = page.rows.get(row).ok_or_else(loading)?;
        let Some(key) = structure.row_key() else {
            return Err(self.db_tr("This table has no primary key or unique index, so one row can't be picked safely. Add one in Structure, or use SQL.", "Tabel ini tidak punya primary key atau unique index, jadi satu baris tidak bisa ditentukan dengan aman. Tambahkan di Structure, atau pakai SQL.").into());
        };
        let unusable = || self.db_tr("This row's key can't be read exactly (binary or very long); use SQL.", "Key baris ini tidak bisa dibaca persis (biner atau terlalu panjang); pakai SQL.").to_string();
        key.iter().map(|name| {
            let column = structure.columns.iter().find(|c| &c.name == name).ok_or_else(unusable)?;
            let index = page.columns.iter().position(|c| c == name).ok_or_else(unusable)?;
            if db_sql::binary(&column.data_type) { return Err(unusable()); }
            let value = match values.get(index).cloned().flatten() {
                Some(value) if crate::docker_db::is_clipped(&value) => return Err(unusable()),
                Some(value) => value,
                // A key is never NULL: MariaDB prints the text "NULL" the
                // same way, and PostgreSQL an empty string as nothing.
                None => match kind { DbKind::MySql => "NULL".into(), DbKind::Postgres => String::new() },
            };
            Ok((name.clone(), db_sql::value_literal(kind, &column.data_type, &value)))
        }).collect()
    }

    /// Insert (no `row`), duplicate a row, or edit it.
    pub(super) fn db_form_row(&mut self, row: Option<usize>, duplicate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.db_write_enabled() { return; }
        let Some(kind) = self.db_kind() else { return; };
        let Some((db, table)) = self.terminal().db_browser.selected.clone() else { return; };
        if table.view { return; }
        let edit = row.is_some() && !duplicate;
        let keys = match row {
            Some(row) if edit => match self.db_row_keys(row) {
                Ok(keys) => Some(keys),
                Err(message) => {
                    self.terminal_mut().db_browser.error = Some(message);
                    cx.notify();
                    return;
                }
            },
            _ => None,
        };
        let browser = &self.terminal().db_browser;
        let Some(columns) = browser.structure_current().map(|structure| structure.columns.clone()) else { return; };
        let values: Option<std::collections::HashMap<String, Option<String>>> = row.and_then(|row| {
            let page = browser.rows.as_ref().filter(|_| browser.rows_current())?;
            Some(page.columns.iter().cloned().zip(page.rows.get(row)?.iter().cloned()).collect())
        });
        if row.is_some() && values.is_none() { return; }

        let mut subscriptions = Vec::new();
        let mut fields: Vec<FieldRow> = Vec::new();
        let mut skipped = Vec::new();
        for column in columns {
            if column.generated || db_sql::binary(&column.data_type) {
                skipped.push(column.name);
                continue;
            }
            // Columns the server fills in when an insert leaves them out.
            let optional = column.auto_increment || column.default.is_some() || column.nullable;
            let current = values.as_ref().and_then(|values| values.get(&column.name).cloned());
            let (mode, value) = match current {
                None => (if optional { FieldMode::Default } else { FieldMode::Value }, String::new()),
                Some(_) if duplicate && column.auto_increment => (FieldMode::Default, String::new()),
                Some(Some(value)) => (FieldMode::Value, value),
                Some(None) if column.nullable => (FieldMode::Null, String::new()),
                Some(None) => (FieldMode::Value, match kind { DbKind::MySql => "NULL".into(), DbKind::Postgres => String::new() }),
            };
            let data_type = column.data_type.to_ascii_lowercase();
            let long = value.contains('\n') || value.len() > 100 || data_type.contains("text") || data_type.contains("json");
            let index = fields.len();
            let (input, subscription) = if long {
                let state = cx.new(|cx| TextareaState::new(window, cx).default_value(value));
                let subscription = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) { return; }
                    let typed = !state.read(cx).value().is_empty();
                    this.db_field_typed(index, typed, cx);
                });
                (FieldInput::Area(state), subscription)
            } else {
                let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
                let subscription = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) { return; }
                    let typed = !state.read(cx).value().is_empty();
                    this.db_field_typed(index, typed, cx);
                });
                (FieldInput::Line(state), subscription)
            };
            subscriptions.push(subscription);
            // Compared against what the input holds, not the raw value, so
            // nothing the input normalizes is ever written back untouched.
            let initial = input.value(cx);
            fields.push(FieldRow { column, input, mode, initial, initial_mode: mode });
        }
        self.db_show_form(FormBody::Row { db, table, fields, skipped, keys }, subscriptions, cx);
    }

    /// Typing into a field means its value is wanted, not NULL or DEFAULT.
    fn db_field_typed(&mut self, index: usize, typed: bool, cx: &mut Context<Self>) {
        if typed {
            if let Some(DbForm { body: FormBody::Row { fields, .. }, .. }) = &mut self.db_form {
                if let Some(field) = fields.get_mut(index) { field.mode = FieldMode::Value; }
            }
        }
        cx.notify();
    }

    /// Toggles a field's NULL or DEFAULT chip.
    fn db_field_mode(&mut self, index: usize, mode: FieldMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(DbForm { body: FormBody::Row { fields, .. }, .. }) = &mut self.db_form else { return; };
        let Some(field) = fields.get_mut(index) else { return; };
        let (value, next) = if field.mode == mode {
            (field.initial.clone(), FieldMode::Value)
        } else {
            (String::new(), mode)
        };
        field.mode = next;
        let input = field.input.clone();
        input.set(value, window, cx);
        cx.notify();
    }

    fn db_column_flag(&mut self, id: usize, flag: ColumnFlag, value: bool, cx: &mut Context<Self>) {
        let Some(form) = &mut self.db_form else { return; };
        let row = match &mut form.body {
            FormBody::CreateTable { columns, .. } => columns.iter_mut().find(|row| row.id == id),
            FormBody::Column { row, .. } => Some(row),
            _ => None,
        };
        if let Some(row) = row {
            match flag {
                ColumnFlag::NotNull => row.not_null = value,
                ColumnFlag::Primary => row.primary = value,
                ColumnFlag::AutoIncrement => row.auto_increment = value,
                ColumnFlag::Unique => row.unique = value,
            }
        }
        cx.notify();
    }

    /// Adds or removes a column from an index or foreign key, keeping the
    /// order the columns were picked in.
    fn db_pick_column(&mut self, column: String, cx: &mut Context<Self>) {
        let Some(form) = &mut self.db_form else { return; };
        let (FormBody::Index { picked, .. } | FormBody::ForeignKey { picked, .. }) = &mut form.body else { return; };
        match picked.iter().position(|c| *c == column) {
            Some(at) => { picked.remove(at); }
            None => picked.push(column),
        }
        cx.notify();
    }

    /// The database to run in, and the statement the open form describes.
    fn db_form_sql(&self, cx: &App) -> Result<(Option<String>, String), String> {
        let (Some(form), Some(kind)) = (&self.db_form, self.db_kind()) else { return Err(String::new()); };
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        match &form.body {
            FormBody::CreateDatabase { name, charset } => Ok((None, db_sql::create_database(kind, &value(name), &value(charset))?)),
            FormBody::DropDatabase { db, .. } => {
                // PostgreSQL can't drop the database it is connected to.
                let from = (kind == DbKind::Postgres).then(|| if db == "postgres" { "template1" } else { "postgres" }.to_string());
                Ok((from, db_sql::drop_database(kind, db)))
            }
            FormBody::CreateTable { db, schema, name, columns, .. } => {
                let drafts: Vec<ColumnDraft> = columns.iter().map(|row| row.draft(cx)).collect();
                Ok((Some(db.clone()), db_sql::create_table(kind, db, &value(schema), &value(name), &drafts)?))
            }
            FormBody::CreateView { db, schema, name, query } => {
                let query = query.read(cx).value().to_string();
                Ok((Some(db.clone()), db_sql::create_view(kind, db, &value(schema), &value(name), &query)?))
            }
            FormBody::RenameTable { db, table, name } => Ok((Some(db.clone()), db_sql::rename_table(kind, db, table, &value(name))?)),
            FormBody::DropTable { db, table, .. } => Ok((Some(db.clone()), db_sql::drop_table(kind, db, table))),
            FormBody::Column { db, table, old, row } => {
                let draft = row.draft(cx);
                let sql = match old {
                    Some(old) => db_sql::alter_column(kind, db, table, old, &draft)?,
                    None => db_sql::add_column(kind, db, table, &draft)?,
                };
                if sql.is_empty() { return Err(self.db_tr("No changes yet.", "Belum ada perubahan.").into()); }
                Ok((Some(db.clone()), sql))
            }
            FormBody::Index { db, table, name, picked, kind: index, .. } => {
                Ok((Some(db.clone()), db_sql::add_index(kind, db, table, &value(name), picked, *index)?))
            }
            FormBody::ForeignKey { db, table, name, picked, references, referenced, on_delete, on_update, .. } => {
                let sql = db_sql::add_foreign_key(kind, db, table, &value(name), picked, references.as_ref(), &value(referenced), db_sql::FK_ACTIONS[*on_delete], db_sql::FK_ACTIONS[*on_update])?;
                Ok((Some(db.clone()), sql))
            }
            FormBody::Row { db, table, fields, keys, .. } => {
                let literal = |field: &FieldRow| match field.mode {
                    FieldMode::Null => "NULL".to_string(),
                    FieldMode::Default => "DEFAULT".to_string(),
                    FieldMode::Value => db_sql::value_literal(kind, &field.column.data_type, &field.input.value(cx)),
                };
                let sql = match keys {
                    None => {
                        let values: Vec<(String, String)> = fields.iter().filter(|f| f.mode != FieldMode::Default)
                            .map(|f| (f.column.name.clone(), literal(f))).collect();
                        db_sql::insert_row(kind, db, table, &values)
                    }
                    Some(keys) => {
                        let changes: Vec<(String, String)> = fields.iter()
                            .filter(|f| f.mode != f.initial_mode || (f.mode == FieldMode::Value && f.input.value(cx) != f.initial))
                            .map(|f| (f.column.name.clone(), literal(f))).collect();
                        db_sql::update_row(kind, db, table, &changes, keys)
                    }
                };
                if sql.is_empty() { return Err(self.db_tr("No changes yet.", "Belum ada perubahan.").into()); }
                Ok((Some(db.clone()), sql))
            }
        }
    }

    /// Dropping asks for the name to be typed first.
    fn db_form_confirmed(&self, cx: &App) -> bool {
        match self.db_form.as_ref().map(|form| &form.body) {
            Some(FormBody::DropDatabase { db, confirm }) => confirm.read(cx).value().as_ref() == db,
            Some(FormBody::DropTable { table, confirm, .. }) => confirm.read(cx).value().as_ref() == table.name,
            _ => true,
        }
    }

    fn db_submit_form(&mut self, cx: &mut Context<Self>) {
        if !self.db_write_enabled() || !self.db_form_confirmed(cx) { return; }
        let Ok((db, sql)) = self.db_form_sql(cx) else { return; };
        let Some(kind) = self.db_kind() else { return; };
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let schema_of = |input: &Entity<InputState>| (kind == DbKind::Postgres).then(|| {
            let schema = value(input);
            if schema.is_empty() { "public".to_string() } else { schema }
        });
        // Open what was just created or renamed once it exists.
        let select = match self.db_form.as_ref().map(|form| &form.body) {
            Some(FormBody::CreateTable { db, schema, name, .. } | FormBody::CreateView { db, schema, name, .. }) => Some((db.clone(), schema_of(schema), value(name))),
            Some(FormBody::RenameTable { db, table, name }) => Some((db.clone(), table.schema.clone(), value(name))),
            _ => None,
        };
        let browser = &mut self.terminal_mut().db_browser;
        browser.select_after_write = select;
        let writes = browser.writes_done;
        if let Some(form) = &mut self.db_form { form.sent = Some(writes); }
        self.db_execute(db, sql, cx);
    }

    // ---- Rendering ---------------------------------------------------------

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

    /// Reloads the two grids when their data changed, not every frame.
    fn db_sync_grids(&mut self, cx: &mut Context<Self>) {
        let owner = self.db_owner();
        let revision = (owner.clone(), self.terminal().db_browser.revision);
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
        // The structure arrives after the rows; the header marks its key then.
        let keys: Vec<String> = self.terminal().db_browser.structure_current()
            .and_then(|structure| structure.indexes.iter().find(|index| index.primary))
            .map(|index| index.columns.clone()).unwrap_or_default();
        if self.db_grid.read(cx).delegate().keys != keys {
            self.db_grid.update(cx, |state, cx| { state.delegate_mut().keys = keys; cx.notify(); });
        }
        let revision = (owner, self.terminal().db_browser.sql_revision);
        if revision != self.db_sql_revision {
            self.db_sql_revision = revision;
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
    }

    fn render_db_header(&self, container: &str, kind: DbKind, write: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, border, blue, yellow) = (theme.muted_foreground, theme.border, theme.blue, theme.yellow);
        let browser = &self.terminal().db_browser;
        let loading = browser.loading;
        let count = browser.databases.as_ref().map(Vec::len);
        let engine = match kind { DbKind::MySql => "MariaDB / MySQL", DbKind::Postgres => "PostgreSQL" };
        let host = self.active_host().map(|host| host.name.clone()).unwrap_or_default();
        let switch = h_flex().flex_shrink_0().gap_0p5().p_0p5().rounded(px(10.)).border_1()
            .border_color(if write { yellow.opacity(0.6) } else { border })
            .child(Button::new("db-mode-read").small().ghost().icon(Lucide::Lock).label(self.db_tr("Read only", "Hanya baca")).selected(!write)
                .on_click(cx.listener(|this, _, _, cx| { this.db_write = None; this.db_form = None; cx.notify(); })))
            .child(Button::new("db-mode-edit").small().ghost().icon(Lucide::Pencil).label(self.db_tr("Edit mode", "Mode edit")).selected(write)
                .on_click(cx.listener(|this, _, _, cx| { this.db_write = this.db_owner(); cx.notify(); })));
        surface_card(cx).flex_row().flex_wrap().flex_shrink_0().items_center().gap_3().px_3().py_2p5()
            .child(self.db_back_button(cx))
            .child(icon_tile(Lucide::Database, blue, 36.))
            .child(v_flex().min_w_0()
                .child(div().text_sm().font_bold().truncate().child(container.to_string()))
                .child(div().text_xs().text_color(muted).truncate().child(format!("{engine} · {host}"))))
            .when_some(count, |row, count| row.child(status_pill(blue, format!("{count} database"), false)))
            .child(div().flex_1())
            .when(loading, |row| row.child(Spinner::new().small().color(muted)))
            .child(switch)
            .child(Button::new("db-reload").small().icon(Lucide::RefreshCw).label(self.t().live_reload).disabled(loading)
                .on_click(cx.listener(|this, _, _, cx| this.db_reload(cx))))
    }

    /// Databases, each opening to its tables.
    fn render_db_tree(&self, write: bool, cx: &mut Context<Self>) -> Div {
        let t = self.t();
        let theme = cx.theme();
        let (muted, radius, blue, accent, active) = (theme.muted_foreground, theme.radius, theme.blue, theme.sidebar_accent, theme.list_active);
        let browser = &self.terminal().db_browser;
        let Some(kind) = self.db_kind() else { return v_flex(); };
        let mut tree = v_flex().w_full().gap_0p5().p_2()
            .child(h_flex().w_full().gap_2().items_center().px_1().pb_1()
                .child(div().flex_1().text_xs().font_bold().text_color(muted).child(self.db_tr("DATABASES", "DATABASE")))
                .when(write, |row| row.child(
                    Button::new("db-create-database").xsmall().outline().icon(Lucide::Plus).label(self.db_tr("New", "Baru"))
                        .tooltip(self.db_tr("Create a database", "Buat database"))
                        .on_click(cx.listener(|this, _, window, cx| this.db_form_create_database(window, cx))),
                )));
        let Some(databases) = &browser.databases else {
            return tree.child(div().p_2().text_xs().text_color(muted).child(t.db_browser_loading));
        };
        if databases.is_empty() {
            return tree.child(div().p_2().text_xs().text_color(muted).child(t.db_browser_no_databases));
        }
        for db in databases {
            let expanded = browser.expanded.contains(db);
            let system = db_sql::system_database(kind, db);
            let toggle = db.clone();
            let new_table = db.clone();
            let row = h_flex().id(SharedString::from(format!("db-{db}"))).w_full().gap_1p5().items_center().px_1().py_0p5().rounded(radius)
                .cursor_pointer().hover(move |style| style.bg(accent))
                .on_click(cx.listener(move |this, _, _, cx| this.db_toggle_database(toggle.clone(), cx)))
                .child(Icon::new(if expanded { Lucide::ChevronDown } else { Lucide::ChevronRight }).small().text_color(muted))
                .child(Icon::new(Lucide::Database).small().text_color(if system { muted } else { blue }))
                .child(div().flex_1().min_w_0().truncate().text_sm().when(system, |el| el.text_color(muted)).child(db.clone()))
                .when(write && !system, |row| row.child(
                    Button::new(SharedString::from(format!("db-new-table-{db}"))).xsmall().ghost().icon(Lucide::Plus)
                        .tooltip(self.db_tr("Create a table", "Buat tabel"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.db_form_create_table(new_table.clone(), window, cx);
                        })),
                ));
            if write {
                let entity = cx.entity();
                let db = db.clone();
                let (new_table, new_view, drop) = (self.db_tr("New table...", "Tabel baru..."), self.db_tr("New view...", "View baru..."), self.db_tr("Drop database...", "Hapus database..."));
                tree = tree.child(row.context_menu(move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                    let mut menu = menu
                        .item(PopupMenuItem::new(new_table).icon(Lucide::Table).on_click({
                            let (entity, db) = (entity.clone(), db.clone());
                            move |_, window, cx| entity.update(cx, |this, cx| this.db_form_create_table(db.clone(), window, cx))
                        }))
                        .item(PopupMenuItem::new(new_view).icon(Lucide::Eye).on_click({
                            let (entity, db) = (entity.clone(), db.clone());
                            move |_, window, cx| entity.update(cx, |this, cx| this.db_form_create_view(db.clone(), window, cx))
                        }));
                    if !system {
                        menu = menu.item(PopupMenuItem::separator()).item(PopupMenuItem::new(drop).icon(Lucide::Trash).on_click({
                            let (entity, db) = (entity.clone(), db.clone());
                            move |_, window, cx| entity.update(cx, |this, cx| this.db_form_drop_database(db.clone(), window, cx))
                        }));
                    }
                    menu
                }).into_any_element());
            } else {
                tree = tree.child(row);
            }
            if !expanded { continue; }
            let note = |text: &'static str| div().pl(px(34.)).py_0p5().text_xs().text_color(muted).child(text);
            let Some(tables) = browser.tables.get(db) else { tree = tree.child(note(t.db_browser_loading)); continue; };
            if tables.is_empty() { tree = tree.child(note(t.db_browser_no_tables)); }
            for table in tables {
                let selected = browser.selected.as_ref().is_some_and(|(open_db, open)| open_db == db && open.same(table));
                let (open_db, open_table) = (db.clone(), table.clone());
                let row = h_flex().id(SharedString::from(format!("db-{db}-{}", table.label()))).w_full().gap_1p5().items_center().pl(px(30.)).pr_1().py_0p5()
                    .rounded(radius).cursor_pointer()
                    .when(selected, |el| el.bg(active))
                    .when(!selected, |el| el.hover(move |style| style.bg(accent)))
                    .on_click(cx.listener(move |this, _, _, cx| this.db_open_page(open_db.clone(), open_table.clone(), 0, cx)))
                    .child(Icon::new(if table.view { Lucide::Eye } else { Lucide::Table }).small().text_color(if selected { blue } else { muted }))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(table.label()))
                    .children(table.estimate.map(|rows| div().flex_shrink_0().text_xs().text_color(muted).child(compact_count(rows))));
                tree = tree.child(row.context_menu(self.db_table_menu(db.clone(), table.clone(), write, cx)).into_any_element());
            }
        }
        tree
    }

    /// Right-click menu of a table in the tree.
    fn db_table_menu(&self, db: String, table: Table, write: bool, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let t = self.t();
        let entity = cx.entity();
        let rename = self.db_tr("Rename...", "Ganti nama...");
        let drop = if table.view { self.db_tr("Drop view...", "Hapus view...") } else { self.db_tr("Drop table...", "Hapus tabel...") };
        move |menu, _, _| {
            let item = |label: &'static str, icon: Lucide, action: fn(&mut AwanApp, String, Table, &mut Window, &mut Context<AwanApp>)| {
                let (entity, db, table) = (entity.clone(), db.clone(), table.clone());
                PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| {
                    entity.update(cx, |this, cx| action(this, db.clone(), table.clone(), window, cx))
                })
            };
            let mut menu = menu;
            if write {
                menu = menu.item(item(rename, Lucide::Pencil, Self::db_form_rename));
                if !table.view { menu = menu.item(item(t.db_menu_truncate, Lucide::Eraser, Self::db_confirm_truncate)); }
                menu = menu.item(item(drop, Lucide::Trash, Self::db_form_drop_table)).item(PopupMenuItem::separator());
            }
            menu.item(item(t.db_menu_backup_sql, Lucide::FileCode, |this, db, table, window, cx| {
                this.start_db_table_backup(db, table, crate::docker::TableFormat::Sql, window, cx)
            }))
            .item(item(t.db_menu_export_csv, Lucide::FileText, |this, db, table, window, cx| {
                this.start_db_table_backup(db, table, crate::docker::TableFormat::Csv, window, cx)
            }))
        }
    }

    fn render_db_pick_table(&self, cx: &App) -> AnyElement {
        let t = self.t();
        let (muted, blue) = (cx.theme().muted_foreground, cx.theme().blue);
        v_flex().size_full().items_center().justify_center().gap_2().p_4()
            .child(icon_tile(Lucide::Table, blue, 52.))
            .child(div().text_base().font_bold().child(t.db_browser_pick_table))
            .child(div().max_w(px(360.)).text_center().text_sm().text_color(muted).child(t.db_browser_pick_table_desc))
            .into_any_element()
    }

    /// The selected table's current page.
    fn render_db_data(&self, write: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let theme = cx.theme();
        let (muted, border, blue, backdrop) = (theme.muted_foreground, theme.border, theme.blue, theme.muted);
        let amber = tone(0xB45309, 0xFBBF24, cx);
        let browser = &self.terminal().db_browser;
        let Some((db, table)) = &browser.selected else { return self.render_db_pick_table(cx); };
        let loading = browser.loading;
        let page = browser.rows.as_ref().filter(|_| browser.rows_current());
        let offset = browser.offset;
        let count = page.map_or(0, |page| page.rows.len());
        let columns = page.map_or(0, |page| page.columns.len());
        let more = page.is_some_and(|page| page.more);
        let structure = browser.structure_current();
        let keys: Vec<String> = structure.and_then(Structure::row_key).map(<[String]>::to_vec).unwrap_or_default();
        let editable = write && !table.view;
        let ready = structure.is_some() && page.is_some();
        let selected_row = {
            let grid = self.db_grid.read(cx);
            grid.selected_cell().map(|(row, _)| row).or_else(|| grid.selected_row()).filter(|row| *row < count)
        };
        let (first_db, first_table) = (db.clone(), table.clone());
        let (prev_db, prev_table) = (db.clone(), table.clone());
        let (next_db, next_table) = (db.clone(), table.clone());
        let (last_db, last_table) = (db.clone(), table.clone());

        // Row actions on the left, paging on the right.
        let mut bar = h_flex().w_full().gap_1p5().items_center().flex_wrap().px_3().py_2().border_b_1().border_color(border);
        if editable {
            let row_ready = ready && !keys.is_empty() && selected_row.is_some();
            let row = selected_row.unwrap_or_default();
            bar = bar
                .child(Button::new("db-row-insert").small().primary().icon(Lucide::Plus).label(self.db_tr("Insert row", "Tambah baris")).disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.db_form_row(None, false, window, cx))))
                .child(Button::new("db-row-edit").small().outline().icon(Lucide::Pencil).label(self.db_tr("Edit", "Ubah")).disabled(!row_ready)
                    .on_click(cx.listener(move |this, _, window, cx| this.db_form_row(Some(row), false, window, cx))))
                .child(Button::new("db-row-copy").small().outline().icon(Lucide::Copy).label(self.db_tr("Duplicate", "Duplikat")).disabled(!ready || selected_row.is_none())
                    .on_click(cx.listener(move |this, _, window, cx| this.db_form_row(Some(row), true, window, cx))))
                .child(Button::new("db-row-delete").small().danger().outline().icon(Lucide::Trash).label(self.db_tr("Delete", "Hapus")).disabled(!row_ready)
                    .on_click(cx.listener(move |this, _, window, cx| this.db_confirm_delete_row(row, window, cx))));
        } else {
            let note = if table.view { self.db_tr("View · read only", "View · hanya baca") } else { self.db_tr("Read only", "Hanya baca") };
            bar = bar.child(flag_tag(Lucide::Lock, note, muted));
        }
        let pager = h_flex().flex_shrink_0().gap_0p5().items_center().p_0p5().rounded_full().border_1().border_color(border)
            .child(Button::new("db-first").xsmall().ghost().icon(Lucide::ChevronsLeft).disabled(offset == 0 || loading)
                .tooltip(t.db_browser_first_page)
                .on_click(cx.listener(move |this, _, _, cx| this.db_open_page(first_db.clone(), first_table.clone(), 0, cx))))
            .child(Button::new("db-prev").xsmall().ghost().icon(Lucide::ChevronLeft).disabled(offset == 0 || loading)
                .tooltip(t.db_browser_prev_page)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.db_open_page(prev_db.clone(), prev_table.clone(), offset.saturating_sub(crate::docker_db::PAGE), cx)
                })))
            .child(div().px_2().text_xs().font_semibold().child(if page.is_some() {
                i18n::db_browser_range(lang, offset, count)
            } else {
                t.db_browser_loading.to_string()
            }))
            .child(Button::new("db-next").xsmall().ghost().icon(Lucide::ChevronRight).disabled(!more || loading)
                .tooltip(t.db_browser_next_page)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.db_open_page(next_db.clone(), next_table.clone(), offset + crate::docker_db::PAGE, cx)
                })))
            .child(Button::new("db-last").xsmall().ghost().icon(Lucide::ChevronsRight).disabled(!more || loading)
                .tooltip(t.db_browser_last_page)
                .on_click(cx.listener(move |this, _, _, cx| this.db_open_last_page(last_db.clone(), last_table.clone(), cx))));
        bar = bar.child(div().flex_1()).child(pager);

        let body: AnyElement = match page {
            Some(page) if page.columns.is_empty() || page.rows.is_empty() => {
                let insert = (editable && ready).then(|| Button::new("db-empty-insert").small().primary().icon(Lucide::Plus)
                    .label(self.db_tr("Insert row", "Tambah baris"))
                    .on_click(cx.listener(|this, _, window, cx| this.db_form_row(None, false, window, cx))));
                surface_card(cx).size_full().items_center().justify_center().gap_2()
                    .child(icon_tile(Lucide::Table, blue, 44.))
                    .child(div().text_sm().text_color(muted).child(t.db_browser_no_rows))
                    .children(insert)
                    .into_any_element()
            }
            // The padding keeps the grid's square corners inside the card's.
            Some(_) => surface_card(cx).size_full().p_1().child(grid_with_shift_scroll("db-grid-hscroll", &self.db_grid, cx)).into_any_element(),
            None => h_flex().size_full().items_center().justify_center().child(Spinner::new().color(muted)).into_any_element(),
        };

        let hint = if editable && structure.is_some() && keys.is_empty() {
            self.db_tr("No primary key or unique index: rows can be added, but not edited or deleted here.", "Tanpa primary key atau unique index: baris bisa ditambah, tapi tidak bisa diubah atau dihapus di sini.").to_string()
        } else if editable {
            format!("{} {}", self.db_tr("Double-click a row to edit it.", "Klik dua kali baris untuk mengubahnya."), t.db_browser_shift_hint)
        } else {
            t.db_browser_shift_hint.to_string()
        };
        let footer = h_flex().w_full().gap_1p5().items_center().flex_wrap().px_3().py_1p5().border_t_1().border_color(border)
            .when(page.is_some(), |row| row
                .child(flag_tag(Lucide::Table, format!("{count} {}", self.db_tr("row(s)", "baris")), blue))
                .child(flag_tag(Lucide::Columns3, format!("{columns} {}", self.db_tr("column(s)", "kolom")), muted)))
            .when(!keys.is_empty(), |row| row.child(flag_tag(Lucide::KeyRound, keys.join(", "), amber)))
            .child(div().flex_1().min_w(px(180.)).text_right().text_xs().text_color(muted).child(hint));
        v_flex().size_full().min_w_0()
            .child(bar)
            .child(div().flex_1().min_h_0().min_w_0().w_full().p_2().bg(backdrop.opacity(0.4)).child(body))
            .child(footer)
            .into_any_element()
    }

    fn db_confirm_delete_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.db_write_enabled() { return; }
        let Some((db, table)) = self.terminal().db_browser.selected.clone() else { return; };
        let Some(kind) = self.db_kind() else { return; };
        match self.db_row_keys(row) {
            Ok(keys) => {
                let sql = db_sql::delete_row(kind, &db, &table, &keys);
                let title = format!("{} - {}", self.db_tr("Delete row", "Hapus baris"), table.label());
                let ok = self.db_tr("Delete row", "Hapus baris");
                self.db_confirm(title, ok, Some(db), sql, true, window, cx);
            }
            Err(message) => {
                self.terminal_mut().db_browser.error = Some(message);
                cx.notify();
            }
        }
    }

    /// Columns, indexes, and foreign keys of the selected table.
    fn render_db_structure(&self, write: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let theme = cx.theme();
        let (muted, border, background, backdrop, cyan) = (theme.muted_foreground, theme.border, theme.background, theme.muted, theme.cyan);
        let (amber, green) = (tone(0xB45309, 0xFBBF24, cx), tone(0x15803D, 0x4ADE80, cx));
        let (violet, blue) = (tone(0x6D28D9, 0xA78BFA, cx), tone(0x1D4ED8, 0x60A5FA, cx));
        let browser = &self.terminal().db_browser;
        let Some((db, table)) = &browser.selected else { return self.render_db_pick_table(cx); };
        let Some(structure) = browser.structure_current() else {
            return if browser.loading {
                h_flex().size_full().items_center().justify_center().gap_2().child(Spinner::new().color(muted))
                    .child(div().text_sm().text_color(muted).child(t.db_browser_loading)).into_any_element()
            } else {
                div().p_4().text_sm().text_color(muted).child(self.db_tr("Structure isn't loaded; press Reload.", "Struktur belum dimuat; tekan Muat ulang.")).into_any_element()
            };
        };
        let Structure { columns, indexes, foreign_keys, .. } = structure;
        let editable = write && !table.view;
        let estimate = browser.tables.get(db).and_then(|list| list.iter().find(|other| other.same(table))).and_then(|found| found.estimate);

        let mut tiles = h_flex().w_full().gap_2().flex_wrap()
            .child(stat_tile(Lucide::Columns3, blue, columns.len().to_string(), self.db_tr("Columns", "Kolom").to_string(), cx));
        if !table.view {
            tiles = tiles
                .child(stat_tile(Lucide::ListTree, cyan, indexes.len().to_string(), "Index".to_string(), cx))
                .child(stat_tile(Lucide::Link, violet, foreign_keys.len().to_string(), "Foreign key".to_string(), cx))
                .child(stat_tile(Lucide::Table, green, estimate.map(compact_count).unwrap_or_else(|| "-".into()), self.db_tr("Rows (estimate)", "Perkiraan baris").to_string(), cx));
        }
        let mut content = v_flex().w_full().min_w_0().gap_3().p_3().child(tiles);

        // Actions on the table as a whole.
        if write {
            let (db, table) = (db.clone(), table.clone());
            let mut actions = h_flex().w_full().gap_1p5().flex_wrap().justify_end()
                .child(Button::new("db-rename").small().outline().icon(Lucide::Pencil).label(self.db_tr("Rename", "Ganti nama")).on_click(cx.listener({
                    let (db, table) = (db.clone(), table.clone());
                    move |this, _, window, cx| this.db_form_rename(db.clone(), table.clone(), window, cx)
                })));
            if !table.view {
                actions = actions.child(Button::new("db-truncate").small().danger().outline().icon(Lucide::Eraser).label("Truncate").on_click(cx.listener({
                    let (db, table) = (db.clone(), table.clone());
                    move |this, _, window, cx| this.db_confirm_truncate(db.clone(), table.clone(), window, cx)
                })));
            }
            let drop = if table.view { self.db_tr("Drop view", "Hapus view") } else { self.db_tr("Drop table", "Hapus tabel") };
            actions = actions.child(Button::new("db-drop").small().danger().outline().icon(Lucide::Trash).label(drop)
                .on_click(cx.listener(move |this, _, window, cx| this.db_form_drop_table(db.clone(), table.clone(), window, cx))));
            content = content.child(actions);
        }

        let card = |accented: Option<Hsla>| h_flex().w_full().min_w_0().gap_2p5().items_center().flex_wrap().p_2p5().rounded(px(10.)).border_1()
            .border_color(accented.map_or(border, |color| color.opacity(0.45)))
            .bg(accented.map_or(background, |color| color.opacity(0.05)));
        let none = |text: &'static str| div().w_full().py_1().text_center().text_xs().text_color(muted).child(text);

        // Columns, in the same cards the create-table form uses.
        let primary: Option<&Vec<String>> = indexes.iter().find(|index| index.primary).map(|index| &index.columns);
        let only_column = columns.len() < 2;
        let mut list = v_flex().w_full().min_w_0().gap_2();
        for (at, column) in columns.iter().enumerate() {
            let is_key = primary.is_some_and(|key| key.contains(&column.name));
            let unique = !is_key && indexes.iter().any(|index| index.unique && !index.primary && index.columns.len() == 1 && index.columns[0] == column.name);
            let marker = div().size(px(26.)).flex_none().flex().items_center().justify_center().rounded_full().text_xs().font_bold()
                .bg(if is_key { amber.opacity(0.16) } else { muted.opacity(0.12) })
                .text_color(if is_key { amber } else { muted });
            let marker = if is_key { marker.child(Icon::new(Lucide::KeyRound).small().text_color(amber)) } else { marker.child((at + 1).to_string()) };
            let mut detail: Vec<String> = Vec::new();
            if let Some(value) = &column.default { detail.push(format!("= {value}")); }
            if !column.comment.is_empty() { detail.push(column.comment.clone()); }
            let mut line = card(is_key.then_some(amber))
                .child(marker)
                .child(v_flex().flex_1().min_w(px(150.))
                    .child(div().truncate().text_sm().font_semibold().child(column.name.clone()))
                    .when(!detail.is_empty(), |el| el.child(div().truncate().font_family("monospace").text_xs().text_color(muted).child(detail.join(" · ")))))
                .child(badge(column.data_type.clone(), type_color(&column.data_type, cx)).max_w(px(240.)).truncate().font_family("monospace"))
                .child(if column.nullable {
                    flag_tag(Lucide::CircleSlash, "NULL", muted)
                } else {
                    flag_tag(Lucide::ShieldCheck, "NOT NULL", green)
                })
                .when(is_key, |line| line.child(flag_tag(Lucide::KeyRound, "Primary key", amber)))
                .when(unique, |line| line.child(flag_tag(Lucide::FingerprintPattern, "Unique", blue)))
                .when(column.auto_increment, |line| line.child(flag_tag(Lucide::Sparkles, "Auto", violet)))
                .when(column.generated, |line| line.child(flag_tag(Lucide::Zap, "Generated", muted)));
            if editable {
                let (edit_db, edit_table, old) = (db.clone(), table.clone(), column.clone());
                let (drop_db, drop_table, name) = (db.clone(), table.clone(), column.name.clone());
                line = line.child(h_flex().flex_shrink_0().gap_0p5()
                    .child(Button::new(SharedString::from(format!("db-col-edit-{at}"))).small().ghost().icon(Lucide::Pencil).disabled(column.generated)
                        .tooltip(self.db_tr("Change column", "Ubah kolom"))
                        .on_click(cx.listener(move |this, _, window, cx| this.db_form_column(edit_db.clone(), edit_table.clone(), Some(old.clone()), window, cx))))
                    .child(Button::new(SharedString::from(format!("db-col-drop-{at}"))).small().ghost().icon(Lucide::Trash).disabled(only_column)
                        .tooltip(self.db_tr("Drop column", "Hapus kolom"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(kind) = this.db_kind() else { return; };
                            let sql = db_sql::drop_column(kind, &drop_db, &drop_table, &name);
                            let title = format!("{} - {name}", this.db_tr("Drop column", "Hapus kolom"));
                            let ok = this.db_tr("Drop column", "Hapus kolom");
                            this.db_confirm(title, ok, Some(drop_db.clone()), sql, true, window, cx);
                        }))));
            }
            list = list.child(line);
        }
        if editable {
            let (db, table) = (db.clone(), table.clone());
            list = list.child(add_button("db-add-column", self.db_tr("Add column", "Tambah kolom"), blue)
                .on_click(cx.listener(move |this, _, window, cx| this.db_form_column(db.clone(), table.clone(), None, window, cx))));
        }
        let note = format!("{} {}", columns.len(), self.db_tr("column(s)", "kolom"));
        content = content.child(form_card(Lucide::Columns3, blue, self.db_tr("Columns", "Kolom"), note, list, cx));

        if !table.view {
            let mut list = v_flex().w_full().min_w_0().gap_2();
            if indexes.is_empty() { list = list.child(none(self.db_tr("No indexes yet.", "Belum ada index."))); }
            for (at, index) in indexes.iter().enumerate() {
                let (icon, color, label) = if index.primary {
                    (Lucide::KeyRound, amber, "Primary key")
                } else if index.unique {
                    (Lucide::FingerprintPattern, violet, "Unique")
                } else {
                    (Lucide::Zap, cyan, "Index")
                };
                let mut members = h_flex().w_full().gap_1().flex_wrap();
                for column in &index.columns { members = members.child(badge(column.clone(), muted).font_family("monospace")); }
                let mut line = card(index.primary.then_some(amber))
                    .child(icon_tile(icon, color, 30.))
                    .child(v_flex().flex_1().min_w(px(160.)).gap_1()
                        .child(div().truncate().text_sm().font_semibold().child(index.name.clone()))
                        .child(members))
                    .child(flag_tag(icon, label, color));
                if write {
                    let (db, table, index) = (db.clone(), table.clone(), index.clone());
                    line = line.child(Button::new(SharedString::from(format!("db-index-drop-{at}"))).small().ghost().icon(Lucide::Trash)
                        .tooltip(self.db_tr("Drop index", "Hapus index"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(kind) = this.db_kind() else { return; };
                            let sql = db_sql::drop_index(kind, &db, &table, &index);
                            let title = format!("{} - {}", this.db_tr("Drop index", "Hapus index"), index.name);
                            let ok = this.db_tr("Drop index", "Hapus index");
                            this.db_confirm(title, ok, Some(db.clone()), sql, true, window, cx);
                        })));
                }
                list = list.child(line);
            }
            if write {
                let (db, table) = (db.clone(), table.clone());
                list = list.child(add_button("db-add-index", self.db_tr("Add index", "Tambah index"), cyan)
                    .on_click(cx.listener(move |this, _, window, cx| this.db_form_index(db.clone(), table.clone(), window, cx))));
            }
            let note = format!("{} index", indexes.len());
            content = content.child(form_card(Lucide::ListTree, cyan, "Index", note, list, cx));

            let mut list = v_flex().w_full().min_w_0().gap_2();
            if foreign_keys.is_empty() { list = list.child(none(self.db_tr("No foreign keys yet.", "Belum ada foreign key."))); }
            for (at, key) in foreign_keys.iter().enumerate() {
                let mut relation = h_flex().w_full().gap_1().items_center().flex_wrap();
                for column in &key.columns { relation = relation.child(badge(column.clone(), muted).font_family("monospace")); }
                relation = relation
                    .child(Icon::new(Lucide::ArrowRight).xsmall().text_color(muted))
                    .child(badge(key.references.label(), blue).font_family("monospace"));
                for column in &key.referenced_columns { relation = relation.child(badge(column.clone(), muted).font_family("monospace")); }
                let mut line = card(None)
                    .child(icon_tile(Lucide::Link, violet, 30.))
                    .child(v_flex().flex_1().min_w(px(180.)).gap_1()
                        .child(div().truncate().text_sm().font_semibold().child(key.name.clone()))
                        .child(relation))
                    .child(flag_tag(Lucide::Trash, format!("ON DELETE {}", key.on_delete), if key.on_delete == "CASCADE" { amber } else { muted }))
                    .child(flag_tag(Lucide::Pencil, format!("ON UPDATE {}", key.on_update), if key.on_update == "CASCADE" { amber } else { muted }));
                if write {
                    let (db, table, name) = (db.clone(), table.clone(), key.name.clone());
                    line = line.child(Button::new(SharedString::from(format!("db-key-drop-{at}"))).small().ghost().icon(Lucide::Trash)
                        .tooltip(self.db_tr("Drop foreign key", "Hapus foreign key"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(kind) = this.db_kind() else { return; };
                            let sql = db_sql::drop_foreign_key(kind, &db, &table, &name);
                            let title = format!("{} - {name}", this.db_tr("Drop foreign key", "Hapus foreign key"));
                            let ok = this.db_tr("Drop foreign key", "Hapus foreign key");
                            this.db_confirm(title, ok, Some(db.clone()), sql, true, window, cx);
                        })));
                }
                list = list.child(line);
            }
            if write {
                let (db, table) = (db.clone(), table.clone());
                list = list.child(add_button("db-add-key", self.db_tr("Add foreign key", "Tambah foreign key"), violet)
                    .on_click(cx.listener(move |this, _, window, cx| this.db_form_foreign_key(db.clone(), table.clone(), window, cx))));
            }
            let note = format!("{} foreign key", foreign_keys.len());
            content = content.child(form_card(Lucide::Link, violet, "Foreign key", note, list, cx));
        }
        div().size_full().bg(backdrop.opacity(0.4))
            .child(v_flex().size_full().overflow_y_scrollbar().child(content))
            .into_any_element()
    }

    /// An editor for any statement, with starters.
    fn render_db_sql(&self, write: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        let theme = cx.theme();
        let (muted, border, radius, red, green) = (theme.muted_foreground, theme.border, theme.radius, theme.red, theme.green);
        let browser = &self.terminal().db_browser;
        let running = browser.sql_running;
        let mut templates = h_flex().gap_1().flex_wrap();
        for (id, label, which) in [("db-tpl-select", "SELECT", "select"), ("db-tpl-create", "CREATE TABLE", "create"), ("db-tpl-insert", "INSERT", "insert"), ("db-tpl-update", "UPDATE", "update"), ("db-tpl-delete", "DELETE", "delete")] {
            templates = templates.child(Button::new(id).xsmall().ghost().label(label).tooltip(t.db_sql_template_tooltip)
                .disabled(!write && which != "select")
                .on_click(cx.listener(move |this, _, window, cx| this.db_insert_template(which, window, cx))));
        }
        let bar = h_flex().w_full().gap_2().items_center().flex_wrap().px_3().py_2().border_b_1().border_color(border)
            .child(Icon::new(Lucide::Database).small().text_color(muted))
            .child(match &browser.sql_db {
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
                .child(notice_row(Lucide::CircleCheck, green, radius, message.clone())).into_any_element(),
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
                .child(Editor::new(&self.db_sql_editor).h_full()))
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(result))
            .into_any_element()
    }

    /// One column being described: name, type, and default, then its flags.
    fn render_db_column_row(&self, number: usize, row: &ColumnRow, kind: DbKind, flags: &[ColumnFlag], remove: Option<Button>, cx: &mut Context<Self>) -> Div {
        let id = row.id;
        let types = column_types(kind);
        let (border, muted, background) = (cx.theme().border, cx.theme().muted_foreground, cx.theme().background);
        let (amber, green) = (tone(0xB45309, 0xFBBF24, cx), tone(0x15803D, 0x4ADE80, cx));
        let (violet, blue) = (tone(0x6D28D9, 0xA78BFA, cx), tone(0x1D4ED8, 0x60A5FA, cx));
        let input = row.data_type.clone();
        let entity = cx.entity();
        let type_menu = Button::new(SharedString::from(format!("db-col-types-{id}"))).xsmall().ghost().icon(Lucide::ChevronDown)
            .dropdown_menu(move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                for &name in types {
                    let (input, entity) = (input.clone(), entity.clone());
                    menu = menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        input.update(cx, |state, cx| state.set_value(name.to_string(), window, cx));
                        entity.update(cx, |_, cx| cx.notify());
                    }));
                }
                menu
            });
        let slot = |icon: Lucide| Icon::new(icon).small().text_color(muted);
        let marker = div().size(px(26.)).flex_none().flex().items_center().justify_center().rounded_full().text_xs().font_bold()
            .bg(if row.primary { amber.opacity(0.16) } else { muted.opacity(0.12) })
            .text_color(if row.primary { amber } else { muted });
        let marker = if row.primary { marker.child(Icon::new(Lucide::KeyRound).small().text_color(amber)) } else { marker.child(number.to_string()) };

        let mut chips = h_flex().w_full().gap_1p5().flex_wrap().pl(px(34.));
        for &flag in flags {
            let (key, label, icon, color, on) = match flag {
                ColumnFlag::NotNull => ("nn", "NOT NULL", Lucide::ShieldCheck, green, row.not_null),
                ColumnFlag::Primary => ("pk", "Primary key", Lucide::KeyRound, amber, row.primary),
                ColumnFlag::AutoIncrement => ("ai", "Auto increment", Lucide::Sparkles, violet, row.auto_increment),
                ColumnFlag::Unique => ("uq", "Unique", Lucide::FingerprintPattern, blue, row.unique),
            };
            chips = chips.child(toggle_chip(SharedString::from(format!("db-col-{key}-{id}")), label, icon, color, on, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.db_column_flag(id, flag, !on, cx))));
        }
        v_flex().w_full().min_w_0().gap_2().p_2p5().rounded(px(10.)).border_1()
            .border_color(if row.primary { amber.opacity(0.45) } else { border })
            .bg(if row.primary { amber.opacity(0.05) } else { background })
            .child(h_flex().w_full().gap_2().items_center().flex_wrap()
                .child(marker)
                .child(div().flex_1().min_w(px(150.)).child(Input::new(&row.name).prefix(slot(Lucide::Type))))
                .child(div().flex_1().min_w(px(190.)).child(Input::new(&row.data_type).prefix(slot(Lucide::Hash)).suffix(type_menu)))
                .child(div().flex_1().min_w(px(140.)).child(Input::new(&row.default).prefix(slot(Lucide::Equal))))
                .children(remove))
            .child(chips)
    }

    /// Toggle chips for the columns of an index or foreign key.
    fn render_db_column_picker(&self, available: &[String], picked: &[String], cx: &mut Context<Self>) -> Div {
        let color = tone(0x0E7490, 0x22D3EE, cx);
        let mut chips = h_flex().w_full().gap_1p5().flex_wrap();
        for (at, column) in available.iter().enumerate() {
            let order = picked.iter().position(|c| c == column);
            let label = match order { Some(order) => format!("{} · {column}", order + 1), None => column.clone() };
            let name = column.clone();
            chips = chips.child(toggle_chip(SharedString::from(format!("db-pick-{at}")), label, Lucide::Plus, color, order.is_some(), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.db_pick_column(name.clone(), cx))));
        }
        chips
    }

    fn render_db_form_body(&self, kind: DbKind, cx: &mut Context<Self>) -> Div {
        let mut body = v_flex().w_full().min_w_0().gap_3().p_3();
        let Some(form) = &self.db_form else { return body; };
        let theme = cx.theme();
        let (muted, border, radius, background) = (theme.muted_foreground, theme.border, theme.radius, theme.background);
        let (blue, cyan, red) = (theme.blue, theme.cyan, theme.red);
        let (yellow, green) = (tone(0xB45309, 0xFBBF24, cx), tone(0x15803D, 0x4ADE80, cx));
        let postgres = kind == DbKind::Postgres;
        let field = |input: &Entity<InputState>, icon: Lucide| {
            div().w_full().max_w(px(420.)).child(Input::new(input).prefix(Icon::new(icon).small().text_color(muted)))
        };
        let confirm_name = |name: &str| format!("{} \"{name}\"", self.db_tr("Type the name to confirm:", "Ketik namanya untuk konfirmasi:"));
        let confirmation = self.db_tr("Confirm", "Konfirmasi");
        match &form.body {
            FormBody::CreateDatabase { name, charset } => {
                let mut content = v_flex().w_full().gap_3().child(labelled(self.db_tr("Name", "Nama"), field(name, Lucide::Database), cx));
                if !postgres { content = content.child(labelled("Character set", field(charset, Lucide::Type), cx)); }
                body = body.child(form_card(Lucide::Database, blue, "Database", self.db_tr("It starts out empty.", "Awalnya kosong."), content, cx));
            }
            FormBody::DropDatabase { db, confirm } => {
                let content = v_flex().w_full().gap_3()
                    .child(notice_row(Lucide::TriangleAlert, red, radius, self.db_tr("Every table and all data in this database are deleted for good. Make a backup first.", "Semua tabel dan seluruh data di database ini terhapus permanen. Buat backup dulu.")))
                    .child(labelled(confirm_name(db), field(confirm, Lucide::Trash), cx));
                body = body.child(form_card(Lucide::TriangleAlert, red, confirmation, db.clone(), content, cx));
            }
            FormBody::CreateTable { db, schema, name, columns, .. } => {
                let mut content = v_flex().w_full().gap_3();
                if postgres { content = content.child(labelled("Schema", field(schema, Lucide::Layers), cx)); }
                content = content.child(labelled(self.db_tr("Table name", "Nama tabel"), field(name, Lucide::Table), cx));
                body = body.child(form_card(Lucide::Table, blue, self.db_tr("Table", "Tabel"), format!("database {db}"), content, cx));

                let mut list = v_flex().w_full().gap_2();
                for (at, row) in columns.iter().enumerate() {
                    let id = row.id;
                    let remove = Button::new(SharedString::from(format!("db-col-remove-{id}"))).small().ghost().icon(Lucide::Trash)
                        .tooltip(self.db_tr("Remove column", "Buang kolom"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(DbForm { body: FormBody::CreateTable { columns, .. }, .. }) = &mut this.db_form {
                                columns.retain(|row| row.id != id);
                            }
                            cx.notify();
                        }));
                    let flags = [ColumnFlag::NotNull, ColumnFlag::Primary, ColumnFlag::AutoIncrement, ColumnFlag::Unique];
                    list = list.child(self.render_db_column_row(at + 1, row, kind, &flags, Some(remove), cx));
                }
                list = list.child(add_button("db-col-more", self.db_tr("Add column", "Tambah kolom"), blue)
                    .on_click(cx.listener(|this, _, window, cx| this.db_form_add_table_column(window, cx))));
                let count = format!("{} {}", columns.len(), self.db_tr("column(s)", "kolom"));
                body = body.child(form_card(Lucide::Columns3, cyan, self.db_tr("Columns", "Kolom"), count, list, cx));
            }
            FormBody::CreateView { db, schema, name, query } => {
                let mut content = v_flex().w_full().gap_3();
                if postgres { content = content.child(labelled("Schema", field(schema, Lucide::Layers), cx)); }
                content = content.child(labelled(self.db_tr("View name", "Nama view"), field(name, Lucide::Eye), cx));
                body = body.child(form_card(Lucide::Eye, blue, "View", format!("database {db}"), content, cx));
                let editor = v_flex().w_full().child(div().h(px(180.)).w_full().rounded(radius).border_1().border_color(border)
                    .child(Editor::new(query).h_full()));
                body = body.child(form_card(Lucide::SquareTerminal, cyan, "Query", "SELECT", editor, cx));
            }
            FormBody::RenameTable { table, name, .. } => {
                let content = v_flex().w_full().gap_3()
                    .child(h_flex().gap_2().items_center()
                        .child(badge(table.label(), muted))
                        .child(Icon::new(Lucide::ArrowRight).small().text_color(muted))
                        .child(badge(name.read(cx).value(), yellow)))
                    .child(labelled(self.db_tr("New name", "Nama baru"), field(name, Lucide::Pencil), cx));
                body = body.child(form_card(Lucide::Pencil, yellow, self.db_tr("Name", "Nama"), "", content, cx));
            }
            FormBody::DropTable { table, confirm, .. } => {
                let warning = if table.view {
                    self.db_tr("The view is removed; the tables it reads keep their data.", "View dihapus; data pada tabel yang dibacanya tetap ada.")
                } else {
                    self.db_tr("The table and all of its rows are deleted for good. Make a backup first (right-click the table).", "Tabel beserta seluruh barisnya terhapus permanen. Buat backup dulu (klik kanan tabel).")
                };
                let content = v_flex().w_full().gap_3()
                    .child(notice_row(Lucide::TriangleAlert, red, radius, warning))
                    .child(labelled(confirm_name(&table.name), field(confirm, Lucide::Trash), cx));
                body = body.child(form_card(Lucide::TriangleAlert, red, confirmation, table.label(), content, cx));
            }
            FormBody::Column { table, old, row, .. } => {
                let (flags, hint, hint_color): (&[ColumnFlag], _, _) = match old {
                    Some(_) => (&[ColumnFlag::NotNull], self.db_tr("Changing the type converts existing values; the server refuses (or cuts) what doesn't fit.", "Mengganti tipe akan mengonversi data lama; server menolak (atau memotong) yang tidak muat."), tone(0xB45309, 0xFBBF24, cx)),
                    None => (&[ColumnFlag::NotNull, ColumnFlag::Unique], self.db_tr("A NOT NULL column added to a table with rows usually needs a default.", "Kolom NOT NULL pada tabel yang sudah berisi biasanya butuh default."), muted),
                };
                let content = v_flex().w_full().gap_2()
                    .child(self.render_db_column_row(1, row, kind, flags, None, cx))
                    .child(h_flex().w_full().min_w_0().gap_1p5().items_start()
                        .child(Icon::new(Lucide::Info).xsmall().text_color(hint_color).mt(px(2.)))
                        .child(div().flex_1().min_w_0().text_xs().text_color(hint_color).child(hint)));
                body = body.child(form_card(Lucide::Columns3, cyan, self.db_tr("Column", "Kolom"), table.label(), content, cx));
            }
            FormBody::Index { table, name, available, picked, kind: index, has_primary, .. } => {
                let amber = tone(0xB45309, 0xFBBF24, cx);
                let violet = tone(0x6D28D9, 0xA78BFA, cx);
                let mut tiles = h_flex().w_full().gap_2().flex_wrap().items_stretch();
                for (id, label, note, icon, color, value, off) in [
                    ("db-index-plain", "Index", self.db_tr("Faster searches", "Pencarian lebih cepat"), Lucide::Zap, cyan, IndexKind::Plain, false),
                    ("db-index-unique", "Unique", self.db_tr("No duplicate values", "Tidak boleh ada nilai dobel"), Lucide::FingerprintPattern, violet, IndexKind::Unique, false),
                    ("db-index-primary", "Primary key", self.db_tr("Identifies each row", "Penanda tiap baris"), Lucide::KeyRound, amber, IndexKind::Primary, *has_primary),
                ] {
                    let selected = *index == value;
                    let tile = v_flex().id(id).flex_1().min_w(px(150.)).gap_1().p_2p5().rounded(px(10.)).border_1()
                        .border_color(if selected { color.opacity(0.6) } else { border })
                        .bg(if selected { color.opacity(0.1) } else { background })
                        .child(h_flex().gap_1p5().items_center()
                            .child(Icon::new(icon).small().text_color(color))
                            .child(div().flex_1().text_sm().font_bold().child(label))
                            .when(selected, |row| row.child(Icon::new(Lucide::CircleCheck).small().text_color(color))))
                        .child(div().text_xs().text_color(muted).child(note));
                    tiles = tiles.child(if off {
                        tile.opacity(0.45)
                    } else {
                        tile.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(DbForm { body: FormBody::Index { kind, .. }, .. }) = &mut this.db_form { *kind = value; }
                            cx.notify();
                        }))
                    });
                }
                let mut content = v_flex().w_full().gap_3().child(tiles);
                if *index != IndexKind::Primary { content = content.child(labelled(self.db_tr("Name", "Nama"), field(name, Lucide::ListTree), cx)); }
                body = body.child(form_card(Lucide::ListPlus, cyan, "Index", table.label(), content, cx));
                let picker = self.render_db_column_picker(available, picked, cx);
                body = body.child(form_card(Lucide::Columns3, blue, self.db_tr("Columns", "Kolom"), self.db_tr("Click in the order they are indexed", "Klik sesuai urutan index"), picker, cx));
            }
            FormBody::ForeignKey { table, name, available, picked, tables, references, referenced, on_delete, on_update, .. } => {
                let entity = cx.entity();
                let choices = tables.clone();
                let target = Button::new("db-fk-table").outline().icon(Lucide::Table)
                    .label(references.as_ref().map(Table::label).unwrap_or_else(|| self.db_tr("Choose a table", "Pilih tabel").to_string()))
                    .dropdown_menu(move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                        for table in &choices {
                            let (entity, table) = (entity.clone(), table.clone());
                            menu = menu.item(PopupMenuItem::new(table.label()).on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    if let Some(DbForm { body: FormBody::ForeignKey { references, .. }, .. }) = &mut this.db_form { *references = Some(table.clone()); }
                                    cx.notify();
                                });
                            }));
                        }
                        menu
                    });
                let actions = |id: &'static str, current: usize, delete: bool, cx: &mut Context<Self>| {
                    let color = tone(0x1D4ED8, 0x60A5FA, cx);
                    let mut row = h_flex().gap_1p5().flex_wrap();
                    for (at, action) in db_sql::FK_ACTIONS.into_iter().enumerate() {
                        row = row.child(toggle_chip(SharedString::from(format!("{id}-{at}")), action, Lucide::CircleDashed, color, at == current, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(DbForm { body: FormBody::ForeignKey { on_delete, on_update, .. }, .. }) = &mut this.db_form {
                                    if delete { *on_delete = at; } else { *on_update = at; }
                                }
                                cx.notify();
                            })));
                    }
                    row
                };
                let constraint = v_flex().w_full().child(labelled(self.db_tr("Constraint name", "Nama constraint"), field(name, Lucide::Link), cx));
                body = body.child(form_card(Lucide::Link, cyan, "Foreign key", table.label(), constraint, cx));
                let relation = v_flex().w_full().gap_3()
                    .child(labelled(self.db_tr("Columns, in order", "Kolom, berurutan"), self.render_db_column_picker(available, picked, cx), cx))
                    .child(labelled(self.db_tr("Referenced table", "Tabel rujukan"), h_flex().child(target), cx))
                    .child(labelled(self.db_tr("Referenced columns (comma separated)", "Kolom rujukan (pisahkan dengan koma)"), field(referenced, Lucide::Columns3), cx));
                body = body.child(form_card(Lucide::ArrowRight, blue, self.db_tr("Relationship", "Relasi"), "", relation, cx));
                let on_delete = actions("db-fk-delete", *on_delete, true, cx);
                let on_update = actions("db-fk-update", *on_update, false, cx);
                let rules = v_flex().w_full().gap_3()
                    .child(labelled("ON DELETE", on_delete, cx))
                    .child(labelled("ON UPDATE", on_update, cx));
                body = body.child(form_card(Lucide::ShieldCheck, yellow, self.db_tr("Rules", "Aturan"), self.db_tr("What happens to these rows when the referenced row changes", "Yang terjadi pada baris ini saat baris rujukan berubah"), rules, cx));
            }
            FormBody::Row { table, fields, skipped, keys, .. } => {
                let amber = tone(0xB45309, 0xFBBF24, cx);
                let violet = tone(0x6D28D9, 0xA78BFA, cx);
                let sky = tone(0x1D4ED8, 0x60A5FA, cx);
                let primary: Vec<String> = self.terminal().db_browser.structure_current()
                    .and_then(|structure| structure.indexes.iter().find(|index| index.primary))
                    .map(|index| index.columns.clone()).unwrap_or_default();
                let mut list = v_flex().w_full().min_w_0();
                for (index, field) in fields.iter().enumerate() {
                    let column = &field.column;
                    let chip = |key: &'static str, label: &'static str, icon: Lucide, color: Hsla, mode: FieldMode, cx: &mut Context<Self>| {
                        toggle_chip(SharedString::from(format!("db-field-{key}-{index}")), label, icon, color, field.mode == mode, cx)
                            .on_click(cx.listener(move |this, _, window, cx| this.db_field_mode(index, mode, window, cx)))
                    };
                    let mut chips = h_flex().flex_shrink_0().gap_1().items_center().pt_1();
                    if column.nullable { chips = chips.child(chip("null", "NULL", Lucide::CircleSlash, violet, FieldMode::Null, cx)); }
                    // An edit may reset to the default; an insert may also leave a nullable column out.
                    if column.default.is_some() || column.auto_increment || (keys.is_none() && column.nullable) {
                        chips = chips.child(chip("default", "DEFAULT", Lucide::Sparkles, sky, FieldMode::Default, cx));
                    }
                    let input: AnyElement = match &field.input {
                        FieldInput::Line(state) => Input::new(state).into_any_element(),
                        FieldInput::Area(state) => Textarea::new(state).h(px(84.)).into_any_element(),
                    };
                    let clipped = keys.is_some() && crate::docker_db::is_clipped(&field.initial);
                    let label = v_flex().w(px(FIELD_LABEL)).min_w_0().gap_1()
                        .child(h_flex().min_w_0().gap_1().items_center()
                            .when(primary.contains(&column.name), |row| row.child(Icon::new(Lucide::KeyRound).xsmall().text_color(amber)))
                            .child(div().min_w_0().truncate().text_sm().font_semibold().child(column.name.clone()))
                            .when(!column.nullable, |row| row.child(div().text_sm().font_bold().text_color(red).child("*"))))
                        .child(h_flex().min_w_0().child(badge(column.data_type.clone(), type_color(&column.data_type, cx)).flex_shrink(1.).min_w_0().truncate().font_family("monospace")));
                    list = list.child(h_flex().w_full().gap_3().items_start().flex_wrap().py_2()
                        .when(index > 0, |row| row.border_t_1().border_color(border.opacity(0.6)))
                        .child(label)
                        .child(v_flex().flex_1().min_w(px(220.)).gap_0p5()
                            .child(input)
                            .when(clipped, |el| el.child(div().text_xs().text_color(amber).child(self.db_tr("Shown cut off: editing replaces the whole value with what is here.", "Nilai terpotong: jika diubah, seluruh nilai diganti dengan isi di sini.")))))
                        .child(chips));
                }
                if !skipped.is_empty() {
                    list = list.child(div().pt_2().text_xs().text_color(muted).child(format!(
                        "{} {}",
                        self.db_tr("Binary or generated columns are not edited here:", "Kolom biner atau generated tidak diubah di sini:"),
                        skipped.join(", "),
                    )));
                }
                let note = format!("{} · {}", table.label(), self.db_tr("* required", "* wajib"));
                body = body.child(form_card(Lucide::Table, green, self.db_tr("Values", "Isian"), note, list, cx));
            }
        }
        body
    }

    /// The open form: a banner, its blocks, then the SQL they make and the
    /// button that runs it.
    fn render_db_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(form), Some(kind)) = (&self.db_form, self.db_kind()) else { return div().into_any_element(); };
        let theme = cx.theme();
        let (muted, border, radius) = (theme.muted_foreground, theme.border, theme.radius);
        let (blue, cyan, red, backdrop) = (theme.blue, theme.cyan, theme.red, theme.muted);
        let (yellow, green) = (tone(0xB45309, 0xFBBF24, cx), tone(0x15803D, 0x4ADE80, cx));
        let (icon, accent, title, subtitle, submit, destructive) = match &form.body {
            FormBody::CreateDatabase { .. } => (Lucide::Database, blue, self.db_tr("Create database", "Buat database").to_string(),
                self.db_tr("A new, empty database in this container", "Database kosong baru di container ini"), self.db_tr("Create database", "Buat database"), false),
            FormBody::DropDatabase { db, .. } => (Lucide::Trash, red, format!("{} {db}", self.db_tr("Drop database", "Hapus database")),
                self.db_tr("This can't be undone", "Tidak bisa dibatalkan"), self.db_tr("Drop database", "Hapus database"), true),
            FormBody::CreateTable { .. } => (Lucide::Table, blue, self.db_tr("Create table", "Buat tabel").to_string(),
                self.db_tr("Name it, then describe its columns", "Beri nama, lalu tentukan kolomnya"), self.db_tr("Create table", "Buat tabel"), false),
            FormBody::CreateView { .. } => (Lucide::Eye, cyan, self.db_tr("Create view", "Buat view").to_string(),
                self.db_tr("A saved SELECT that reads like a table", "SELECT tersimpan yang dibaca seperti tabel"), self.db_tr("Create view", "Buat view"), false),
            FormBody::RenameTable { table, .. } => (Lucide::Pencil, yellow, format!("{} {}", self.db_tr("Rename", "Ganti nama"), table.label()),
                self.db_tr("Queries using the old name stop working", "Query yang memakai nama lama akan gagal"), self.db_tr("Rename", "Ganti nama"), false),
            FormBody::DropTable { table, .. } => (Lucide::Trash, red, format!("{} {}", self.db_tr("Drop", "Hapus"), table.label()),
                self.db_tr("This can't be undone", "Tidak bisa dibatalkan"), self.db_tr("Drop", "Hapus"), true),
            FormBody::Column { old: Some(old), table, .. } => (Lucide::Pencil, yellow, format!("{} {}.{}", self.db_tr("Change column", "Ubah kolom"), table.label(), old.name),
                self.db_tr("Rename it or change its type, default, and NULL", "Ganti nama, tipe, default, atau NULL"), self.db_tr("Save changes", "Simpan perubahan"), false),
            FormBody::Column { table, .. } => (Lucide::Plus, cyan, format!("{} - {}", self.db_tr("Add column", "Tambah kolom"), table.label()),
                self.db_tr("Added after the last column", "Ditambahkan setelah kolom terakhir"), self.db_tr("Add column", "Tambah kolom"), false),
            FormBody::Index { table, .. } => (Lucide::ListPlus, cyan, format!("{} - {}", self.db_tr("Add index", "Tambah index"), table.label()),
                self.db_tr("Speed up searches or keep values unique", "Percepat pencarian atau jaga nilai tetap unik"), self.db_tr("Add index", "Tambah index"), false),
            FormBody::ForeignKey { table, .. } => (Lucide::Link, cyan, format!("{} - {}", self.db_tr("Add foreign key", "Tambah foreign key"), table.label()),
                self.db_tr("Ties rows to rows of another table", "Mengikat baris ke baris tabel lain"), self.db_tr("Add foreign key", "Tambah foreign key"), false),
            FormBody::Row { keys: Some(_), table, .. } => (Lucide::Pencil, yellow, format!("{} - {}", self.db_tr("Edit row", "Ubah baris"), table.label()),
                self.db_tr("Only the fields you change are written", "Hanya isian yang diubah yang ditulis"), self.db_tr("Save changes", "Simpan perubahan"), false),
            FormBody::Row { table, .. } => (Lucide::Plus, green, format!("{} - {}", self.db_tr("Insert row", "Tambah baris"), table.label()),
                self.db_tr("Fields on DEFAULT are filled by the server", "Isian DEFAULT diisi oleh server"), self.db_tr("Insert row", "Tambah baris"), false),
        };
        let database = match &form.body {
            FormBody::CreateDatabase { .. } => None,
            FormBody::DropDatabase { db, .. } | FormBody::CreateTable { db, .. } | FormBody::CreateView { db, .. }
            | FormBody::RenameTable { db, .. } | FormBody::DropTable { db, .. } | FormBody::Column { db, .. }
            | FormBody::Index { db, .. } | FormBody::ForeignKey { db, .. } | FormBody::Row { db, .. } => Some(db.clone()),
        };
        let browser = &self.terminal().db_browser;
        let running = browser.sql_running;
        let error = browser.sql_error.clone().filter(|_| form.sent.is_some() && !running);
        let statement = self.db_form_sql(cx);
        let confirmed = self.db_form_confirmed(cx);
        let ready = statement.is_ok() && !running && confirmed;
        // Colours of the dark preview box, the same in both themes.
        let (status, status_color): (SharedString, Rgba) = match &statement {
            _ if running => (self.t().db_sql_running.into(), rgb(0x38BDF8)),
            Err(hint) => (hint.clone().into(), rgb(0xFBBF24)),
            Ok(_) if !confirmed => (self.db_tr("Type the name to confirm", "Ketik nama untuk konfirmasi").into(), rgb(0xFBBF24)),
            Ok(_) => (self.db_tr("Ready to run", "Siap dijalankan").into(), rgb(0x4ADE80)),
        };
        let code: AnyElement = match statement {
            Ok((_, sql)) => {
                let highlights = highlight_sql(&sql);
                StyledText::new(sql).with_highlights(highlights).into_any_element()
            }
            Err(_) => div().text_color(rgb(0x64748B)).child(self.db_tr("-- the SQL appears here", "-- SQL akan muncul di sini")).into_any_element(),
        };
        let button = Button::new("db-form-submit").icon(if destructive { Lucide::Trash } else { Lucide::Check }).label(submit).disabled(!ready)
            .on_click(cx.listener(|this, _, _, cx| this.db_submit_form(cx)));
        let button = if destructive { solid_danger(button) } else { button.primary() };

        let header = banner(accent)
            .child(icon_tile(icon, accent, 40.))
            .child(v_flex().flex_1().min_w_0()
                .child(div().text_base().font_bold().truncate().child(title))
                .child(div().text_xs().text_color(muted).truncate().child(subtitle)))
            .when_some(database, |row, db| row.child(status_pill(accent, db, true)))
            .child(Button::new("db-form-close").small().ghost().icon(Lucide::X).tooltip(self.t().fs_dialog_cancel)
                .on_click(cx.listener(|this, _, _, cx| { this.db_form = None; cx.notify(); })));
        let preview = v_flex().w_full().gap_1p5().px_3().py_2().rounded(px(10.)).bg(rgb(0x0F172A))
            .child(h_flex().w_full().min_w_0().gap_1p5().items_center()
                .child(Icon::new(Lucide::CodeXml).xsmall().text_color(rgb(0x94A3B8)))
                .child(div().text_xs().font_bold().text_color(rgb(0x94A3B8)).child("SQL PREVIEW"))
                .child(div().flex_1())
                .child(div().size(px(7.)).flex_none().rounded_full().bg(status_color))
                .child(div().min_w_0().truncate().text_xs().font_semibold().text_color(status_color).child(status)))
            .child(div().id("db-sql-preview").w_full().max_h(px(120.)).overflow_y_scroll()
                .font_family("monospace").text_xs().text_color(rgb(0xE2E8F0)).child(code));
        let footer = v_flex().w_full().flex_shrink_0().gap_2().p_3().border_t_1().border_color(border)
            .child(preview)
            .when_some(error, |el, error| el.child(notice_row(Lucide::TriangleAlert, red, radius, error)))
            .child(h_flex().w_full().gap_2().items_center()
                .when(running, |row| row.child(Spinner::new().small().color(muted)))
                .child(div().flex_1())
                .child(Button::new("db-form-cancel").ghost().label(self.t().fs_dialog_cancel)
                    .on_click(cx.listener(|this, _, _, cx| { this.db_form = None; cx.notify(); })))
                .child(button));
        let body = self.render_db_form_body(kind, cx);
        v_flex().size_full().min_w_0()
            .child(header)
            .child(div().flex_1().min_h_0().w_full().bg(backdrop.opacity(0.4))
                .child(v_flex().size_full().overflow_y_scrollbar().child(body)))
            .child(footer)
            .into_any_element()
    }

    /// Banner naming the open table, the tabs, and the tab's content; or the
    /// open form in their place.
    fn render_db_right(&self, write: bool, cx: &mut Context<Self>) -> AnyElement {
        if self.db_form.is_some() { return self.render_db_form(cx); }
        let t = self.t();
        let theme = cx.theme();
        let (muted, border, blue, cyan, background) = (theme.muted_foreground, theme.border, theme.blue, theme.cyan, theme.background);
        let browser = &self.terminal().db_browser;
        let (icon, accent, title, subtitle, view) = match &browser.selected {
            Some((db, table)) => {
                let mut facts = vec![db.clone()];
                if let Some(structure) = browser.structure_current() {
                    facts.push(format!("{} {}", structure.columns.len(), self.db_tr("column(s)", "kolom")));
                }
                let estimate = browser.tables.get(db).and_then(|list| list.iter().find(|other| other.same(table))).and_then(|found| found.estimate);
                if let Some(rows) = estimate { facts.push(format!("~{} {}", compact_count(rows), self.db_tr("row(s)", "baris"))); }
                let (icon, accent) = if table.view { (Lucide::Eye, cyan) } else { (Lucide::Table, blue) };
                (icon, accent, table.label(), facts.join(" · "), table.view)
            }
            None => (
                Lucide::Table,
                blue,
                self.db_tr("No table selected", "Belum ada tabel dipilih").to_string(),
                self.db_tr("Pick one on the left, or use the SQL tab", "Pilih di sebelah kiri, atau pakai tab SQL").to_string(),
                false,
            ),
        };
        let mut tabs = h_flex().flex_shrink_0().gap_0p5().p_0p5().rounded(px(10.)).border_1().border_color(border).bg(background);
        for (id, tab, tab_icon, label) in [
            ("db-tab-data", DATA, Lucide::Table, t.db_tab_data),
            ("db-tab-structure", STRUCTURE, Lucide::Columns3, self.db_tr("Structure", "Struktur")),
            ("db-tab-sql", SQL, Lucide::SquareTerminal, t.db_tab_sql),
        ] {
            let button = Button::new(id).small().icon(tab_icon).label(label)
                .on_click(cx.listener(move |this, _, _, cx| { this.db_tab = tab; cx.notify(); }));
            tabs = tabs.child(if self.db_tab == tab { button.primary() } else { button.ghost() });
        }
        let top = banner(accent).flex_wrap()
            .child(icon_tile(icon, accent, 40.))
            .child(v_flex().flex_1().min_w(px(120.))
                .child(h_flex().min_w_0().gap_1p5().items_center()
                    .child(div().min_w_0().truncate().text_base().font_bold().child(title))
                    .when(view, |row| row.child(badge("VIEW", cyan))))
                .child(div().text_xs().text_color(muted).truncate().child(subtitle)))
            .child(tabs);
        let content = match self.db_tab {
            STRUCTURE => self.render_db_structure(write, cx),
            SQL => self.render_db_sql(write, cx),
            _ => self.render_db_data(write, cx),
        };
        v_flex().size_full().min_w_0()
            .child(top)
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(content))
            .into_any_element()
    }

    pub(super) fn render_db_browser(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.t();
        let lang = self.lang;
        if !self.terminal().connected {
            return self.db_browser_empty(t.docker_offline_hint, cx);
        }
        let Some(target) = self.terminal().db_browser.target.clone() else {
            return self.db_browser_empty(t.db_browser_pick_container, cx);
        };
        self.db_sync_grids(cx);
        let write = self.db_write_enabled();
        // A form closes once its statement succeeded, or when it no longer applies.
        let writes = self.terminal().db_browser.writes_done;
        let owner = self.db_owner();
        if self.db_form.as_ref().is_some_and(|form| {
            !write || Some(&form.owner) != owner.as_ref() || form.sent.is_some_and(|sent| writes > sent)
        }) {
            self.db_form = None;
        }

        let theme = cx.theme();
        let (muted, border, radius, red, yellow, green, background) =
            (theme.muted_foreground, theme.border, theme.radius, theme.red, theme.yellow, theme.green, theme.background);
        let layout = self.layout();
        let mut content = v_flex().size_full().min_w_0().p(layout.page_pad()).gap_3()
            .child(self.render_db_header(&target.container, target.kind, write, cx));
        if write {
            content = content.child(notice_row(Lucide::TriangleAlert, yellow, radius, self.db_tr(
                "Edit mode: changes are applied to the database right away and can't be undone. Back up first if unsure.",
                "Mode edit: perubahan langsung diterapkan ke database dan tidak bisa dibatalkan. Buat backup dulu jika ragu.",
            )));
        }
        let browser = &self.terminal().db_browser;
        // A form and the SQL tab show their own errors.
        let sql_error = browser.sql_error.as_ref().filter(|_| self.db_form.is_none() && self.db_tab != SQL);
        if let Some(error) = browser.error.as_ref().or(sql_error) {
            content = content.child(notice_row(Lucide::TriangleAlert, red, radius, error.clone()));
        }
        if let Some(message) = browser.notice.clone().filter(|_| self.db_tab != SQL || self.db_form.is_some()) {
            content = content.child(h_flex().w_full().min_w_0().flex_shrink_0().items_center().gap_2().px_2p5().py_1().rounded(radius)
                .bg(green.opacity(0.09)).border_1().border_color(green.opacity(0.32))
                .child(Icon::new(Lucide::CircleCheck).small().text_color(green))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(green).child(message))
                .child(Button::new("db-notice-close").xsmall().ghost().icon(Lucide::X)
                    .on_click(cx.listener(|this, _, _, cx| { this.terminal_mut().db_browser.notice = None; cx.notify(); }))));
        }

        let tree = self.render_db_tree(write, cx);
        let right = self.render_db_right(write, cx);
        if layout.split_stacked() {
            let show_tree = self.narrow_pane_open;
            let data_label: SharedString = self.terminal().db_browser.selected.as_ref()
                .map(|(_, table)| table.name.clone().into())
                .unwrap_or_else(|| SharedString::from(i18n::tr_lang(lang, "Data & SQL", "Data & SQL")));
            let tree_button = Button::new("db-tab-pane-tree").small().flex_1().icon(Lucide::Database)
                .label(i18n::tr_lang(lang, "Databases", "Database"));
            let tree_button = if show_tree { tree_button.primary() } else { tree_button.ghost() };
            let data_button = Button::new("db-tab-pane-data").small().flex_1().icon(Lucide::Table).label(data_label);
            let data_button = if !show_tree { data_button.primary() } else { data_button.ghost() };
            let switcher = h_flex().w_full().min_w_0().gap_1().p_1().rounded(px(10.))
                .bg(background).border_1().border_color(border).text_color(muted)
                .child(tree_button.on_click(cx.listener(|this, _, _, cx| { this.narrow_pane_open = true; cx.notify(); })))
                .child(data_button.on_click(cx.listener(|this, _, _, cx| { this.narrow_pane_open = false; cx.notify(); })));
            let pane: AnyElement = if show_tree {
                surface_card(cx).flex_1().min_h_0().w_full().overflow_y_scrollbar().child(tree).into_any_element()
            } else {
                surface_card(cx).flex_1().min_h_0().w_full().child(right).into_any_element()
            };
            content = content.child(switcher).child(pane);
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
}
