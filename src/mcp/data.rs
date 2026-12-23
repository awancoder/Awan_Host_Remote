//! MCP tools for the Database Browser, Docker images, volumes and usage, and
//! file transfers between the server and this computer.
use std::path::Path;

use super::*;
use crate::docker::{Action, DbKind, TableFormat};
use crate::docker_db::{Query, Reply, Request, Sort, SqlResult, Table, Target};

/// Longest a download or backup may run.
const TRANSFER_SECS: u64 = 900;

pub(super) fn tools(host: &Json) -> Vec<Json> {
    let host = || ("host", host.clone());
    let container = || ("container", prop_str("Database container name (see db_browse action=containers)"));
    let database = || ("database", prop_str("Database name"));
    let local = || ("local_path", prop_str("Absolute path of a new file on this computer; existing files are not overwritten"));
    vec![
        read_tool("docker_resources", "List Docker images and volumes with what uses them, and disk used by images, volumes, and build cache.",
            schema(vec![host()], &["host"])),
        read_tool("docker_stats", "CPU, memory, network, and disk I/O of the running containers.",
            schema(vec![host()], &["host"])),
        read_tool("db_browse", "Browse MariaDB/MySQL or PostgreSQL running in Docker, using the container's own credentials: containers, databases, tables, table structure, or rows (100 per page).",
            schema(vec![
                host(),
                ("action", prop_str("containers, databases, tables, structure, or rows")),
                container(),
                database(),
                ("schema", prop_str("PostgreSQL schema (default public)")),
                ("table", prop_str("Table name (for structure and rows)")),
                ("offset", prop_int("First row, for rows")),
                ("sort_by", prop_str("Column to sort rows by")),
                ("descending", prop_bool("Sort descending")),
            ], &["host", "action"])),
        read_tool("db_query", "Run one reading statement (SELECT, SHOW, EXPLAIN, WITH) in a read-only session. No ';' or backslash inside it.",
            schema(vec![host(), container(), database(), ("sql", prop_str("A single reading statement"))], &["host", "container", "sql"])),
        tool_def("db_execute", "Run SQL that changes data or structure (INSERT, UPDATE, DELETE, CREATE, ALTER, DROP, ...). PostgreSQL runs it in one transaction. Destructive statements cannot be undone; ask the user first.",
            schema(vec![host(), container(), database(), ("sql", prop_str("SQL to run"))], &["host", "container", "sql"])),
        tool_def("db_backup", "Save a database dump to this computer: every database of the container, or one table as SQL or CSV.",
            schema(vec![
                host(), container(), local(), database(),
                ("schema", prop_str("PostgreSQL schema (default public)")),
                ("table", prop_str("Only this table (needs database)")),
                ("format", prop_str("sql (default) or csv, for one table")),
            ], &["host", "container", "local_path"])),
        tool_def("download_file", "Copy a server file, or a folder as .tar.gz, to this computer.",
            schema(vec![host(), ("path", prop_str("Absolute Linux path")), local(), ("folder", prop_bool("The path is a folder"))], &["host", "path", "local_path"])),
        tool_def("upload_file", "Copy a file from this computer to the server (up to 25 MiB). An existing server file is not overwritten.",
            schema(vec![host(), ("local_path", prop_str("Absolute path of the file on this computer")), ("path", prop_str("Absolute Linux destination path"))], &["host", "local_path", "path"])),
    ]
}

async fn containers(pool: &mut SshPool, args: &Json) -> Result<Vec<crate::docker::Container>> {
    let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
    let containers = timeout(Duration::from_secs(30), crate::docker::list(&mut channel)).await.context("Docker list timed out")??;
    let _ = channel.close().await;
    Ok(containers)
}

/// The container named by `container`, checked to hold a supported database.
async fn database_target(pool: &mut SshPool, args: &Json) -> Result<Target> {
    let name = req_str(args, "container")?;
    let found = containers(pool, args).await?.into_iter().find(|container| container.name == name)
        .with_context(|| format!("Container '{name}' not found"))?;
    let kind = found.db_kind().with_context(|| format!("'{name}' is not a MariaDB, MySQL, or PostgreSQL container"))?;
    Ok(Target { container: found.name, kind })
}

async fn query(pool: &mut SshPool, args: &Json, target: Target, query: Query) -> Result<Reply> {
    let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
    let reply = timeout(Duration::from_secs(120), crate::docker_db::execute(&mut channel, Request { target, query }))
        .await
        .context("The query is still running after 120 s; it may continue on the server")??;
    let _ = channel.close().await;
    Ok(reply)
}

/// PostgreSQL tables live in a schema; MariaDB and MySQL have none.
fn schema_of(kind: DbKind, args: &Json) -> Option<String> {
    (kind == DbKind::Postgres).then(|| opt_str(args, "schema").unwrap_or("public").to_owned())
}

/// `db_query` takes one statement that only reads, so a client can allow it
/// without also allowing `db_execute`. The server session is read-only; refusing
/// a second statement and client commands keeps it that way.
fn check_read_only(kind: DbKind, sql: &str) -> Result<()> {
    let body = sql.trim().trim_end_matches(';').trim_end();
    let lower = body.to_ascii_lowercase();
    let client_command = kind == DbKind::MySql && lower.lines().any(|line| {
        matches!(line.split_whitespace().next(), Some("connect" | "delimiter" | "system" | "source" | "tee" | "pager"))
    });
    // MariaDB and MySQL run what is inside these comments.
    let executable_comment = kind == DbKind::MySql && (lower.contains("/*!") || lower.contains("/*m!"));
    if !crate::docker_db::is_read_query(body) || body.contains(';') || body.contains('\\') || client_command
        || executable_comment || lower.contains("outfile") || lower.contains("dumpfile")
    {
        bail!("db_query takes a single SELECT, SHOW, EXPLAIN, or WITH statement without ';' or backslashes. Use db_execute for anything else.");
    }
    Ok(())
}

fn strings(values: &[String]) -> Json {
    Json::Array(values.iter().map(|value| Json::str(value)).collect())
}

fn grid_rows(rows: &[Vec<Option<String>>]) -> Json {
    Json::Array(rows.iter().map(|row| {
        Json::Array(row.iter().map(|cell| cell.as_ref().map_or(Json::Null, |value| Json::str(value))).collect())
    }).collect())
}

fn table_json(table: &Table) -> Vec<(&'static str, Json)> {
    vec![("schema", table.schema.as_ref().map_or(Json::Null, |schema| Json::str(schema))), ("name", Json::str(&table.name))]
}

fn reply_json(reply: Reply) -> Result<Json> {
    Ok(match reply {
        Reply::Databases(databases) => Json::obj(vec![("databases", strings(&databases))]),
        Reply::Tables { db, tables } => Json::obj(vec![
            ("database", Json::String(db)),
            ("tables", Json::Array(tables.iter().map(|table| {
                let mut entry = table_json(table);
                entry.push(("view", Json::Bool(table.view)));
                entry.push(("estimated_rows", table.estimate.map_or(Json::Null, number)));
                Json::obj(entry)
            }).collect())),
        ]),
        Reply::Structure(structure) => {
            let columns = structure.columns.iter().map(|column| Json::obj(vec![
                ("name", Json::str(&column.name)),
                ("type", Json::str(&column.data_type)),
                ("nullable", Json::Bool(column.nullable)),
                ("default", column.default.as_ref().map_or(Json::Null, |value| Json::str(value))),
                ("auto_increment", Json::Bool(column.auto_increment)),
                ("generated", Json::Bool(column.generated)),
                ("comment", Json::str(&column.comment)),
            ])).collect();
            let indexes = structure.indexes.iter().map(|index| Json::obj(vec![
                ("name", Json::str(&index.name)),
                ("columns", strings(&index.columns)),
                ("unique", Json::Bool(index.unique)),
                ("primary", Json::Bool(index.primary)),
            ])).collect();
            let foreign_keys = structure.foreign_keys.iter().map(|key| Json::obj(vec![
                ("name", Json::str(&key.name)),
                ("columns", strings(&key.columns)),
                ("references", Json::obj(table_json(&key.references))),
                ("referenced_columns", strings(&key.referenced_columns)),
                ("on_delete", Json::str(&key.on_delete)),
                ("on_update", Json::str(&key.on_update)),
            ])).collect();
            Json::obj(vec![
                ("database", Json::str(&structure.db)),
                ("table", Json::obj(table_json(&structure.table))),
                ("columns", Json::Array(columns)),
                ("indexes", Json::Array(indexes)),
                ("foreign_keys", Json::Array(foreign_keys)),
            ])
        }
        Reply::Rows(rows) => Json::obj(vec![
            ("columns", strings(&rows.columns)),
            ("rows", grid_rows(&rows.rows)),
            ("offset", number(rows.offset as u64)),
            ("has_more", Json::Bool(rows.more)),
        ]),
        Reply::Sql { result: SqlResult::Grid { columns, rows, truncated }, .. } => Json::obj(vec![
            ("columns", strings(&columns)),
            ("rows", grid_rows(&rows)),
            ("truncated", Json::Bool(truncated)),
        ]),
        Reply::Sql { result: SqlResult::Message(message), .. } => Json::obj(vec![("result", Json::String(message))]),
        Reply::LastPage { .. } => bail!("Unexpected database reply"),
    })
}

/// Streams a command's output into a new file here. Nothing is left under the
/// name unless the command succeeds.
async fn save_output(pool: &mut SshPool, args: &Json, command: String, folder: bool) -> Result<Json> {
    let local = Path::new(req_str(args, "local_path")?);
    if !local.is_absolute() { bail!("'local_path' must be an absolute path"); }
    if local.exists() { bail!("{} already exists; choose a new file name", local.display()); }
    let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
    let partial = crate::ssh::partial_path(local);
    let result = match timeout(Duration::from_secs(TRANSFER_SECS), stream(&mut channel, command, folder, &partial)).await {
        Ok(result) => result,
        Err(_) => Err(anyhow::anyhow!("The transfer did not finish within {TRANSFER_SECS} s")),
    };
    let _ = channel.close().await;
    let saved = result.and_then(|saved| {
        std::fs::rename(&partial, local).with_context(|| format!("Unable to save {}", local.display()))?;
        Ok(saved)
    });
    if saved.is_err() { let _ = std::fs::remove_file(&partial); }
    let (bytes, warning) = saved?;
    Ok(Json::obj(vec![
        ("saved_to", Json::String(local.display().to_string())),
        ("bytes", number(bytes)),
        ("warning", warning.map_or(Json::Null, Json::String)),
    ]))
}

async fn stream(channel: &mut russh::Channel<client::Msg>, command: String, folder: bool, partial: &Path) -> Result<(u64, Option<String>)> {
    let file = std::fs::File::create(partial).with_context(|| format!("Unable to create {}", partial.display()))?;
    let mut writer = std::io::BufWriter::new(file);
    timeout(Duration::from_secs(10), channel.exec(true, command)).await.context("Starting the transfer timed out")??;
    let _ = channel.eof().await;
    let mut bytes = 0u64;
    let mut errors = Vec::new();
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                writer.write_all(&data).with_context(|| format!("Failed to write {}", partial.display()))?;
                bytes += data.len() as u64;
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let room = 4096usize.saturating_sub(errors.len());
                errors.extend_from_slice(&data[..data.len().min(room)]);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    writer.flush().context("Failed to save the file")?;
    let message = String::from_utf8_lossy(&errors).trim().to_string();
    match status {
        Some(0) => Ok((bytes, None)),
        // GNU tar's "the archive is complete but a file changed meanwhile".
        Some(1) if folder && (message.contains("file changed as we read it") || message.contains("removed before we read it")) => Ok((bytes, Some(message))),
        Some(code) => bail!("The command failed (exit code {code}): {message}"),
        None => bail!("The connection closed before the transfer finished"),
    }
}

pub(super) async fn call(pool: &mut SshPool, name: &str, args: &Json) -> Result<Option<Json>> {
    let reply = match name {
        "docker_resources" => {
            let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
            let resources = timeout(Duration::from_secs(60), crate::docker::resources(&mut channel)).await.context("Docker read timed out")??;
            let _ = channel.close().await;
            let images = resources.images.iter().map(|image| Json::obj(vec![
                ("reference", Json::String(image.reference())),
                ("id", Json::str(image.short_id())),
                ("created", Json::str(&image.created)),
                ("size", Json::str(&image.size)),
                ("used_by", strings(&image.used_by)),
            ])).collect();
            let volumes = resources.volumes.iter().map(|volume| Json::obj(vec![
                ("name", Json::str(&volume.name)),
                ("driver", Json::str(&volume.driver)),
                ("project", Json::str(&volume.project)),
                ("used_by", strings(&volume.used_by)),
            ])).collect();
            let disk = |usage: &Option<crate::docker::DiskUsage>| usage.as_ref().map_or(Json::Null, |usage| Json::obj(vec![
                ("size", Json::str(&usage.size)),
                ("reclaimable", Json::str(&usage.reclaimable)),
            ]));
            Json::obj(vec![
                ("images", Json::Array(images)),
                ("volumes", Json::Array(volumes)),
                ("disk", Json::obj(vec![
                    ("images", disk(&resources.image_disk)),
                    ("volumes", disk(&resources.volume_disk)),
                    ("build_cache", disk(&resources.build_cache_disk)),
                ])),
            ])
        }
        "docker_stats" => {
            let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
            let stats = timeout(Duration::from_secs(60), crate::docker::stats(&mut channel)).await.context("Docker stats timed out")??;
            let _ = channel.close().await;
            let mut usage: Vec<_> = stats.usage.into_iter().collect();
            usage.sort_by(|a, b| a.0.cmp(&b.0));
            Json::obj(vec![
                ("host_cores", number(stats.cores.into())),
                ("containers", Json::Array(usage.into_iter().map(|(name, usage)| Json::obj(vec![
                    ("name", Json::String(name)),
                    ("cpu_percent_of_one_core", Json::Number(usage.cpu.into())),
                    ("memory", Json::String(usage.mem_text)),
                    ("memory_percent", Json::Number(usage.mem_percent.into())),
                    ("network_io", Json::String(usage.net)),
                    ("block_io", Json::String(usage.block)),
                ])).collect())),
            ])
        }
        "db_browse" => {
            let action = req_str(args, "action")?;
            if action == "containers" {
                let found = containers(pool, args).await?.into_iter().filter_map(|container| {
                    let engine = match container.db_kind()? { DbKind::MySql => "mariadb/mysql", DbKind::Postgres => "postgresql" };
                    Some(Json::obj(vec![
                        ("name", Json::str(&container.name)),
                        ("engine", Json::str(engine)),
                        ("image", Json::str(&container.image)),
                        ("state", Json::str(&container.state)),
                    ]))
                }).collect();
                return Ok(Some(Json::obj(vec![("containers", Json::Array(found))])));
            }
            let target = database_target(pool, args).await?;
            let db = || req_str(args, "database").map(str::to_owned);
            let table = || -> Result<Table> {
                Ok(Table { schema: schema_of(target.kind, args), name: req_str(args, "table")?.to_owned(), view: false, estimate: None })
            };
            let request = match action {
                "databases" => Query::Databases,
                "tables" => Query::Tables(db()?),
                "structure" => Query::Structure { db: db()?, table: table()? },
                "rows" => Query::Rows {
                    db: db()?,
                    table: table()?,
                    offset: args.get("offset").and_then(Json::as_u64).unwrap_or(0).try_into().context("'offset' is too large")?,
                    sort: opt_str(args, "sort_by").map(|column| Sort { column: column.to_owned(), desc: flag(args, "descending") }),
                },
                other => bail!("Unknown db_browse action: {other}"),
            };
            reply_json(query(pool, args, target, request).await?)?
        }
        "db_query" | "db_execute" => {
            let sql = req_str(args, "sql")?.to_owned();
            let target = database_target(pool, args).await?;
            let write = name == "db_execute";
            if !write { check_read_only(target.kind, &sql)?; }
            let db = opt_str(args, "database").map(str::to_owned);
            reply_json(query(pool, args, target, Query::Sql { db, sql, write }).await?)?
        }
        "db_backup" => {
            let target = database_target(pool, args).await?;
            let action = match opt_str(args, "table") {
                Some(table) => Action::BackupTable {
                    container: target.container,
                    kind: target.kind,
                    db: req_str(args, "database")?.to_owned(),
                    schema: schema_of(target.kind, args),
                    table: table.to_owned(),
                    format: match opt_str(args, "format").unwrap_or("sql") {
                        "sql" => TableFormat::Sql,
                        "csv" => TableFormat::Csv,
                        other => bail!("Unknown format: {other}"),
                    },
                },
                None => Action::Backup { container: target.container, kind: target.kind },
            };
            save_output(pool, args, action.command()?, false).await?
        }
        "download_file" => {
            let folder = flag(args, "folder");
            let command = crate::ssh::download_command(req_str(args, "path")?, folder)?;
            save_output(pool, args, command, folder).await?
        }
        "upload_file" => {
            let local = Path::new(req_str(args, "local_path")?);
            if !local.is_absolute() { bail!("'local_path' must be an absolute path"); }
            let size = std::fs::metadata(local).with_context(|| format!("Unable to read {}", local.display()))?;
            if !size.is_file() || size.len() > crate::remote_fs::UPLOAD_MAX_BYTES as u64 {
                bail!("Only a file up to {} MiB can be uploaded", crate::remote_fs::UPLOAD_MAX_BYTES / 1024 / 1024);
            }
            let data = std::fs::read(local).with_context(|| format!("Unable to read {}", local.display()))?;
            let bytes = data.len() as u64;
            let path = req_str(args, "path")?.to_owned();
            let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
            timeout(Duration::from_secs(300), crate::remote_fs::execute(&mut channel, crate::remote_fs::Request::Upload { path: path.clone(), data }))
                .await
                .context("Upload timed out")??;
            let _ = channel.close().await;
            Json::obj(vec![("uploaded_to", Json::String(path)), ("bytes", number(bytes))])
        }
        _ => return Ok(None),
    };
    Ok(Some(reply))
}
