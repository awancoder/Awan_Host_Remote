//! Headless MCP (Model Context Protocol) server over JSON-RPC 2.0 stdio.
//! Activated via `awan-host-manager --mcp`. Reuses the OS credential store
//! (`host_store`) and verified `known_hosts`, never exposing passwords or
//! private keys to the MCP client.
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use russh::keys::PublicKeyOrCertificate;
use russh::{ChannelMsg, client, keys};
use tokio::time::timeout;

use crate::model::Host;

mod data;
mod manage;

const MAX_EXEC_BYTES: usize = 512 * 1024;
/// Most items a list tool returns in one reply.
const MAX_ITEMS: u64 = 1000;

pub fn run() {
    let lang = crate::i18n::Language::load_saved().unwrap_or(crate::i18n::Language::English);
    crate::i18n::set_current(lang);

    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to start Tokio runtime: {err}");
            std::process::exit(1);
        }
    };

    // Read on its own thread, so tunnels and keepalives run while this waits.
    let (sender, mut lines) = tokio::sync::mpsc::channel::<String>(16);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break; };
            if sender.blocking_send(line).is_err() { break; }
        }
    });

    runtime.block_on(async move {
        let mut pool = SshPool::default();
        let stdout = io::stdout();
        let mut out = io::BufWriter::new(stdout.lock());

        while let Some(line) = lines.recv().await {
            let trimmed = line.trim();
            if trimmed.is_empty() { continue; }

            let req = match json::parse(trimmed) {
                Ok(v) => v,
                Err(err) => {
                    let resp = json_rpc_error(Json::Null, -32700, &format!("Parse error: {err}"));
                    let _ = writeln!(out, "{}", resp.encode());
                    let _ = out.flush();
                    continue;
                }
            };

            let id = req.get("id").cloned();
            let method = req.get("method").and_then(Json::as_str).unwrap_or("");
            let params = req.get("params").cloned().unwrap_or(Json::Object(Vec::new()));

            // JSON-RPC notifications have no `id` and expect no response.
            let Some(id) = id else { continue; };

            let response = match method {
                "initialize" => json_rpc_ok(id, Json::obj(vec![
                    ("protocolVersion", Json::str("2024-11-05")),
                    ("capabilities", Json::obj(vec![
                        ("tools", Json::obj(vec![])),
                    ])),
                    ("serverInfo", Json::obj(vec![
                        ("name", Json::str("awan-host-manager")),
                        ("version", Json::str(env!("CARGO_PKG_VERSION"))),
                    ])),
                ])),
                "ping" => json_rpc_ok(id, Json::obj(vec![])),
                "tools/list" => json_rpc_ok(id, Json::obj(vec![
                    ("tools", tool_definitions()),
                ])),
                "tools/call" => {
                    let name = params.get("name").and_then(Json::as_str).unwrap_or("");
                    let args = params.get("arguments").cloned().unwrap_or(Json::Object(Vec::new()));
                    match call_tool(&mut pool, name, &args).await {
                        Ok(text) => json_rpc_ok(id, Json::obj(vec![
                            ("content", Json::Array(vec![Json::obj(vec![
                                ("type", Json::str("text")),
                                ("text", Json::String(text)),
                            ])])),
                            ("isError", Json::Bool(false)),
                        ])),
                        Err(err) => json_rpc_ok(id, Json::obj(vec![
                            ("content", Json::Array(vec![Json::obj(vec![
                                ("type", Json::str("text")),
                                ("text", Json::String(format!("Error: {err:#}"))),
                            ])])),
                            ("isError", Json::Bool(true)),
                        ])),
                    }
                }
                _ => json_rpc_error(id, -32601, &format!("Method not found: {method}")),
            };

            if writeln!(out, "{}", response.encode()).is_err() || out.flush().is_err() {
                break;
            }
        }
    });
}

fn json_rpc_ok(id: Json, result: Json) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::str("2.0")),
        ("id", id),
        ("result", result),
    ])
}

fn json_rpc_error(id: Json, code: i64, message: &str) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::str("2.0")),
        ("id", id),
        ("error", Json::obj(vec![
            ("code", Json::Number(code as f64)),
            ("message", Json::str(message)),
        ])),
    ])
}

// ---------------------------------------------------------------------------
// SSH session pool using verified `known_hosts` and saved OS credentials
// ---------------------------------------------------------------------------

struct VerifiedHostHandler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
}

impl client::Handler for VerifiedHostHandler {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            bail!("SSH host certificates are not supported.");
        };
        let trusted = keys::check_known_hosts_path(&self.host, self.port, key, &self.known_hosts)
            .context("Host key changed or known_hosts is unreadable")?;
        if !trusted {
            bail!(
                "Host {}:{} is not in known_hosts yet. Connect once via the Awan Host Manager GUI to verify and trust its host key first.",
                self.host,
                self.port
            );
        }
        Ok(true)
    }
}

#[derive(Default)]
struct SshPool {
    sessions: HashMap<String, client::Handle<VerifiedHostHandler>>,
    tunnels: manage::Tunnels,
}

impl SshPool {
    fn resolve_host(selector: &str) -> Result<Host> {
        let selector = selector.trim();
        if selector.is_empty() {
            bail!("Parameter 'host' is required (host name or IP/address from list_hosts).");
        }
        let (hosts, _) = crate::host_store::list()?;
        let normalized = crate::host_store::address_key(selector);
        if let Some(h) = hosts.iter().find(|h| h.address == normalized) {
            return Ok(h.clone());
        }
        if let Some(h) = hosts.iter().find(|h| h.name.eq_ignore_ascii_case(selector)) {
            return Ok(h.clone());
        }
        bail!("Saved host '{selector}' not found. Call list_hosts to see available saved hosts.");
    }

    async fn connect_fresh(host: &Host) -> Result<client::Handle<VerifiedHostHandler>> {
        let login = crate::host_store::read(&host.address)?;
        let known_hosts = crate::ssh::known_hosts_path()?;
        let socket = timeout(
            Duration::from_secs(15),
            tokio::net::TcpStream::connect((host.address.as_str(), host.port)),
        )
        .await
        .context("TCP connection timed out after 15s")?
        .context("Unable to reach server")?;

        let config = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 3,
            window_size: 256 * 1024,
            maximum_packet_size: 32768,
            channel_buffer_size: 32,
            ..Default::default()
        });
        let handler = VerifiedHostHandler {
            host: host.address.clone(),
            port: host.port,
            known_hosts,
        };
        let mut session = timeout(
            Duration::from_secs(30),
            client::connect_stream(config, socket, handler),
        )
        .await
        .context("SSH handshake timed out")??;

        let auth = async {
            // Same as the desktop session: "none" first for token-username gateways.
            let none = session.authenticate_none(&host.user).await?;
            if none.success() {
                return Ok(none);
            }
            if host.key_auth {
                let key_path = login.key_path.clone();
                let passphrase = login.secret.clone();
                let key = tokio::task::spawn_blocking(move || {
                    let pass = (!passphrase.is_empty()).then_some(passphrase.as_str());
                    keys::load_secret_key(&key_path, pass)
                })
                .await
                .context("Private key worker failed")?
                .context("Unable to read private key")?;
                let hash = session.best_supported_rsa_hash().await?.flatten();
                session
                    .authenticate_publickey(&host.user, keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                    .await
                    .map_err(anyhow::Error::from)
            } else {
                session
                    .authenticate_password(&host.user, login.secret.as_str())
                    .await
                    .map_err(anyhow::Error::from)
            }
        };
        let result = timeout(Duration::from_secs(30), auth)
            .await
            .context("SSH authentication timed out")??;
        if !result.success() {
            bail!("SSH authentication rejected for {}@{}.", host.user, host.address);
        }
        Ok(session)
    }

    async fn open_channel(&mut self, selector: &str) -> Result<(Host, russh::Channel<client::Msg>)> {
        let host = Self::resolve_host(selector)?;
        if let Some(session) = self.sessions.get(&host.address) {
            if let Ok(Ok(ch)) = timeout(Duration::from_secs(10), session.channel_open_session()).await {
                return Ok((host, ch));
            }
            self.sessions.remove(&host.address);
        }
        let session = Self::connect_fresh(&host).await?;
        let ch = timeout(Duration::from_secs(10), session.channel_open_session())
            .await
            .context("Opening SSH channel timed out")??;
        self.sessions.insert(host.address.clone(), session);
        Ok((host, ch))
    }
}

// ---------------------------------------------------------------------------
// Tool definitions & dispatch
// ---------------------------------------------------------------------------

fn schema(props: Vec<(&str, Json)>, required: &[&str]) -> Json {
    Json::obj(vec![
        ("type", Json::str("object")),
        ("properties", Json::obj(props)),
        ("required", Json::Array(required.iter().map(|s| Json::str(s)).collect())),
    ])
}

fn prop_str(desc: &str) -> Json {
    Json::obj(vec![("type", Json::str("string")), ("description", Json::str(desc))])
}

fn prop_int(desc: &str) -> Json {
    Json::obj(vec![("type", Json::str("integer")), ("description", Json::str(desc))])
}

fn prop_bool(desc: &str) -> Json {
    Json::obj(vec![("type", Json::str("boolean")), ("description", Json::str(desc))])
}

fn tool_def(name: &str, description: &str, input_schema: Json) -> Json {
    Json::obj(vec![
        ("name", Json::str(name)),
        ("description", Json::str(description)),
        ("inputSchema", input_schema),
    ])
}

/// A tool that changes nothing, so a client may allow it without asking.
fn read_tool(name: &str, description: &str, input_schema: Json) -> Json {
    Json::obj(vec![
        ("name", Json::str(name)),
        ("description", Json::str(description)),
        ("inputSchema", input_schema),
        ("annotations", Json::obj(vec![("readOnlyHint", Json::Bool(true))])),
    ])
}

fn tool_definitions() -> Json {
    let host_prop = prop_str("Saved host name or IP/hostname (from list_hosts)");
    let mut tools = manage::tools(&host_prop);
    tools.extend(data::tools(&host_prop));
    tools.extend(vec![
        read_tool(
            "list_hosts",
            "List all saved SSH hosts in Awan Host Manager (without exposing credentials).",
            schema(vec![], &[]),
        ),
        read_tool(
            "get_server_summary",
            "Get live server summary (hostname, OS, kernel, CPU, RAM, swap, disks, uptime, updates, reboot status).",
            schema(vec![("host", host_prop.clone())], &["host"]),
        ),
        read_tool(
            "get_firewall_ports",
            "List listening ports (TCP/UDP) and active UFW/firewalld rules on the server.",
            schema(vec![("host", host_prop.clone())], &["host"]),
        ),
        tool_def(
            "exec_ssh_command",
            "Execute a shell command on a saved SSH host and return exit_code, stdout, and stderr.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("command", prop_str("Shell command to execute on the remote Linux host")),
                    ("timeout_secs", prop_int("Optional timeout in seconds (default 60, max 300)")),
                ],
                &["host", "command"],
            ),
        ),
        read_tool(
            "list_remote_dir",
            "List files and folders in a remote directory.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("path", prop_str("Absolute Linux path or ~")),
                    ("query", prop_str("Optional filename filter")),
                    ("show_hidden", prop_bool("Include dotfiles (default false)")),
                ],
                &["host", "path"],
            ),
        ),
        read_tool(
            "read_remote_file",
            "Read a UTF-8 text file on the server (up to 1 MiB) and return its revision hash and contents.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("path", prop_str("Absolute Linux file path")),
                ],
                &["host", "path"],
            ),
        ),
        tool_def(
            "write_remote_file",
            "Save UTF-8 text content to a remote file with conflict check (fetches current revision automatically if omitted).",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("path", prop_str("Absolute Linux file path")),
                    ("text", prop_str("Full UTF-8 file content to write")),
                    ("revision", prop_str("Optional 64-hex SHA-256 revision from read_remote_file")),
                ],
                &["host", "path", "text"],
            ),
        ),
        tool_def(
            "manage_remote_fs",
            "Perform file-manager operations: create_file, create_folder, delete, rename, copy, chmod, stat.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("action", prop_str("One of: create_file, create_folder, delete, rename, copy, chmod, stat")),
                    ("path", prop_str("Target or source absolute Linux path")),
                    ("to", prop_str("Destination path (for rename, copy)")),
                    ("recursive", prop_bool("Recursive flag (for delete, copy, chmod)")),
                    ("sudo", prop_bool("Use passwordless sudo for delete (default false)")),
                    ("mode", prop_str("Octal permission mode like '755' or '644' (for chmod)")),
                ],
                &["host", "action", "path"],
            ),
        ),
        read_tool(
            "docker_list",
            "List all Docker containers and their states, images, ports, and Compose project labels.",
            schema(vec![("host", host_prop.clone())], &["host"]),
        ),
        tool_def(
            "docker_action",
            "Control Docker: logs, start, stop, restart, remove, exec, image_pull, image_remove, image_prune, volume_create, volume_remove, volume_prune, network_create, build_cache_prune, compose_up, compose_down. Removing and pruning cannot be undone.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("action", prop_str("One of: logs, start, stop, restart, remove, exec, image_pull, image_remove, image_prune, volume_create, volume_remove, volume_prune, network_create, build_cache_prune, compose_up, compose_down")),
                    ("target", prop_str("Container, image, volume, network, or Compose project name (not needed for prune)")),
                    ("service", prop_str("Only this service (for compose_up)")),
                    ("working_dir", prop_str("Project folder, for a Compose project with no containers yet")),
                    ("command", prop_str("Shell command to run inside container (for exec)")),
                    ("tail", prop_int("Number of log lines (for logs, default 200)")),
                    ("all", prop_bool("Remove all unused images (for image_prune)")),
                ],
                &["host", "action"],
            ),
        ),
        read_tool(
            "caddy_list",
            "Inspect Caddy status (installed, version, systemd status, Caddyfile import) and list /etc/caddy/sites/*.caddy files.",
            schema(vec![("host", host_prop.clone())], &["host"]),
        ),
        read_tool(
            "caddy_read",
            "Read a Caddy site configuration file from /etc/caddy/sites/<filename>.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("filename", prop_str("Site filename, e.g. app.example.com.caddy")),
                ],
                &["host", "filename"],
            ),
        ),
        tool_def(
            "caddy_save",
            "Write /etc/caddy/sites/<filename>, run caddy validate (auto-rollback on failure), and gracefully reload Caddy.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("filename", prop_str("Site filename, e.g. app.example.com.caddy")),
                    ("text", prop_str("Full Caddyfile site block content")),
                ],
                &["host", "filename", "text"],
            ),
        ),
        tool_def(
            "caddy_delete",
            "Delete /etc/caddy/sites/<filename>, validate with caddy validate (auto-rollback on failure), and gracefully reload Caddy.",
            schema(
                vec![
                    ("host", host_prop.clone()),
                    ("filename", prop_str("Site filename to delete")),
                ],
                &["host", "filename"],
            ),
        ),
        tool_def(
            "system_maintenance",
            "Run server maintenance actions: update_system, os_upgrade, fix_packages, install_app, remove_package, firewall_allow, firewall_deny, firewall_delete_rule, firewall_enable, firewall_disable, firewall_reload, fail2ban, auto_updates, git_clone, reboot, shutdown. Ask the user before anything that removes data or can cut off access; enabling a firewall with no rule for the SSH port locks everyone out.",
            schema(
                vec![
                    ("host", host_prop),
                    ("action", prop_str("One of: update_system, os_upgrade, fix_packages, install_app, remove_package, firewall_allow, firewall_deny, firewall_delete_rule, firewall_enable, firewall_disable, firewall_reload, fail2ban, auto_updates, git_clone, reboot, shutdown")),
                    ("rule_number", prop_int("UFW rule number for firewall_delete_rule (see get_firewall_ports)")),
                    ("url", prop_str("SSH repository URL for git_clone")),
                    ("parent", prop_str("Existing folder to clone into, for git_clone")),
                    ("dir", prop_str("New folder name for git_clone (default: the repository name)")),
                    ("app", prop_str("App id for install_app: nginx, caddy, certbot, docker, compose, git, node, redis, postgres")),
                    ("package", prop_str("Package name for remove_package")),
                    ("engine", prop_str("Firewall engine: ufw or firewalld")),
                    ("port", prop_int("Port number for firewall_allow / firewall_deny")),
                    ("protocol", prop_str("Protocol: tcp or udp (default tcp)")),
                ],
                &["host", "action"],
            ),
        ),
    ]);
    Json::Array(tools)
}

async fn call_tool(pool: &mut SshPool, name: &str, args: &Json) -> Result<String> {
    match name {
        "list_hosts" => {
            let (hosts, skipped) = crate::host_store::list()?;
            let items: Vec<Json> = hosts
                .into_iter()
                .map(|h| {
                    Json::obj(vec![
                        ("name", Json::String(h.name)),
                        ("address", Json::String(h.address)),
                        ("port", Json::Number(h.port as f64)),
                        ("user", Json::String(h.user)),
                        ("auth", Json::str(if h.key_auth { "key" } else { "password" })),
                    ])
                })
                .collect();
            Ok(Json::obj(vec![
                ("hosts", Json::Array(items)),
                ("skipped", Json::Number(skipped as f64)),
            ])
            .encode())
        }
        "get_server_summary" => {
            let host = req_str(args, "host")?;
            let (_, mut ch) = pool.open_channel(host).await?;
            let report = timeout(
                Duration::from_secs(45),
                crate::live::execute(&mut ch, crate::live::Request::new(crate::live::Kind::Summary)),
            )
            .await
            .context("Summary timed out")??;
            let _ = ch.close().await;
            Ok(report_to_json(&report).encode())
        }
        "get_firewall_ports" => {
            let host = req_str(args, "host")?;
            let (_, mut ch) = pool.open_channel(host).await?;
            let report = timeout(
                Duration::from_secs(45),
                crate::live::execute(&mut ch, crate::live::Request::new(crate::live::Kind::Ports)),
            )
            .await
            .context("Firewall/ports read timed out")??;
            let _ = ch.close().await;
            Ok(report_to_json(&report).encode())
        }
        "exec_ssh_command" => {
            let host = req_str(args, "host")?;
            let command = req_str(args, "command")?;
            let secs = args.get("timeout_secs").and_then(Json::as_u64).unwrap_or(60).clamp(1, 300);
            let (_, mut ch) = pool.open_channel(host).await?;
            let (code, stdout, stderr) = run_exec(&mut ch, command, Duration::from_secs(secs)).await?;
            let _ = ch.close().await;
            Ok(Json::obj(vec![
                ("exit_code", code.map(|c| Json::Number(c as f64)).unwrap_or(Json::Null)),
                ("stdout", Json::String(stdout)),
                ("stderr", Json::String(stderr)),
            ])
            .encode())
        }
        "list_remote_dir" => {
            let host = req_str(args, "host")?;
            let path = req_str(args, "path")?.to_owned();
            let query = args.get("query").and_then(Json::as_str).unwrap_or("").to_owned();
            let show_hidden = args.get("show_hidden").and_then(Json::as_bool).unwrap_or(false);
            let (_, mut ch) = pool.open_channel(host).await?;
            let dir = timeout(
                Duration::from_secs(45),
                crate::remote_directory::read(&mut ch, path, query, show_hidden),
            )
            .await
            .context("Directory listing timed out")??;
            let _ = ch.close().await;
            let entries: Vec<Json> = dir
                .entries
                .into_iter()
                .map(|e| {
                    Json::obj(vec![
                        ("name", Json::String(e.name)),
                        ("kind", Json::String(e.kind)),
                        ("size", e.size.map(|s| Json::Number(s as f64)).unwrap_or(Json::Null)),
                        ("modified", Json::String(e.modified)),
                        ("permissions", Json::String(e.permissions)),
                        ("git", Json::Bool(e.git)),
                    ])
                })
                .collect();
            Ok(Json::obj(vec![
                ("path", Json::String(dir.path)),
                ("home", Json::String(dir.home)),
                ("truncated", Json::Bool(dir.truncated)),
                ("entries", Json::Array(entries)),
            ])
            .encode())
        }
        "read_remote_file" => {
            let host = req_str(args, "host")?;
            let path = req_str(args, "path")?.to_owned();
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::remote_file::execute(&mut ch, crate::remote_file::Request::Read { path }),
            )
            .await
            .context("Read file timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::remote_file::Reply::Read { path, revision, text } => Ok(Json::obj(vec![
                    ("path", Json::String(path)),
                    ("revision", Json::String(revision)),
                    ("text", Json::String(text)),
                ])
                .encode()),
                _ => bail!("Unexpected file reply"),
            }
        }
        "write_remote_file" => {
            let host = req_str(args, "host")?;
            let path = req_str(args, "path")?.to_owned();
            let text = req_str(args, "text")?.to_owned();
            let revision = match args.get("revision").and_then(Json::as_str).filter(|s| !s.is_empty()) {
                Some(rev) => rev.to_owned(),
                None => {
                    let (_, mut ch) = pool.open_channel(host).await?;
                    let read = timeout(
                        Duration::from_secs(45),
                        crate::remote_file::execute(&mut ch, crate::remote_file::Request::Read { path: path.clone() }),
                    )
                    .await
                    .context("Reading current file revision timed out")??;
                    let _ = ch.close().await;
                    match read {
                        crate::remote_file::Reply::Read { revision, .. } => revision,
                        _ => bail!("Failed to fetch current file revision"),
                    }
                }
            };
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::remote_file::execute(&mut ch, crate::remote_file::Request::Save { path: path.clone(), revision, text }),
            )
            .await
            .context("Save file timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::remote_file::Reply::Saved { revision } => Ok(Json::obj(vec![
                    ("path", Json::String(path)),
                    ("revision", Json::String(revision)),
                    ("saved", Json::Bool(true)),
                ])
                .encode()),
                _ => bail!("Unexpected save reply"),
            }
        }
        "manage_remote_fs" => {
            let host = req_str(args, "host")?;
            let action = req_str(args, "action")?;
            let path = req_str(args, "path")?.to_owned();
            let recursive = args.get("recursive").and_then(Json::as_bool).unwrap_or(false);
            let sudo = args.get("sudo").and_then(Json::as_bool).unwrap_or(false);
            let request = match action {
                "create_file" => crate::remote_fs::Request::CreateFile { path },
                "create_folder" => crate::remote_fs::Request::CreateFolder { path },
                "delete" => crate::remote_fs::Request::Delete { path, recursive, sudo },
                "rename" => crate::remote_fs::Request::Rename { from: path, to: req_str(args, "to")?.to_owned() },
                "copy" => crate::remote_fs::Request::Copy { from: path, to: req_str(args, "to")?.to_owned(), recursive },
                "chmod" => {
                    let mode_str = req_str(args, "mode")?;
                    let mode = u32::from_str_radix(mode_str.trim(), 8).context("Invalid octal mode (e.g. 755)")?;
                    crate::remote_fs::Request::Chmod { path, mode, recursive }
                }
                "stat" => crate::remote_fs::Request::Stat { path },
                _ => bail!("Unknown manage_remote_fs action: {action}"),
            };
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(Duration::from_secs(60), crate::remote_fs::execute(&mut ch, request))
                .await
                .context("File manager operation timed out")??;
            let _ = ch.close().await;
            let result = match reply {
                crate::remote_fs::Reply::Created { path } => format!("Created: {path}"),
                crate::remote_fs::Reply::Deleted { path } => format!("Deleted: {path}"),
                crate::remote_fs::Reply::Renamed { from, to } => format!("Renamed: {from} -> {to}"),
                crate::remote_fs::Reply::Copied { to } => format!("Copied to: {to}"),
                crate::remote_fs::Reply::Uploaded { path } => format!("Uploaded: {path}"),
                crate::remote_fs::Reply::Chmoded { path, mode, .. } => format!("Changed mode of {path} to {mode:o}"),
                crate::remote_fs::Reply::Stat(info) => Json::obj(vec![
                    ("path", Json::String(info.path)),
                    ("kind", Json::String(info.kind)),
                    ("size", Json::Number(info.size as f64)),
                    ("permissions", Json::String(info.permissions)),
                    ("mode_octal", Json::String(info.mode_octal)),
                    ("owner", Json::String(info.owner)),
                    ("group", Json::String(info.group)),
                    ("modified", Json::String(info.modified)),
                ])
                .encode(),
            };
            Ok(result)
        }
        "docker_list" => {
            let host = req_str(args, "host")?;
            let (_, mut ch) = pool.open_channel(host).await?;
            let containers = timeout(Duration::from_secs(30), crate::docker::list(&mut ch))
                .await
                .context("Docker list timed out")??;
            let _ = ch.close().await;
            let items: Vec<Json> = containers
                .into_iter()
                .map(|c| {
                    Json::obj(vec![
                        ("name", Json::String(c.name)),
                        ("image", Json::String(c.image)),
                        ("state", Json::String(c.state)),
                        ("status", Json::String(c.status)),
                        ("ports", Json::String(c.ports)),
                        ("project", Json::String(c.project)),
                        ("service", Json::String(c.service)),
                    ])
                })
                .collect();
            Ok(Json::obj(vec![("containers", Json::Array(items))]).encode())
        }
        "docker_action" => {
            let host = req_str(args, "host")?;
            let action = req_str(args, "action")?;
            let command = if action == "logs" {
                let target = req_str(args, "target")?;
                if !crate::docker::valid_name(target) {
                    bail!("Invalid container name");
                }
                let tail = args.get("tail").and_then(Json::as_u64).unwrap_or(200).clamp(1, 2000);
                crate::docker::docker_shell(&format!("exec 2>&1; docker logs --tail {tail} '{}'", target.replace('\'', "'\"'\"'")))
            } else {
                let act = match action {
                    "start" => crate::docker::Action::Start(req_str(args, "target")?.to_owned()),
                    "stop" => crate::docker::Action::Stop(req_str(args, "target")?.to_owned()),
                    "restart" => crate::docker::Action::Restart(req_str(args, "target")?.to_owned()),
                    "remove" => crate::docker::Action::ContainerRemove(req_str(args, "target")?.to_owned()),
                    "exec" => crate::docker::Action::Exec {
                        container: req_str(args, "target")?.to_owned(),
                        command: req_str(args, "command")?.to_owned(),
                    },
                    "image_pull" => crate::docker::Action::ImagePull(req_str(args, "target")?.to_owned()),
                    "image_remove" => crate::docker::Action::ImageRemove(req_str(args, "target")?.to_owned()),
                    "image_prune" => crate::docker::Action::ImagePrune {
                        all: args.get("all").and_then(Json::as_bool).unwrap_or(false),
                    },
                    "volume_prune" => crate::docker::Action::VolumePrune,
                    "volume_create" => crate::docker::Action::VolumeCreate(req_str(args, "target")?.to_owned()),
                    "volume_remove" => crate::docker::Action::VolumeRemove(req_str(args, "target")?.to_owned()),
                    "network_create" => crate::docker::Action::NetworkCreate(req_str(args, "target")?.to_owned()),
                    "build_cache_prune" => crate::docker::Action::BuildCachePrune,
                    "compose_up" | "compose_down" => {
                        let name = req_str(args, "target")?;
                        let (_, mut ch) = pool.open_channel(host).await?;
                        let containers = timeout(Duration::from_secs(30), crate::docker::list(&mut ch))
                            .await
                            .context("Docker list timed out")??;
                        let _ = ch.close().await;
                        let project = containers
                            .iter()
                            .filter(|container| container.project == name)
                            .find_map(|container| container.project())
                            .or_else(|| {
                                opt_str(args, "working_dir").map(|folder| crate::docker::Project {
                                    name: name.to_owned(),
                                    working_dir: folder.to_owned(),
                                    config_files: Vec::new(),
                                })
                            })
                            .with_context(|| format!("Compose project '{name}' has no containers; give 'working_dir'"))?;
                        if action == "compose_up" {
                            crate::docker::Action::ComposeUp { project, service: opt_str(args, "service").map(str::to_owned) }
                        } else {
                            crate::docker::Action::ComposeDown(project)
                        }
                    }
                    _ => bail!("Unknown docker_action: {action}"),
                };
                act.command()?
            };
            let (_, mut ch) = pool.open_channel(host).await?;
            // Pulling and building images can take far longer than the rest.
            let secs = if matches!(action, "compose_up" | "image_pull") { 600 } else { 120 };
            let (code, stdout, stderr) = run_exec(&mut ch, &command, Duration::from_secs(secs)).await?;
            let _ = ch.close().await;
            Ok(Json::obj(vec![
                ("exit_code", code.map(|c| Json::Number(c as f64)).unwrap_or(Json::Null)),
                ("stdout", Json::String(stdout)),
                ("stderr", Json::String(stderr)),
            ])
            .encode())
        }
        "caddy_list" => {
            let host = req_str(args, "host")?;
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::caddy::execute(&mut ch, crate::caddy::Request::List),
            )
            .await
            .context("Caddy list timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::caddy::Reply::Listed(s) => {
                    let sites: Vec<Json> = s
                        .sites
                        .into_iter()
                        .map(|e| {
                            Json::obj(vec![
                                ("filename", Json::String(e.filename)),
                                ("bytes", Json::Number(e.bytes as f64)),
                            ])
                        })
                        .collect();
                    Ok(Json::obj(vec![
                        ("installed", Json::Bool(s.installed)),
                        ("version", Json::String(s.version)),
                        ("service_active", Json::String(s.service_active)),
                        ("caddyfile_exists", Json::Bool(s.caddyfile_exists)),
                        ("imports_sites", Json::Bool(s.imports_sites)),
                        ("sites", Json::Array(sites)),
                    ])
                    .encode())
                }
                _ => bail!("Unexpected Caddy reply"),
            }
        }
        "caddy_read" => {
            let host = req_str(args, "host")?;
            let filename = req_str(args, "filename")?.to_owned();
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::caddy::execute(&mut ch, crate::caddy::Request::Read { filename }),
            )
            .await
            .context("Caddy read timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::caddy::Reply::Read { filename, text } => Ok(Json::obj(vec![
                    ("filename", Json::String(filename)),
                    ("text", Json::String(text)),
                ])
                .encode()),
                _ => bail!("Unexpected Caddy reply"),
            }
        }
        "caddy_save" => {
            let host = req_str(args, "host")?;
            let filename = req_str(args, "filename")?.to_owned();
            let text = req_str(args, "text")?.to_owned();
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::caddy::execute(&mut ch, crate::caddy::Request::Save { filename, text }),
            )
            .await
            .context("Caddy save timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::caddy::Reply::Saved { filename, message } => Ok(Json::obj(vec![
                    ("filename", Json::String(filename)),
                    ("message", Json::String(message)),
                ])
                .encode()),
                _ => bail!("Unexpected Caddy reply"),
            }
        }
        "caddy_delete" => {
            let host = req_str(args, "host")?;
            let filename = req_str(args, "filename")?.to_owned();
            let (_, mut ch) = pool.open_channel(host).await?;
            let reply = timeout(
                Duration::from_secs(45),
                crate::caddy::execute(&mut ch, crate::caddy::Request::Delete { filename }),
            )
            .await
            .context("Caddy delete timed out")??;
            let _ = ch.close().await;
            match reply {
                crate::caddy::Reply::Deleted { filename, message } => Ok(Json::obj(vec![
                    ("filename", Json::String(filename)),
                    ("message", Json::String(message)),
                ])
                .encode()),
                _ => bail!("Unexpected Caddy reply"),
            }
        }
        "system_maintenance" => {
            let host = req_str(args, "host")?;
            let action = req_str(args, "action")?;
            let maintenance = match action {
                "update_system" => crate::packages::Maintenance::SystemUpdate,
                "os_upgrade" => crate::packages::Maintenance::OsUpgrade,
                "fix_packages" => crate::packages::Maintenance::FixPackages,
                "install_app" => {
                    let app_id = req_str(args, "app")?;
                    let app = crate::packages::Software::ALL
                        .into_iter()
                        .find(|a| a.id().eq_ignore_ascii_case(app_id))
                        .with_context(|| format!("Unknown app '{app_id}'"))?;
                    crate::packages::Maintenance::Install(app)
                }
                "remove_package" => crate::packages::Maintenance::Remove(req_str(args, "package")?.to_owned()),
                "firewall_allow" | "firewall_deny" => {
                    let engine = args.get("engine").and_then(Json::as_str).unwrap_or("ufw").to_owned();
                    let port = args.get("port").and_then(Json::as_u64).and_then(|p| u16::try_from(p).ok()).context("Valid 'port' (1-65535) is required")?;
                    let protocol = args.get("protocol").and_then(Json::as_str).unwrap_or("tcp").to_owned();
                    crate::packages::Maintenance::Server(crate::live::Action::Firewall {
                        engine,
                        port,
                        protocol,
                        open: action == "firewall_allow",
                    })
                }
                "firewall_reload" => {
                    let engine = args.get("engine").and_then(Json::as_str).unwrap_or("ufw").to_owned();
                    crate::packages::Maintenance::Server(crate::live::Action::FirewallReload { engine })
                }
                "firewall_enable" | "firewall_disable" => {
                    let engine = args.get("engine").and_then(Json::as_str).unwrap_or("ufw").to_owned();
                    crate::packages::Maintenance::Server(crate::live::Action::FirewallToggle { engine, enable: action == "firewall_enable" })
                }
                "firewall_delete_rule" => {
                    let number = args.get("rule_number").and_then(Json::as_u64).and_then(|n| u32::try_from(n).ok()).context("A valid 'rule_number' is required")?;
                    crate::packages::Maintenance::Server(crate::live::Action::FirewallDeleteRule { number })
                }
                "fail2ban" => crate::packages::Maintenance::System(crate::system::Action::Fail2ban),
                "auto_updates" => crate::packages::Maintenance::System(crate::system::Action::AutoUpdates),
                "git_clone" => {
                    let url = req_str(args, "url")?.to_owned();
                    let dir = match opt_str(args, "dir") {
                        Some(dir) => dir.to_owned(),
                        None => crate::packages::git_repo_name(&url).context("Give 'dir' for the new folder")?,
                    };
                    crate::packages::Maintenance::GitClone { url, parent: req_str(args, "parent")?.to_owned(), dir }
                }
                "reboot" => crate::packages::Maintenance::Server(crate::live::Action::Power { reboot: true }),
                "shutdown" => crate::packages::Maintenance::Server(crate::live::Action::Power { reboot: false }),
                _ => bail!("Unknown system_maintenance action: {action}"),
            };
            let command = maintenance.command()?;
            let (_, mut ch) = pool.open_channel(host).await?;
            let (code, stdout, stderr) = run_exec(&mut ch, &command, Duration::from_secs(300)).await?;
            let _ = ch.close().await;
            Ok(Json::obj(vec![
                ("action", Json::String(maintenance.title())),
                ("exit_code", code.map(|c| Json::Number(c as f64)).unwrap_or(Json::Null)),
                ("stdout", Json::String(stdout)),
                ("stderr", Json::String(stderr)),
            ])
            .encode())
        }
        _ => {
            if let Some(reply) = manage::call(pool, name, args).await? { return Ok(reply.encode()); }
            if let Some(reply) = data::call(pool, name, args).await? { return Ok(reply.encode()); }
            bail!("Unknown tool: {name}")
        }
    }
}

fn req_str<'a>(args: &'a Json, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing required string parameter '{key}'"))
}

fn opt_str<'a>(args: &'a Json, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Json::as_str).filter(|s| !s.is_empty())
}

fn flag(args: &Json, key: &str) -> bool {
    args.get(key).and_then(Json::as_bool).unwrap_or(false)
}

fn number(value: u64) -> Json {
    Json::Number(value as f64)
}

/// The `limit` argument, kept within what one reply should hold.
fn limit(args: &Json, default: u64) -> usize {
    args.get("limit").and_then(Json::as_u64).unwrap_or(default).clamp(1, MAX_ITEMS) as usize
}

/// Whether any field contains the `filter` argument; no filter matches all.
fn matches_filter(args: &Json, fields: &[&str]) -> bool {
    let Some(filter) = opt_str(args, "filter") else { return true; };
    let filter = filter.to_lowercase();
    fields.iter().any(|field| field.to_lowercase().contains(&filter))
}

/// Runs a prepared command on the host and reports how it ended.
async fn exec_json(pool: &mut SshPool, args: &Json, title: &str, command: &str, secs: u64) -> Result<Json> {
    let (_, mut channel) = pool.open_channel(req_str(args, "host")?).await?;
    let (code, stdout, stderr) = run_exec(&mut channel, command, Duration::from_secs(secs)).await?;
    let _ = channel.close().await;
    Ok(Json::obj(vec![
        ("action", Json::str(title)),
        ("exit_code", code.map_or(Json::Null, |code| number(code.into()))),
        ("stdout", Json::String(stdout)),
        ("stderr", Json::String(stderr)),
    ]))
}

fn report_to_json(report: &crate::live::Report) -> Json {
    let rows = report
        .rows
        .iter()
        .map(|row| Json::Array(row.iter().map(|cell| Json::String(cell.clone())).collect()))
        .collect();
    Json::obj(vec![("rows", Json::Array(rows))])
}

async fn run_exec(
    channel: &mut russh::Channel<client::Msg>,
    command: &str,
    limit: Duration,
) -> Result<(Option<u32>, String, String)> {
    timeout(Duration::from_secs(10), channel.exec(true, command))
        .await
        .context("Starting remote command timed out")??;
    let _ = channel.eof().await;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = None;

    let collect = async {
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    let rem = MAX_EXEC_BYTES.saturating_sub(stdout.len());
                    stdout.extend_from_slice(&data[..data.len().min(rem)]);
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    let rem = MAX_EXEC_BYTES.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..data.len().min(rem)]);
                }
                ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    };

    timeout(limit, collect).await.context("Remote command timed out")?;
    Ok((
        exit_code,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency RFC 8259 JSON parser & serializer
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn str(s: &str) -> Self { Self::String(s.to_owned()) }
    fn obj(entries: Vec<(&str, Json)>) -> Self {
        Self::Object(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self { Self::String(s) => Some(s.as_str()), _ => None }
    }
    fn as_bool(&self) -> Option<bool> {
        match self { Self::Bool(b) => Some(*b), _ => None }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n as u64),
            _ => None,
        }
    }
    fn encode(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }
    fn write_to(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Number(n) => {
                if n.fract() == 0.0 && *n >= i64::MIN as f64 && *n <= i64::MAX as f64 {
                    out.push_str(&(*n as i64).to_string());
                } else {
                    out.push_str(&n.to_string());
                }
            }
            Self::String(s) => write_json_str(s, out),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 { out.push(','); }
                    item.write_to(out);
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 { out.push(','); }
                    write_json_str(k, out);
                    out.push(':');
                    v.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

mod json {
    use super::Json;
    use anyhow::{Result, bail};

    pub fn parse(input: &str) -> Result<Json> {
        let mut parser = Parser { bytes: input.as_bytes(), pos: 0 };
        let val = parser.parse_value()?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            bail!("Trailing characters in JSON");
        }
        Ok(val)
    }

    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> Parser<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            }
        }

        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.pos).copied()
        }

        fn parse_value(&mut self) -> Result<Json> {
            self.skip_ws();
            match self.peek() {
                Some(b'"') => self.parse_string().map(Json::String),
                Some(b'{') => self.parse_object(),
                Some(b'[') => self.parse_array(),
                Some(b't') => self.expect(b"true").map(|()| Json::Bool(true)),
                Some(b'f') => self.expect(b"false").map(|()| Json::Bool(false)),
                Some(b'n') => self.expect(b"null").map(|()| Json::Null),
                Some(b'-' | b'0'..=b'9') => self.parse_number(),
                _ => bail!("Unexpected token at byte {}", self.pos),
            }
        }

        fn expect(&mut self, literal: &[u8]) -> Result<()> {
            if self.bytes.get(self.pos..self.pos + literal.len()) == Some(literal) {
                self.pos += literal.len();
                Ok(())
            } else {
                bail!("Invalid literal at byte {}", self.pos)
            }
        }

        fn parse_string(&mut self) -> Result<String> {
            if self.peek() != Some(b'"') { bail!("Expected '\"'"); }
            self.pos += 1;
            let mut out = String::new();
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                if b == b'"' {
                    self.pos += 1;
                    return Ok(out);
                }
                if b == b'\\' {
                    self.pos += 1;
                    let Some(esc) = self.peek() else { bail!("Unterminated escape"); };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    bail!("Invalid UTF-16 surrogate");
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                let combined = 0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(combined).ok_or_else(|| anyhow::anyhow!("Invalid unicode scalar"))?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(code as u32).ok_or_else(|| anyhow::anyhow!("Invalid unicode scalar"))?;
                                out.push(ch);
                            }
                        }
                        _ => bail!("Invalid escape sequence"),
                    }
                } else {
                    let start = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'"' && self.bytes[self.pos] != b'\\' {
                        self.pos += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..self.pos])?;
                    out.push_str(slice);
                }
            }
            bail!("Unterminated JSON string")
        }

        fn parse_hex4(&mut self) -> Result<u16> {
            let slice = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| anyhow::anyhow!("Truncated \\u escape"))?;
            self.pos += 4;
            let text = std::str::from_utf8(slice)?;
            Ok(u16::from_str_radix(text, 16)?)
        }

        fn parse_number(&mut self) -> Result<Json> {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && matches!(self.bytes[self.pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                self.pos += 1;
            }
            let text = std::str::from_utf8(&self.bytes[start..self.pos])?;
            let n: f64 = text.parse()?;
            Ok(Json::Number(n))
        }

        fn parse_array(&mut self) -> Result<Json> {
            self.pos += 1; // '['
            let mut items = Vec::new();
            self.skip_ws();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(Json::Array(items));
            }
            loop {
                items.push(self.parse_value()?);
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b']') => { self.pos += 1; return Ok(Json::Array(items)); }
                    _ => bail!("Expected ',' or ']' in array at byte {}", self.pos),
                }
            }
        }

        fn parse_object(&mut self) -> Result<Json> {
            self.pos += 1; // '{'
            let mut entries = Vec::new();
            self.skip_ws();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(Json::Object(entries));
            }
            loop {
                self.skip_ws();
                let key = self.parse_string()?;
                self.skip_ws();
                if self.peek() != Some(b':') { bail!("Expected ':' at byte {}", self.pos); }
                self.pos += 1;
                let value = self.parse_value()?;
                entries.push((key, value));
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b'}') => { self.pos += 1; return Ok(Json::Object(entries)); }
                    _ => bail!("Expected ',' or '}}' in object at byte {}", self.pos),
                }
            }
        }
    }
}
