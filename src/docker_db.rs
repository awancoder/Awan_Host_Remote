//! Database access inside a MariaDB/MySQL or PostgreSQL container, for the
//! Database Browser page. Queries run through `docker exec` with the
//! container's own credentials variables (as the Docker page's backup does),
//! so no password is typed, shown, or stored here. Browsing sends fixed
//! SELECTs in a read-only session; changes are SQL the user confirmed, typed
//! or built by `db_sql`. Names are always quoted as identifiers.
use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use russh::{Channel, ChannelMsg, client};

use crate::docker::DbKind;

/// Rows per page in the data view.
pub const PAGE: usize = 100;
/// Longest cell text kept; longer values (blobs, big JSON) are cut.
const CELL_MAX: usize = 2000;
const OUTPUT_MAX: usize = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub container: String,
    pub kind: DbKind,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Table {
    /// PostgreSQL schema; `None` for MariaDB/MySQL (the database is the schema).
    pub schema: Option<String>,
    pub name: String,
    pub view: bool,
    /// The server's row estimate (not an exact count).
    pub estimate: Option<u64>,
}

impl Table {
    pub fn label(&self) -> String {
        match &self.schema {
            Some(schema) if schema != "public" => format!("{schema}.{}", self.name),
            _ => self.name.clone(),
        }
    }

    pub fn same(&self, other: &Table) -> bool { self.schema == other.schema && self.name == other.name }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Sort {
    pub column: String,
    pub desc: bool,
}

#[derive(Clone)]
pub enum Query {
    Databases,
    Tables(String),
    Rows { db: String, table: Table, offset: usize, sort: Option<Sort> },
    LastPage { db: String, table: Table, sort: Option<Sort> },
    /// Columns, indexes, and foreign keys of one table.
    Structure { db: String, table: Table },
    /// SQL typed in the SQL tab. `write: false` runs it in a read-only
    /// session; `write: true` (DDL/DML) only after the user confirmed.
    Sql { db: Option<String>, sql: String, write: bool },
}

/// Most rows kept from a SQL tab query's result.
pub const SQL_ROWS_MAX: usize = 1000;
pub const SQL_MAX_BYTES: usize = 256 * 1024;

pub enum SqlResult {
    Grid { columns: Vec<String>, rows: Vec<Vec<Option<String>>>, truncated: bool },
    /// Outcome of a write: affected rows (MariaDB/MySQL) or the command
    /// tags psql printed (PostgreSQL).
    Message(String),
}

#[derive(Clone)]
pub struct ColumnInfo {
    pub name: String,
    /// The full type as the server writes it, e.g. `varchar(255)`.
    pub data_type: String,
    pub nullable: bool,
    /// The default as a SQL expression, ready to put back in a statement.
    pub default: Option<String>,
    /// AUTO_INCREMENT, or a PostgreSQL identity/serial column.
    pub auto_increment: bool,
    /// Computed by the server; it can't be written to.
    pub generated: bool,
    pub comment: String,
    /// MariaDB/MySQL attributes a column change has to repeat.
    pub collation: Option<String>,
    pub on_update: Option<String>,
}

#[derive(Clone)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    /// PostgreSQL: the constraint owning the index, dropped in its place.
    pub constraint: Option<String>,
}

#[derive(Clone)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub references: Table,
    pub referenced_columns: Vec<String>,
    pub on_delete: String,
    pub on_update: String,
}

pub struct Structure {
    pub db: String,
    pub table: Table,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKey>,
}

impl Structure {
    /// Columns that name exactly one row: the primary key, else a unique
    /// index over columns that can't be NULL.
    pub fn row_key(&self) -> Option<&[String]> {
        let required = |name: &String| self.columns.iter().any(|c| &c.name == name && !c.nullable);
        self.indexes.iter().find(|index| index.primary)
            .or_else(|| self.indexes.iter().find(|index| index.unique && index.columns.iter().all(required)))
            .map(|index| index.columns.as_slice())
    }
}

/// The SQL from its first word on, past blanks and `--`, `#`, `/* */` comments.
fn skip_comments(sql: &str) -> &str {
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("--").or_else(|| rest.strip_prefix('#')) {
            rest = after.split_once('\n').map_or("", |(_, next)| next);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, next)| next);
        } else {
            break;
        }
    }
    rest
}

fn first_keyword(sql: &str) -> String {
    skip_comments(sql).chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_uppercase()
}

/// PostgreSQL refuses these inside the transaction writes normally run in.
fn runs_outside_transaction(sql: &str) -> bool {
    let mut words = skip_comments(sql).split_whitespace().map(str::to_ascii_uppercase);
    matches!(
        (words.next().as_deref(), words.next().as_deref()),
        (Some("CREATE" | "DROP"), Some("DATABASE")) | (Some("VACUUM"), _)
    )
}

/// Statements that only read; they run in a read-only session.
pub fn is_read_query(sql: &str) -> bool {
    matches!(first_keyword(sql).as_str(), "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "WITH" | "VALUES" | "TABLE")
}

/// Statements that delete data or structure, for a stronger warning.
pub fn is_destructive(sql: &str) -> bool {
    let upper = sql.to_ascii_uppercase();
    upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| matches!(word, "DROP" | "TRUNCATE" | "DELETE" | "ALTER"))
}

/// SQL starters for the SQL tab, written for the container's engine.
pub fn template(kind: DbKind, which: &str, table: Option<(&Table, &[String])>) -> String {
    let name = |table: &Table| match (kind, &table.schema) {
        (DbKind::Postgres, Some(schema)) if schema != "public" => format!("{}.{}", ident(kind, schema), ident(kind, &table.name)),
        _ => ident(kind, &table.name),
    };
    let target = table.map(|(table, _)| name(table)).unwrap_or_else(|| ident(kind, "table_name"));
    let columns: Vec<String> = table.map(|(_, columns)| columns.iter().map(|c| ident(kind, c)).collect()).unwrap_or_default();
    let first = columns.first().cloned().unwrap_or_else(|| ident(kind, "id"));
    match which {
        "create" => match kind {
            DbKind::MySql => "CREATE TABLE `table_name` (\n  `id` BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,\n  `name` VARCHAR(255) NOT NULL,\n  `created_at` TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP\n);\n".into(),
            DbKind::Postgres => "CREATE TABLE table_name (\n  id BIGSERIAL PRIMARY KEY,\n  name VARCHAR(255) NOT NULL,\n  created_at TIMESTAMPTZ NOT NULL DEFAULT now()\n);\n".into(),
        },
        "insert" if !columns.is_empty() => format!(
            "INSERT INTO {target} ({})\nVALUES ({});\n",
            columns.join(", "),
            columns.iter().map(|_| "''").collect::<Vec<_>>().join(", "),
        ),
        "insert" => format!("INSERT INTO {target} ({first}, {name})\nVALUES ('', '');\n", name = ident(kind, "name")),
        "update" => format!("UPDATE {target}\nSET {col} = ''\nWHERE {first} = 1;\n", col = columns.get(1).cloned().unwrap_or_else(|| ident(kind, "name"))),
        "delete" => format!("DELETE FROM {target}\nWHERE {first} = 1;\n"),
        _ => format!("SELECT *\nFROM {target}\nLIMIT 100;\n"),
    }
}

pub struct Request {
    pub target: Target,
    pub query: Query,
}

pub struct Rows {
    pub db: String,
    pub table: Table,
    pub offset: usize,
    pub sort: Option<Sort>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// Another page follows (one extra row was returned).
    pub more: bool,
}

pub enum Reply {
    Databases(Vec<String>),
    Tables { db: String, tables: Vec<Table> },
    Rows(Rows),
    Structure(Structure),
    LastPage { db: String, table: Table, offset: usize, sort: Option<Sort>, count: usize },
    Sql { db: Option<String>, write: bool, result: SqlResult },
}

fn quote(value: &str) -> String { format!("'{}'", value.replace('\'', "'\"'\"'")) }

pub fn ident(kind: DbKind, name: &str) -> String {
    match kind {
        DbKind::MySql => format!("`{}`", name.replace('`', "``")),
        DbKind::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn literal(kind: DbKind, value: &str) -> String {
    match kind {
        DbKind::MySql => format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''")),
        DbKind::Postgres => format!("'{}'", value.replace('\'', "''")),
    }
}

pub fn valid_name(value: &str) -> bool { !value.is_empty() && value.len() <= 256 && !value.chars().any(|c| c.is_control()) }

/// The client run inside the container. MariaDB/MySQL uses root's password
/// variable (or the app account when only a random root password exists);
/// PostgreSQL uses POSTGRES_USER over the container's local socket.
const MYSQL_CLIENT: &str = r#"u=root; pw="${MARIADB_ROOT_PASSWORD:-${MYSQL_ROOT_PASSWORD:-}}"; f="${MARIADB_ROOT_PASSWORD_FILE:-${MYSQL_ROOT_PASSWORD_FILE:-}}"; if [ -z "$pw" ] && [ -n "$f" ]; then pw=$(cat "$f"); fi; if [ -z "$pw" ] && [ -n "${MARIADB_USER:-${MYSQL_USER:-}}" ]; then u="${MARIADB_USER:-$MYSQL_USER}"; pw="${MARIADB_PASSWORD:-${MYSQL_PASSWORD:-}}"; fi; if command -v mariadb >/dev/null 2>&1; then c=mariadb; else c=mysql; fi; MYSQL_PWD="$pw" exec "$c" -u"$u" --batch --default-character-set=utf8mb4 ${AWAN_DB:+"--database=$AWAN_DB"}"#;
const POSTGRES_CLIENT: &str = r#"PGPASSWORD="${POSTGRES_PASSWORD:-}" exec psql -X -q --csv -v ON_ERROR_STOP=1 -U "${POSTGRES_USER:-postgres}" -d "${AWAN_DB:-${POSTGRES_DB:-${POSTGRES_USER:-postgres}}}""#;
/// Writes: plain output so psql prints its command tags (`INSERT 0 1`), and
/// `-1` runs the whole script as one transaction (all or nothing).
const POSTGRES_WRITE_CLIENT: &str = r#"PGPASSWORD="${POSTGRES_PASSWORD:-}" exec psql -X -1 -v ON_ERROR_STOP=1 -U "${POSTGRES_USER:-postgres}" -d "${AWAN_DB:-${POSTGRES_DB:-${POSTGRES_USER:-postgres}}}""#;
/// CREATE/DROP DATABASE and VACUUM: the same, without the transaction.
const POSTGRES_ADMIN_CLIENT: &str = r#"PGPASSWORD="${POSTGRES_PASSWORD:-}" exec psql -X -v ON_ERROR_STOP=1 -U "${POSTGRES_USER:-postgres}" -d "${AWAN_DB:-${POSTGRES_DB:-${POSTGRES_USER:-postgres}}}""#;

impl Request {
    fn command(&self) -> Result<String> {
        let container = &self.target.container;
        if container.is_empty() || !container.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)) {
            bail!("{}", crate::i18n::tr("Invalid container name", "Nama container tidak valid"));
        }
        let (client, db) = match (self.target.kind, &self.query) {
            // SQL tab queries run with the chosen database as the default.
            (DbKind::MySql, Query::Sql { db, .. }) => (MYSQL_CLIENT, db.as_deref()),
            (DbKind::MySql, _) => (MYSQL_CLIENT, None),
            // PostgreSQL connects to one database at a time.
            (DbKind::Postgres, Query::Databases) => (POSTGRES_CLIENT, None),
            (DbKind::Postgres, Query::Tables(db) | Query::Rows { db, .. } | Query::LastPage { db, .. } | Query::Structure { db, .. }) => (POSTGRES_CLIENT, Some(db.as_str())),
            (DbKind::Postgres, Query::Sql { db, sql, write }) => {
                let client = match (*write, runs_outside_transaction(sql)) {
                    (false, _) => POSTGRES_CLIENT,
                    (true, false) => POSTGRES_WRITE_CLIENT,
                    (true, true) => POSTGRES_ADMIN_CLIENT,
                };
                (client, db.as_deref())
            }
        };
        let env = db.map(|db| format!("-e AWAN_DB={} ", quote(db))).unwrap_or_default();
        Ok(crate::docker::docker_shell(&format!("docker exec -i {env}{} sh -c {}", quote(container), quote(client))))
    }

    fn sql(&self) -> Result<String> {
        let kind = self.target.kind;
        let guard = match kind {
            DbKind::MySql => "SET SESSION TRANSACTION READ ONLY;\n",
            DbKind::Postgres => "SET default_transaction_read_only = on;\n",
        };
        let query = match (&self.query, kind) {
            (Query::Databases, DbKind::MySql) => "SELECT SCHEMA_NAME FROM information_schema.SCHEMATA ORDER BY SCHEMA_NAME;".to_owned(),
            (Query::Databases, DbKind::Postgres) => "SELECT datname FROM pg_database WHERE NOT datistemplate AND datallowconn ORDER BY 1;".to_owned(),
            (Query::Tables(db), DbKind::MySql) => {
                if !valid_name(db) { bail!("{}", crate::i18n::tr("Invalid database name", "Nama database tidak valid")); }
                format!("SELECT TABLE_NAME, TABLE_TYPE, TABLE_ROWS FROM information_schema.TABLES WHERE TABLE_SCHEMA = {} ORDER BY TABLE_NAME;", literal(kind, db))
            }
            (Query::Tables(db), DbKind::Postgres) => {
                if !valid_name(db) { bail!("{}", crate::i18n::tr("Invalid database name", "Nama database tidak valid")); }
                "SELECT n.nspname, c.relname, CASE WHEN c.relkind IN ('v','m') THEN 'VIEW' ELSE 'BASE TABLE' END, \
                 CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::bigint END \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE c.relkind IN ('r','p','v','m','f') AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%' \
                 ORDER BY 1, 2;".to_owned()
            }
            (Query::Rows { db, table, offset, sort }, _) => {
                if !valid_name(db) || !valid_name(&table.name) || table.schema.as_deref().is_some_and(|s| !valid_name(s)) { bail!("{}", crate::i18n::tr("Invalid table name", "Nama tabel tidak valid")); }
                let from = match (kind, &table.schema) {
                    (DbKind::MySql, _) => format!("{}.{}", ident(kind, db), ident(kind, &table.name)),
                    (DbKind::Postgres, Some(schema)) => format!("{}.{}", ident(kind, schema), ident(kind, &table.name)),
                    (DbKind::Postgres, None) => ident(kind, &table.name),
                };
                let order = match sort {
                    Some(Sort { column, desc }) if valid_name(column) => {
                        format!(" ORDER BY {} {}", ident(kind, column), if *desc { "DESC" } else { "ASC" })
                    }
                    _ => String::new(),
                };
                format!("SELECT * FROM {from}{order} LIMIT {} OFFSET {offset};", PAGE + 1)
            }
            (Query::LastPage { db, table, .. }, _) => {
                if !valid_name(db) || !valid_name(&table.name) || table.schema.as_deref().is_some_and(|s| !valid_name(s)) { bail!("{}", crate::i18n::tr("Invalid table name", "Nama tabel tidak valid")); }
                let from = match (kind, &table.schema) {
                    (DbKind::MySql, _) => format!("{}.{}", ident(kind, db), ident(kind, &table.name)),
                    (DbKind::Postgres, Some(schema)) => format!("{}.{}", ident(kind, schema), ident(kind, &table.name)),
                    (DbKind::Postgres, None) => ident(kind, &table.name),
                };
                format!("SELECT COUNT(*) FROM {from};")
            }
            (Query::Structure { db, table }, _) => {
                if !valid_name(db) || !valid_name(&table.name) || table.schema.as_deref().is_some_and(|s| !valid_name(s)) { bail!("{}", crate::i18n::tr("Invalid table name", "Nama tabel tidak valid")); }
                structure_sql(kind, db, table)
            }
            (Query::Sql { sql, write, .. }, _) => {
                use crate::i18n::tr;
                if sql.trim().is_empty() { bail!("{}", tr("Query is empty.", "Query kosong.")); }
                if sql.len() > SQL_MAX_BYTES { bail!("{} {} KiB.", tr("Query exceeds", "Query melebihi"), SQL_MAX_BYTES / 1024); }
                if sql.contains('\0') { bail!("{}", tr("Query contains invalid characters.", "Query berisi karakter tidak valid.")); }
                let mut script = sql.trim_end().to_owned();
                // The guard shares the first line so error line numbers
                // still match what the user typed.
                if !*write {
                    return Ok(format!("{} {script}\n", guard.trim_end()));
                }
                if kind == DbKind::MySql {
                    // Batch mode prints no "Query OK"; report the last
                    // statement's affected rows as the final result line.
                    if !script.ends_with(';') { script.push(';'); }
                    script.push_str("\nSELECT ROW_COUNT() AS affected_rows;");
                }
                return Ok(format!("{script}\n"));
            }
        };
        Ok(format!("{guard}{query}\n"))
    }
}

pub async fn execute(channel: &mut Channel<client::Msg>, request: Request) -> Result<Reply> {
    let command = request.command()?;
    let sql = request.sql()?;
    channel.exec(true, command).await?;
    channel.data(sql.as_bytes()).await?;
    channel.eof().await?;
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if output.len() + data.len() > OUTPUT_MAX { bail!("{}", crate::i18n::tr("Result exceeds the 16 MiB limit.", "Hasil melebihi batas 16 MiB.")); }
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let room = 16384usize.saturating_sub(errors.len());
                errors.extend_from_slice(&data[..data.len().min(room)]);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    if status != Some(0) {
        let message = String::from_utf8_lossy(&errors).trim().to_string();
        bail!("{}", if message.is_empty() { crate::i18n::tr("Query failed to run in the container.", "Query gagal dijalankan di container.").to_owned() } else { friendly_error(&message) });
    }
    let text = String::from_utf8_lossy(&output);
    if let Query::Sql { db, write, sql } = &request.query {
        let result = match (*write, request.target.kind) {
            (true, DbKind::MySql) => {
                let affected = text.lines().rev().find(|line| !line.trim().is_empty()).and_then(|line| line.trim().parse::<i64>().ok());
                // "0 rows" matters for row changes, not for CREATE and friends.
                let changes_rows = matches!(first_keyword(sql).as_str(), "INSERT" | "UPDATE" | "DELETE" | "REPLACE");
                SqlResult::Message(match affected {
                    Some(count) if count > 0 || (count == 0 && changes_rows) => format!("OK · {count} {}", crate::i18n::tr("row(s) affected (last statement)", "baris terpengaruh (statement terakhir)")),
                    _ => "OK".into(),
                })
            }
            (true, DbKind::Postgres) => {
                let tags = text.trim();
                SqlResult::Message(if tags.is_empty() { "OK".into() } else { tags.chars().take(4000).collect() })
            }
            (false, kind) => {
                let mut grid = match kind { DbKind::MySql => parse_mysql_batch(&text), DbKind::Postgres => parse_csv(&text) };
                let truncated = grid.rows.len() > SQL_ROWS_MAX;
                grid.rows.truncate(SQL_ROWS_MAX);
                SqlResult::Grid { columns: grid.columns, rows: grid.rows, truncated }
            }
        };
        return Ok(Reply::Sql { db: db.clone(), write: *write, result });
    }
    let grid = match request.target.kind {
        DbKind::MySql => parse_mysql_batch(&text),
        DbKind::Postgres => parse_csv(&text),
    };
    Ok(match request.query {
        Query::Databases => Reply::Databases(grid.rows.into_iter().filter_map(|row| row.into_iter().next().flatten()).collect()),
        Query::Tables(db) => {
            let tables = grid.rows.into_iter().filter_map(|row| {
                let cell = |index: usize| row.get(index).cloned().flatten();
                Some(match request.target.kind {
                    DbKind::MySql => Table { schema: None, name: cell(0)?, view: cell(1).is_some_and(|t| t.contains("VIEW")), estimate: cell(2).and_then(|n| n.parse().ok()) },
                    DbKind::Postgres => Table { schema: cell(0), name: cell(1)?, view: cell(2).is_some_and(|t| t.contains("VIEW")), estimate: cell(3).and_then(|n| n.parse().ok()) },
                })
            }).collect();
            Reply::Tables { db, tables }
        }
        Query::Rows { db, table, offset, sort } => {
            let mut rows = grid.rows;
            let more = rows.len() > PAGE;
            rows.truncate(PAGE);
            Reply::Rows(Rows { db, table, offset, sort, columns: grid.columns, rows, more })
        }
        Query::Structure { db, table } => Reply::Structure(parse_structure(request.target.kind, db, table, grid.rows)),
        Query::LastPage { db, table, sort } => {
            let count: usize = grid.rows.first()
                .and_then(|r| r.first().cloned().flatten())
                .and_then(|c| c.trim().parse().ok())
                .unwrap_or(0);
            let offset = count.saturating_sub(1) / PAGE * PAGE;
            Reply::LastPage { db, table, offset, sort, count }
        }
        Query::Sql { .. } => unreachable!("handled above"),
    })
}

/// One result set for all three lists (an empty set prints no header, so
/// separate statements couldn't be told apart). Columns: kind, a..g, position.
fn structure_sql(kind: DbKind, db: &str, table: &Table) -> String {
    match kind {
        DbKind::MySql => {
            let at = format!("TABLE_SCHEMA = {} AND TABLE_NAME = {}", literal(kind, db), literal(kind, &table.name));
            let text = |column: &str| format!("CONVERT({column} USING utf8mb4)");
            format!(
                "SELECT 'c' AS k, {} AS a, {} AS b, {} AS c, {} AS d, {} AS e, {} AS f, {} AS g, ORDINAL_POSITION AS n FROM information_schema.COLUMNS WHERE {at} \
                 UNION ALL SELECT 'i', {}, {}, {}, NULL, NULL, NULL, NULL, SEQ_IN_INDEX FROM information_schema.STATISTICS WHERE {at} \
                 UNION ALL SELECT 'f', {}, {}, {}, {}, {}, {}, {}, k.ORDINAL_POSITION \
                 FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
                 ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
                 WHERE k.TABLE_SCHEMA = {} AND k.TABLE_NAME = {} AND k.REFERENCED_TABLE_NAME IS NOT NULL \
                 UNION ALL SELECT 'v', {}, NULL, NULL, NULL, NULL, NULL, NULL, 0 \
                 ORDER BY 1, 9, 2;",
                text("COLUMN_NAME"), text("COLUMN_TYPE"), text("IS_NULLABLE"), text("COLUMN_DEFAULT"), text("EXTRA"), text("COLUMN_COMMENT"), text("COLLATION_NAME"),
                text("INDEX_NAME"), text("COLUMN_NAME"), text("NON_UNIQUE"),
                text("k.CONSTRAINT_NAME"), text("k.COLUMN_NAME"), text("k.REFERENCED_TABLE_SCHEMA"), text("k.REFERENCED_TABLE_NAME"), text("k.REFERENCED_COLUMN_NAME"), text("r.DELETE_RULE"), text("r.UPDATE_RULE"),
                literal(kind, db), literal(kind, &table.name),
                text("VERSION()"),
            )
        }
        DbKind::Postgres => {
            let name = match &table.schema {
                Some(schema) => format!("{}.{}", ident(kind, schema), ident(kind, &table.name)),
                None => ident(kind, &table.name),
            };
            let oid = format!("{}::regclass", literal(kind, &name));
            format!(
                "SELECT 'c' AS k, a.attname::text AS a, format_type(a.atttypid, a.atttypmod) AS b, CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END AS c, \
                 CASE WHEN a.attgenerated = '' THEN pg_get_expr(d.adbin, d.adrelid) END AS d, \
                 CASE WHEN a.attgenerated <> '' THEN 'generated' WHEN a.attidentity <> '' THEN 'identity' WHEN pg_get_expr(d.adbin, d.adrelid) LIKE 'nextval(%' THEN 'serial' END AS e, \
                 col_description(a.attrelid, a.attnum) AS f, NULL::text AS g, a.attnum::int AS n \
                 FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                 WHERE a.attrelid = {oid} AND a.attnum > 0 AND NOT a.attisdropped \
                 UNION ALL SELECT 'i', ic.relname::text, pg_get_indexdef(x.indexrelid, k.ord::int, true), CASE WHEN x.indisunique AND x.indpred IS NULL THEN '0' ELSE '1' END, \
                 CASE WHEN x.indisprimary THEN 'PRIMARY' END, con.conname::text, NULL, NULL, k.ord::int \
                 FROM pg_index x JOIN pg_class ic ON ic.oid = x.indexrelid CROSS JOIN LATERAL generate_series(1, x.indnkeyatts::int) AS k(ord) \
                 LEFT JOIN pg_constraint con ON con.conindid = x.indexrelid AND con.conrelid = x.indrelid AND con.contype IN ('p','u','x') \
                 WHERE x.indrelid = {oid} \
                 UNION ALL SELECT 'f', con.conname::text, att.attname::text, rn.nspname::text, rc.relname::text, ratt.attname::text, con.confdeltype::text, con.confupdtype::text, k.ord::int \
                 FROM pg_constraint con CROSS JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS k(col, ref, ord) \
                 JOIN pg_attribute att ON att.attrelid = con.conrelid AND att.attnum = k.col \
                 JOIN pg_class rc ON rc.oid = con.confrelid JOIN pg_namespace rn ON rn.oid = rc.relnamespace \
                 JOIN pg_attribute ratt ON ratt.attrelid = con.confrelid AND ratt.attnum = k.ref \
                 WHERE con.conrelid = {oid} AND con.contype = 'f' \
                 ORDER BY 1, 9, 2;"
            )
        }
    }
}

/// MariaDB reports a default as a SQL expression already; MySQL reports the
/// bare value, which has to be quoted again to be put back in a statement.
fn mysql_default(raw: Option<String>, extra: &str, data_type: &str, mariadb: bool) -> Option<String> {
    let raw = raw?;
    if mariadb { return Some(raw); }
    if raw.to_ascii_uppercase().starts_with("CURRENT_TIMESTAMP") { return Some(raw); }
    if extra.contains("DEFAULT_GENERATED") { return Some(format!("({raw})")); }
    if data_type.starts_with("bit") && raw.starts_with("b'") { return Some(raw); }
    Some(crate::db_sql::value_literal(DbKind::MySql, data_type, &raw))
}

fn pg_action(code: &str) -> &'static str {
    match code {
        "r" => "RESTRICT",
        "c" => "CASCADE",
        "n" => "SET NULL",
        "d" => "SET DEFAULT",
        _ => "NO ACTION",
    }
}

fn parse_structure(kind: DbKind, db: String, table: Table, rows: Vec<Vec<Option<String>>>) -> Structure {
    let mariadb = rows.iter().any(|row| {
        row.first().is_some_and(|k| k.as_deref() == Some("v"))
            && row.get(1).cloned().flatten().is_some_and(|version| version.to_ascii_lowercase().contains("mariadb"))
    });
    let mut structure = Structure { db, table, columns: Vec::new(), indexes: Vec::new(), foreign_keys: Vec::new() };
    for row in rows {
        let cell = |index: usize| row.get(index).cloned().flatten();
        let text = |index: usize| cell(index).unwrap_or_default();
        match text(0).as_str() {
            "c" => {
                let (name, data_type, extra) = (text(1), text(2), text(5));
                let lower = extra.to_ascii_lowercase();
                let on_update = lower.find("on update ").map(|at| extra[at + "on update ".len()..].to_owned());
                let default = match kind {
                    DbKind::MySql => mysql_default(cell(4), &extra, &data_type, mariadb).filter(|value| value != "NULL"),
                    DbKind::Postgres => cell(4),
                };
                structure.columns.push(ColumnInfo {
                    name,
                    nullable: text(3) == "YES",
                    default,
                    auto_increment: lower.contains("auto_increment") || lower == "identity" || lower == "serial",
                    // "DEFAULT_GENERATED" is an expression default, not a generated column.
                    generated: lower == "generated" || lower.contains("virtual generated") || lower.contains("stored generated"),
                    comment: text(6),
                    collation: cell(7).filter(|c| !c.is_empty()),
                    on_update,
                    data_type,
                });
            }
            "i" => {
                let (name, mut column) = (text(1), text(2));
                // PostgreSQL quotes names that need it.
                if kind == DbKind::Postgres && column.len() > 1 && column.starts_with('"') && column.ends_with('"') {
                    column = column[1..column.len() - 1].replace("\"\"", "\"");
                }
                match structure.indexes.iter_mut().find(|index| index.name == name) {
                    Some(index) => index.columns.push(column),
                    None => structure.indexes.push(IndexInfo {
                        columns: vec![column],
                        unique: text(3) == "0",
                        primary: match kind { DbKind::MySql => name == "PRIMARY", DbKind::Postgres => text(4) == "PRIMARY" },
                        constraint: cell(5).filter(|c| kind == DbKind::Postgres && !c.is_empty()),
                        name,
                    }),
                }
            }
            "f" => {
                let (name, column, referenced_column) = (text(1), text(2), text(5));
                match structure.foreign_keys.iter_mut().find(|key| key.name == name) {
                    Some(key) => { key.columns.push(column); key.referenced_columns.push(referenced_column); }
                    None => {
                        let action = |index: usize| match kind {
                            DbKind::MySql => text(index),
                            DbKind::Postgres => pg_action(&text(index)).to_owned(),
                        };
                        // A MariaDB/MySQL key may point into another database.
                        let schema = match kind {
                            DbKind::MySql => cell(3).filter(|schema| *schema != structure.db),
                            DbKind::Postgres => cell(3),
                        };
                        structure.foreign_keys.push(ForeignKey {
                            columns: vec![column],
                            referenced_columns: vec![referenced_column],
                            references: Table { schema, name: text(4), view: false, estimate: None },
                            on_delete: action(6),
                            on_update: action(7),
                            name,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    structure.indexes.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.name.cmp(&b.name)));
    structure
}

/// Turns common client errors into a hint the user can act on.
fn friendly_error(message: &str) -> String {
    use crate::i18n::tr;
    let lower = message.to_ascii_lowercase();
    if lower.contains("permission denied") && lower.contains("docker") {
        return format!("{message}\n\n{}", tr("The SSH account does not have Docker access yet; configure it from the Docker page.", "Akun SSH belum punya akses Docker; atur dari halaman Docker."));
    }
    if lower.contains("access denied") || lower.contains("password authentication failed") {
        return format!("{message}\n\n{}", tr("The root/user password is missing from the container's environment variables or was changed after container creation.", "Password root/user tidak tersedia di variabel environment container, atau sudah diganti setelah container dibuat."));
    }
    message.to_owned()
}

struct Grid {
    columns: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
}

/// Whether a value was cut to [`CELL_MAX`] on the way in.
pub fn is_clipped(value: &str) -> bool { value.len() >= CELL_MAX && value.ends_with('…') }

fn clip(mut value: String) -> String {
    if value.len() > CELL_MAX {
        let mut cut = CELL_MAX;
        while !value.is_char_boundary(cut) { cut -= 1; }
        value.truncate(cut);
        value.push('…');
    }
    value
}

/// `mysql --batch`: tab-separated with a header line; `\t`, `\n`, `\\`, `\0`
/// escaped; SQL NULL printed as `NULL`. An empty result prints nothing.
fn parse_mysql_batch(text: &str) -> Grid {
    let unescape = |field: &str| -> String {
        let mut out = String::with_capacity(field.len());
        let mut chars = field.chars();
        while let Some(c) = chars.next() {
            if c != '\\' { out.push(c); continue; }
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('0') => out.push('\0'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        out
    };
    let mut lines = text.lines();
    let columns: Vec<String> = lines.next().map(|line| line.split('\t').map(unescape).collect()).unwrap_or_default();
    let rows = lines.map(|line| line.split('\t').map(|field| if field == "NULL" { None } else { Some(clip(unescape(field))) }).collect()).collect();
    Grid { columns, rows }
}

/// `psql --csv`: RFC 4180 with a header line. An unquoted empty field is
/// SQL NULL; an empty string is written as `""`.
fn parse_csv(text: &str) -> Grid {
    let mut records: Vec<Vec<Option<String>>> = Vec::new();
    let mut record: Vec<Option<String>> = Vec::new();
    let mut field = String::new();
    let (mut quoted, mut in_quotes, mut at_start) = (false, false, true);
    let mut chars = text.chars().peekable();
    let push_field = |record: &mut Vec<Option<String>>, field: &mut String, quoted: bool| {
        let value = std::mem::take(field);
        record.push(if value.is_empty() && !quoted { None } else { Some(clip(value)) });
    };
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') { chars.next(); field.push('"'); } else { in_quotes = false; }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if at_start => { in_quotes = true; quoted = true; at_start = false; }
            ',' => { push_field(&mut record, &mut field, quoted); quoted = false; at_start = true; }
            '\r' => {}
            '\n' => {
                push_field(&mut record, &mut field, quoted);
                records.push(std::mem::take(&mut record));
                quoted = false;
                at_start = true;
            }
            c => { field.push(c); at_start = false; }
        }
    }
    if !field.is_empty() || !record.is_empty() || quoted {
        push_field(&mut record, &mut field, quoted);
        records.push(record);
    }
    let mut records = records.into_iter();
    let columns = records.next().map(|header| header.into_iter().map(Option::unwrap_or_default).collect()).unwrap_or_default();
    Grid { columns, rows: records.collect() }
}

/// Database Browser state for the active session; reset on disconnect.
#[derive(Default)]
pub struct State {
    pub target: Option<Target>,
    pub databases: Option<Vec<String>>,
    pub tables: HashMap<String, Vec<Table>>,
    pub expanded: HashSet<String>,
    pub selected: Option<(String, Table)>,
    pub offset: usize,
    pub sort: Option<Sort>,
    pub rows: Option<Rows>,
    pub structure: Option<Structure>,
    pub loading: bool,
    /// Queries waiting for the channel, in order. Only the newest page
    /// request is kept, so clicking through tables doesn't pile up queries.
    pub queued: std::collections::VecDeque<Query>,
    pub error: Option<String>,
    /// Bumped when `rows` changes so the page reloads its table view.
    pub revision: u64,
    /// Default database for the SQL tab (the last database clicked).
    pub sql_db: Option<String>,
    pub sql_result: Option<SqlResult>,
    pub sql_error: Option<String>,
    pub sql_running: bool,
    /// Bumped when `sql_result` changes (reloads the SQL result grid).
    pub sql_revision: u64,
    /// The query on the channel is from the SQL tab, so its error belongs
    /// there rather than in the page's notice.
    pub in_flight_sql: bool,
    /// Counts successful writes; an open form closes when it grows.
    pub writes_done: u64,
    /// Outcome of the last write, until dismissed.
    pub notice: Option<String>,
    /// A table to open once a write that creates or renames it succeeded:
    /// database, schema, name.
    pub select_after_write: Option<(String, Option<String>, String)>,
    /// Set by a write until the changed database's table list is back.
    reload: Option<Option<String>>,
}

impl State {
    /// Opens `target`, keeping what was loaded if it's the same container.
    pub fn open(&mut self, target: Target) {
        if self.target.as_ref() != Some(&target) {
            // `loading` carries over: a query for the previous container may
            // still hold the channel, so new requests queue behind it.
            *self = State {
                target: Some(target), revision: self.revision + 1, sql_revision: self.sql_revision + 1,
                loading: self.loading, in_flight_sql: self.in_flight_sql, ..State::default()
            };
        }
    }

    /// Whether the loaded rows are the selected table's current page.
    pub fn rows_current(&self) -> bool {
        match (&self.rows, &self.selected) {
            (Some(rows), Some((db, table))) => rows.db == *db && rows.table.same(table) && rows.offset == self.offset && rows.sort == self.sort,
            _ => false,
        }
    }

    /// The loaded structure, if it is the selected table's.
    pub fn structure_current(&self) -> Option<&Structure> {
        let (db, table) = self.selected.as_ref()?;
        self.structure.as_ref().filter(|structure| structure.db == *db && structure.table.same(table))
    }

    fn close_table(&mut self) {
        self.selected = None;
        self.rows = None;
        self.structure = None;
        self.offset = 0;
        self.sort = None;
        self.revision += 1;
    }

    /// The open page and structure, read again.
    fn open_table_queries(&self) -> Vec<Query> {
        let Some((db, table)) = self.selected.clone() else { return Vec::new(); };
        vec![
            Query::Rows { db: db.clone(), table: table.clone(), offset: self.offset, sort: self.sort.clone() },
            Query::Structure { db, table },
        ]
    }

    /// Applies a reply; returns follow-up queries to send (after a write:
    /// the database list, then the changed tables and the open table).
    pub fn finish(&mut self, result: Result<Reply, String>) -> Vec<Query> {
        self.loading = false;
        let was_sql = std::mem::take(&mut self.in_flight_sql);
        if was_sql { self.sql_running = false; }
        let mut follow_up = Vec::new();
        match result {
            Ok(Reply::Sql { db, write, result }) => {
                if write {
                    self.writes_done += 1;
                    self.notice = match &result { SqlResult::Message(message) => Some(message.clone()), _ => None };
                    // Anything may have changed: read the lists again.
                    self.structure = None;
                    self.reload = Some(db.or_else(|| self.selected.as_ref().map(|(db, _)| db.clone())));
                    follow_up.push(Query::Databases);
                }
                self.sql_result = Some(result);
                self.sql_error = None;
                self.sql_revision += 1;
            }
            Err(error) if was_sql => {
                self.select_after_write = None;
                self.sql_error = Some(error);
                self.sql_result = None;
                self.sql_revision += 1;
            }
            Ok(Reply::Databases(databases)) => {
                self.tables.retain(|db, _| databases.contains(db));
                self.expanded.retain(|db| databases.contains(db));
                if self.sql_db.as_ref().is_some_and(|db| !databases.contains(db)) { self.sql_db = None; }
                if self.selected.as_ref().is_some_and(|(db, _)| !databases.contains(db)) { self.close_table(); }
                match &self.reload {
                    Some(Some(db)) if databases.contains(db) => follow_up.push(Query::Tables(db.clone())),
                    Some(_) => { self.reload = None; follow_up.extend(self.open_table_queries()); }
                    None => {}
                }
                self.databases = Some(databases);
                self.error = None;
            }
            Ok(Reply::Tables { db, tables }) => {
                let reloading = self.reload.as_ref().is_some_and(|changed| changed.as_ref() == Some(&db));
                if reloading {
                    self.reload = None;
                    if self.select_after_write.as_ref().is_some_and(|(wanted, ..)| *wanted == db) {
                        if let Some((_, schema, name)) = self.select_after_write.take() {
                            if let Some(table) = tables.iter().find(|t| t.schema == schema && t.name == name) {
                                self.close_table();
                                self.selected = Some((db.clone(), table.clone()));
                                self.expanded.insert(db.clone());
                                self.sql_db = Some(db.clone());
                            }
                        }
                    } else if let Some((open_db, open)) = self.selected.clone() {
                        // Dropped or renamed by the write.
                        if open_db == db && !tables.iter().any(|t| t.same(&open)) { self.close_table(); }
                    }
                }
                self.tables.insert(db, tables);
                if reloading { follow_up.extend(self.open_table_queries()); }
                self.error = None;
            }
            Ok(Reply::Structure(structure)) => {
                if self.selected.as_ref().is_some_and(|(db, table)| structure.db == *db && structure.table.same(table)) {
                    self.structure = Some(structure);
                    self.error = None;
                }
            }
            Ok(Reply::LastPage { db, table, offset, sort, count }) => {
                if let Some(list) = self.tables.get_mut(&db) {
                    if let Some(t) = list.iter_mut().find(|t| t.same(&table)) {
                        t.estimate = Some(count as u64);
                    }
                }
                self.offset = offset;
                self.sort = sort.clone();
                follow_up.push(Query::Rows { db, table, offset, sort });
            }
            Ok(Reply::Rows(rows)) => {
                // A page for a table the user has since left is dropped.
                let wanted = self.selected.as_ref().is_some_and(|(db, table)| rows.db == *db && rows.table.same(table));
                if wanted && rows.rows.is_empty() && rows.offset > 0 {
                    // Rows were deleted: start again from the first page.
                    self.offset = 0;
                    follow_up.push(Query::Rows { db: rows.db, table: rows.table, offset: 0, sort: rows.sort });
                } else if wanted {
                    self.offset = rows.offset;
                    self.sort = rows.sort.clone();
                    self.rows = Some(rows);
                    self.revision += 1;
                    self.error = None;
                }
            }
            Err(error) => self.error = Some(error),
        }
        follow_up
    }
}
