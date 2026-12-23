//! SQL behind the Database Browser's forms: CREATE/ALTER/DROP and
//! INSERT/UPDATE/DELETE for MariaDB/MySQL and PostgreSQL. Names are always
//! quoted as identifiers and values as literals; column types and default
//! expressions are SQL the user wrote, shown back before it runs.

use crate::docker::DbKind;
use crate::docker_db::{ColumnInfo, IndexInfo, Table, ident, literal, valid_name};
use crate::i18n::tr;

/// A statement, or why the form can't build one yet.
pub type Sql = Result<String, String>;

/// Longest name both engines accept (PostgreSQL cuts at 63 bytes).
const NAME_MAX: usize = 63;

/// Databases the server itself needs; the page never offers to drop them.
pub fn system_database(kind: DbKind, name: &str) -> bool {
    match kind {
        DbKind::MySql => matches!(name, "information_schema" | "performance_schema" | "mysql" | "sys"),
        DbKind::Postgres => name == "postgres",
    }
}

/// `int(11)` and `bigint unsigned` are `int` and `bigint`.
fn base_type(data_type: &str) -> String {
    data_type.split(['(', ' ', '[']).next().unwrap_or_default().to_ascii_lowercase()
}

fn numeric(data_type: &str) -> bool {
    matches!(base_type(data_type).as_str(), "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "decimal" | "numeric" | "float" | "double" | "real")
}

/// Values the text output can't carry faithfully, so forms leave them alone.
pub fn binary(data_type: &str) -> bool {
    matches!(base_type(data_type).as_str(), "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "bytea" | "bit" | "geometry" | "point" | "linestring" | "polygon")
}

/// A cell's value as SQL. Numbers go unquoted: MariaDB/MySQL compares a
/// quoted number with a BIGINT as floating point, which can match the wrong row.
pub fn value_literal(kind: DbKind, data_type: &str, value: &str) -> String {
    let number = !value.is_empty()
        && value.bytes().all(|c| c.is_ascii_digit() || b"+-.eE".contains(&c))
        && value.parse::<f64>().is_ok();
    if numeric(data_type) && number { value.to_owned() } else { literal(kind, value) }
}

fn new_name(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.is_empty() { return Err(tr("Enter a name.", "Isi nama dulu.").into()); }
    if !valid_name(value) || value.len() > NAME_MAX {
        return Err(tr("Names may be at most 63 characters.", "Nama maksimal 63 karakter.").into());
    }
    Ok(value)
}

/// One line of user SQL (a type or a default) without a statement separator
/// outside quotes, so it can't end the statement being built.
fn expression(value: &str) -> Result<&str, String> {
    let value = value.trim();
    let mut quote = None;
    for c in value.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '"' | '`') => quote = Some(c),
            None if c == ';' => return Err(tr("Remove the \";\" from the type or default.", "Hapus tanda \";\" dari tipe atau default.").into()),
            None => {}
        }
    }
    if quote.is_some() { return Err(tr("A quote is not closed.", "Ada tanda kutip yang belum ditutup.").into()); }
    if value.chars().any(char::is_control) { return Err(tr("Type and default must be a single line.", "Tipe dan default harus satu baris.").into()); }
    Ok(value)
}

fn qualified(kind: DbKind, db: &str, schema: Option<&str>, name: &str) -> String {
    match (kind, schema) {
        (DbKind::MySql, _) => format!("{}.{}", ident(kind, db), ident(kind, name)),
        (DbKind::Postgres, Some(schema)) => format!("{}.{}", ident(kind, schema), ident(kind, name)),
        (DbKind::Postgres, None) => ident(kind, name),
    }
}

pub fn table_name(kind: DbKind, db: &str, table: &Table) -> String {
    qualified(kind, db, table.schema.as_deref(), &table.name)
}

fn column_list<'a>(kind: DbKind, columns: impl IntoIterator<Item = &'a String>) -> String {
    columns.into_iter().map(|column| ident(kind, column)).collect::<Vec<_>>().join(", ")
}

pub fn create_database(kind: DbKind, name: &str, charset: &str) -> Sql {
    let name = new_name(name)?;
    let mut sql = format!("CREATE DATABASE {}", ident(kind, name));
    if kind == DbKind::MySql {
        if name.contains(['/', '\\', '.']) { return Err(tr("A database name can't contain / \\ or .", "Nama database tidak boleh memakai / \\ atau .").into()); }
        let charset = charset.trim();
        if !charset.is_empty() {
            if !charset.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err(tr("Invalid character set.", "Character set tidak valid.").into()); }
            sql.push_str(&format!(" CHARACTER SET {charset}"));
        }
    }
    Ok(sql + ";")
}

pub fn drop_database(kind: DbKind, name: &str) -> String {
    format!("DROP DATABASE {};", ident(kind, name))
}

/// A column as typed into a form.
#[derive(Clone, Default)]
pub struct ColumnDraft {
    pub name: String,
    pub data_type: String,
    pub default: String,
    pub not_null: bool,
    pub primary: bool,
    pub auto_increment: bool,
    pub unique: bool,
}

fn column_type(draft: &ColumnDraft) -> Result<&str, String> {
    let data_type = expression(&draft.data_type)?;
    if data_type.is_empty() { return Err(format!("{} {}", tr("Choose a type for column", "Pilih tipe untuk kolom"), draft.name.trim())); }
    Ok(data_type)
}

fn column_definition(kind: DbKind, draft: &ColumnDraft) -> Sql {
    let name = new_name(&draft.name)?;
    let mut sql = format!("{} {}", ident(kind, name), column_type(draft)?);
    if draft.auto_increment && kind == DbKind::Postgres { sql.push_str(" GENERATED BY DEFAULT AS IDENTITY"); }
    if draft.not_null || draft.primary { sql.push_str(" NOT NULL"); }
    let default = expression(&draft.default)?;
    if !default.is_empty() && !draft.auto_increment { sql.push_str(&format!(" DEFAULT {default}")); }
    if draft.auto_increment && kind == DbKind::MySql { sql.push_str(" AUTO_INCREMENT"); }
    if draft.unique && !draft.primary { sql.push_str(" UNIQUE"); }
    Ok(sql)
}

/// Rows left completely empty are ignored.
pub fn create_table(kind: DbKind, db: &str, schema: &str, name: &str, columns: &[ColumnDraft]) -> Sql {
    let name = new_name(name)?;
    let schema = match kind {
        DbKind::MySql => None,
        DbKind::Postgres => Some(if schema.trim().is_empty() { "public" } else { new_name(schema)? }),
    };
    let columns: Vec<&ColumnDraft> = columns.iter().filter(|c| !c.name.trim().is_empty() || !c.data_type.trim().is_empty()).collect();
    if columns.is_empty() { return Err(tr("Add at least one column.", "Tambahkan minimal satu kolom.").into()); }
    let mut seen = std::collections::HashSet::new();
    let mut lines = Vec::new();
    for column in &columns {
        lines.push(column_definition(kind, column)?);
        if !seen.insert(column.name.trim().to_ascii_lowercase()) {
            return Err(format!("{} {}", tr("Duplicate column name:", "Nama kolom dobel:"), column.name.trim()));
        }
    }
    let keys: Vec<String> = columns.iter().filter(|c| c.primary).map(|c| c.name.trim().to_owned()).collect();
    if !keys.is_empty() { lines.push(format!("PRIMARY KEY ({})", column_list(kind, &keys))); }
    Ok(format!("CREATE TABLE {} (\n  {}\n);", qualified(kind, db, schema, name), lines.join(",\n  ")))
}

pub fn create_view(kind: DbKind, db: &str, schema: &str, name: &str, query: &str) -> Sql {
    let name = new_name(name)?;
    let schema = match kind {
        DbKind::MySql => None,
        DbKind::Postgres => Some(if schema.trim().is_empty() { "public" } else { new_name(schema)? }),
    };
    let query = query.trim().trim_end_matches(';').trim_end();
    if !crate::docker_db::is_read_query(query) { return Err(tr("Write the view's SELECT query.", "Tulis query SELECT untuk view.").into()); }
    Ok(format!("CREATE VIEW {} AS\n{query};", qualified(kind, db, schema, name)))
}

pub fn rename_table(kind: DbKind, db: &str, table: &Table, to: &str) -> Sql {
    let to = new_name(to)?;
    if to == table.name { return Err(tr("Enter a different name.", "Isi nama yang berbeda.").into()); }
    let from = table_name(kind, db, table);
    Ok(match kind {
        DbKind::MySql => format!("RENAME TABLE {from} TO {};", qualified(kind, db, None, to)),
        // ALTER TABLE renames views as well.
        DbKind::Postgres => format!("ALTER TABLE {from} RENAME TO {};", ident(kind, to)),
    })
}

pub fn drop_table(kind: DbKind, db: &str, table: &Table) -> String {
    format!("DROP {} {};", if table.view { "VIEW" } else { "TABLE" }, table_name(kind, db, table))
}

pub fn add_column(kind: DbKind, db: &str, table: &Table, draft: &ColumnDraft) -> Sql {
    Ok(format!("ALTER TABLE {} ADD COLUMN {};", table_name(kind, db, table), column_definition(kind, draft)?))
}

/// Only what differs from `old`; empty when nothing does.
pub fn alter_column(kind: DbKind, db: &str, table: &Table, old: &ColumnInfo, draft: &ColumnDraft) -> Sql {
    let name = new_name(&draft.name)?;
    let data_type = column_type(draft)?;
    let default = expression(&draft.default)?;
    let renamed = name != old.name;
    let retyped = !data_type.eq_ignore_ascii_case(&old.data_type);
    let renulled = draft.not_null == old.nullable;
    let redefaulted = default != old.default.as_deref().unwrap_or_default();
    if !(renamed || retyped || renulled || redefaulted) { return Ok(String::new()); }

    let target = table_name(kind, db, table);
    let (from, to) = (ident(kind, &old.name), ident(kind, name));
    if kind == DbKind::MySql {
        if !(retyped || renulled || redefaulted) { return Ok(format!("ALTER TABLE {target} RENAME COLUMN {from} TO {to};")); }
        // CHANGE replaces the whole definition, so what the form doesn't
        // show (collation, auto increment, ON UPDATE, comment) is repeated.
        let mut definition = data_type.to_owned();
        if let Some(collation) = old.collation.as_ref().filter(|_| !retyped) { definition.push_str(&format!(" COLLATE {collation}")); }
        definition.push_str(if draft.not_null { " NOT NULL" } else { " NULL" });
        if !default.is_empty() { definition.push_str(&format!(" DEFAULT {default}")); }
        if let Some(on_update) = &old.on_update { definition.push_str(&format!(" ON UPDATE {on_update}")); }
        if old.auto_increment { definition.push_str(" AUTO_INCREMENT"); }
        if !old.comment.is_empty() { definition.push_str(&format!(" COMMENT {}", literal(kind, &old.comment))); }
        return Ok(format!("ALTER TABLE {target} CHANGE COLUMN {from} {to} {definition};"));
    }
    let mut statements = Vec::new();
    if renamed { statements.push(format!("ALTER TABLE {target} RENAME COLUMN {from} TO {to};")); }
    if retyped { statements.push(format!("ALTER TABLE {target} ALTER COLUMN {to} TYPE {data_type} USING {to}::{data_type};")); }
    if renulled { statements.push(format!("ALTER TABLE {target} ALTER COLUMN {to} {} NOT NULL;", if draft.not_null { "SET" } else { "DROP" })); }
    if redefaulted {
        statements.push(if default.is_empty() {
            format!("ALTER TABLE {target} ALTER COLUMN {to} DROP DEFAULT;")
        } else {
            format!("ALTER TABLE {target} ALTER COLUMN {to} SET DEFAULT {default};")
        });
    }
    Ok(statements.join("\n"))
}

pub fn drop_column(kind: DbKind, db: &str, table: &Table, column: &str) -> String {
    format!("ALTER TABLE {} DROP COLUMN {};", table_name(kind, db, table), ident(kind, column))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IndexKind {
    Plain,
    Unique,
    Primary,
}

pub fn add_index(kind: DbKind, db: &str, table: &Table, name: &str, columns: &[String], index: IndexKind) -> Sql {
    if columns.is_empty() { return Err(tr("Pick at least one column.", "Pilih minimal satu kolom.").into()); }
    let target = table_name(kind, db, table);
    let list = column_list(kind, columns);
    if index == IndexKind::Primary { return Ok(format!("ALTER TABLE {target} ADD PRIMARY KEY ({list});")); }
    let name = ident(kind, new_name(name)?);
    let unique = if index == IndexKind::Unique { "UNIQUE " } else { "" };
    Ok(match kind {
        DbKind::MySql => format!("ALTER TABLE {target} ADD {unique}INDEX {name} ({list});"),
        DbKind::Postgres => format!("CREATE {unique}INDEX {name} ON {target} ({list});"),
    })
}

pub fn drop_index(kind: DbKind, db: &str, table: &Table, index: &IndexInfo) -> String {
    let target = table_name(kind, db, table);
    match (kind, &index.constraint) {
        (DbKind::MySql, _) if index.primary => format!("ALTER TABLE {target} DROP PRIMARY KEY;"),
        (DbKind::MySql, _) => format!("ALTER TABLE {target} DROP INDEX {};", ident(kind, &index.name)),
        (DbKind::Postgres, Some(constraint)) => format!("ALTER TABLE {target} DROP CONSTRAINT {};", ident(kind, constraint)),
        (DbKind::Postgres, None) => format!("DROP INDEX {};", qualified(kind, db, table.schema.as_deref(), &index.name)),
    }
}

/// `ON DELETE` / `ON UPDATE` choices.
pub const FK_ACTIONS: [&str; 4] = ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL"];

#[allow(clippy::too_many_arguments)]
pub fn add_foreign_key(kind: DbKind, db: &str, table: &Table, name: &str, columns: &[String], references: Option<&Table>, referenced_columns: &str, on_delete: &str, on_update: &str) -> Sql {
    let name = new_name(name)?;
    if columns.is_empty() { return Err(tr("Pick at least one column.", "Pilih minimal satu kolom.").into()); }
    let Some(references) = references else { return Err(tr("Choose the referenced table.", "Pilih tabel yang dirujuk.").into()); };
    let referenced: Vec<String> = referenced_columns.split(',').map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
    if referenced.len() != columns.len() {
        return Err(tr("The number of referenced columns must match.", "Jumlah kolom rujukan harus sama.").into());
    }
    Ok(format!(
        "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({})\n  REFERENCES {} ({}) ON DELETE {on_delete} ON UPDATE {on_update};",
        table_name(kind, db, table), ident(kind, name), column_list(kind, columns),
        table_name(kind, db, references), column_list(kind, &referenced),
    ))
}

pub fn drop_foreign_key(kind: DbKind, db: &str, table: &Table, name: &str) -> String {
    let clause = match kind { DbKind::MySql => "FOREIGN KEY", DbKind::Postgres => "CONSTRAINT" };
    format!("ALTER TABLE {} DROP {clause} {};", table_name(kind, db, table), ident(kind, name))
}

/// Columns left at their default are not listed in `values`.
pub fn insert_row(kind: DbKind, db: &str, table: &Table, values: &[(String, String)]) -> String {
    let target = table_name(kind, db, table);
    if values.is_empty() {
        return match kind {
            DbKind::MySql => format!("INSERT INTO {target} () VALUES ();"),
            DbKind::Postgres => format!("INSERT INTO {target} DEFAULT VALUES;"),
        };
    }
    format!(
        "INSERT INTO {target} ({})\nVALUES ({});",
        column_list(kind, values.iter().map(|(column, _)| column)),
        values.iter().map(|(_, value)| value.as_str()).collect::<Vec<_>>().join(", "),
    )
}

/// The one row the key columns name. `keys` holds SQL literals.
fn key_condition(kind: DbKind, keys: &[(String, String)]) -> String {
    let condition = keys.iter().map(|(column, value)| format!("{} = {value}", ident(kind, column))).collect::<Vec<_>>().join(" AND ");
    match kind {
        DbKind::MySql => format!("WHERE {condition}\nLIMIT 1;"),
        DbKind::Postgres => format!("WHERE {condition};"),
    }
}

/// Only the changed columns are written; empty when there are none.
pub fn update_row(kind: DbKind, db: &str, table: &Table, changes: &[(String, String)], keys: &[(String, String)]) -> String {
    if changes.is_empty() || keys.is_empty() { return String::new(); }
    let set = changes.iter().map(|(column, value)| format!("{} = {value}", ident(kind, column))).collect::<Vec<_>>().join(", ");
    format!("UPDATE {}\nSET {set}\n{}", table_name(kind, db, table), key_condition(kind, keys))
}

pub fn delete_row(kind: DbKind, db: &str, table: &Table, keys: &[(String, String)]) -> String {
    format!("DELETE FROM {}\n{}", table_name(kind, db, table), key_condition(kind, keys))
}
