//! Caddy configuration management (`/etc/caddy/sites/*.caddy`) over SSH:
//! list sites, read/edit (Form + Raw), validate with `caddy validate`,
//! auto-rollback on validation or reload failure, and graceful `systemctl reload caddy`.
use anyhow::{Result, bail};
use russh::{Channel, ChannelMsg, client};

use crate::i18n::tr;

pub const MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum SiteMode {
    #[default]
    ReverseProxy,
    StaticFiles,
    Redirect,
}

impl SiteMode {
    pub const ALL: [Self; 3] = [Self::ReverseProxy, Self::StaticFiles, Self::Redirect];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReverseProxy => "Reverse Proxy",
            Self::StaticFiles => "Static Files",
            Self::Redirect => "Redirect",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsMode {
    #[default]
    Auto,
    Internal,
    Email,
    Off,
}

impl TlsMode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Internal, Self::Email, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto HTTPS",
            Self::Internal => "Internal (Self-Signed)",
            Self::Email => "Custom Email",
            Self::Off => "HTTP Only (No TLS)",
        }
    }
}

#[derive(Clone)]
pub struct SiteFormConfig {
    pub filename: String,
    pub domains: String,
    pub mode: SiteMode,
    pub upstream: String,
    pub root_path: String,
    pub spa_fallback: bool,
    pub redirect_target: String,
    pub redirect_permanent: bool,
    pub enable_encode: bool,
    pub tls_mode: TlsMode,
    pub tls_email: String,
}

impl Default for SiteFormConfig {
    fn default() -> Self {
        Self {
            filename: String::new(),
            domains: String::new(),
            mode: SiteMode::ReverseProxy,
            upstream: "127.0.0.1:8080".into(),
            root_path: "/var/www/html".into(),
            spa_fallback: false,
            redirect_target: "https://example.com".into(),
            redirect_permanent: true,
            enable_encode: true,
            tls_mode: TlsMode::Auto,
            tls_email: String::new(),
        }
    }
}

/// Normalizes a site filename so it always stays inside `/etc/caddy/sites/*.caddy`
/// without path traversal or shell-unsafe characters.
pub fn normalize_site_filename(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("{}", tr(
            "Site filename is required (e.g. app.example.com.caddy).",
            "Nama file site wajib diisi (contoh: app.example.com.caddy).",
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        bail!("{}", tr(
            "Filename must not contain '/', '\\', or '..'.",
            "Nama file tidak boleh mengandung '/', '\\', atau '..'.",
        ));
    }
    if !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        bail!("{}", tr(
            "Filename may only contain ASCII letters, numbers, '.', '-', and '_'.",
            "Nama file hanya boleh berisi huruf ASCII, angka, '.', '-', dan '_'.",
        ));
    }
    let normalized = if trimmed.ends_with(".caddy") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.caddy")
    };
    if normalized == ".caddy" || normalized.starts_with('.') {
        bail!("{}", tr("Invalid site filename.", "Nama file site tidak valid."));
    }
    if normalized.len() > 128 {
        bail!("{}", tr(
            "Site filename is too long (maximum 128 characters).",
            "Nama file site terlalu panjang (maksimal 128 karakter).",
        ));
    }
    Ok(normalized)
}

/// Generates a Caddyfile block from the structured form data.
pub fn generate_caddyfile(form: &SiteFormConfig) -> Result<String> {
    let domains_raw = form.domains.trim();
    if domains_raw.is_empty() {
        bail!("{}", tr(
            "Domain / site address is required (e.g. example.com).",
            "Domain / site address wajib diisi (contoh: example.com).",
        ));
    }
    let addresses: Vec<String> = domains_raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|addr| {
            if form.tls_mode == TlsMode::Off
                && !addr.starts_with("http://")
                && !addr.starts_with("https://")
                && !addr.starts_with(':')
            {
                format!("http://{addr}")
            } else {
                addr.to_owned()
            }
        })
        .collect();
    if addresses.is_empty() {
        bail!("{}", tr("Invalid domain / site address.", "Domain / site address tidak valid."));
    }
    for addr in &addresses {
        if addr.chars().any(char::is_control) || addr.contains('{') || addr.contains('}') {
            bail!("{}", tr(
                "Domain must not contain control characters or curly braces.",
                "Domain tidak boleh mengandung karakter kontrol atau kurung kurawal.",
            ));
        }
    }

    let mut lines = Vec::new();
    lines.push(format!("{} {{", addresses.join(", ")));

    match form.tls_mode {
        TlsMode::Auto | TlsMode::Off => {}
        TlsMode::Internal => lines.push("\ttls internal".to_owned()),
        TlsMode::Email => {
            let email = form.tls_email.trim();
            if email.is_empty() || !email.contains('@') || email.chars().any(char::is_whitespace) {
                bail!("{}", tr("Invalid TLS email address.", "Email TLS tidak valid."));
            }
            lines.push(format!("\ttls {email}"));
        }
    }

    if form.enable_encode && form.mode != SiteMode::Redirect {
        lines.push("\tencode gzip zstd".to_owned());
    }

    match form.mode {
        SiteMode::ReverseProxy => {
            let upstream = form.upstream.trim();
            if upstream.is_empty() || upstream.chars().any(char::is_control) || upstream.contains('{') || upstream.contains('}') {
                bail!("{}", tr(
                    "Reverse proxy upstream is required and must be valid (e.g. 127.0.0.1:8080).",
                    "Alamat upstream reverse proxy wajib diisi dan valid (contoh: 127.0.0.1:8080).",
                ));
            }
            lines.push(format!("\treverse_proxy {upstream}"));
        }
        SiteMode::StaticFiles => {
            let root = form.root_path.trim();
            if root.is_empty() || !root.starts_with('/') || root.chars().any(char::is_control) {
                bail!("{}", tr(
                    "Static files root path must be an absolute Linux path (e.g. /var/www/html).",
                    "Root path static files harus berupa path absolut Linux (contoh: /var/www/html).",
                ));
            }
            lines.push(format!("\troot * {root}"));
            if form.spa_fallback {
                lines.push("\ttry_files {path} /index.html".to_owned());
            }
            lines.push("\tfile_server".to_owned());
        }
        SiteMode::Redirect => {
            let target = form.redirect_target.trim();
            if target.is_empty() || target.chars().any(char::is_whitespace) || target.chars().any(char::is_control) {
                bail!("{}", tr(
                    "Redirect target URL is required without spaces (e.g. https://example.com).",
                    "Target redirect wajib diisi tanpa spasi (contoh: https://example.com).",
                ));
            }
            let code = if form.redirect_permanent { "permanent" } else { "temporary" };
            lines.push(format!("\tredir {target}{{uri}} {code}"));
        }
    }

    lines.push("}".to_owned());
    Ok(format!("{}\n", lines.join("\n")))
}

/// Best-effort parser from a simple Caddyfile block back into `SiteFormConfig`.
/// Returns `None` when custom/nested directives are present so Raw Editor stays authoritative.
pub fn parse_caddyfile_to_form(filename: &str, content: &str) -> Option<SiteFormConfig> {
    let non_empty: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if non_empty.len() < 2 {
        return None;
    }
    let header = non_empty.first()?.strip_suffix('{')?.trim();
    if header.is_empty() || non_empty.last()? != &"}" {
        return None;
    }
    let body = &non_empty[1..non_empty.len() - 1];
    if body.iter().any(|line| line.contains('{') && !line.contains("{path}") && !line.contains("{uri}")) {
        return None;
    }

    let mut form = SiteFormConfig {
        filename: filename.to_owned(),
        enable_encode: false,
        ..SiteFormConfig::default()
    };

    let mut domains = Vec::new();
    let mut all_http = true;
    for part in header.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(stripped) = part.strip_prefix("http://") {
            domains.push(stripped.to_owned());
        } else {
            all_http = false;
            domains.push(part.to_owned());
        }
    }
    if all_http && !domains.is_empty() {
        form.tls_mode = TlsMode::Off;
    }
    form.domains = domains.join(", ");

    let mut mode_set = false;
    for line in body {
        if let Some(rest) = line.strip_prefix("tls ") {
            let val = rest.trim();
            if val == "internal" {
                form.tls_mode = TlsMode::Internal;
            } else if val.contains('@') {
                form.tls_mode = TlsMode::Email;
                form.tls_email = val.to_owned();
            } else {
                return None;
            }
        } else if line.starts_with("encode ") {
            form.enable_encode = true;
        } else if let Some(rest) = line.strip_prefix("reverse_proxy ") {
            if mode_set { return None; }
            mode_set = true;
            form.mode = SiteMode::ReverseProxy;
            form.upstream = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("root * ") {
            form.mode = SiteMode::StaticFiles;
            form.root_path = rest.trim().to_owned();
            mode_set = true;
        } else if *line == "file_server" {
            form.mode = SiteMode::StaticFiles;
            mode_set = true;
        } else if line.starts_with("try_files ") && line.contains("/index.html") {
            form.spa_fallback = true;
        } else if let Some(rest) = line.strip_prefix("redir ") {
            if mode_set { return None; }
            mode_set = true;
            form.mode = SiteMode::Redirect;
            let mut parts = rest.split_whitespace();
            let target = parts.next().unwrap_or("");
            form.redirect_target = target.strip_suffix("{uri}").unwrap_or(target).to_owned();
            form.redirect_permanent = parts.next() != Some("temporary");
        } else {
            return None;
        }
    }

    if mode_set { Some(form) } else { None }
}

#[derive(Clone)]
pub struct SiteEntry {
    pub filename: String,
    pub bytes: u64,
}

#[derive(Clone)]
pub struct CaddyStatus {
    pub installed: bool,
    pub version: String,
    pub service_active: String,
    pub caddyfile_exists: bool,
    pub imports_sites: bool,
    pub sites: Vec<SiteEntry>,
}

pub enum Request {
    List,
    Read { filename: String },
    Save { filename: String, text: String },
    Delete { filename: String },
}

pub enum Reply {
    Listed(CaddyStatus),
    Read { filename: String, text: String },
    Saved { filename: String, message: String },
    Deleted { filename: String, message: String },
}

#[derive(Default)]
pub struct State {
    pub busy: bool,
    pub status: Option<CaddyStatus>,
    pub selected_file: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub notice_is_error: bool,
}

impl State {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub async fn execute(channel: &mut Channel<client::Msg>, request: Request) -> Result<Reply> {
    match request {
        Request::List => {
            let command = format!("python3 -c {}", quote(LIST_SCRIPT));
            let output = run_remote(channel, &command, None).await?;
            parse_list_reply(&output).map(Reply::Listed)
        }
        Request::Read { filename } => {
            let filename = normalize_site_filename(&filename)?;
            let command = format!("python3 -c {} {}", quote(READ_SCRIPT), quote(&filename));
            let text = run_remote(channel, &command, None).await?;
            Ok(Reply::Read { filename, text })
        }
        Request::Save { filename, text } => {
            let filename = normalize_site_filename(&filename)?;
            if text.len() > MAX_BYTES || text.contains('\0') {
                bail!("{}", tr(
                    "Caddy file content is too large or contains NUL bytes (maximum 512 KiB).",
                    "Isi file Caddy terlalu besar atau mengandung karakter NUL (maksimal 512 KiB).",
                ));
            }
            if text.trim().is_empty() {
                bail!("{}", tr(
                    "Caddy configuration content cannot be empty.",
                    "Isi konfigurasi Caddy tidak boleh kosong.",
                ));
            }
            let command = format!("python3 -c {} {}", quote(SAVE_SCRIPT), quote(&filename));
            let message = run_remote(channel, &command, Some(text.as_bytes())).await?;
            Ok(Reply::Saved { filename, message: message.trim().to_owned() })
        }
        Request::Delete { filename } => {
            let filename = normalize_site_filename(&filename)?;
            let command = format!("python3 -c {} {}", quote(DELETE_SCRIPT), quote(&filename));
            let message = run_remote(channel, &command, None).await?;
            Ok(Reply::Deleted { filename, message: message.trim().to_owned() })
        }
    }
}

async fn run_remote(
    channel: &mut Channel<client::Msg>,
    command: &str,
    stdin_data: Option<&[u8]>,
) -> Result<String> {
    let wrapped = crate::packages::shell_command(command);
    channel.exec(true, wrapped).await?;
    if let Some(data) = stdin_data {
        channel.data(data).await?;
    }
    channel.eof().await?;

    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if output.len() + data.len() > MAX_BYTES + 4096 {
                    bail!("{}", tr(
                        "Caddy operation output exceeded size limit.",
                        "Output operasi Caddy melebihi batas ukuran.",
                    ));
                }
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let remaining = 16384usize.saturating_sub(errors.len());
                errors.extend_from_slice(&data[..data.len().min(remaining)]);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Failure | ChannelMsg::ExitSignal { .. } => {
                bail!("{}", tr(
                    "The server rejected or terminated the Caddy operation.",
                    "Server menolak atau menghentikan operasi Caddy.",
                ));
            }
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    let stdout = String::from_utf8_lossy(&output).into_owned();
    let stderr = String::from_utf8_lossy(&errors).into_owned();
    if status != Some(0) {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_owned()
        } else if !stdout.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            format!("exit status {status:?}")
        };
        bail!("{detail}");
    }
    Ok(stdout)
}

fn parse_list_reply(output: &str) -> Result<CaddyStatus> {
    let mut lines = output.lines();
    if lines.next() != Some("AWAN_CADDY_V1") {
        bail!("{}", tr(
            "Unrecognized Caddy status response from server.",
            "Respons status Caddy dari server tidak dikenali.",
        ));
    }
    let mut status = CaddyStatus {
        installed: false,
        version: String::new(),
        service_active: "unknown".into(),
        caddyfile_exists: false,
        imports_sites: false,
        sites: Vec::new(),
    };
    for line in lines {
        let mut parts = line.splitn(3, '\t');
        match parts.next() {
            Some("INSTALLED") => status.installed = parts.next() == Some("1"),
            Some("VERSION") => status.version = parts.next().unwrap_or("").to_owned(),
            Some("ACTIVE") => status.service_active = parts.next().unwrap_or("unknown").to_owned(),
            Some("CADDYFILE") => status.caddyfile_exists = parts.next() == Some("1"),
            Some("IMPORTS_SITES") => status.imports_sites = parts.next() == Some("1"),
            Some("SITE") => {
                if let (Some(name), Some(size)) = (parts.next(), parts.next()) {
                    status.sites.push(SiteEntry {
                        filename: name.to_owned(),
                        bytes: size.parse().unwrap_or(0),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(status)
}

const LIST_SCRIPT: &str = r#"import os, shutil, subprocess

def run(cmd):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

caddy_bin = shutil.which("caddy")
installed = caddy_bin is not None
version = ""
if installed:
    r = run(["caddy", "version"])
    version = (r.stdout or "").strip().splitlines()[0] if (r.stdout or "").strip() else ""

active_r = run(["systemctl", "is-active", "caddy"])
active = (active_r.stdout or "").strip() or "unknown"

caddyfile = "/etc/caddy/Caddyfile"
caddyfile_exists = os.path.isfile(caddyfile)
imports_sites = False
if caddyfile_exists:
    try:
        with open(caddyfile, "r", encoding="utf-8", errors="replace") as f:
            txt = f.read()
        imports_sites = "/etc/caddy/sites" in txt
    except Exception:
        imports_sites = False

print("AWAN_CADDY_V1")
print(f"INSTALLED\t{'1' if installed else '0'}")
print(f"VERSION\t{version}")
print(f"ACTIVE\t{active}")
print(f"CADDYFILE\t{'1' if caddyfile_exists else '0'}")
print(f"IMPORTS_SITES\t{'1' if imports_sites else '0'}")

sites_dir = "/etc/caddy/sites"
if os.path.isdir(sites_dir):
    for name in sorted(os.listdir(sites_dir)):
        if name.endswith(".caddy"):
            full = os.path.join(sites_dir, name)
            if os.path.isfile(full):
                try:
                    sz = os.path.getsize(full)
                except Exception:
                    sz = 0
                print(f"SITE\t{name}\t{sz}")
"#;

const READ_SCRIPT: &str = r#"import os, sys, subprocess

ID = os.environ.get("AWAN_LANG") == "id"
def tr(en, id_s): return id_s if ID else en

filename = sys.argv[1]
path = os.path.join("/etc/caddy/sites", filename)

def read_file():
    if os.geteuid() == 0:
        with open(path, "r", encoding="utf-8") as f:
            return f.read()
    try:
        with open(path, "r", encoding="utf-8") as f:
            return f.read()
    except PermissionError:
        r = subprocess.run(["sudo", "-n", "cat", path], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if r.returncode != 0:
            raise RuntimeError(r.stderr.strip() or tr("Permission denied while reading Caddy file.", "Izin ditolak membaca file Caddy."))
        return r.stdout

if not os.path.exists(path):
    sys.stderr.write(tr(f"File not found: {path}\n", f"File tidak ditemukan: {path}\n"))
    sys.exit(1)

try:
    sys.stdout.write(read_file())
except Exception as e:
    sys.stderr.write(f"{e}\n")
    sys.exit(1)
"#;

const SAVE_SCRIPT: &str = r#"import os, sys, shutil, subprocess, tempfile

ID = os.environ.get("AWAN_LANG") == "id"
def tr(en, id_s): return id_s if ID else en

filename = sys.argv[1]
sites_dir = "/etc/caddy/sites"
target = os.path.join(sites_dir, filename)
main_caddyfile = "/etc/caddy/Caddyfile"
new_content = sys.stdin.read()

def as_root(cmd, input_text=None):
    full = cmd if os.geteuid() == 0 else ["sudo", "-n"] + cmd
    return subprocess.run(full, input=input_text, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

if not shutil.which("caddy"):
    sys.stderr.write(tr("Caddy is not installed on the server ('caddy' command not found).\n", "Caddy belum terpasang di server (command 'caddy' tidak ditemukan).\n"))
    sys.exit(1)

r_mkdir = as_root(["mkdir", "-p", sites_dir])
if r_mkdir.returncode != 0:
    sys.stderr.write(tr(f"Failed to create directory {sites_dir}: {r_mkdir.stdout.strip()}\n", f"Gagal membuat direktori {sites_dir}: {r_mkdir.stdout.strip()}\n"))
    sys.exit(1)

had_old = os.path.exists(target)
old_content = None
if had_old:
    r_cat = as_root(["cat", target])
    if r_cat.returncode != 0:
        sys.stderr.write(tr(f"Failed to back up existing file {target}: {r_cat.stdout.strip()}\n", f"Gagal membaca backup file lama {target}: {r_cat.stdout.strip()}\n"))
        sys.exit(1)
    old_content = r_cat.stdout

def write_target(content):
    with tempfile.NamedTemporaryFile("w", encoding="utf-8", delete=False) as tf:
        tf.write(content)
        tmp_path = tf.name
    try:
        r_cp = as_root(["install", "-m", "0644", tmp_path, target])
        if r_cp.returncode != 0:
            raise RuntimeError(r_cp.stdout.strip() or tr("Failed to write target file.", "Gagal menulis file target."))
    finally:
        try:
            os.unlink(tmp_path)
        except Exception:
            pass

def rollback(reason):
    try:
        if had_old and old_content is not None:
            write_target(old_content)
        elif not had_old:
            as_root(["rm", "-f", target])
        rb_status = tr("Auto-rollback succeeded: configuration restored to its previous state.", "Auto-rollback berhasil: konfigurasi dikembalikan ke kondisi sebelumnya.")
    except Exception as rb_err:
        rb_status = tr(f"WARNING: Auto-rollback failed ({rb_err}).", f"PERINGATAN: Auto-rollback gagal ({rb_err}).")
    sys.stderr.write(f"{reason}\n\n{rb_status}\n")
    sys.exit(1)

try:
    write_target(new_content)
except Exception as e:
    sys.stderr.write(tr(f"Failed to write {target}: {e}\n", f"Gagal menulis {target}: {e}\n"))
    sys.exit(1)

if os.path.isfile(main_caddyfile):
    val_cmd = ["caddy", "validate", "--config", main_caddyfile]
else:
    val_cmd = ["caddy", "validate", "--config", target, "--adapter", "caddyfile"]

r_val = as_root(val_cmd)
if r_val.returncode != 0:
    rollback(tr(f"caddy validate failed:\n{r_val.stdout.strip()}", f"Validasi caddy validate gagal:\n{r_val.stdout.strip()}"))

r_active = subprocess.run(["systemctl", "is-active", "caddy"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
if r_active.returncode == 0:
    r_reload = as_root(["systemctl", "reload", "caddy"])
    if r_reload.returncode != 0:
        rollback(tr(
            f"Validation succeeded, but graceful reload (systemctl reload caddy) failed:\n{r_reload.stdout.strip()}",
            f"Validasi sukses, tetapi graceful reload (systemctl reload caddy) gagal:\n{r_reload.stdout.strip()}",
        ))
    print(tr(
        "Saved, validated (caddy validate OK), and Caddy reloaded gracefully.",
        "Tersimpan, tervalidasi (caddy validate OK), dan caddy berhasil di-reload secara graceful.",
    ))
else:
    print(tr(
        f"Saved and validated (caddy validate OK). Caddy service is currently not active ({r_active.stdout.strip()}), reload skipped.",
        f"Tersimpan dan tervalidasi (caddy validate OK). Service caddy saat ini belum aktif ({r_active.stdout.strip()}), reload dilewati.",
    ))
"#;

const DELETE_SCRIPT: &str = r#"import os, sys, shutil, subprocess, tempfile

ID = os.environ.get("AWAN_LANG") == "id"
def tr(en, id_s): return id_s if ID else en

filename = sys.argv[1]
target = os.path.join("/etc/caddy/sites", filename)
main_caddyfile = "/etc/caddy/Caddyfile"

def as_root(cmd):
    full = cmd if os.geteuid() == 0 else ["sudo", "-n"] + cmd
    return subprocess.run(full, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

if not os.path.exists(target):
    sys.stderr.write(tr(f"File not found: {target}\n", f"File tidak ditemukan: {target}\n"))
    sys.exit(1)

r_cat = as_root(["cat", target])
if r_cat.returncode != 0:
    sys.stderr.write(tr(f"Failed to back up {target}: {r_cat.stdout.strip()}\n", f"Gagal membaca backup {target}: {r_cat.stdout.strip()}\n"))
    sys.exit(1)
old_content = r_cat.stdout

r_rm = as_root(["rm", "-f", target])
if r_rm.returncode != 0:
    sys.stderr.write(tr(f"Failed to delete {target}: {r_rm.stdout.strip()}\n", f"Gagal menghapus {target}: {r_rm.stdout.strip()}\n"))
    sys.exit(1)

def restore():
    with tempfile.NamedTemporaryFile("w", encoding="utf-8", delete=False) as tf:
        tf.write(old_content)
        tmp_path = tf.name
    try:
        as_root(["install", "-m", "0644", tmp_path, target])
    finally:
        try:
            os.unlink(tmp_path)
        except Exception:
            pass

if shutil.which("caddy") and os.path.isfile(main_caddyfile):
    r_val = as_root(["caddy", "validate", "--config", main_caddyfile])
    if r_val.returncode != 0:
        restore()
        sys.stderr.write(tr(
            f"Deletion caused caddy validate to fail; auto-rollback applied:\n{r_val.stdout.strip()}\n",
            f"Penghapusan menyebabkan caddy validate gagal, auto-rollback dilakukan:\n{r_val.stdout.strip()}\n",
        ))
        sys.exit(1)

r_active = subprocess.run(["systemctl", "is-active", "caddy"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
if r_active.returncode == 0:
    r_reload = as_root(["systemctl", "reload", "caddy"])
    if r_reload.returncode != 0:
        restore()
        sys.stderr.write(tr(
            f"Failed to reload Caddy after deletion; auto-rollback applied:\n{r_reload.stdout.strip()}\n",
            f"Gagal reload caddy setelah hapus, auto-rollback dilakukan:\n{r_reload.stdout.strip()}\n",
        ))
        sys.exit(1)
    print(tr(
        f"{filename} deleted and Caddy reloaded gracefully.",
        f"{filename} dihapus dan caddy berhasil di-reload secara graceful.",
    ))
else:
    print(tr(f"{filename} deleted.", f"{filename} dihapus."))
"#;
