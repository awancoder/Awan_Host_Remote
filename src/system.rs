//! The server management pages (Services, Processes, Ports, Schedules,
//! Security): the rows `system_remote.py` reports, parsed into typed values,
//! and the fixed commands those pages run.
use anyhow::{Result, bail};

use crate::i18n::tr;
use crate::live::Report;

/// Marks a crontab line this app switched off; it stays a comment to cron.
pub const CRON_OFF: &str = "#awan-off ";

fn rows<'a>(report: &'a Report, key: &'a str, len: usize) -> impl Iterator<Item = &'a [String]> {
    report.rows.iter().filter(move |row| row.len() == len && row[0] == key).map(Vec::as_slice)
}

pub struct Service {
    pub unit: String,
    /// active, inactive, failed, activating, ...
    pub active: String,
    pub sub: String,
    /// enabled, disabled, static, masked, ... or empty.
    pub enabled: String,
    pub description: String,
}

impl Service {
    pub fn name(&self) -> &str { self.unit.strip_suffix(".service").unwrap_or(&self.unit) }
    pub fn running(&self) -> bool { matches!(self.active.as_str(), "active" | "reloading" | "activating") }
    pub fn failed(&self) -> bool { self.active == "failed" }
    pub fn enabled(&self) -> bool { matches!(self.enabled.as_str(), "enabled" | "enabled-runtime") }
    /// Static, generated, and masked units have no boot switch to flip.
    pub fn switchable(&self) -> bool { self.enabled() || self.enabled == "disabled" }
}

/// Failed units first, then running ones, each alphabetically.
pub fn services(report: &Report) -> Vec<Service> {
    let mut services: Vec<Service> = rows(report, "service", 6)
        .map(|row| Service { unit: row[1].clone(), active: row[2].clone(), sub: row[3].clone(), enabled: row[4].clone(), description: row[5].clone() })
        .collect();
    services.sort_by_cached_key(|service| (!service.failed(), !service.running(), service.unit.to_lowercase()));
    services
}

/// Stopping these can cut off this connection or leave the server unreachable.
pub fn critical_service(unit: &str) -> bool {
    let name = unit.strip_suffix(".service").unwrap_or(unit);
    matches!(name, "ssh" | "sshd" | "networking" | "NetworkManager" | "systemd-networkd" | "systemd-resolved" | "dbus" | "ufw" | "firewalld")
        || name.starts_with("sshd@") || name.starts_with("network@")
}

pub struct Process {
    pub pid: u32,
    pub user: String,
    /// Percent of one core over the sampling window, like `top`.
    pub cpu: f64,
    pub memory: u64,
    pub state: String,
    pub age: u64,
    pub name: String,
    pub command: String,
}

pub fn processes(report: &Report) -> Vec<Process> {
    rows(report, "proc", 9)
        .filter_map(|row| Some(Process {
            pid: row[1].parse().ok()?, user: row[2].clone(), cpu: row[3].parse().ok()?, memory: row[4].parse().ok()?,
            state: row[5].clone(), age: row[6].parse().ok()?, name: row[7].clone(), command: row[8].clone(),
        }))
        .collect()
}

/// One listening port, with its IPv4 and IPv6 binds merged.
pub struct Socket {
    pub protocol: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub process: String,
    pub pid: Option<u32>,
    /// Bound to something other than loopback.
    pub public: bool,
}

impl Socket {
    /// The address the server itself reaches this port on, for a tunnel.
    pub fn tunnel_target(&self) -> String {
        let host = self.addresses.iter()
            .find(|address| !matches!(address.as_str(), "0.0.0.0" | "*" | "::" | ""))
            .filter(|_| !self.addresses.iter().any(|address| matches!(address.as_str(), "0.0.0.0" | "*" | "::")))
            .map_or("localhost", String::as_str);
        format!("{host}:{}", self.port)
    }
}

pub fn sockets(report: &Report) -> Vec<Socket> {
    let mut sockets: Vec<Socket> = Vec::new();
    for row in rows(report, "socket", 5) {
        let Some((address, port)) = row[3].rsplit_once(':') else { continue; };
        let Ok(port) = port.parse::<u16>() else { continue; };
        let address = address.trim_start_matches('[').trim_end_matches(']');
        let address = address.split('%').next().unwrap_or(address).trim_end_matches(']').to_string();
        let protocol = row[1].to_lowercase();
        let public = !(address.starts_with("127.") || address == "::1" || address.starts_with("::ffff:127."));
        // `users:(("nginx",pid=812,fd=6),...)`; absent without root.
        let process = row[4].split('"').nth(1).filter(|_| row[4].starts_with("users:")).unwrap_or_default().to_string();
        let pid = row[4].split("pid=").nth(1).and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()).and_then(|pid| pid.parse().ok());
        match sockets.iter_mut().find(|socket| socket.port == port && socket.protocol == protocol && socket.process == process) {
            Some(socket) => {
                socket.public |= public;
                if !socket.addresses.contains(&address) { socket.addresses.push(address); }
            }
            None => sockets.push(Socket { protocol, addresses: vec![address], port, process, pid, public }),
        }
    }
    sockets.sort_by(|a, b| (a.port, &a.protocol).cmp(&(b.port, &b.protocol)));
    sockets
}

pub struct CronEntry {
    /// `user`, `root`, or the path of a system cron file.
    pub source: String,
    pub enabled: bool,
    pub line: String,
}

/// Splits `count` whitespace-separated fields off the front, keeping the
/// spacing of what is left.
fn split_fields(text: &str, count: usize) -> (Vec<&str>, &str) {
    let mut rest = text.trim_start();
    let mut fields = Vec::with_capacity(count);
    while fields.len() < count && !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    (fields, rest)
}

impl CronEntry {
    pub fn own(&self) -> bool { self.source == "user" }

    /// `(schedule, command)`. System cron files name the account before the
    /// command, which is shown in front of it.
    pub fn parts(&self) -> (String, String) {
        let line = self.line.trim();
        let line = line.strip_prefix(CRON_OFF.trim_end()).unwrap_or(line).trim_start();
        let (fields, rest) = split_fields(line, if line.starts_with('@') { 1 } else { 5 });
        let command = if self.source.starts_with('/') {
            let (user, command) = split_fields(rest, 1);
            format!("{}: {command}", user.first().copied().unwrap_or_default())
        } else {
            rest.to_string()
        };
        (fields.join(" "), command)
    }
}

pub fn cron_entries(report: &Report) -> Vec<CronEntry> {
    rows(report, "cron", 4).map(|row| CronEntry { source: row[1].clone(), enabled: row[2] == "1", line: row[3].clone() }).collect()
}

/// A plain-language reading of the common schedules; others are returned as is.
pub fn describe_schedule(schedule: &str) -> String {
    let id = crate::i18n::current() == crate::i18n::Language::Indonesian;
    let say = |en: String, id_text: String| if id { id_text } else { en };
    match schedule {
        "@reboot" => return say("At every boot".into(), "Setiap server menyala".into()),
        "@hourly" => return say("Every hour".into(), "Setiap jam".into()),
        "@daily" | "@midnight" => return say("Every day at 00:00".into(), "Setiap hari pukul 00:00".into()),
        "@weekly" => return say("Every week".into(), "Setiap minggu".into()),
        "@monthly" => return say("Every month".into(), "Setiap bulan".into()),
        "@yearly" | "@annually" => return say("Every year".into(), "Setiap tahun".into()),
        _ => {}
    }
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    let number = |text: &str| text.parse::<u8>().ok();
    let step = |text: &str| text.strip_prefix("*/").and_then(number);
    match fields.as_slice() {
        ["*", "*", "*", "*", "*"] => say("Every minute".into(), "Setiap menit".into()),
        [minute, "*", "*", "*", "*"] => {
            if let Some(every) = step(minute) { say(format!("Every {every} minutes"), format!("Setiap {every} menit")) }
            else if let Some(minute) = number(minute) { say(format!("Every hour at :{minute:02}"), format!("Setiap jam di menit {minute:02}")) }
            else { schedule.to_string() }
        }
        [minute, hour, day, "*", weekday] => {
            let Some(minute) = number(minute) else { return schedule.to_string(); };
            if let (Some(every), "*", "*") = (step(hour), *day, *weekday) {
                return say(format!("Every {every} hours at :{minute:02}"), format!("Setiap {every} jam di menit {minute:02}"));
            }
            let Some(hour) = number(hour) else { return schedule.to_string(); };
            let time = format!("{hour:02}:{minute:02}");
            match (*day, *weekday) {
                ("*", "*") => say(format!("Every day at {time}"), format!("Setiap hari pukul {time}")),
                ("*", weekday) => match number(weekday).filter(|day| *day <= 7) {
                    Some(day) => {
                        let day = usize::from(day % 7);
                        let en = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][day];
                        let name = ["Minggu", "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu"][day];
                        say(format!("Every {en} at {time}"), format!("Setiap {name} pukul {time}"))
                    }
                    None => schedule.to_string(),
                },
                (day, "*") if number(day).is_some() => say(format!("Monthly on day {day} at {time}"), format!("Setiap tanggal {day} pukul {time}")),
                _ => schedule.to_string(),
            }
        }
        _ => schedule.to_string(),
    }
}

pub fn valid_schedule(schedule: &str) -> bool {
    if matches!(schedule, "@reboot" | "@hourly" | "@daily" | "@midnight" | "@weekly" | "@monthly" | "@yearly" | "@annually") { return true; }
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    fields.len() == 5 && fields.iter().all(|field| field.bytes().all(|c| c.is_ascii_alphanumeric() || b"*,/-".contains(&c)))
}

pub struct Timer {
    pub unit: String,
    pub activates: String,
    pub active: bool,
    pub next: String,
    pub last: String,
    pub description: String,
}

pub fn timers(report: &Report) -> Vec<Timer> {
    let time = |text: &str| if matches!(text, "" | "n/a" | "0") { "-".to_string() } else { text.to_string() };
    rows(report, "timer", 7)
        .map(|row| Timer {
            unit: row[1].clone(), activates: row[2].clone(), active: row[3] == "active",
            next: time(&row[4]), last: time(&row[5]), description: row[6].clone(),
        })
        .collect()
}

pub struct SshKey {
    pub kind: String,
    pub comment: String,
    pub fingerprint: String,
    /// Restricted by options such as `command=` or `from=`.
    pub restricted: bool,
    pub line: String,
}

pub fn ssh_keys(report: &Report) -> Vec<SshKey> {
    rows(report, "key", 6)
        .map(|row| SshKey { kind: row[1].clone(), comment: row[2].clone(), fingerprint: row[3].clone(), restricted: row[4] == "1", line: row[5].clone() })
        .collect()
}

pub struct Account {
    pub name: String,
    pub uid: String,
    pub shell: String,
    pub admin: bool,
}

pub fn accounts(report: &Report) -> Vec<Account> {
    rows(report, "account", 5).map(|row| Account { name: row[1].clone(), uid: row[2].clone(), shell: row[3].clone(), admin: row[4] == "1" }).collect()
}

/// `(address, failed attempts)`, busiest first.
pub fn attackers(report: &Report) -> Vec<(String, String)> {
    rows(report, "attacker", 3).map(|row| (row[1].clone(), row[2].clone())).collect()
}

pub fn logins(report: &Report) -> Vec<String> {
    rows(report, "login", 2).map(|row| row[1].clone()).collect()
}

pub struct DiskEntry {
    pub folder: bool,
    pub size: u64,
    pub path: String,
}

pub fn disk_entries(report: &Report) -> Vec<DiskEntry> {
    rows(report, "entry", 4)
        .filter_map(|row| Some(DiskEntry { folder: row[1] == "d", size: row[2].parse().ok()?, path: row[3].clone() }))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level { Good, Warn, Bad, Unknown }

/// What the Security page can offer to do about a check.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fix { Firewall, Fail2ban, AutoUpdates, Summary }

pub struct Check {
    pub level: Level,
    pub title: &'static str,
    pub detail: String,
    pub fix: Option<Fix>,
}

fn check(level: Level, title: &'static str, detail: impl Into<String>, fix: Option<Fix>) -> Check {
    Check { level, title, detail: detail.into(), fix }
}

/// The Security page's checklist, built only from what the server reported.
pub fn checks(report: &Report) -> Vec<Check> {
    let unreadable = || tr("Could not be read with this account.", "Tidak dapat dibaca dengan akun ini.").to_string();
    let mut checks = Vec::new();

    let from_files = report.get("sshd_source") == Some("files");
    let note = if from_files { tr(" (read from the config files)", " (dibaca dari berkas konfigurasi)") } else { "" };
    let sshd = |key: &str| report.get(key);

    let title = tr("Root sign-in over SSH", "Login root lewat SSH");
    checks.push(match sshd("sshd_permitrootlogin") {
        Some("no") => check(Level::Good, title, format!("{}{note}", tr("Root cannot sign in.", "Root tidak bisa login.")), None),
        Some("yes") => check(Level::Bad, title, format!("{}{note}", tr("Root can sign in with a password. Set PermitRootLogin to prohibit-password or no.", "Root bisa login dengan password. Ubah PermitRootLogin menjadi prohibit-password atau no.")), None),
        Some(value) => check(Level::Good, title, format!("{} ({value}){note}", tr("Root can sign in with a key only", "Root hanya bisa login dengan key")), None),
        None => check(Level::Unknown, title, unreadable(), None),
    });

    let title = tr("SSH password sign-in", "Login SSH dengan password");
    checks.push(match sshd("sshd_passwordauthentication") {
        Some("no") => check(Level::Good, title, format!("{}{note}", tr("Only keys are accepted.", "Hanya key yang diterima.")), None),
        Some(_) => check(Level::Warn, title, format!("{}{note}", tr("Passwords are accepted and can be guessed. After key sign-in works, set PasswordAuthentication no.", "Password diterima dan bisa ditebak. Setelah login dengan key berhasil, set PasswordAuthentication no.")), None),
        None => check(Level::Unknown, title, unreadable(), None),
    });

    if sshd("sshd_permitemptypasswords") == Some("yes") {
        checks.push(check(Level::Bad, tr("Empty passwords", "Password kosong"), format!("{}{note}", tr("Accounts without a password can sign in. Set PermitEmptyPasswords no.", "Akun tanpa password bisa login. Set PermitEmptyPasswords no.")), None));
    }

    let title = "Firewall";
    checks.push(match report.get("firewall") {
        Some("ufw:active") => check(Level::Good, title, tr("UFW is active.", "UFW aktif."), Some(Fix::Firewall)),
        Some("firewalld:active") => check(Level::Good, title, tr("firewalld is active.", "firewalld aktif."), Some(Fix::Firewall)),
        Some("ufw:inactive" | "firewalld:inactive") => check(Level::Bad, title, tr("The firewall is installed but switched off.", "Firewall terpasang tetapi tidak aktif."), Some(Fix::Firewall)),
        Some("none") => check(Level::Warn, title, tr("No UFW or firewalld. Your provider's firewall may still apply.", "Tidak ada UFW atau firewalld. Firewall dari penyedia server mungkin tetap berlaku."), Some(Fix::Firewall)),
        _ => check(Level::Unknown, title, unreadable(), Some(Fix::Firewall)),
    });

    let title = "Fail2ban";
    checks.push(match report.get("fail2ban") {
        Some("active") => {
            let banned = report.get("banned").map(|count| format!(" {count} {}", tr("address(es) banned now.", "alamat sedang diblokir."))).unwrap_or_default();
            check(Level::Good, title, format!("{}{banned}", tr("Repeated failed sign-ins are blocked.", "Login gagal berulang diblokir.")), None)
        }
        Some("inactive") => check(Level::Warn, title, tr("Installed but not running.", "Terpasang tetapi tidak berjalan."), Some(Fix::Fail2ban)),
        Some("missing") => check(Level::Warn, title, tr("Not installed: password guessing is not blocked.", "Belum terpasang: percobaan menebak password tidak diblokir."), Some(Fix::Fail2ban)),
        _ => check(Level::Unknown, title, unreadable(), None),
    });

    let title = tr("Automatic security updates", "Update keamanan otomatis");
    checks.push(match report.get("auto_updates") {
        Some("on") => check(Level::Good, title, tr("Enabled.", "Aktif."), None),
        Some("off") => check(Level::Warn, title, tr("Security fixes wait until someone installs them.", "Perbaikan keamanan menunggu dipasang manual."), Some(Fix::AutoUpdates)),
        _ => check(Level::Unknown, title, unreadable(), None),
    });

    let title = tr("Pending reboot", "Reboot tertunda");
    checks.push(if report.get("reboot_required") == Some("1") {
        check(Level::Warn, title, tr("Installed updates take effect after a reboot.", "Update yang terpasang berlaku setelah reboot."), Some(Fix::Summary))
    } else {
        check(Level::Good, title, tr("No reboot is flagged.", "Tidak ada tanda perlu reboot."), None)
    });

    let extra_roots: Vec<&str> = rows(report, "extra_root", 2).map(|row| row[1].as_str()).collect();
    if !extra_roots.is_empty() {
        checks.push(check(Level::Bad, tr("Extra root accounts", "Akun root tambahan"), format!("{}: {}", tr("These accounts also have UID 0", "Akun berikut juga memiliki UID 0"), extra_roots.join(", ")), None));
    }

    let title = tr("Failed sign-ins (24 hours)", "Login gagal (24 jam)");
    checks.push(match report.get("failed_logins").and_then(|count| count.parse::<u32>().ok()) {
        Some(count) => {
            let plus = if report.get("failed_capped").is_some() { "+" } else { "" };
            let level = if count > 100 { Level::Warn } else { Level::Good };
            check(level, title, format!("{count}{plus} {}", tr("log entries for rejected sign-ins.", "entri log login yang ditolak.")), None)
        }
        None => check(Level::Unknown, title, tr("The system log needs root or the adm group.", "Log sistem memerlukan root atau grup adm."), None),
    });
    checks
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceVerb { Start, Stop, Restart, Enable, Disable }

impl ServiceVerb {
    pub fn word(self) -> &'static str {
        match self { Self::Start => "start", Self::Stop => "stop", Self::Restart => "restart", Self::Enable => "enable", Self::Disable => "disable" }
    }
}

/// Server changes made from the management pages. Each runs on the operation
/// channel with a PTY, so `sudo` can ask for a password in the terminal.
#[derive(Clone)]
pub enum Action {
    Service { unit: String, verb: ServiceVerb },
    /// `name` guards against the PID having been reused since it was listed.
    Kill { pid: u32, name: String, force: bool },
    CronAdd(String),
    CronRemove(String),
    CronToggle(String),
    KeyAdd(String),
    KeyRemove(String),
    Fail2ban,
    AutoUpdates,
}

fn quote(value: &str) -> String { format!("'{}'", value.replace('\'', "'\"'\"'")) }

fn valid_unit(unit: &str) -> bool {
    !unit.starts_with('-') && unit.len() <= 256 && unit.ends_with(".service")
        && unit.bytes().all(|c| c.is_ascii_alphanumeric() || b"@_.-:\\".contains(&c))
}

fn valid_line(line: &str, limit: usize) -> bool {
    !line.trim().is_empty() && line.len() <= limit && !line.chars().any(|c| c.is_control() && c != '\t')
}

/// A public key line as found in `*.pub`: type, base64 data, optional comment.
pub fn valid_public_key(key: &str) -> bool {
    let mut fields = key.split_whitespace();
    let (Some(kind), Some(data)) = (fields.next(), fields.next()) else { return false; };
    let kind_ok = matches!(kind, "ssh-ed25519" | "ssh-rsa" | "sk-ssh-ed25519@openssh.com" | "sk-ecdsa-sha2-nistp256@openssh.com")
        || kind.starts_with("ecdsa-sha2-nistp");
    kind_ok && valid_line(key, 8192) && data.len() >= 20 && data.starts_with("AAAA")
        && data.bytes().all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
}

/// Reads the account's crontab into `$current`, never mistaking a read
/// failure for an empty one, and keeps a copy of what was there.
fn read_crontab() -> String {
    format!(
        "command -v crontab >/dev/null 2>&1 || {{ echo {missing} >&2; exit 2; }}\n\
         status=0; current=$(crontab -l 2>&1) || status=$?\n\
         if [ \"$status\" -ne 0 ]; then case \"$current\" in *'no crontab'*) current='' ;; *) printf '%s\\n' \"$current\" >&2; exit 1 ;; esac; fi\n\
         if [ -n \"$current\" ]; then printf '%s\\n' \"$current\" > \"$HOME/.awan-crontab.bak\"; fi\n",
        missing = quote(tr("[Awan] cron is not installed.", "[Awan] cron belum terpasang.")),
    )
}

impl Action {
    pub fn title(&self) -> String {
        match self {
            Self::Service { unit, verb } => format!("systemctl {} {unit}", verb.word()),
            Self::Kill { pid, name, force } => format!("kill {}{pid} ({name})", if *force { "-9 " } else { "" }),
            Self::CronAdd(_) => tr("Add cron job", "Tambah cron job").into(),
            Self::CronRemove(_) => tr("Delete cron job", "Hapus cron job").into(),
            Self::CronToggle(_) => tr("Switch cron job", "Ubah status cron job").into(),
            Self::KeyAdd(_) => tr("Add SSH key", "Tambah SSH key").into(),
            Self::KeyRemove(_) => tr("Remove SSH key", "Hapus SSH key").into(),
            Self::Fail2ban => "Setup Fail2ban".into(),
            Self::AutoUpdates => tr("Enable automatic updates", "Aktifkan update otomatis").into(),
        }
    }

    pub fn command(&self) -> Result<String> {
        let changed = quote(tr("[Awan] It changed on the server since the page was read. Reload and try again.", "[Awan] Sudah berubah di server sejak halaman dibaca. Muat ulang lalu coba lagi."));
        let done = quote(tr("[Awan] Done.", "[Awan] Selesai."));
        let body = match self {
            Self::Service { unit, verb } => {
                if !valid_unit(unit) { bail!("{}", tr("Invalid service name", "Nama service tidak valid")); }
                let unit = quote(unit);
                format!("as_root systemctl {} -- {unit}\nsystemctl status --no-pager --lines=10 -- {unit} || true", verb.word())
            }
            Self::Kill { pid, name, force } => {
                if *pid <= 1 { bail!("{}", tr("This process cannot be ended.", "Proses ini tidak dapat dihentikan.")); }
                let signal = if *force { "KILL" } else { "TERM" };
                format!(
                    "found=$(cat /proc/{pid}/comm 2>/dev/null) || {{ echo {gone} >&2; exit 3; }}\n\
                     [ \"$found\" = {name} ] || {{ echo {changed} >&2; exit 4; }}\n\
                     if [ \"$(stat -c %u /proc/{pid})\" = \"$(id -u)\" ]; then kill -{signal} {pid}; else as_root kill -{signal} {pid}; fi\n\
                     echo {done}",
                    gone = quote(tr("[Awan] The process has already exited.", "[Awan] Proses sudah berakhir.")),
                    name = quote(name),
                )
            }
            Self::CronAdd(line) => {
                if !valid_line(line, 1000) { bail!("{}", tr("Invalid cron line", "Baris cron tidak valid")); }
                format!(
                    "{read}{{ if [ -n \"$current\" ]; then printf '%s\\n' \"$current\"; fi; printf '%s\\n' {line}; }} | crontab -\necho {done}",
                    read = read_crontab(), line = quote(line),
                )
            }
            Self::CronRemove(line) | Self::CronToggle(line) => {
                if !valid_line(line, 2000) { bail!("{}", tr("Invalid cron line", "Baris cron tidak valid")); }
                let replacement = matches!(self, Self::CronToggle(_)).then(|| match line.trim_start().strip_prefix(CRON_OFF) {
                    Some(enabled) => enabled.to_string(),
                    None => format!("{CRON_OFF}{line}"),
                });
                let edit = if replacement.is_some() { "print ENVIRON[\"AWAN_NEW\"]; " } else { "" };
                format!(
                    "{read}export AWAN_LINE={line} AWAN_NEW={new}\n\
                     printf '%s\\n' \"$current\" | grep -qxF -- \"$AWAN_LINE\" || {{ echo {changed} >&2; exit 3; }}\n\
                     printf '%s\\n' \"$current\" | awk 'ENVIRON[\"AWAN_LINE\"] == $0 && !found {{ found = 1; {edit}next }} {{ print }}' | crontab -\n\
                     echo {done}",
                    read = read_crontab(), line = quote(line), new = quote(replacement.as_deref().unwrap_or_default()),
                )
            }
            Self::KeyAdd(key) => {
                if !valid_public_key(key) { bail!("{}", tr("Paste one public key line, e.g. ssh-ed25519 AAAA... name", "Tempel satu baris public key, mis. ssh-ed25519 AAAA... nama")); }
                format!(
                    "umask 077\nmkdir -p \"$HOME/.ssh\"\nfile=\"$HOME/.ssh/authorized_keys\"\ntouch \"$file\"\nexport AWAN_LINE={key}\n\
                     if grep -qxF -- \"$AWAN_LINE\" \"$file\"; then echo {present}; exit 0; fi\n\
                     if [ -s \"$file\" ] && [ -n \"$(tail -c 1 \"$file\")\" ]; then printf '\\n' >> \"$file\"; fi\n\
                     printf '%s\\n' \"$AWAN_LINE\" >> \"$file\"\nchmod 700 \"$HOME/.ssh\"\nchmod 600 \"$file\"\necho {done}",
                    key = quote(key),
                    present = quote(tr("[Awan] This key is already authorized.", "[Awan] Key ini sudah terdaftar.")),
                )
            }
            Self::KeyRemove(line) => {
                if !valid_line(line, 16384) { bail!("{}", tr("Invalid key line", "Baris key tidak valid")); }
                // Written back through the same file, keeping its owner and mode.
                format!(
                    "file=\"$HOME/.ssh/authorized_keys\"\nexport AWAN_LINE={line}\n\
                     grep -qxF -- \"$AWAN_LINE\" \"$file\" || {{ echo {changed} >&2; exit 3; }}\n\
                     cp -p \"$file\" \"$file.awan-bak\"\n\
                     awk 'ENVIRON[\"AWAN_LINE\"] == $0 && !found {{ found = 1; next }} {{ print }}' \"$file.awan-bak\" > \"$file\"\n\
                     echo {done}",
                    line = quote(line),
                )
            }
            Self::Fail2ban => format!(
                r#"if command -v apt-get >/dev/null 2>&1; then
    as_root apt-get update
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y fail2ban
    [ -f /var/log/auth.log ] || as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y python3-systemd
elif command -v dnf >/dev/null 2>&1; then
    as_root dnf install -y fail2ban || {{ echo {epel} >&2; exit 2; }}
else
    echo {unsupported} >&2
    exit 2
fi
if [ ! -f /etc/fail2ban/jail.d/awan-sshd.conf ]; then
    backend=auto
    if [ ! -f /var/log/auth.log ] && [ ! -f /var/log/secure ]; then backend=systemd; fi
    # The jail's default port is 22; protect the ports SSH really listens on.
    ports=$(as_root sshd -T 2>/dev/null | awk '$1 == "port" {{ print $2 }}' | paste -sd, - || true)
    printf '[sshd]\nenabled = true\nbackend = %s\nport = %s\n' "$backend" "${{ports:-ssh}}" | as_root tee /etc/fail2ban/jail.d/awan-sshd.conf >/dev/null
fi
as_root systemctl enable fail2ban
as_root systemctl restart fail2ban
sleep 2
as_root fail2ban-client status sshd
echo {done}"#,
                epel = quote(tr("[Awan] fail2ban was not found; enable the EPEL repository first.", "[Awan] fail2ban tidak ditemukan; aktifkan repository EPEL terlebih dahulu.")),
                unsupported = quote(tr("[Awan] APT or DNF is required.", "[Awan] Diperlukan APT atau DNF.")),
            ),
            Self::AutoUpdates => format!(
                r#"if command -v apt-get >/dev/null 2>&1; then
    as_root apt-get update
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y unattended-upgrades
    printf 'APT::Periodic::Update-Package-Lists "1";\nAPT::Periodic::Unattended-Upgrade "1";\n' | as_root tee /etc/apt/apt.conf.d/20auto-upgrades >/dev/null
    as_root systemctl enable --now unattended-upgrades
elif command -v dnf >/dev/null 2>&1; then
    as_root dnf install -y dnf-automatic
    as_root systemctl enable --now dnf-automatic-install.timer || as_root systemctl enable --now dnf5-automatic.timer
else
    echo {unsupported} >&2
    exit 2
fi
echo {done}"#,
                unsupported = quote(tr("[Awan] APT or DNF is required.", "[Awan] Diperlukan APT atau DNF.")),
            ),
        };
        Ok(crate::packages::shell_command(&format!(
            "set -e\nexport LC_ALL=C\nas_root() {{ if [ \"$(id -u)\" = 0 ]; then \"$@\"; else sudo -- \"$@\"; fi; }}\n{body}\n"
        )))
    }
}
