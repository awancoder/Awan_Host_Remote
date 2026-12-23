//! One cancellable SSH session, with bounded queues between networking and UI.
use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use russh::{ChannelMsg, client, keys};
use russh::keys::PublicKeyOrCertificate;
use tokio::sync::{mpsc, oneshot, watch};
use zeroize::Zeroizing;

use crate::model::Host;

pub struct Credentials {
    pub secret: Zeroizing<String>,
    pub key_path: String,
    pub use_saved: bool,
    pub remember: bool,
}

pub struct TrustPrompt {
    pub host: String,
    pub fingerprint: String,
    pub algorithm: String,
    pub changed_line: Option<usize>,
    pub answer: oneshot::Sender<bool>,
}

#[allow(dead_code)]
pub enum Event {
    Status(&'static str),
    Trust(TrustPrompt),
    Ready,
    ProfileSaved(Result<String, String>),
    Output(Vec<u8>),
    UpdateReady,
    UpdateOutput(Vec<u8>),
    UpdateEnd(Result<(), String>),
    Inventory(Result<crate::packages::Inventory, String>),
    File(Result<crate::remote_file::Reply, String>),
    Fs(Result<crate::remote_fs::Reply, String>),
    Git(Result<crate::git_auth::Reply, String>),
    Docker(Result<crate::docker_access::Access, String>),
    DockerList(Result<Vec<crate::docker::Container>, String>),
    DockerStats(Result<crate::docker::Stats, String>),
    DockerResources(Result<crate::docker::Resources, String>),
    DockerOutput(Vec<u8>),
    DockerEnd(Result<(), String>),
    /// Bytes of a backup written to the local file so far.
    DockerProgress(u64),
    /// Bytes of a downloaded file or folder archive written so far.
    DownloadProgress(u64),
    /// A warning is returned when the archive was saved but files changed
    /// while being read.
    DownloadEnd(Result<Option<String>, String>),
    /// Container name the query ran in, and its result.
    DockerDb(String, Result<crate::docker_db::Reply, String>),
    Live(crate::live::Kind, Result<crate::live::Report, String>),
    Stalwart(Result<crate::live::Report, String>),
    Caddy(Result<crate::caddy::Reply, String>),
    /// The SSH tunnel's local port once listening, `None` once closed.
    Tunnel(Result<Option<u16>, String>),
    End(Result<(), String>),
}

#[allow(dead_code)]
pub enum Command {
    Input { update: bool, bytes: Vec<u8> },
    Maintain(crate::packages::Maintenance),
    InspectPackages,
    File(crate::remote_file::Request),
    Fs(crate::remote_fs::Request),
    Git(crate::git_auth::Request),
    DockerCheck,
    DockerList,
    DockerStats,
    DockerResources,
    DockerRun(crate::docker::Action),
    /// Runs a download action (backup) and writes its stdout to `local`.
    DockerDownload { action: crate::docker::Action, local: PathBuf },
    DockerCancel,
    /// Saves a remote file, or a folder as `.tar.gz`, to `local` on this computer.
    Download { remote: String, folder: bool, local: PathBuf },
    DownloadCancel,
    DockerDb(crate::docker_db::Request),
    Live(crate::live::Request),
    Stalwart(crate::stalwart::Request),
    Caddy(crate::caddy::Request),
    /// Listens on a random `127.0.0.1` port here and forwards each
    /// connection to `host:port` as seen from the server (`direct-tcpip`).
    TunnelOpen { host: String, port: u16 },
    TunnelClose,
}

#[derive(Clone)]
struct Events {
    sender: mpsc::Sender<Event>,
}

impl Events {
    async fn send(&self, event: Event) -> Result<()> {
        self.sender.send(event).await.map_err(|_| anyhow::anyhow!("{}", crate::i18n::tr("Session closed", "Sesi ditutup")))?;
        Ok(())
    }

    async fn output(&self, bytes: &[u8]) -> Result<()> {
        self.channel_output(bytes, false).await
    }

    async fn channel_output(&self, bytes: &[u8], update: bool) -> Result<()> {
        // At most 64 queued events of 4 KiB. Backpressure reaches the SSH channel.
        for chunk in bytes.chunks(4096) {
            self.send(if update { Event::UpdateOutput(chunk.to_vec()) } else { Event::Output(chunk.to_vec()) }).await?;
        }
        Ok(())
    }
}

pub struct Connection {
    events: Option<mpsc::Receiver<Event>>,
    pub input: mpsc::Sender<Command>,
    pub size: watch::Sender<(u16, u16)>,
    stop: Option<oneshot::Sender<()>>,
}

impl Connection {
    /// Takes the event receiver so a `cx.spawn` task can own it directly.
    /// Returns `None` if already taken.
    pub fn events_once(&mut self) -> Option<mpsc::Receiver<Event>> {
        self.events.take()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() { let _ = stop.send(()); }
    }
}

pub fn start(host: Host, credentials: Credentials, size: (u16, u16)) -> Result<Connection> {
    let (sender, events) = mpsc::channel(64);
    let (input, input_rx) = mpsc::channel(64);
    let (size, size_rx) = watch::channel(size);
    let (stop, stopped) = oneshot::channel();
    let output = Events { sender };
    std::thread::Builder::new().name("awan-ssh".into()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = output.sender.try_send(Event::End(Err(format!("{}: {error}", crate::i18n::tr("SSH runtime failed", "Runtime SSH gagal")))));
                return;
            }
        };
        runtime.block_on(async {
            let result = tokio::select! {
                _ = stopped => Ok(()),
                result = run(host, credentials, input_rx, size_rx, output.clone()) => result,
            };
            let _ = output.send(Event::End(result.map_err(|error| format!("{error:#}")))).await;
        });
        // Dropping this session's runtime cancels russh tasks and closes the socket.
        runtime.shutdown_timeout(Duration::from_millis(500));
    }).context(crate::i18n::tr("Unable to start SSH worker", "Tidak dapat memulai worker SSH"))?;
    Ok(Connection { events: Some(events), input, size, stop: Some(stop) })
}

struct Handler {
    host: String,
    port: u16,
    events: Events,
    known_hosts: PathBuf,
}

impl client::Handler for Handler {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        use crate::i18n::tr;
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            bail!("{}", tr("SSH host certificates are not supported yet. Use a standard host key.", "Sertifikat host SSH belum didukung. Gunakan host key biasa."));
        };
        let changed_line = match keys::check_known_hosts_path(&self.host, self.port, key, &self.known_hosts) {
            Ok(true) => return Ok(true),
            Ok(false) => None,
            Err(keys::Error::KeyChanged { line }) => Some(line),
            Err(err) => {
                return Err(err).context(tr(
                    "known_hosts could not be read. Verify the server identity before updating host records",
                    "Berkas known_hosts tidak dapat dibaca. Verifikasi identitas server sebelum memperbarui catatan host",
                ));
            }
        };
        let (answer, response) = oneshot::channel();
        self.events.send(Event::Trust(TrustPrompt {
            host: format!("{}:{}", self.host, self.port),
            fingerprint: key.fingerprint(keys::HashAlg::Sha256).to_string(),
            algorithm: key.algorithm().to_string(),
            changed_line,
            answer,
        })).await?;
        if !response.await.unwrap_or(false) { bail!("{}", tr("Server identity was not approved", "Identitas server tidak disetujui")); }
        if let Some(line) = changed_line {
            remove_known_host_entries(&self.known_hosts, &self.host, self.port, line)
                .context(tr("Unable to update old host key", "Tidak dapat memperbarui host key lama"))?;
        }
        keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, &self.known_hosts)
            .context(tr("Unable to save host key", "Tidak dapat menyimpan host key"))?;
        Ok(true)
    }
}

fn remove_known_host_entries(path: &std::path::Path, host: &str, port: u16, changed_line: usize) -> Result<()> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let target = if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    };
    let kept: Vec<&str> = content
        .lines()
        .enumerate()
        .filter(|(idx, line)| {
            if idx + 1 == changed_line {
                return false;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return true;
            }
            let first_field = trimmed.split_whitespace().next().unwrap_or("");
            !first_field.split(',').any(|entry| entry.eq_ignore_ascii_case(&target))
        })
        .map(|(_, line)| line)
        .collect();
    let mut updated = kept.join("\n");
    if !updated.is_empty() {
        updated.push('\n');
    }
    std::fs::write(path, updated)?;
    Ok(())
}

pub(crate) fn known_hosts_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let root = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let base = root.context(crate::i18n::tr("User data directory is unavailable", "Direktori data pengguna tidak tersedia"))?;
    let new_path = base.join("awan-host-manager").join("known_hosts");
    if !new_path.exists() {
        let legacy_path = base.join("awan-host-remote").join("known_hosts");
        if legacy_path.exists() {
            if let Some(parent) = new_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&legacy_path, &new_path);
        }
    }
    Ok(new_path)
}

async fn run(
    host: Host, mut credentials: Credentials, mut input: mpsc::Receiver<Command>,
    mut size: watch::Receiver<(u16, u16)>, events: Events,
) -> Result<()> {
    use tokio::time::timeout;
    use crate::i18n::tr;
    if credentials.use_saved {
        events.send(Event::Status(tr("Reading saved login...", "Membaca login tersimpan..."))).await?;
        let saved = crate::host_store::read(&host.address)?;
        if saved.host.user != host.user || saved.host.port != host.port || saved.host.key_auth != host.key_auth {
            bail!("{}", tr("Saved profile has changed. Reopen the app to refresh the list or use manual login.", "Profil tersimpan sudah berubah. Buka ulang aplikasi untuk memuat daftar terbaru atau gunakan login manual."));
        }
        credentials.secret = saved.secret;
        credentials.key_path = saved.key_path;
    }
    events.send(Event::Status(tr("Connecting to server...", "Menghubungkan ke server..."))).await?;
    let known_hosts = known_hosts_path()?;
    // Do not treat access-denied or malformed storage as an unknown host.
    match std::fs::read_to_string(&known_hosts) {
        Ok(_) => {},
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
        Err(error) => return Err(error).context(tr("Unable to read known_hosts", "Tidak dapat membaca known_hosts")),
    }
    let socket = timeout(Duration::from_secs(15), tokio::net::TcpStream::connect((host.address.as_str(), host.port)))
        .await.context(tr("TCP connection timed out after 15 seconds", "Koneksi TCP melewati batas 15 detik"))?.context(tr("Server is unreachable", "Server tidak dapat dihubungi"))?;
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(15)), keepalive_max: 3,
        window_size: 256 * 1024, maximum_packet_size: 32768, channel_buffer_size: 32,
        ..Default::default()
    });
    let handler = Handler { host: host.address.clone(), port: host.port, events: events.clone(), known_hosts };
    let mut session = timeout(Duration::from_secs(120), client::connect_stream(config, socket, handler))
        .await.context(tr("SSH handshake/host verification timed out after 120 seconds", "Negosiasi SSH/verifikasi host melewati batas 120 detik"))??;
    events.send(Event::Status(tr("Authenticating...", "Mengautentikasi..."))).await?;
    let authentication = async {
        // Like OpenSSH, try "none" first: some gateways identify the client by
        // username alone (a token) and accept neither passwords nor keys.
        let none = session.authenticate_none(&host.user).await?;
        if none.success() {
            return Ok(none);
        }
        if host.key_auth {
            let key_path = credentials.key_path.clone();
            let passphrase = credentials.secret.clone();
            let key = tokio::task::spawn_blocking(move || {
                let passphrase = (!passphrase.is_empty()).then_some(passphrase.as_str());
                keys::load_secret_key(&key_path, passphrase)
            }).await.context(tr("Private key worker failed", "Worker private key gagal"))?
                .context(tr("Unable to read private key; check path, format, and passphrase", "Private key tidak dapat dibaca; periksa path, format, dan passphrase"))?;
            let hash = session.best_supported_rsa_hash().await?.flatten();
            session.authenticate_publickey(&host.user, keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await.map_err(anyhow::Error::from)
        } else {
            session.authenticate_password(&host.user, credentials.secret.as_str()).await.map_err(anyhow::Error::from)
        }
    };
    let authenticated = timeout(Duration::from_secs(30), authentication).await.context(tr("Authentication timed out", "Autentikasi timeout"))??;
    if !authenticated.success() { bail!("{}", tr("Authentication rejected. Check username, password, or private key. MFA/keyboard-interactive is not supported yet.", "Autentikasi ditolak. Periksa username, password, atau private key. MFA/keyboard-interactive belum didukung.")); }
    let mut channel = timeout(Duration::from_secs(10), session.channel_open_session()).await.context(tr("Opening session timed out", "Membuka sesi timeout"))??;
    let (rows, cols) = *size.borrow_and_update();
    channel.request_pty(true, "xterm-256color", cols.into(), rows.into(), 0, 0, &[]).await?;
    timeout(Duration::from_secs(10), wait_success(&mut channel, &events, false)).await.context(tr("PTY request timed out", "Permintaan PTY timeout"))??;
    channel.request_shell(true).await?;
    timeout(Duration::from_secs(10), wait_success(&mut channel, &events, false)).await.context(tr("Shell request timed out", "Permintaan shell timeout"))??;
    if credentials.remember && !credentials.use_saved {
        let result = crate::host_store::save(&host, &credentials.key_path, credentials.secret.as_str())
            .map(|()| host.address.clone()).map_err(|error| format!("{error:#}"));
        events.send(Event::ProfileSaved(result)).await?;
    }
    drop(credentials);
    events.send(Event::Ready).await?;
    let (mut reader, writer) = channel.split();
    let mut exit_status = None;
    let mut update: Option<SystemUpdate> = None;
    let mut shell_closed = false;
    let mut inspection: Option<tokio::task::JoinHandle<()>> = None;
    let mut file_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut fs_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut git_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut docker_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut live_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut stalwart_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut caddy_task: Option<tokio::task::JoinHandle<()>> = None;
    // One local listener at a time; its connections end with it or with
    // the session, since their channels belong to this connection.
    let mut tunnel: Option<(tokio::net::TcpListener, String, u16)> = None;
    let mut tunnel_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut docker_list_task: Option<tokio::task::JoinHandle<()>> = None;
    // A Docker page action (logs -f can run indefinitely), stoppable from the
    // page. It is not waited for when the shell ends: the session closes it.
    let mut docker_run_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut docker_cancel: Option<oneshot::Sender<()>> = None;
    let mut download_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut download_cancel: Option<oneshot::Sender<()>> = None;
    let mut docker_db_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut docker_stats_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut docker_resources_task: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        if shell_closed && update.is_none() && file_task.is_none() && fs_task.is_none() && git_task.is_none() && docker_task.is_none() && docker_list_task.is_none() && docker_db_task.is_none() && docker_stats_task.is_none() && docker_resources_task.is_none() { break; }
        tokio::select! {
            _ = async {
                match &mut file_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { file_task = None; },
            _ = async {
                match &mut fs_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { fs_task = None; },
            _ = async {
                match &mut git_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { git_task = None; },
            _ = async {
                match &mut docker_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { docker_task = None; },
            _ = async {
                match &mut docker_list_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { docker_list_task = None; },
            _ = async {
                match &mut docker_db_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { docker_db_task = None; },
            _ = async {
                match &mut docker_stats_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { docker_stats_task = None; },
            _ = async {
                match &mut docker_resources_task {
                    Some(task) => { let _ = task.await; }
                    None => std::future::pending::<()>().await,
                }
            } => { docker_resources_task = None; },
            accepted = async {
                match &tunnel {
                    Some((listener, ..)) => listener.accept().await,
                    None => std::future::pending().await,
                }
            } => {
                if let (Ok((stream, peer)), Some((_, host, port))) = (accepted, &tunnel) {
                    tunnel_tasks.retain(|task| !task.is_finished());
                    // A browser opens a handful of connections; more than
                    // this means something other than the wizard is using it.
                    if tunnel_tasks.len() < 16 {
                        let open = session.channel_open_direct_tcpip(host.clone(), u32::from(*port), peer.ip().to_string(), u32::from(peer.port()));
                        if let Ok(Ok(channel)) = timeout(Duration::from_secs(10), open).await {
                            tunnel_tasks.push(tokio::spawn(forward_tunnel(stream, channel)));
                        }
                    }
                }
            },
            command = input.recv() => match command {
                Some(Command::TunnelOpen { host, port }) => {
                    for task in tunnel_tasks.drain(..) { task.abort(); }
                    tunnel = None;
                    let result = match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.and_then(|listener| Ok((listener.local_addr()?.port(), listener))) {
                        Ok((local, listener)) => { tunnel = Some((listener, host, port)); Ok(Some(local)) }
                        Err(error) => Err(format!("{}: {error}", tr("Failed to open local tunnel port", "Gagal membuka port lokal untuk tunnel"))),
                    };
                    events.send(Event::Tunnel(result)).await?;
                },
                Some(Command::TunnelClose) => {
                    for task in tunnel_tasks.drain(..) { task.abort(); }
                    tunnel = None;
                    events.send(Event::Tunnel(Ok(None))).await?;
                },
                Some(Command::Stalwart(request)) if stalwart_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let stalwart_events = events.clone();
                            stalwart_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(90), crate::stalwart::check(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Stalwart check exceeded 90 seconds.", "Pemeriksaan Stalwart melewati batas 90 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = stalwart_events.send(Event::Stalwart(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Stalwart(Err(format!("{}: {error}", tr("Failed to open check channel", "Gagal membuka channel pemeriksaan"))))).await?,
                        Err(_) => events.send(Event::Stalwart(Err(tr("Opening check channel timed out.", "Membuka channel pemeriksaan timeout.").into()))).await?,
                    }
                },
                Some(Command::Stalwart(_)) => events.send(Event::Stalwart(Err(tr("Previous check has not finished yet.", "Pemeriksaan sebelumnya belum selesai.").into()))).await?,
                Some(Command::Caddy(request)) if caddy_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let caddy_events = events.clone();
                            caddy_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(45), crate::caddy::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Caddy operation exceeded 45 seconds.", "Operasi Caddy melewati batas 45 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = caddy_events.send(Event::Caddy(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Caddy(Err(format!("{}: {error}", tr("Failed to open Caddy channel", "Gagal membuka channel Caddy"))))).await?,
                        Err(_) => events.send(Event::Caddy(Err(tr("Opening Caddy channel timed out.", "Membuka channel Caddy timeout.").into()))).await?,
                    }
                },
                Some(Command::Caddy(_)) => events.send(Event::Caddy(Err(tr("Previous Caddy operation has not finished yet.", "Operasi Caddy sebelumnya belum selesai.").into()))).await?,
                Some(Command::DockerStats) if docker_stats_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let stats_events = events.clone();
                            docker_stats_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(25), crate::docker::stats(&mut channel)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Reading container stats exceeded 25 seconds.", "Membaca statistik container melewati batas 25 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = stats_events.send(Event::DockerStats(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::DockerStats(Err(format!("{}: {error}", tr("Failed to open Docker channel", "Gagal membuka channel Docker"))))).await?,
                        Err(_) => events.send(Event::DockerStats(Err(tr("Opening Docker channel timed out.", "Membuka channel Docker timeout.").into()))).await?,
                    }
                },
                // A sample is already being taken; its result answers this request too.
                Some(Command::DockerStats) => {},
                Some(Command::DockerDb(request)) if docker_db_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    let container = request.target.container.clone();
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let db_events = events.clone();
                            docker_db_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(45), crate::docker_db::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Database query exceeded 45 seconds.", "Query database melewati batas 45 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = db_events.send(Event::DockerDb(container, result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::DockerDb(container, Err(format!("{}: {error}", tr("Failed to open database channel", "Gagal membuka channel database"))))).await?,
                        Err(_) => events.send(Event::DockerDb(container, Err(tr("Opening database channel timed out.", "Membuka channel database timeout.").into()))).await?,
                    }
                },
                Some(Command::DockerDb(request)) => events.send(Event::DockerDb(request.target.container, Err(tr("Previous query has not finished yet.", "Query sebelumnya belum selesai.").into()))).await?,
                Some(Command::DockerList) if docker_list_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let list_events = events.clone();
                            docker_list_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(30), crate::docker::list(&mut channel)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Reading container list exceeded 30 seconds.", "Membaca daftar container melewati batas 30 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = list_events.send(Event::DockerList(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::DockerList(Err(format!("{}: {error}", tr("Failed to open Docker channel", "Gagal membuka channel Docker"))))).await?,
                        Err(_) => events.send(Event::DockerList(Err(tr("Opening Docker channel timed out.", "Membuka channel Docker timeout.").into()))).await?,
                    }
                },
                Some(Command::DockerList) => events.send(Event::DockerList(Err(tr("Container list is still loading.", "Daftar container masih dimuat.").into()))).await?,
                Some(Command::DockerResources) if docker_resources_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let resource_events = events.clone();
                            docker_resources_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(45), crate::docker::resources(&mut channel)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Reading images and volumes exceeded 45 seconds.", "Membaca image dan volume melewati batas 45 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = resource_events.send(Event::DockerResources(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::DockerResources(Err(format!("{}: {error}", tr("Failed to open Docker channel", "Gagal membuka channel Docker"))))).await?,
                        Err(_) => events.send(Event::DockerResources(Err(tr("Opening Docker channel timed out.", "Membuka channel Docker timeout.").into()))).await?,
                    }
                },
                Some(Command::DockerResources) => events.send(Event::DockerResources(Err(tr("Images and volumes list is still loading.", "Daftar image dan volume masih dimuat.").into()))).await?,
                Some(Command::DockerRun(action)) if docker_run_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match action.command() {
                        Err(error) => events.send(Event::DockerEnd(Err(format!("{error:#}")))).await?,
                        Ok(command) => match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                            Ok(Ok(channel)) => {
                                let (cancel, cancelled) = oneshot::channel();
                                docker_cancel = Some(cancel);
                                docker_run_task = Some(tokio::spawn(run_docker(channel, command, cancelled, events.clone())));
                            }
                            Ok(Err(error)) => events.send(Event::DockerEnd(Err(format!("{}: {error}", tr("Failed to open Docker channel", "Gagal membuka channel Docker"))))).await?,
                            Err(_) => events.send(Event::DockerEnd(Err(tr("Opening Docker channel timed out.", "Membuka channel Docker timeout.").into()))).await?,
                        },
                    }
                },
                Some(Command::DockerRun(_)) => events.send(Event::DockerEnd(Err(tr("Stop or wait for the running Docker action.", "Hentikan atau tunggu aksi Docker yang sedang berjalan.").into()))).await?,
                Some(Command::DockerDownload { action, local }) if docker_run_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match action.command() {
                        Err(error) => events.send(Event::DockerEnd(Err(format!("{error:#}")))).await?,
                        Ok(command) => match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                            Ok(Ok(channel)) => {
                                let (cancel, cancelled) = oneshot::channel();
                                docker_cancel = Some(cancel);
                                docker_run_task = Some(tokio::spawn(download_docker(channel, command, local, cancelled, events.clone())));
                            }
                            Ok(Err(error)) => events.send(Event::DockerEnd(Err(format!("{}: {error}", tr("Failed to open Docker channel", "Gagal membuka channel Docker"))))).await?,
                            Err(_) => events.send(Event::DockerEnd(Err(tr("Opening Docker channel timed out.", "Membuka channel Docker timeout.").into()))).await?,
                        },
                    }
                },
                Some(Command::DockerDownload { .. }) => events.send(Event::DockerEnd(Err(tr("Stop or wait for the running Docker action.", "Hentikan atau tunggu aksi Docker yang sedang berjalan.").into()))).await?,
                Some(Command::DockerCancel) => {
                    if let Some(cancel) = docker_cancel.take() { let _ = cancel.send(()); }
                },
                Some(Command::Download { remote, folder, local }) if download_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match download_command(&remote, folder) {
                        Err(error) => events.send(Event::DownloadEnd(Err(format!("{error:#}")))).await?,
                        Ok(command) => match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                            Ok(Ok(channel)) => {
                                let (cancel, cancelled) = oneshot::channel();
                                download_cancel = Some(cancel);
                                download_task = Some(tokio::spawn(download_file(channel, command, folder, local, cancelled, events.clone())));
                            }
                            Ok(Err(error)) => events.send(Event::DownloadEnd(Err(format!("{}: {error}", tr("Failed to open file channel", "Gagal membuka channel file"))))).await?,
                            Err(_) => events.send(Event::DownloadEnd(Err(tr("Opening file channel timed out.", "Membuka channel file timeout.").into()))).await?,
                        },
                    }
                },
                // The UI allows one download at a time, so this cannot replace its state.
                Some(Command::Download { .. }) => {},
                Some(Command::DownloadCancel) => {
                    if let Some(cancel) = download_cancel.take() { let _ = cancel.send(()); }
                },
                Some(Command::Live(request)) if live_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    let kind = request.kind;
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let live_events = events.clone();
                            live_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(55), crate::live::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Server read exceeded 55 seconds.", "Pembacaan server melewati batas 55 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = live_events.send(Event::Live(kind, result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Live(kind, Err(format!("{}: {error}", tr("Failed to open read channel", "Gagal membuka channel pembacaan"))))).await?,
                        Err(_) => events.send(Event::Live(kind, Err(tr("Opening read channel timed out.", "Membuka channel pembacaan timeout.").into()))).await?,
                    }
                },
                Some(Command::Live(request)) => events.send(Event::Live(request.kind, Err(tr("Previous read has not finished yet; reload.", "Pembacaan sebelumnya belum selesai; muat ulang.").into()))).await?,
                Some(Command::File(request)) if file_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let file_events = events.clone();
                            file_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(45), crate::remote_file::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("File operation exceeded 45 seconds. If saving, the outcome is uncertain; check the file on the server before retrying.", "Operasi file melewati batas 45 detik. Jika menyimpan, hasil belum pasti; periksa file di server sebelum mengulang.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = file_events.send(Event::File(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::File(Err(format!("{}: {error}", tr("Failed to open file channel", "Gagal membuka channel file"))))).await?,
                        Err(_) => events.send(Event::File(Err(tr("Opening file channel timed out.", "Membuka channel file timeout.").into()))).await?,
                    }
                },
                Some(Command::File(_)) => events.send(Event::File(Err(tr("Wait for the previous file operation to finish.", "Tunggu operasi file sebelumnya selesai.").into()))).await?,
                Some(Command::Fs(request)) if fs_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let fs_events = events.clone();
                            fs_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(60), crate::remote_fs::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("File operation exceeded 60 seconds. The outcome is uncertain; check the server before retrying.", "Operasi file melewati batas 60 detik. Hasil belum pasti; periksa server sebelum mengulang.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = fs_events.send(Event::Fs(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Fs(Err(format!("{}: {error}", tr("Failed to open file channel", "Gagal membuka channel file"))))).await?,
                        Err(_) => events.send(Event::Fs(Err(tr("Opening file channel timed out.", "Membuka channel file timeout.").into()))).await?,
                    }
                },
                Some(Command::Fs(_)) => events.send(Event::Fs(Err(tr("Wait for the previous file operation to finish.", "Tunggu operasi file sebelumnya selesai.").into()))).await?,
                Some(Command::Git(request)) if git_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let git_events = events.clone();
                            git_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(40), crate::git_auth::execute(&mut channel, request)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Git login check exceeded 40 seconds.", "Pemeriksaan login Git melewati batas 40 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = git_events.send(Event::Git(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Git(Err(format!("{}: {error}", tr("Failed to open Git login channel", "Gagal membuka channel login Git"))))).await?,
                        Err(_) => events.send(Event::Git(Err(tr("Opening Git login channel timed out.", "Membuka channel login Git timeout.").into()))).await?,
                    }
                },
                Some(Command::Git(_)) => events.send(Event::Git(Err(tr("Wait for the previous Git login check to finish.", "Tunggu pemeriksaan login Git sebelumnya selesai.").into()))).await?,
                Some(Command::DockerCheck) if docker_task.as_ref().is_none_or(|task| task.is_finished()) => {
                    match timeout(Duration::from_secs(10), session.channel_open_session()).await {
                        Ok(Ok(mut channel)) => {
                            let docker_events = events.clone();
                            docker_task = Some(tokio::spawn(async move {
                                let result = match timeout(Duration::from_secs(20), crate::docker_access::check(&mut channel)).await {
                                    Ok(result) => result.map_err(|error| format!("{error:#}")),
                                    Err(_) => Err(tr("Docker check exceeded 20 seconds.", "Pemeriksaan Docker melewati batas 20 detik.").into()),
                                };
                                let _ = timeout(Duration::from_secs(2), channel.close()).await;
                                let _ = docker_events.send(Event::Docker(result)).await;
                            }));
                        }
                        Ok(Err(error)) => events.send(Event::Docker(Err(format!("{}: {error}", tr("Failed to open Docker check channel", "Gagal membuka channel pemeriksaan Docker"))))).await?,
                        Err(_) => events.send(Event::Docker(Err(tr("Opening Docker check channel timed out.", "Membuka channel pemeriksaan Docker timeout.").into()))).await?,
                    }
                },
                Some(Command::DockerCheck) => events.send(Event::Docker(Err(tr("Wait for the previous Docker check to finish.", "Tunggu pemeriksaan Docker sebelumnya selesai.").into()))).await?,
                Some(Command::Input { update: false, bytes }) => {
                    if !shell_closed {
                        timeout(Duration::from_secs(15), writer.data(&bytes[..])).await.context(tr("Sending input timed out", "Pengiriman input timeout"))??;
                    }
                },
                Some(Command::Input { update: true, bytes }) => {
                    if let Some(task) = &update {
                        timeout(Duration::from_secs(15), task.writer.data(&bytes[..])).await.context(tr("Operation input timed out", "Input operasi timeout"))??;
                    }
                },
                Some(Command::Maintain(action)) if update.is_none() && inspection.as_ref().is_none_or(|task| task.is_finished()) => {
                    let dimensions = *size.borrow();
                    match start_update(&session, dimensions, &events, action).await {
                        Ok(task) => { update = Some(task); events.send(Event::UpdateReady).await?; }
                        Err(error) => events.send(Event::UpdateEnd(Err(format!("{error:#}")))).await?,
                    }
                },
                Some(Command::Maintain(_)) => {
                    events.send(Event::UpdateEnd(Err(tr("Wait for the running package inspection or operation to finish.", "Tunggu pemeriksaan atau operasi paket yang masih berjalan.").into()))).await?;
                },
                Some(Command::InspectPackages) if update.is_none() && inspection.as_ref().is_none_or(|task| task.is_finished()) => {
                    match start_inspection(&session, events.clone()).await {
                        Ok(task) => inspection = Some(task),
                        Err(error) => events.send(Event::Inventory(Err(format!("{error:#}")))).await?,
                    }
                },
                Some(Command::InspectPackages) => {
                    events.send(Event::Inventory(Err(tr("Wait for the running package operation before reloading.", "Tunggu operasi paket yang sedang berlangsung sebelum memuat ulang.").into()))).await?;
                },
                None => break,
            },
            changed = size.changed() => {
                if changed.is_err() { break; }
                let (rows, cols) = *size.borrow_and_update();
                if !shell_closed {
                    timeout(Duration::from_secs(10), writer.window_change(cols.into(), rows.into(), 0, 0)).await.context(tr("PTY resize timed out", "Resize PTY timeout"))??;
                }
                if let Some(task) = &update {
                    timeout(Duration::from_secs(10), task.writer.window_change(cols.into(), rows.into(), 0, 0)).await.context(tr("Operation terminal resize timed out", "Resize terminal operasi timeout"))??;
                }
            },
            message = async {
                match &mut update {
                    Some(task) => task.reader.wait().await,
                    None => std::future::pending::<Option<ChannelMsg>>().await,
                }
            } => {
                match message {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => events.channel_output(&data, true).await?,
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        if let Some(task) = &mut update { task.exit_status = Some(exit_status); }
                    },
                    Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                        if let Some(task) = update.take() {
                            let _ = timeout(Duration::from_secs(2), task.writer.close()).await;
                        }
                        events.send(Event::UpdateEnd(Err(format!("{} {signal_name:?}. {}", tr("Operation stopped by signal", "Operasi berhenti karena sinyal"), tr("Check the terminal output.", "Periksa hasil di terminal."))))).await?;
                    },
                    Some(ChannelMsg::Close) | None => {
                        let code = update.take().and_then(|task| task.exit_status);
                        let result = match code {
                            Some(0) => Ok(()),
                            Some(code) => Err(format!("{} (exit code {code}). {}", tr("Operation failed", "Operasi gagal"), tr("Check the terminal output.", "Periksa output terminal."))),
                            None => Err(tr("Operation session closed without an exit code; the result is uncertain.", "Sesi operasi ditutup tanpa exit code; hasil belum dapat dipastikan.").into()),
                        };
                        events.send(Event::UpdateEnd(result)).await?;
                    },
                    _ => {},
                }
            },
            message = reader.wait(), if !shell_closed => match message {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => events.output(&data).await?,
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    if update.is_none() && file_task.is_none() { bail!("{} {signal_name:?}", tr("Shell ended with signal", "Shell berakhir dengan sinyal")); }
                    shell_closed = true;
                    exit_status = Some(1);
                },
                Some(ChannelMsg::Close) | None => shell_closed = true,
                _ => {},
            },
        }
    }
    let _ = timeout(Duration::from_secs(2), session.disconnect(russh::Disconnect::ByApplication, "Session closed", "en")).await;
    if let Some(code) = exit_status.filter(|code| *code != 0) { bail!("{} {code}", tr("Shell exited with code", "Shell berakhir dengan exit code")); }
    Ok(())
}

/// Copies bytes both ways between a local tunnel connection and its
/// `direct-tcpip` channel until either side closes.
async fn forward_tunnel(mut stream: tokio::net::TcpStream, channel: russh::Channel<client::Msg>) {
    let mut remote = channel.into_stream();
    let _ = tokio::io::copy_bidirectional(&mut stream, &mut remote).await;
}

struct SystemUpdate {
    reader: russh::ChannelReadHalf,
    writer: russh::ChannelWriteHalf<client::Msg>,
    exit_status: Option<u32>,
}

async fn start_update(session: &client::Handle<Handler>, size: (u16, u16), events: &Events, action: crate::packages::Maintenance) -> Result<SystemUpdate> {
    use tokio::time::timeout;
    use crate::i18n::tr;
    let command = action.command()?;
    let mut channel = timeout(Duration::from_secs(10), session.channel_open_session()).await.context(tr("Opening operation channel timed out", "Membuka channel operasi timeout"))??;
    let setup = async {
        channel.request_pty(true, "xterm-256color", size.1.into(), size.0.into(), 0, 0, &[]).await?;
        wait_success(&mut channel, events, true).await?;
        channel.exec(true, command).await?;
        wait_success(&mut channel, events, true).await
    };
    match timeout(Duration::from_secs(20), setup).await {
        Ok(Ok(())) => {},
        result => {
            let _ = timeout(Duration::from_secs(2), channel.close()).await;
            return match result {
                Ok(Err(error)) => Err(error),
                Err(_) => Err(anyhow::anyhow!("{}", tr("Opening operation terminal timed out; check the server before retrying.", "Pembukaan terminal operasi timeout; periksa server sebelum mencoba ulang."))),
                _ => unreachable!(),
            };
        }
    }
    let (reader, writer) = channel.split();
    Ok(SystemUpdate { reader, writer, exit_status: None })
}

/// Runs one Docker page action on its own exec channel (no PTY, so Compose
/// prints plain progress) and streams its output until it exits or the page
/// stops it. Stopping sends TERM, then closes the channel.
async fn run_docker(mut channel: russh::Channel<client::Msg>, command: String, mut cancelled: oneshot::Receiver<()>, events: Events) {
    use tokio::time::timeout;
    let result = stream_docker(&mut channel, command, &mut cancelled, &events).await;
    let _ = timeout(Duration::from_secs(2), channel.close()).await;
    let _ = events.send(Event::DockerEnd(result.map_err(|error| format!("{error:#}")))).await;
}

async fn stream_docker(channel: &mut russh::Channel<client::Msg>, command: String, cancelled: &mut oneshot::Receiver<()>, events: &Events) -> Result<()> {
    use tokio::time::timeout;
    use crate::i18n::tr;
    timeout(Duration::from_secs(10), channel.exec(true, command)).await.context(tr("Running Docker command timed out", "Menjalankan perintah Docker timeout"))??;
    let _ = channel.eof().await;
    let mut exit_status = None;
    loop {
        tokio::select! {
            _ = &mut *cancelled => {
                let _ = timeout(Duration::from_secs(2), channel.signal(russh::Sig::TERM)).await;
                bail!("{}", tr("Stopped.", "Dihentikan."));
            },
            message = channel.wait() => match message {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    for chunk in data.chunks(4096) {
                        events.send(Event::DockerOutput(chunk.to_vec())).await?;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => bail!("{} {signal_name:?}.", tr("Command stopped by signal", "Perintah berhenti karena sinyal")),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
        }
    }
    match exit_status {
        Some(0) => Ok(()),
        Some(code) => bail!("{} (exit code {code}).", tr("Command failed", "Perintah gagal")),
        None => bail!("{}", tr("Channel closed without an exit code; the result is uncertain.", "Channel ditutup tanpa exit code; hasil belum dapat dipastikan.")),
    }
}

/// Streams a backup's stdout into `<local>.part` (stderr goes to the output
/// panel), then renames it to `local` only when the dump exited 0. A failed,
/// cancelled, or interrupted dump never leaves a half file under the real name.
async fn download_docker(mut channel: russh::Channel<client::Msg>, command: String, local: PathBuf, mut cancelled: oneshot::Receiver<()>, events: Events) {
    use tokio::time::timeout;
    let mut partial = local.clone().into_os_string();
    partial.push(".part");
    let partial = PathBuf::from(partial);
    let result = stream_download(&mut channel, command, &partial, &mut cancelled, &events).await;
    let _ = timeout(Duration::from_secs(2), channel.close()).await;
    let result = match result {
        Ok(_) => std::fs::rename(&partial, &local).map_err(|error| {
            let _ = std::fs::remove_file(&partial);
            format!("{} {}: {error}", crate::i18n::tr("Backup finished but the file could not be saved as", "Backup selesai tetapi file tidak dapat disimpan sebagai"), local.display())
        }),
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            Err(format!("{error:#}"))
        }
    };
    let _ = events.send(Event::DockerEnd(result)).await;
}

async fn stream_download(channel: &mut russh::Channel<client::Msg>, command: String, partial: &std::path::Path, cancelled: &mut oneshot::Receiver<()>, events: &Events) -> Result<u64> {
    use std::io::Write;
    use tokio::time::timeout;
    use crate::i18n::tr;
    let file = std::fs::File::create(partial).with_context(|| format!("{} {}", tr("Unable to create file", "Tidak dapat membuat file"), partial.display()))?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
    timeout(Duration::from_secs(10), channel.exec(true, command)).await.context(tr("Starting backup timed out", "Menjalankan backup timeout"))??;
    let _ = channel.eof().await;
    let (mut bytes, mut reported) = (0u64, 0u64);
    let mut exit_status = None;
    loop {
        tokio::select! {
            _ = &mut *cancelled => {
                let _ = timeout(Duration::from_secs(2), channel.signal(russh::Sig::TERM)).await;
                bail!("{}", tr("Stopped; temporary backup file removed.", "Dihentikan; file backup sementara dihapus."));
            },
            message = channel.wait() => match message {
                Some(ChannelMsg::Data { data }) => {
                    writer.write_all(&data).with_context(|| format!("{} {}", tr("Failed to write to", "Gagal menulis ke"), partial.display()))?;
                    bytes += data.len() as u64;
                    if bytes - reported >= 1024 * 1024 {
                        reported = bytes;
                        events.send(Event::DockerProgress(bytes)).await?;
                    }
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    for chunk in data.chunks(4096) { events.send(Event::DockerOutput(chunk.to_vec())).await?; }
                }
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => bail!("{} {signal_name:?}.", tr("Backup stopped by signal", "Backup berhenti karena sinyal")),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
        }
    }
    writer.flush().context(tr("Failed to save backup file", "Gagal menyimpan file backup"))?;
    writer.into_inner().map_err(|error| anyhow::anyhow!("{}: {}", tr("Failed to save backup file", "Gagal menyimpan file backup"), error.error()))?
        .sync_all().context(tr("Failed to sync backup file to disk", "Gagal menyimpan file backup ke disk"))?;
    events.send(Event::DockerProgress(bytes)).await?;
    match exit_status {
        Some(0) if bytes > 0 => Ok(bytes),
        Some(0) => bail!("{}", tr("Empty dump; nothing was saved.", "Dump kosong; tidak ada yang disimpan.")),
        Some(code) => bail!("{} (exit code {code}); {}", tr("Backup failed", "Backup gagal"), tr("see messages above.", "lihat pesan di atas.")),
        None => bail!("{}", tr("Channel closed without an exit code; backup treated as failed.", "Channel ditutup tanpa exit code; backup dianggap gagal.")),
    }
}

/// The command that streams `remote` to stdout: the file itself, or a folder
/// as a compressed tar archive.
pub(crate) fn download_command(remote: &str, folder: bool) -> Result<String> {
    use crate::i18n::tr;
    if !remote.starts_with('/') || remote.len() > 4096 || remote.chars().any(char::is_control) {
        bail!("{}", tr("Use an absolute Linux path without control characters.", "Gunakan path absolut Linux tanpa karakter kontrol."));
    }
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\"'\"'"));
    if !folder { return Ok(format!("cat -- {}", quote(remote))); }
    let (parent, name) = remote.trim_end_matches('/').rsplit_once('/')
        .filter(|(_, name)| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| anyhow::anyhow!("{}", tr("The root folder cannot be downloaded as one archive.", "Folder root tidak dapat diunduh sebagai satu arsip.")))?;
    let parent = if parent.is_empty() { "/" } else { parent };
    Ok(format!("tar -C {} -czf - -- {}", quote(parent), quote(name)))
}

/// Writes the stream to `<local>.part` and renames it to `local` only after a
/// clean exit, so a failed or stopped download leaves nothing under the name.
async fn download_file(mut channel: russh::Channel<client::Msg>, command: String, folder: bool, local: PathBuf, mut cancelled: oneshot::Receiver<()>, events: Events) {
    use tokio::time::timeout;
    let partial = partial_path(&local);
    let result = stream_file(&mut channel, command, folder, &partial, &mut cancelled, &events).await;
    let _ = timeout(Duration::from_secs(2), channel.close()).await;
    let result = match result {
        Ok(warning) => std::fs::rename(&partial, &local).map(|()| warning).map_err(|error| {
            let _ = std::fs::remove_file(&partial);
            format!("{} {}: {error}", crate::i18n::tr("The file could not be saved as", "File tidak dapat disimpan sebagai"), local.display())
        }),
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            Err(format!("{error:#}"))
        }
    };
    let _ = events.send(Event::DownloadEnd(result)).await;
}

pub fn partial_path(local: &std::path::Path) -> PathBuf {
    let mut partial = local.as_os_str().to_owned();
    partial.push(".part");
    PathBuf::from(partial)
}

async fn stream_file(channel: &mut russh::Channel<client::Msg>, command: String, folder: bool, partial: &std::path::Path, cancelled: &mut oneshot::Receiver<()>, events: &Events) -> Result<Option<String>> {
    use std::io::Write;
    use tokio::time::timeout;
    use crate::i18n::tr;
    let file = std::fs::File::create(partial).with_context(|| format!("{} {}", tr("Unable to create file", "Tidak dapat membuat file"), partial.display()))?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
    timeout(Duration::from_secs(10), channel.exec(true, command)).await.context(tr("Starting the download timed out", "Memulai unduhan timeout"))??;
    let _ = channel.eof().await;
    let (mut bytes, mut reported) = (0u64, 0u64);
    let mut errors = Vec::new();
    let mut exit_status = None;
    loop {
        tokio::select! {
            _ = &mut *cancelled => {
                let _ = timeout(Duration::from_secs(2), channel.signal(russh::Sig::TERM)).await;
                bail!("{}", tr("Download stopped; the partial file was removed.", "Unduhan dihentikan; file sebagian sudah dihapus."));
            },
            message = channel.wait() => match message {
                Some(ChannelMsg::Data { data }) => {
                    writer.write_all(&data).with_context(|| format!("{} {}", tr("Failed to write to", "Gagal menulis ke"), partial.display()))?;
                    bytes += data.len() as u64;
                    if bytes - reported >= 512 * 1024 {
                        reported = bytes;
                        events.send(Event::DownloadProgress(bytes)).await?;
                    }
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    let room = 2048usize.saturating_sub(errors.len());
                    errors.extend_from_slice(&data[..data.len().min(room)]);
                }
                Some(ChannelMsg::ExitStatus { exit_status: code }) => exit_status = Some(code),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => bail!("{} {signal_name:?}.", tr("Download stopped by signal", "Unduhan berhenti karena sinyal")),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
        }
    }
    writer.flush().context(tr("Failed to save the file", "Gagal menyimpan file"))?;
    writer.into_inner().map_err(|error| anyhow::anyhow!("{}: {}", tr("Failed to save the file", "Gagal menyimpan file"), error.error()))?
        .sync_all().context(tr("Failed to sync the file to disk", "Gagal menyimpan file ke disk"))?;
    events.send(Event::DownloadProgress(bytes)).await?;
    let message = String::from_utf8_lossy(&errors).trim().to_string();
    match exit_status {
        Some(0) => Ok(None),
        // GNU tar's "the archive is complete but a file changed meanwhile".
        Some(1) if folder && (message.contains("file changed as we read it") || message.contains("removed before we read it")) => Ok(Some(message)),
        Some(code) => bail!("{} (exit code {code}): {message}", tr("Download failed", "Unduhan gagal")),
        None => bail!("{}", tr("Channel closed without an exit code; the download was discarded.", "Channel ditutup tanpa exit code; unduhan dibuang.")),
    }
}

async fn start_inspection(session: &client::Handle<Handler>, events: Events) -> Result<tokio::task::JoinHandle<()>> {
    use tokio::time::timeout;
    use crate::i18n::tr;
    let mut channel = timeout(Duration::from_secs(10), session.channel_open_session()).await.context(tr("Opening package inspection timed out", "Membuka pemeriksaan paket timeout"))??;
    Ok(tokio::spawn(async move {
        let result = match timeout(Duration::from_secs(30), read_inventory(&mut channel)).await {
            Ok(result) => result.map_err(|error| format!("{error:#}")),
            Err(_) => Err(tr("Package inspection exceeded 30 seconds.", "Pemeriksaan paket melewati batas 30 detik.").into()),
        };
        let _ = timeout(Duration::from_secs(2), channel.close()).await;
        let _ = events.send(Event::Inventory(result)).await;
    }))
}

async fn read_inventory(channel: &mut russh::Channel<client::Msg>) -> Result<crate::packages::Inventory> {
    use crate::i18n::tr;
    channel.exec(true, crate::packages::inventory_command()).await?;
    let mut output = Vec::new();
    let mut error_output = Vec::new();
    let mut exit_status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if output.len() + data.len() > 4 * 1024 * 1024 { bail!("{}", tr("Package inventory exceeded the 4 MiB limit", "Inventaris melebihi batas 4 MiB")); }
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let remaining = 16_384usize.saturating_sub(error_output.len());
                error_output.extend_from_slice(&data[..data.len().min(remaining)]);
            }
            ChannelMsg::ExitStatus { exit_status: code } => exit_status = Some(code),
            ChannelMsg::Failure | ChannelMsg::ExitSignal { .. } => bail!("{}", tr("Server rejected or terminated package inspection", "Server menolak atau menghentikan pemeriksaan paket")),
            ChannelMsg::Close => break,
            _ => {},
        }
    }
    if exit_status != Some(0) {
        bail!("{} (status {exit_status:?}): {}", tr("Package inspection failed", "Pemeriksaan paket gagal"), String::from_utf8_lossy(&error_output));
    }
    crate::packages::Inventory::parse(&output)
}

async fn wait_success(channel: &mut russh::Channel<client::Msg>, events: &Events, update: bool) -> Result<()> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => events.channel_output(&data, update).await?,
            Some(ChannelMsg::Failure | ChannelMsg::Close) | None => bail!("{}", crate::i18n::tr("Server rejected PTY or interactive shell", "Server menolak PTY atau shell interaktif")),
            _ => {},
        }
    }
}
