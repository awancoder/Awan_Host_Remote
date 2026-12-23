//! MCP tools for what the app's management pages do: services, processes,
//! logs, schedules, security, disk usage, history, packages, Git access,
//! tunnels, and saved snippets.
use super::*;
use crate::live::{Kind, LogQuery, LogSource, Range, Report, State};
use crate::system;

const MAX_TUNNELS: usize = 8;
/// Connections one tunnel forwards at the same time.
const MAX_TUNNEL_CONNECTIONS: usize = 32;

struct Tunnel {
    id: u32,
    host: String,
    target: String,
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

/// SSH tunnels opened by `open_tunnel`; they close with this process.
#[derive(Default)]
pub(super) struct Tunnels {
    open: Vec<Tunnel>,
    last_id: u32,
}

pub(super) fn tools(host: &Json) -> Vec<Json> {
    let host = || ("host", host.clone());
    let filter = || ("filter", prop_str("Optional case-insensitive text filter"));
    let limit = || ("limit", prop_int("Most items to return (max 1000)"));
    vec![
        read_tool("list_services", "List systemd services, failed ones first, with their running and boot state.",
            schema(vec![host(), filter(), limit()], &["host"])),
        tool_def("service_action", "Start, stop, restart, enable, or disable a systemd service. Needs root or passwordless sudo. Stopping ssh, networking, or a firewall can cut off access; ask the user first.",
            schema(vec![host(), ("unit", prop_str("Service name, e.g. nginx or nginx.service")), ("verb", prop_str("One of: start, stop, restart, enable, disable"))], &["host", "unit", "verb"])),
        read_tool("list_processes", "List processes with CPU (percent of one core) and memory use.",
            schema(vec![host(), ("sort", prop_str("cpu (default) or memory")), filter(), limit()], &["host"])),
        tool_def("kill_process", "End a process (SIGTERM, or SIGKILL with force). The name must still match the PID, as listed by list_processes.",
            schema(vec![host(), ("pid", prop_int("Process id")), ("name", prop_str("Process name from list_processes")), ("force", prop_bool("Send SIGKILL"))], &["host", "pid", "name"])),
        read_tool("read_logs", "Read the system journal or a file under /var/log. With source=file and no target, lists the log files.",
            schema(vec![host(), ("source", prop_str("all (default), errors, auth, kernel, unit, or file")), ("target", prop_str("Service name (for unit) or file path (for file)")), ("lines", prop_int("100, 300 (default), or 1000")), filter()], &["host"])),
        read_tool("list_schedules", "List cron jobs (the account's, root's, and system files) and systemd timers.",
            schema(vec![host()], &["host"])),
        tool_def("manage_cron", "Add, remove, or pause/resume a line in the SSH account's crontab. For remove and toggle, pass the exact line from list_schedules.",
            schema(vec![host(), ("action", prop_str("add, remove, or toggle")), ("line", prop_str("Full crontab line, e.g. '0 3 * * * /usr/local/bin/backup.sh'"))], &["host", "action", "line"])),
        read_tool("security_audit", "Security checklist (SSH settings, firewall, Fail2ban, updates, accounts), authorized SSH keys, and sign-in history.",
            schema(vec![host()], &["host"])),
        tool_def("manage_ssh_key", "Add or remove a public key in the SSH account's authorized_keys. Removing the key in use can lock the user out; ask first.",
            schema(vec![host(), ("action", prop_str("add or remove")), ("key", prop_str("One public key line; for remove, the exact line from security_audit"))], &["host", "action", "key"])),
        read_tool("disk_usage", "The largest folders and files directly under a folder.",
            schema(vec![host(), ("path", prop_str("Absolute folder path (default /)"))], &["host"])),
        read_tool("usage_history", "CPU and memory history recorded by sysstat on the server.",
            schema(vec![host(), ("range", prop_str("day (default) or week"))], &["host"])),
        read_tool("list_packages", "Status and versions of common server tools (Git, Docker, Nginx, ...), installed packages, and Nginx sites.",
            schema(vec![host(), filter(), limit()], &["host"])),
        tool_def("git_ssh", "Set up the server's SSH access to GitHub or GitLab before git_clone. 'trust' needs a fingerprint the user has compared with the provider's published one.",
            schema(vec![host(), ("action", prop_str("status, scan (get host fingerprint), trust, or keygen")), ("provider", prop_str("github (default) or gitlab")), ("fingerprint", prop_str("SHA256:... for trust"))], &["host", "action"])),
        tool_def("open_tunnel", "Forward a port on this computer (127.0.0.1) to a port reachable from the server. Stays open until close_tunnel or the MCP server exits.",
            schema(vec![host(), ("target", prop_str("Port, or host:port as seen from the server, e.g. 5432 or localhost:8080"))], &["host", "target"])),
        read_tool("list_tunnels", "List the SSH tunnels opened by open_tunnel.", schema(vec![], &[])),
        tool_def("close_tunnel", "Close a tunnel.", schema(vec![("id", prop_int("Tunnel id from list_tunnels"))], &["id"])),
        read_tool("list_snippets", "List the commands the user saved in the app. Run one with exec_ssh_command.", schema(vec![], &[])),
    ]
}

/// One management page read.
async fn read(pool: &mut SshPool, args: &Json, request: crate::live::Request) -> Result<Report> {
    let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
    let report = timeout(Duration::from_secs(60), crate::live::execute(&mut channel, request))
        .await
        .context("Reading from the server timed out")??;
    let _ = channel.close().await;
    Ok(report)
}

/// Caveats the server reported, such as what only root can see.
fn notes(report: &Report, keys: &[&str]) -> Json {
    Json::Object(keys.iter().filter_map(|key| report.get(key).map(|value| ((*key).to_owned(), Json::str(value)))).collect())
}

async fn system_action(pool: &mut SshPool, args: &Json, action: system::Action) -> Result<Json> {
    let command = action.command()?;
    exec_json(pool, args, &action.title(), &command, 300).await
}

/// `port` or `host:port`, as the server resolves it.
fn parse_target(target: &str) -> Result<(String, u16)> {
    let (host, port) = target.rsplit_once(':').unwrap_or(("localhost", target));
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port: u16 = port.parse().context("The target port must be 1-65535")?;
    if port == 0 || host.is_empty() || host.len() > 253 || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("Invalid tunnel target '{target}'");
    }
    Ok((host.to_owned(), port))
}

async fn serve_tunnel(session: client::Handle<VerifiedHostHandler>, listener: tokio::net::TcpListener, host: String, port: u16) {
    // Dropped with this task, which ends the connections still forwarding.
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((mut stream, peer)) = listener.accept().await {
        while connections.try_join_next().is_some() {}
        if connections.len() >= MAX_TUNNEL_CONNECTIONS { continue; }
        let open = session.channel_open_direct_tcpip(host.clone(), u32::from(port), peer.ip().to_string(), u32::from(peer.port()));
        // A refused target drops the local connection, which its client sees.
        if let Ok(Ok(channel)) = timeout(Duration::from_secs(10), open).await {
            connections.spawn(async move {
                let mut remote = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut remote).await;
            });
        }
    }
}

pub(super) async fn call(pool: &mut SshPool, name: &str, args: &Json) -> Result<Option<Json>> {
    let reply = match name {
        "list_services" => {
            let report = read(pool, args, State::default().request(Kind::Services)).await?;
            let found: Vec<_> = system::services(&report).into_iter()
                .filter(|service| matches_filter(args, &[&service.unit, &service.description, &service.active]))
                .collect();
            Json::obj(vec![
                ("total", number(found.len() as u64)),
                ("services", Json::Array(found.iter().take(limit(args, 200)).map(|service| Json::obj(vec![
                    ("unit", Json::str(&service.unit)),
                    ("active", Json::str(&service.active)),
                    ("sub", Json::str(&service.sub)),
                    ("enabled", Json::str(&service.enabled)),
                    ("description", Json::str(&service.description)),
                ])).collect())),
                ("notes", notes(&report, &["systemd_error"])),
            ])
        }
        "service_action" => {
            let unit = req_str(args, "unit")?;
            let unit = if unit.ends_with(".service") { unit.to_owned() } else { format!("{unit}.service") };
            let verb = match req_str(args, "verb")? {
                "start" => system::ServiceVerb::Start,
                "stop" => system::ServiceVerb::Stop,
                "restart" => system::ServiceVerb::Restart,
                "enable" => system::ServiceVerb::Enable,
                "disable" => system::ServiceVerb::Disable,
                other => bail!("Unknown verb: {other}"),
            };
            system_action(pool, args, system::Action::Service { unit, verb }).await?
        }
        "list_processes" => {
            let report = read(pool, args, State::default().request(Kind::Processes)).await?;
            let mut found = system::processes(&report);
            found.retain(|process| matches_filter(args, &[&process.name, &process.command, &process.user]));
            if opt_str(args, "sort") == Some("memory") {
                found.sort_by(|a, b| b.memory.cmp(&a.memory));
            } else {
                found.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
            }
            Json::obj(vec![
                ("matching", number(found.len() as u64)),
                ("processes", Json::Array(found.iter().take(limit(args, 30)).map(|process| Json::obj(vec![
                    ("pid", number(process.pid.into())),
                    ("user", Json::str(&process.user)),
                    ("cpu_percent", Json::Number(process.cpu)),
                    ("memory_bytes", number(process.memory)),
                    ("state", Json::str(&process.state)),
                    ("age_seconds", number(process.age)),
                    ("name", Json::str(&process.name)),
                    ("command", Json::str(&process.command)),
                ])).collect())),
                ("notes", notes(&report, &["process_total", "cores", "memory_total"])),
            ])
        }
        "kill_process" => {
            let pid = args.get("pid").and_then(Json::as_u64).and_then(|pid| u32::try_from(pid).ok()).context("A valid 'pid' is required")?;
            let action = system::Action::Kill { pid, name: req_str(args, "name")?.to_owned(), force: flag(args, "force") };
            system_action(pool, args, action).await?
        }
        "read_logs" => {
            let source = match opt_str(args, "source").unwrap_or("all") {
                "all" => LogSource::All,
                "errors" => LogSource::Errors,
                "auth" => LogSource::Auth,
                "kernel" => LogSource::Kernel,
                "unit" => LogSource::Unit,
                "file" => LogSource::File,
                other => bail!("Unknown log source: {other}"),
            };
            let target = opt_str(args, "target").unwrap_or_default().to_owned();
            if source == LogSource::Unit && target.is_empty() { bail!("'target' must name the service"); }
            let listing = source == LogSource::File && target.is_empty();
            let lines = match args.get("lines").and_then(Json::as_u64).unwrap_or(300) {
                0..=100 => 100,
                101..=300 => 300,
                _ => 1000,
            };
            let mut state = State::default();
            state.log = LogQuery { source, target, lines };
            let report = read(pool, args, state.request(Kind::Logs)).await?;
            let rows = |kind: &'static str| report.rows.iter().filter(move |row| row.first().is_some_and(|first| first == kind));
            let body = if listing {
                ("files", Json::Array(rows("file").filter_map(|row| Some(Json::obj(vec![
                    ("path", Json::str(row.get(1)?)),
                    ("size_bytes", number(row.get(2)?.parse().ok()?)),
                ]))).collect()))
            } else {
                ("lines", Json::Array(rows("line").filter_map(|row| row.get(1))
                    .filter(|line| matches_filter(args, &[line.as_str()]))
                    .map(|line| Json::str(line)).collect()))
            };
            Json::obj(vec![body, ("notes", notes(&report, &["log_error", "limited", "truncated"]))])
        }
        "list_schedules" => {
            let report = read(pool, args, State::default().request(Kind::Schedules)).await?;
            let cron = system::cron_entries(&report).into_iter().map(|entry| {
                let (schedule, command) = entry.parts();
                Json::obj(vec![
                    ("source", Json::str(&entry.source)),
                    ("enabled", Json::Bool(entry.enabled)),
                    ("description", Json::String(system::describe_schedule(&schedule))),
                    ("schedule", Json::String(schedule)),
                    ("command", Json::String(command)),
                    ("line", Json::str(&entry.line)),
                ])
            }).collect();
            let timers = system::timers(&report).into_iter().map(|timer| Json::obj(vec![
                ("unit", Json::str(&timer.unit)),
                ("activates", Json::str(&timer.activates)),
                ("active", Json::Bool(timer.active)),
                ("next", Json::str(&timer.next)),
                ("last", Json::str(&timer.last)),
                ("description", Json::str(&timer.description)),
            ])).collect();
            Json::obj(vec![
                ("cron", Json::Array(cron)),
                ("timers", Json::Array(timers)),
                ("notes", notes(&report, &["cron_error", "root_cron_hidden", "timer_error"])),
            ])
        }
        "manage_cron" => {
            let line = req_str(args, "line")?.to_owned();
            let action = match req_str(args, "action")? {
                "add" => {
                    let entry = system::CronEntry { source: "user".into(), enabled: true, line: line.clone() };
                    let (schedule, command) = entry.parts();
                    if !system::valid_schedule(&schedule) || command.is_empty() {
                        bail!("A cron line needs a schedule (5 fields, or @daily and the like) followed by a command");
                    }
                    system::Action::CronAdd(line)
                }
                "remove" => system::Action::CronRemove(line),
                "toggle" => system::Action::CronToggle(line),
                other => bail!("Unknown manage_cron action: {other}"),
            };
            system_action(pool, args, action).await?
        }
        "security_audit" => {
            let report = read(pool, args, State::default().request(Kind::Security)).await?;
            let checks = system::checks(&report).into_iter().map(|check| Json::obj(vec![
                ("level", Json::str(match check.level {
                    system::Level::Good => "good",
                    system::Level::Warn => "warn",
                    system::Level::Bad => "bad",
                    system::Level::Unknown => "unknown",
                })),
                ("title", Json::str(check.title)),
                ("detail", Json::String(check.detail)),
            ])).collect();
            let keys = system::ssh_keys(&report).into_iter().map(|key| Json::obj(vec![
                ("type", Json::str(&key.kind)),
                ("comment", Json::str(&key.comment)),
                ("fingerprint", Json::str(&key.fingerprint)),
                ("restricted", Json::Bool(key.restricted)),
                ("line", Json::str(&key.line)),
            ])).collect();
            let accounts = system::accounts(&report).into_iter().map(|account| Json::obj(vec![
                ("name", Json::str(&account.name)),
                ("uid", Json::str(&account.uid)),
                ("shell", Json::str(&account.shell)),
                ("admin", Json::Bool(account.admin)),
            ])).collect();
            let attackers = system::attackers(&report).into_iter().map(|(address, attempts)| Json::obj(vec![
                ("address", Json::String(address)),
                ("failed_attempts", Json::String(attempts)),
            ])).collect();
            Json::obj(vec![
                ("checks", Json::Array(checks)),
                ("authorized_keys", Json::Array(keys)),
                ("accounts", Json::Array(accounts)),
                ("failed_sign_in_sources", Json::Array(attackers)),
                ("recent_sign_ins", Json::Array(system::logins(&report).into_iter().map(Json::String).collect())),
                ("notes", notes(&report, &["key_user", "keys_error", "failed_hidden", "failed_capped", "failed_error"])),
            ])
        }
        "manage_ssh_key" => {
            let key = req_str(args, "key")?.to_owned();
            let action = match req_str(args, "action")? {
                "add" => system::Action::KeyAdd(key),
                "remove" => system::Action::KeyRemove(key),
                other => bail!("Unknown manage_ssh_key action: {other}"),
            };
            system_action(pool, args, action).await?
        }
        "disk_usage" => {
            let path = opt_str(args, "path").unwrap_or("/").to_owned();
            let mut state = State::default();
            state.disk_path = Some(path);
            let report = read(pool, args, state.request(Kind::Disk)).await?;
            let entries = system::disk_entries(&report).into_iter().map(|entry| Json::obj(vec![
                ("path", Json::str(&entry.path)),
                ("folder", Json::Bool(entry.folder)),
                ("size_bytes", number(entry.size)),
            ])).collect();
            Json::obj(vec![
                ("path", report.get("path").map_or(Json::Null, Json::str)),
                ("total_bytes", report.get("total").and_then(|total| total.parse().ok()).map_or(Json::Null, number)),
                ("entries", Json::Array(entries)),
                ("notes", notes(&report, &["limited"])),
            ])
        }
        "usage_history" => {
            let range = match opt_str(args, "range").unwrap_or("day") {
                "day" => Range::Day,
                "week" => Range::Week,
                other => bail!("Unknown range: {other}"),
            };
            let report = read(pool, args, crate::live::Request::history(range)).await?;
            let points = report.rows.iter().filter(|row| row.len() == 4 && row[0] == "point").filter_map(|row| Some(Json::obj(vec![
                ("seconds_ago", number(row[1].parse().ok()?)),
                ("cpu_percent", Json::Number(row[2].parse().ok()?)),
                ("memory_percent", Json::Number(row[3].parse().ok()?)),
            ]))).collect();
            let info = report.rows.iter().filter(|row| row.len() == 2).map(|row| (row[0].clone(), Json::str(&row[1]))).collect();
            Json::obj(vec![("points", Json::Array(points)), ("info", Json::Object(info))])
        }
        "list_packages" => {
            let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
            let (code, stdout, stderr) = run_exec(&mut channel, &crate::packages::inventory_command(), Duration::from_secs(90)).await?;
            let _ = channel.close().await;
            if code != Some(0) { bail!("Unable to read the package list: {}", stderr.trim()); }
            let inventory = crate::packages::Inventory::parse(stdout.as_bytes())?;
            let tools = crate::packages::Software::ALL.into_iter().map(|app| {
                let packages = app.installed(&inventory);
                let present = !packages.is_empty() || inventory.binaries.iter().any(|id| id == app.id());
                Json::obj(vec![
                    ("id", Json::str(app.id())),
                    ("name", Json::str(app.name())),
                    ("status", Json::str(if present { "installed" } else { "not_installed" })),
                    ("packages", Json::Array(packages.iter().map(|package| Json::String(format!("{} {}", package.name, package.version))).collect())),
                ])
            }).collect();
            let found: Vec<_> = inventory.packages.iter().filter(|package| matches_filter(args, &[&package.name])).collect();
            let sites = inventory.nginx_sites.iter().map(|site| Json::obj(vec![
                ("file", Json::str(&site.file)),
                ("server_names", Json::str(&site.names)),
                ("proxy_targets", Json::str(&site.targets)),
                ("https", Json::Bool(site.https)),
            ])).collect();
            Json::obj(vec![
                ("manager", Json::str(&inventory.manager)),
                ("tools", Json::Array(tools)),
                ("matching_packages", number(found.len() as u64)),
                ("packages", Json::Array(found.iter().take(limit(args, 200)).map(|package| Json::String(format!("{} {}", package.name, package.version))).collect())),
                ("nginx_sites", Json::Array(sites)),
            ])
        }
        "git_ssh" => {
            use crate::git_auth::{Auth, Provider, Reply, Request};
            let provider = match opt_str(args, "provider").unwrap_or("github") {
                "github" => Provider::GitHub,
                "gitlab" => Provider::GitLab,
                other => bail!("Unknown provider: {other}"),
            };
            let request = match req_str(args, "action")? {
                "status" => Request::Status(provider),
                "scan" => Request::Scan(provider),
                "trust" => Request::Trust(provider, req_str(args, "fingerprint")?.to_owned()),
                "keygen" => Request::Keygen(provider),
                other => bail!("Unknown git_ssh action: {other}"),
            };
            let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
            let reply = timeout(Duration::from_secs(40), crate::git_auth::execute(&mut channel, request))
                .await
                .context("Git SSH check timed out")??;
            let _ = channel.close().await;
            match reply {
                Reply::Status(status) => Json::obj(vec![
                    ("provider", Json::str(status.provider.name())),
                    ("key_path", status.key.as_ref().map_or(Json::Null, |key| Json::str(&key.path))),
                    ("public_key", status.key.as_ref().map_or(Json::Null, |key| Json::str(&key.public))),
                    ("host_trusted", Json::Bool(status.known_host)),
                    ("authentication", match status.auth {
                        Some(Auth::Connected(user)) => Json::String(format!("connected as {user}")),
                        Some(Auth::Denied) => Json::str("denied: add the public key to the provider account"),
                        Some(Auth::Failed(error)) => Json::String(format!("failed: {error}")),
                        None => Json::Null,
                    }),
                ]),
                Reply::Fingerprint(provider, fingerprint) => Json::obj(vec![
                    ("provider", Json::str(provider.name())),
                    ("fingerprint", Json::String(fingerprint)),
                    ("next", Json::str("Ask the user to compare this with the provider's published fingerprint, then call action 'trust'.")),
                ]),
            }
        }
        "open_tunnel" => {
            let host = SshPool::resolve_host(req_str(args, "host")?)?;
            let (target_host, target_port) = parse_target(req_str(args, "target")?)?;
            if pool.tunnels.open.len() >= MAX_TUNNELS { bail!("{MAX_TUNNELS} tunnels are open; close one first"); }
            // Its own session, which the tunnel keeps for as long as it is open.
            let session = SshPool::connect_fresh(&host).await?;
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.context("Unable to open a local port")?;
            let port = listener.local_addr()?.port();
            let target = format!("{target_host}:{target_port}");
            let task = tokio::spawn(serve_tunnel(session, listener, target_host, target_port));
            pool.tunnels.last_id += 1;
            let id = pool.tunnels.last_id;
            pool.tunnels.open.push(Tunnel { id, host: host.name, target: target.clone(), port, task });
            Json::obj(vec![
                ("id", number(id.into())),
                ("local_address", Json::String(format!("127.0.0.1:{port}"))),
                ("target", Json::String(target)),
            ])
        }
        "list_tunnels" => Json::obj(vec![("tunnels", Json::Array(pool.tunnels.open.iter().map(|tunnel| Json::obj(vec![
            ("id", number(tunnel.id.into())),
            ("host", Json::str(&tunnel.host)),
            ("target", Json::str(&tunnel.target)),
            ("local_address", Json::String(format!("127.0.0.1:{}", tunnel.port))),
            ("open", Json::Bool(!tunnel.task.is_finished())),
        ])).collect()))]),
        "close_tunnel" => {
            let id = args.get("id").and_then(Json::as_u64).context("A tunnel 'id' is required")?;
            let index = pool.tunnels.open.iter().position(|tunnel| u64::from(tunnel.id) == id).with_context(|| format!("No tunnel with id {id}"))?;
            pool.tunnels.open.remove(index).task.abort();
            Json::obj(vec![("closed", number(id))])
        }
        "list_snippets" => Json::obj(vec![("snippets", Json::Array(crate::snippets::load().into_iter().map(|snippet| Json::obj(vec![
            ("name", Json::String(snippet.name)),
            ("command", Json::String(snippet.command)),
        ])).collect()))]),
        _ => return Ok(None),
    };
    Ok(Some(reply))
}
