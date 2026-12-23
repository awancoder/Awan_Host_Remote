//! Docker on the server for the Docker page: the container list (grouped by
//! Compose project via the labels Compose sets on every container) and the
//! actions the page runs, each a fixed command built from validated values.
use anyhow::{Context, Result, bail};
use russh::{Channel, ChannelMsg, client};

#[derive(Clone)]
pub struct Container {
    pub name: String,
    pub image: String,
    /// running, exited, restarting, paused, created, dead.
    pub state: String,
    /// Human text from Docker, e.g. "Up 3 hours", "Exited (0) 2 days ago".
    pub status: String,
    pub ports: String,
    /// Empty when the container was not started by Compose.
    pub project: String,
    pub service: String,
    pub working_dir: String,
    /// Absolute compose file paths, as Compose recorded them.
    pub config_files: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DbKind { MySql, Postgres }

/// Who can reach a container port.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PortScope {
    /// Published on all interfaces (or a specific non-loopback address).
    Public,
    /// Published on loopback only: reachable from the server itself.
    Local,
    /// Exposed but not published: only other containers can reach it.
    Internal,
}

/// One entry of `docker ps`'s Ports column, with the IPv4/IPv6 duplicates
/// Docker prints for each published port merged into one.
#[derive(Clone, PartialEq, Eq)]
pub struct PortMapping {
    pub scope: PortScope,
    /// Bind address when it is neither a wildcard nor loopback.
    pub address: Option<String>,
    /// Host port (or range); `None` for an internal port.
    pub host: Option<String>,
    pub container: String,
    pub protocol: String,
}

/// A common service name for a container port, to label it for humans.
pub fn port_service(port: &str) -> Option<&'static str> {
    Some(match port.parse::<u16>().ok()? {
        21 => "FTP", 22 => "SSH", 25 => "SMTP", 53 => "DNS", 80 => "HTTP", 110 => "POP3",
        143 => "IMAP", 443 => "HTTPS", 465 => "SMTPS", 587 => "Submission", 993 => "IMAPS",
        995 => "POP3S", 1433 => "SQL Server", 3000 => "Web", 3306 => "MySQL", 4190 => "Sieve",
        5432 => "PostgreSQL", 5672 => "AMQP", 6379 => "Redis", 8080 => "HTTP alt",
        8443 => "HTTPS alt", 9000 => "Web", 9200 => "Elasticsearch", 11211 => "Memcached",
        27017 => "MongoDB",
        _ => return None,
    })
}

impl Container {
    pub fn running(&self) -> bool { self.state == "running" }

    /// Parses the Ports column, e.g. `0.0.0.0:25->25/tcp, [::]:25->25/tcp,
    /// 127.0.0.1:5432->5432/tcp, 3000/tcp`. Unrecognized entries are kept
    /// as internal ports with their raw text, so nothing silently vanishes.
    pub fn port_mappings(&self) -> Vec<PortMapping> {
        let mut mappings: Vec<PortMapping> = Vec::new();
        for entry in self.ports.split(',').map(str::trim).filter(|entry| !entry.is_empty()) {
            let (published, target) = match entry.split_once("->") {
                Some((published, target)) => (Some(published), target),
                None => (None, entry),
            };
            let (container, protocol) = target.split_once('/').unwrap_or((target, "tcp"));
            let (scope, address, host) = match published.and_then(|published| published.rsplit_once(':')) {
                Some((bind, host)) => {
                    let bind = bind.trim_start_matches('[').trim_end_matches(']');
                    match bind {
                        "" | "0.0.0.0" | "::" => (PortScope::Public, None, Some(host.to_owned())),
                        "127.0.0.1" | "::1" | "localhost" => (PortScope::Local, None, Some(host.to_owned())),
                        other => (PortScope::Public, Some(other.to_owned()), Some(host.to_owned())),
                    }
                }
                None => (PortScope::Internal, None, None),
            };
            let mapping = PortMapping { scope, address, host, container: container.to_owned(), protocol: protocol.to_owned() };
            if !mappings.contains(&mapping) { mappings.push(mapping); }
        }
        mappings
    }

    pub fn db_kind(&self) -> Option<DbKind> {
        let image = self.image.to_ascii_lowercase();
        if image.contains("mariadb") || image.contains("mysql") { Some(DbKind::MySql) }
        else if image.contains("postgres") { Some(DbKind::Postgres) }
        else { None }
    }

    /// A Stalwart mail server, which gets the guided Stalwart Setup page.
    pub fn is_stalwart(&self) -> bool {
        self.image.to_ascii_lowercase().contains("stalwart")
    }

    /// A safe, zero-downtime config reload for well-known proxies.
    pub fn reload_command(&self) -> Option<&'static str> {
        let image = self.image.to_ascii_lowercase();
        if image.contains("caddy") { Some("caddy reload --config /etc/caddy/Caddyfile") }
        else if image.contains("nginx") { Some("nginx -t && nginx -s reload") }
        else { None }
    }

    pub fn project(&self) -> Option<Project> {
        if self.project.is_empty() || self.working_dir.is_empty() { return None; }
        Some(Project { name: self.project.clone(), working_dir: self.working_dir.clone(), config_files: self.config_files.clone() })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub working_dir: String,
    pub config_files: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TableFormat {
    Sql,
    Csv,
}

#[derive(Clone)]
pub enum Action {
    Logs(String),
    Restart(String),
    Stop(String),
    Start(String),
    Exec { container: String, command: String },
    /// Full dump streamed to a file on this computer (nothing is written on
    /// the server); see [`Action::is_download`].
    Backup { container: String, kind: DbKind },
    /// Single table dump as SQL or CSV, streamed to a file on this computer.
    BackupTable {
        container: String,
        kind: DbKind,
        db: String,
        schema: Option<String>,
        table: String,
        format: TableFormat,
    },
    ComposeUp { project: Project, service: Option<String> },
    ComposeDown(Project),
    /// `docker network create <name>`, e.g. a shared `edge` network that a
    /// reverse proxy and several Compose projects join as `external: true`.
    NetworkCreate(String),
    /// `docker pull <reference>`: a new image, or a newer build of a tag.
    ImagePull(String),
    /// `docker image rm <repo:tag | id>`. Removing one of several tags only
    /// untags it; an image a container uses is refused by Docker.
    ImageRemove(String),
    /// Untagged images only, or (`all`) every image no container uses.
    ImagePrune { all: bool },
    /// `docker rm <container>`. Permanently deletes a stopped container.
    ContainerRemove(String),
    VolumeCreate(String),
    VolumeRemove(String),
    /// Volumes no container uses (Docker 23+: anonymous volumes only).
    VolumePrune,
    /// Every build cache entry no running build uses; images, containers, and
    /// volumes are untouched.
    BuildCachePrune,
}

fn quote(value: &str) -> String { format!("'{}'", value.replace('\'', "'\"'\"'")) }

/// Docker container / Compose project and service names.
pub(crate) fn valid_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

/// An image reference (`nginx`, `ghcr.io/org/app:1.2`, `app@sha256:…`) or
/// image ID (`sha256:…`).
pub(crate) fn valid_image(value: &str) -> bool {
    !value.is_empty() && value.len() <= 255 && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-/:@".contains(&c))
}

pub(crate) fn valid_table_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-$".contains(&c))
}

fn valid_path(value: &str) -> bool {
    value.starts_with('/') && value.len() <= 4096 && !value.chars().any(char::is_control)
}

impl Action {
    pub fn title(&self) -> String {
        match self {
            Self::Logs(name) => format!("docker logs -f {name}"),
            Self::Restart(name) => format!("docker restart {name}"),
            Self::Stop(name) => format!("docker stop {name}"),
            Self::Start(name) => format!("docker start {name}"),
            Self::Exec { container, command } => format!("docker exec {container}: {command}"),
            Self::Backup { container, .. } => format!("backup {container}"),
            Self::BackupTable { db, table, format, .. } => format!(
                "backup {db}.{table} ({})",
                match format { TableFormat::Sql => "sql", TableFormat::Csv => "csv" }
            ),
            Self::ComposeUp { project, service: Some(service) } => format!("{}: up -d --build {service}", project.name),
            Self::ComposeUp { project, service: None } => format!("{}: up -d --build", project.name),
            Self::ComposeDown(project) => format!("{}: down", project.name),
            Self::NetworkCreate(name) => format!("docker network create {name}"),
            Self::ImagePull(image) => format!("docker pull {image}"),
            Self::ImageRemove(image) => format!("docker image rm {image}"),
            Self::ImagePrune { all: false } => "docker image prune -f".into(),
            Self::ImagePrune { all: true } => "docker image prune -a -f".into(),
            Self::ContainerRemove(name) => format!("docker rm {name}"),
            Self::VolumeCreate(name) => format!("docker volume create {name}"),
            Self::VolumeRemove(name) => format!("docker volume rm {name}"),
            Self::VolumePrune => "docker volume prune -f".into(),
            Self::BuildCachePrune => "docker builder prune -a -f".into(),
        }
    }

    /// The command's stdout is the result itself (a dump), saved to a local
    /// file; stderr alone goes to the output panel.
    pub fn is_download(&self) -> bool { matches!(self, Self::Backup { .. } | Self::BackupTable { .. }) }

    /// Whether this action can interrupt a running service, so the page
    /// asks before running it.
    pub fn disruptive(&self) -> bool {
        matches!(self, Self::Restart(_) | Self::Stop(_) | Self::ComposeUp { .. } | Self::ComposeDown(_)
            | Self::ImageRemove(_) | Self::ImagePrune { .. } | Self::ContainerRemove(_) | Self::VolumeRemove(_) | Self::VolumePrune
            | Self::BuildCachePrune)
    }

    /// The shell command, built only from validated values; run on its own
    /// exec channel (no PTY) with output streamed back to the page.
    pub fn command(&self) -> Result<String> {
        use crate::i18n::tr;
        let script = match self {
            Self::Logs(name) | Self::Restart(name) | Self::Stop(name) | Self::Start(name) => {
                if !valid_name(name) { bail!("{}", tr("Invalid container name", "Nama container tidak valid")); }
                let verb = match self { Self::Logs(_) => "logs --tail 300 --follow", Self::Restart(_) => "restart", Self::Stop(_) => "stop", _ => "start" };
                format!("docker {verb} {}", quote(name))
            }
            Self::Exec { container, command } => {
                if !valid_name(container) { bail!("{}", tr("Invalid container name", "Nama container tidak valid")); }
                if command.trim().is_empty() || command.len() > 4096 || command.chars().any(char::is_control) { bail!("{}", tr("Invalid command", "Perintah tidak valid")); }
                format!("docker exec {} sh -c {}", quote(container), quote(command))
            }
            Self::Backup { container, kind } => {
                if !valid_name(container) { bail!("{}", tr("Invalid container name", "Nama container tidak valid")); }
                let dump = match kind {
                    DbKind::MySql => r#"pw="${MARIADB_ROOT_PASSWORD:-${MYSQL_ROOT_PASSWORD:-}}"; f="${MARIADB_ROOT_PASSWORD_FILE:-${MYSQL_ROOT_PASSWORD_FILE:-}}"; if [ -z "$pw" ] && [ -n "$f" ]; then pw=$(cat "$f"); fi; if command -v mariadb-dump >/dev/null 2>&1; then d=mariadb-dump; else d=mysqldump; fi; MYSQL_PWD="$pw" exec "$d" -uroot --all-databases --single-transaction --routines --events"#,
                    DbKind::Postgres => r#"exec pg_dumpall -U "${POSTGRES_USER:-postgres}""#,
                };
                return Ok(docker_shell(&format!("docker exec {} sh -c {}", quote(container), quote(dump))));
            }
            Self::BackupTable { container, kind, db, schema, table, format } => {
                if !valid_name(container) { bail!("{}", tr("Invalid container name", "Nama container tidak valid")); }
                if !valid_table_name(db) || !valid_table_name(table) { bail!("{}", tr("Invalid database or table name", "Nama database atau tabel tidak valid")); }
                let dump = match (kind, format) {
                    (DbKind::MySql, TableFormat::Sql) => {
                        format!(
                            r#"pw="${{MARIADB_ROOT_PASSWORD:-${{MYSQL_ROOT_PASSWORD:-}}}}"; f="${{MARIADB_ROOT_PASSWORD_FILE:-${{MYSQL_ROOT_PASSWORD_FILE:-}}}}"; if [ -z "$pw" ] && [ -n "$f" ]; then pw=$(cat "$f"); fi; if command -v mariadb-dump >/dev/null 2>&1; then d=mariadb-dump; else d=mysqldump; fi; MYSQL_PWD="$pw" exec "$d" -uroot --single-transaction --quick {} {}"#,
                            quote(db), quote(table)
                        )
                    }
                    (DbKind::MySql, TableFormat::Csv) => {
                        format!(
                            r#"u=root; pw="${{MARIADB_ROOT_PASSWORD:-${{MYSQL_ROOT_PASSWORD:-}}}}"; f="${{MARIADB_ROOT_PASSWORD_FILE:-${{MYSQL_ROOT_PASSWORD_FILE:-}}}}"; if [ -z "$pw" ] && [ -n "$f" ]; then pw=$(cat "$f"); fi; if [ -z "$pw" ] && [ -n "${{MARIADB_USER:-${{MYSQL_USER:-}}}}" ]; then u="${{MARIADB_USER:-$MYSQL_USER}}"; pw="${{MARIADB_PASSWORD:-${{MYSQL_PASSWORD:-}}}}"; fi; if command -v mariadb >/dev/null 2>&1; then c=mariadb; else c=mysql; fi; MYSQL_PWD="$pw" "$c" -u"$u" --batch --raw -e "SELECT * FROM \`{}\`.\`{}\`" | if command -v python3 >/dev/null 2>&1; then python3 -c 'import sys, csv; [csv.writer(sys.stdout).writerow(r) for r in csv.reader(sys.stdin, delimiter="\t")]'; else cat; fi"#,
                            db.replace('`', "``"), table.replace('`', "``")
                        )
                    }
                    (DbKind::Postgres, TableFormat::Sql) => {
                        let target = match schema {
                            Some(s) if s != "public" => format!("{s}.{table}"),
                            _ => table.clone(),
                        };
                        format!(
                            r#"exec pg_dump -U "${{POSTGRES_USER:-postgres}}" -d {} -t {}"#,
                            quote(db), quote(&target)
                        )
                    }
                    (DbKind::Postgres, TableFormat::Csv) => {
                        let target = match schema {
                            Some(s) if s != "public" => format!("\\\"{}\\\".\\\"{}\\\"", s.replace('"', "\"\""), table.replace('"', "\"\"")),
                            _ => format!("\\\"{}\\\"", table.replace('"', "\"\"")),
                        };
                        format!(
                            r#"exec psql -X -q -v ON_ERROR_STOP=1 -U "${{POSTGRES_USER:-postgres}}" -d {} -c "\copy (SELECT * FROM {target}) TO STDOUT WITH CSV HEADER""#,
                            quote(db)
                        )
                    }
                };
                return Ok(docker_shell(&format!("docker exec {} sh -c {}", quote(container), quote(&dump))));
            }
            Self::ComposeUp { project, service } => {
                let base = compose_base(project)?;
                match service {
                    Some(service) if valid_name(service) => format!("{base} up -d --build {}", quote(service)),
                    Some(_) => bail!("{}", tr("Invalid service name", "Nama service tidak valid")),
                    None => format!("{base} up -d --build"),
                }
            }
            Self::ComposeDown(project) => format!("{} down", compose_base(project)?),
            Self::NetworkCreate(name) => {
                if !valid_name(name) { bail!("{}", tr("Network name may only contain letters, numbers, dots, underscores, and hyphens.", "Nama network hanya boleh huruf, angka, titik, garis bawah, dan tanda hubung.")); }
                let m_exists = tr("already exists.", "sudah ada.");
                format!(
                    "if docker network inspect {name} >/dev/null 2>&1; then printf '[Awan] Network %s {m_exists}\\n' {name}; \
                     else docker network create {name}; fi",
                    name = quote(name),
                )
            }
            Self::ImagePull(image) | Self::ImageRemove(image) => {
                if !valid_image(image) { bail!("{}", tr("Invalid image name", "Nama image tidak valid")); }
                let verb = if matches!(self, Self::ImagePull(_)) { "pull" } else { "image rm" };
                format!("docker {verb} {}", quote(image))
            }
            Self::ImagePrune { all } => format!("docker image prune -f{}", if *all { " -a" } else { "" }),
            Self::ContainerRemove(name) => {
                if !valid_name(name) { bail!("{}", tr("Invalid container name", "Nama container tidak valid")); }
                format!("docker rm {}", quote(name))
            }
            Self::VolumeCreate(name) | Self::VolumeRemove(name) => {
                if !valid_name(name) { bail!("{}", tr("Volume name may only contain letters, numbers, dots, underscores, and hyphens.", "Nama volume hanya boleh huruf, angka, titik, garis bawah, dan tanda hubung.")); }
                let verb = if matches!(self, Self::VolumeCreate(_)) { "create" } else { "rm" };
                format!("docker volume {verb} {}", quote(name))
            }
            Self::VolumePrune => "docker volume prune -f".into(),
            Self::BuildCachePrune => "docker builder prune -a -f".into(),
        };
        Ok(docker_shell(&format!("exec 2>&1; {script}")))
    }
}

/// Wraps a script for an exec channel. An account added to the `docker`
/// group after this SSH login does not have that group in this session yet;
/// `sg docker` applies it to this one command, so no reconnect is needed.
pub(crate) fn docker_shell(script: &str) -> String {
    let lang = crate::i18n::current().code();
    let wrapper = format!(
        "export AWAN_LANG={lang}; S={}; if ! id -nG | tr ' ' '\\n' | grep -qx docker \
         && getent group docker 2>/dev/null | cut -d: -f4 | tr ',' '\\n' | grep -qx \"$(id -un)\" \
         && command -v sg >/dev/null 2>&1; then exec sg docker -c \"$S\"; else exec /bin/sh -c \"$S\"; fi",
        quote(script),
    );
    format!("/bin/sh -c {}", quote(&wrapper))
}

/// `cd <project dir> && docker compose -p <name> -f <file>...`, using the
/// exact files Compose recorded so overrides/non-default names still apply.
fn compose_base(project: &Project) -> Result<String> {
    use crate::i18n::tr;
    if !valid_name(&project.name) { bail!("{}", tr("Invalid project name", "Nama project tidak valid")); }
    if !valid_path(&project.working_dir) { bail!("{}", tr("Invalid project folder", "Folder project tidak valid")); }
    let mut command = format!("cd -- {} && docker compose -p {}", quote(&project.working_dir), quote(&project.name));
    for file in &project.config_files {
        if !valid_path(file) { bail!("{}", tr("Invalid compose file", "File compose tidak valid")); }
        command.push_str(" -f ");
        command.push_str(&quote(file));
    }
    Ok(command)
}

const LIST: &str = r#"if ! command -v docker >/dev/null 2>&1; then
    if [ "${AWAN_LANG:-en}" = "id" ]; then
        printf '[Awan] Docker belum terpasang di server. Pasang Docker Engine dari halaman Applications.\n' >&2
    else
        printf '[Awan] Docker is not installed on the server. Install Docker Engine from the Applications page.\n' >&2
    fi
    exit 2
fi
docker ps -a --no-trunc --format '{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Ports}}\t{{.Label "com.docker.compose.project"}}\t{{.Label "com.docker.compose.service"}}\t{{.Label "com.docker.compose.project.working_dir"}}\t{{.Label "com.docker.compose.project.config_files"}}'
"#;

/// Runs a read-only script and returns its stdout (at most 4 MiB), or its
/// stderr as the error when it exits non-zero.
async fn collect(channel: &mut Channel<client::Msg>, script: &str, failure: &str) -> Result<String> {
    use crate::i18n::tr;
    channel.exec(true, docker_shell(script)).await?;
    channel.eof().await?;
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if output.len() + data.len() > 4 * 1024 * 1024 { bail!("{}", tr("Docker output exceeded the 4 MiB limit", "Keluaran Docker melebihi batas 4 MiB")); }
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let room = 8192usize.saturating_sub(errors.len());
                errors.extend_from_slice(&data[..data.len().min(room)]);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    if status != Some(0) {
        let message = String::from_utf8_lossy(&errors).trim().to_string();
        bail!("{}", if message.is_empty() { failure.to_owned() } else { message });
    }
    String::from_utf8(output).context(tr("Docker output is not valid UTF-8", "Keluaran Docker bukan UTF-8"))
}

/// One running container's resource use, from `docker stats`.
#[derive(Clone)]
pub struct Usage {
    /// Percent of ONE core, as Docker reports it (a busy container on a
    /// 4-core host can show up to 400%).
    pub cpu: f32,
    pub mem_bytes: u64,
    /// e.g. "123.4MiB / 3.84GiB".
    pub mem_text: String,
    /// Percent of the container's memory limit (the host's RAM when unset).
    pub mem_percent: f32,
    pub net: String,
    pub block: String,
}

#[derive(Clone, Default)]
pub struct Stats {
    /// CPU cores on the host, to scale CPU bars (100% per core).
    pub cores: u32,
    pub usage: std::collections::HashMap<String, Usage>,
}

const STATS: &str = r#"if ! command -v docker >/dev/null 2>&1; then
    if [ "${AWAN_LANG:-en}" = "id" ]; then
        printf '[Awan] Docker belum terpasang di server.\n' >&2
    else
        printf '[Awan] Docker is not installed on the server.\n' >&2
    fi
    exit 2
fi
printf 'CORES\t%s\n' "$(nproc 2>/dev/null || echo 1)"
docker stats --no-stream --format '{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.MemPerc}}\t{{.NetIO}}\t{{.BlockIO}}'
"#;

/// Bytes from Docker's sizes: "123.4MiB", "1.2GiB", "512kB", "0B".
fn parse_size(text: &str) -> u64 {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().unwrap_or(0.);
    let factor: f64 = match unit.trim() {
        "KiB" => 1024., "MiB" => 1024f64.powi(2), "GiB" => 1024f64.powi(3), "TiB" => 1024f64.powi(4),
        "kB" | "KB" => 1e3, "MB" => 1e6, "GB" => 1e9, "TB" => 1e12,
        _ => 1.,
    };
    (number * factor) as u64
}

/// One `docker stats` sample (takes about two seconds on the server).
pub async fn stats(channel: &mut Channel<client::Msg>) -> Result<Stats> {
    let text = collect(channel, STATS, crate::i18n::tr("Unable to read container stats.", "Statistik container tidak dapat dibaca.")).await?;
    let percent = |value: &str| value.trim().trim_end_matches('%').parse::<f32>().unwrap_or(0.);
    let mut stats = Stats { cores: 1, ..Stats::default() };
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["CORES", cores] => stats.cores = cores.trim().parse().unwrap_or(1).max(1),
            [name, cpu, mem, mem_percent, net, block] if valid_name(name) => {
                stats.usage.insert((*name).to_owned(), Usage {
                    cpu: percent(cpu),
                    mem_bytes: parse_size(mem.split('/').next().unwrap_or("")),
                    mem_text: mem.trim().to_owned(),
                    mem_percent: percent(mem_percent),
                    net: net.trim().to_owned(),
                    block: block.trim().to_owned(),
                });
            }
            _ => {}
        }
        if stats.usage.len() >= 500 { break; }
    }
    Ok(stats)
}

pub async fn list(channel: &mut Channel<client::Msg>) -> Result<Vec<Container>> {
    let text = collect(channel, LIST, crate::i18n::tr("Unable to read container list.", "Daftar container tidak dapat dibaca.")).await?;
    let mut containers = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 9 { continue; }
        if !valid_name(fields[0]) { continue; }
        containers.push(Container {
            name: fields[0].into(), image: fields[1].into(), state: fields[2].into(), status: fields[3].into(),
            ports: fields[4].into(), project: fields[5].into(), service: fields[6].into(), working_dir: fields[7].into(),
            config_files: fields[8].split(',').map(str::trim).filter(|file| !file.is_empty()).map(str::to_owned).collect(),
        });
        if containers.len() >= 500 { break; }
    }
    containers.sort_by(|a, b| a.project.cmp(&b.project).then(a.service.cmp(&b.service)).then(a.name.cmp(&b.name)));
    Ok(containers)
}

#[derive(Clone)]
pub struct Image {
    /// Full ID, `sha256:…`.
    pub id: String,
    /// `<none>` for an untagged (dangling) image.
    pub repository: String,
    pub tag: String,
    /// e.g. "3 weeks ago".
    pub created: String,
    pub size: String,
    /// Containers (running or not) created from this image.
    pub used_by: Vec<String>,
}

impl Image {
    pub fn dangling(&self) -> bool { self.repository == "<none>" || self.tag == "<none>" }

    /// What actions name the image by: `repo:tag`, or the ID when untagged.
    pub fn reference(&self) -> String {
        if self.dangling() { self.id.clone() } else { format!("{}:{}", self.repository, self.tag) }
    }

    /// The first 12 hex digits, as Docker shows IDs.
    pub fn short_id(&self) -> &str {
        let hex = self.id.strip_prefix("sha256:").unwrap_or(&self.id);
        &hex[..hex.len().min(12)]
    }
}

#[derive(Clone)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    /// Compose project that created it, if any.
    pub project: String,
    pub used_by: Vec<String>,
}

impl Volume {
    /// Docker names unnamed (anonymous) volumes with 64 hex digits.
    pub fn anonymous(&self) -> bool { self.name.len() == 64 && self.name.bytes().all(|c| c.is_ascii_hexdigit()) }
}

/// One row of `docker system df`.
#[derive(Clone)]
pub struct DiskUsage {
    pub size: String,
    /// e.g. "1.2GB (45%)".
    pub reclaimable: String,
}

#[derive(Clone, Default)]
pub struct Resources {
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
    pub image_disk: Option<DiskUsage>,
    pub volume_disk: Option<DiskUsage>,
    pub build_cache_disk: Option<DiskUsage>,
}

/// Images, volumes, which containers use them, and disk usage. `system df`
/// can be slow on a busy host, so it is bounded and allowed to fail.
const RESOURCES: &str = r#"if ! command -v docker >/dev/null 2>&1; then
    if [ "${AWAN_LANG:-en}" = "id" ]; then
        printf '[Awan] Docker belum terpasang di server. Pasang Docker Engine dari halaman Applications.\n' >&2
    else
        printf '[Awan] Docker is not installed on the server. Install Docker Engine from the Applications page.\n' >&2
    fi
    exit 2
fi
printf 'S\tIMAGES\n'
docker image ls --no-trunc --format '{{.ID}}\t{{.Repository}}\t{{.Tag}}\t{{.CreatedSince}}\t{{.Size}}' || exit 1
printf 'S\tVOLUMES\n'
docker volume ls --format '{{.Name}}\t{{.Driver}}\t{{.Mountpoint}}\t{{.Label "com.docker.compose.project"}}' || exit 1
printf 'S\tUSE\n'
docker ps -aq --no-trunc | head -n 500 | xargs -r docker inspect --format '{{.Name}}{{"\t"}}{{.Image}}{{"\t"}}{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}},{{end}}{{end}}' 2>/dev/null
printf 'S\tDF\n'
if command -v timeout >/dev/null 2>&1; then t='timeout 20'; else t=''; fi
$t docker system df --format '{{.Type}}\t{{.TotalCount}}\t{{.Active}}\t{{.Size}}\t{{.Reclaimable}}' 2>/dev/null
exit 0
"#;

pub async fn resources(channel: &mut Channel<client::Msg>) -> Result<Resources> {
    let text = collect(channel, RESOURCES, crate::i18n::tr("Unable to read images and volumes.", "Daftar image dan volume tidak dapat dibaca.")).await?;
    let mut resources = Resources::default();
    let mut users: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut section = "";
    for line in text.lines().filter(|line| !line.is_empty()) {
        let fields: Vec<&str> = line.split('\t').collect();
        match (section, fields.as_slice()) {
            (_, ["S", name]) => section = match *name { "IMAGES" => "images", "VOLUMES" => "volumes", "USE" => "use", "DF" => "df", _ => "" },
            ("images", [id, repository, tag, created, size]) if resources.images.len() < 500 => resources.images.push(Image {
                id: (*id).into(), repository: (*repository).into(), tag: (*tag).into(), created: (*created).into(),
                size: (*size).into(), used_by: Vec::new(),
            }),
            ("volumes", [name, driver, mountpoint, project]) if valid_name(name) && resources.volumes.len() < 500 => resources.volumes.push(Volume {
                name: (*name).into(), driver: (*driver).into(), mountpoint: (*mountpoint).into(), project: (*project).into(), used_by: Vec::new(),
            }),
            ("use", [name, image, volumes]) => users.push((
                name.trim_start_matches('/').to_owned(),
                (*image).to_owned(),
                volumes.split(',').filter(|volume| !volume.is_empty()).map(str::to_owned).collect(),
            )),
            ("df", [kind, _total, _active, size, reclaimable]) => {
                let usage = DiskUsage { size: (*size).into(), reclaimable: (*reclaimable).into() };
                match *kind {
                    "Images" => resources.image_disk = Some(usage),
                    "Local Volumes" => resources.volume_disk = Some(usage),
                    "Build Cache" => resources.build_cache_disk = Some(usage),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    for (container, image, volumes) in users {
        if let Some(found) = resources.images.iter_mut().find(|found| found.id == image) { found.used_by.push(container.clone()); }
        for volume in volumes {
            if let Some(found) = resources.volumes.iter_mut().find(|found| found.name == volume) { found.used_by.push(container.clone()); }
        }
    }
    Ok(resources)
}

/// Output kept for the page; older text is dropped from the front.
const MAX_OUTPUT: usize = 128 * 1024;

/// Docker page state for the active session; reset on disconnect.
#[derive(Default)]
pub struct State {
    pub containers: Option<Vec<Container>>,
    pub list_error: Option<String>,
    pub listing: bool,
    pub running: bool,
    pub stopping: bool,
    pub title: String,
    /// The running action only streams logs, so the page offers Close
    /// (stop + hide) instead of Stop.
    pub follow: bool,
    pub log_container: Option<String>,
    pub output: String,
    pub result: Option<Result<(), String>>,
    /// Bumped on new output so the page can keep the log scrolled down.
    pub revision: u64,
    /// A backup download: bytes written to the local file so far.
    pub downloaded: Option<u64>,
    /// Local file a backup is (being) saved to.
    pub saved_to: Option<std::path::PathBuf>,
    /// Latest CPU/RAM sample of the running containers.
    pub stats: Option<Stats>,
    pub stats_loading: bool,
    pub stats_error: Option<String>,
    pub stats_at: Option<std::time::Instant>,
    /// Images and volumes, read when their tab is first opened.
    pub resources: Option<Resources>,
    pub resources_error: Option<String>,
    pub resources_loading: bool,
    /// Bytes of a UTF-8 character split across two chunks.
    partial: Vec<u8>,
}

impl State {
    pub fn push_output(&mut self, bytes: &[u8]) {
        let mut data = std::mem::take(&mut self.partial);
        data.extend_from_slice(bytes);
        let valid = match std::str::from_utf8(&data) {
            Ok(_) => data.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => data.len(),
        };
        self.partial = data.split_off(valid);
        self.output.push_str(&clean_output(&data));
        if self.output.len() > MAX_OUTPUT {
            let mut cut = self.output.len() - MAX_OUTPUT;
            while !self.output.is_char_boundary(cut) { cut += 1; }
            let cut = self.output[cut..].find('\n').map_or(cut, |line| cut + line + 1);
            self.output.drain(..cut);
        }
        self.revision += 1;
    }

    pub fn begin(&mut self, title: String) {
        self.running = true;
        self.stopping = false;
        self.title = title;
        self.follow = false;
        self.log_container = None;
        self.downloaded = None;
        self.saved_to = None;
        self.output.clear();
        self.partial.clear();
        self.result = None;
        self.revision += 1;
    }

    /// Docker reports a socket permission error when the SSH user is not in
    /// the `docker` group (and is not root).
    pub fn permission_denied(&self) -> bool {
        let denied = |text: &str| { let text = text.to_ascii_lowercase(); text.contains("permission denied") && text.contains("docker") };
        self.list_error.as_deref().is_some_and(denied)
            || self.resources_error.as_deref().is_some_and(denied)
            || (self.result.as_ref().is_some_and(Result::is_err) && denied(&self.output))
    }
}

/// 950 B, 12.4 KB, 3.1 MB, 1.2 GB.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} KB", bytes as f64 / 1e3),
        1_000_000..=999_999_999 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

/// `backup_<container>_<YYYY-MM-DD_HHMMSS>.sql`, in UTC (std has no local
/// time zone).
pub fn backup_file_name(container: &str) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("backup_{container}_{year:04}-{month:02}-{day:02}_{:02}{:02}{:02}.sql", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn table_backup_file_name(db: &str, table: &str, ext: &str) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{db}_{table}_{year:04}-{month:02}-{day:02}_{:02}{:02}.{ext}", rem / 3600, rem % 3600 / 60)
}

/// Output is shown as plain text, so terminal escape sequences (colors,
/// cursor moves from build progress) are stripped and `\r` becomes a newline.
pub fn clean_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.peek() {
                // CSI: ESC [ ... final byte in '@'..='~'
                Some('[') => { chars.next(); while let Some(c) = chars.next() { if ('@'..='~').contains(&c) { break; } } }
                // OSC: ESC ] ... BEL or ESC \
                Some(']') => { chars.next(); while let Some(c) = chars.next() { if c == '\x07' || c == '\x1b' { break; } } }
                _ => { chars.next(); }
            },
            '\r' => { if chars.peek() != Some(&'\n') { clean.push('\n'); } }
            '\n' | '\t' => clean.push(c),
            c if c.is_control() => {}
            c => clean.push(c),
        }
    }
    clean
}
