#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Summary,
    Firewall,
    Caddy,
    Terminal,
    Editor,
    Docker,
    /// Read-only browser for a database container; opened from the Docker
    /// page (it needs a container to browse), so it is not a tab of its own.
    DbBrowser,
    /// Guided setup for a Stalwart mail container; opened from the Docker
    /// page, so it is not a tab of its own either.
    Stalwart,
    Tools,
    Services,
    Processes,
    Ports,
    Logs,
    Schedules,
    Security,
    /// Commands saved on this computer; a global page next to Hosts, so it
    /// belongs to no [`Section`].
    Snippets,
    Hosts,
    /// Global app preferences, not a per-host workspace page - reachable
    /// from the sidebar footer regardless of connection state, so it
    /// belongs to no [`Section`].
    Settings,
    /// Version, features, and security notes; opened from Settings.
    About,
}

/// A sidebar entry under a connected host. Related pages share one entry and
/// appear as tabs inside it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Summary,
    Terminal,
    Editor,
    Docker,
    Applications,
    System,
    Network,
    Security,
}

impl Section {
    /// Sidebar order: the everyday workspace, what runs on the server, then
    /// looking after it.
    pub const ALL: [Self; 8] = [
        Self::Summary, Self::Terminal, Self::Editor, Self::Docker,
        Self::Applications, Self::System, Self::Network, Self::Security,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Terminal => "Terminal",
            Self::Editor => "File Editor",
            Self::Docker => "Docker",
            Self::Applications => "Applications",
            Self::System => "System",
            Self::Network => "Network",
            Self::Security => "Security",
        }
    }

    /// The pages shown as tabs; the first one opens by default.
    pub fn pages(self) -> &'static [Page] {
        match self {
            Self::Summary => &[Page::Summary],
            Self::Terminal => &[Page::Terminal],
            Self::Editor => &[Page::Editor],
            Self::Docker => &[Page::Docker],
            Self::Applications => &[Page::Tools, Page::Caddy],
            Self::System => &[Page::Services, Page::Processes, Page::Schedules, Page::Logs],
            Self::Network => &[Page::Ports, Page::Firewall],
            Self::Security => &[Page::Security],
        }
    }
}

impl Page {
    /// The sidebar entry this page is shown under, if it belongs to a host.
    pub fn section(self) -> Option<Section> {
        Some(match self {
            Self::Summary => Section::Summary,
            Self::Terminal => Section::Terminal,
            Self::Editor => Section::Editor,
            // Databases are browsed from the Docker page.
            Self::Docker | Self::DbBrowser | Self::Stalwart => Section::Docker,
            Self::Tools | Self::Caddy => Section::Applications,
            Self::Services | Self::Processes | Self::Schedules | Self::Logs => Section::System,
            Self::Ports | Self::Firewall => Section::Network,
            Self::Security => Section::Security,
            Self::Snippets | Self::Hosts | Self::Settings | Self::About => return None,
        })
    }

    /// Page names are short, mostly-technical labels (Summary, Firewall,
    /// Terminal...) that read the same in both languages, so they stay plain
    /// literals here rather than duplicated in the i18n catalog. Settings is
    /// the one exception, since it has a natural Indonesian equivalent.
    pub fn title(self, lang: crate::i18n::Language) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Firewall => "Firewall",
            Self::Caddy => "Caddy",
            Self::Terminal => "Terminal",
            Self::Editor => "File Editor",
            Self::Docker => "Docker",
            Self::DbBrowser => "Database Browser",
            Self::Stalwart => "Stalwart Setup",
            Self::Tools => "Applications",
            Self::Services => "Services",
            Self::Processes => "Processes",
            Self::Ports => "Ports",
            Self::Logs => "Logs",
            Self::Schedules => "Schedules",
            Self::Security => "Security",
            Self::Snippets => "Snippets",
            Self::Hosts => "Hosts",
            Self::Settings => crate::i18n::strings(lang).settings_title,
            Self::About => crate::i18n::strings(lang).settings_about_heading,
        }
    }

    pub fn subtitle(self, lang: crate::i18n::Language) -> &'static str {
        match self {
            Self::Summary => if lang == crate::i18n::Language::English { "Every piece of server information in one place." } else { "Semua informasi server dalam satu tempat." },
            Self::Firewall => if lang == crate::i18n::Language::English { "Check UFW/firewalld status and manage access rules." } else { "Periksa status UFW/firewalld dan kelola aturan akses." },
            Self::Caddy => if lang == crate::i18n::Language::English { "Manage /etc/caddy/sites/*.caddy with Form & Raw Editor, caddy validate, auto-rollback, and graceful reload." } else { "Kelola /etc/caddy/sites/*.caddy dengan Form & Raw Editor, caddy validate, auto-rollback, dan reload graceful." },
            Self::Terminal => if lang == crate::i18n::Language::English { "Command-line workspace for the active host." } else { "Ruang kerja command line untuk host aktif." },
            Self::Editor => if lang == crate::i18n::Language::English { "Browse folders, open files, and edit text on the SSH server." } else { "Jelajahi folder, buka file, dan edit teks pada server SSH." },
            Self::Docker => if lang == crate::i18n::Language::English { "Containers and Compose projects on the server: logs, restart, rebuild, exec, and backups." } else { "Container dan project Compose di server: log, restart, rebuild, exec, dan backup." },
            Self::DbBrowser => if lang == crate::i18n::Language::English { "Browse a database container's databases, tables, and rows, and run SQL." } else { "Jelajahi database, tabel, dan baris di container database, serta jalankan SQL." },
            Self::Stalwart => if lang == crate::i18n::Language::English { "Set up the Stalwart mail server container step by step, through to a working HTTPS WebUI." } else { "Setup container mail server Stalwart langkah demi langkah sampai WebUI HTTPS berjalan." },
            Self::Tools => if lang == crate::i18n::Language::English { "Install, check, and uninstall applications on the SSH server." } else { "Install, periksa, dan uninstall aplikasi pada server SSH." },
            Self::Services => if lang == crate::i18n::Language::English { "Start, stop, restart, and enable systemd services." } else { "Start, stop, restart, dan enable layanan systemd." },
            Self::Processes => if lang == crate::i18n::Language::English { "See what is using CPU and memory, and end a process." } else { "Lihat pemakai CPU dan RAM, serta hentikan proses." },
            Self::Ports => if lang == crate::i18n::Language::English { "Listening ports, their owners, and SSH tunnels to this computer." } else { "Port yang listening, pemiliknya, dan tunnel SSH ke komputer ini." },
            Self::Logs => if lang == crate::i18n::Language::English { "Read the system journal and files under /var/log." } else { "Baca journal sistem dan file di /var/log." },
            Self::Schedules => if lang == crate::i18n::Language::English { "Cron jobs and systemd timers on the server." } else { "Cron job dan systemd timer di server." },
            Self::Security => if lang == crate::i18n::Language::English { "SSH settings, firewall, keys, accounts, and sign-in history." } else { "Pengaturan SSH, firewall, key, akun, dan riwayat login." },
            Self::Snippets => if lang == crate::i18n::Language::English { "Commands you use often, ready to run on the active host." } else { "Perintah yang sering dipakai, siap dijalankan di host aktif." },
            Self::Hosts => if lang == crate::i18n::Language::English { "One workspace for all of your servers." } else { "Satu ruang kerja untuk seluruh server Anda." },
            Self::Settings => if lang == crate::i18n::Language::English { "Theme, language, and app information." } else { "Tema, bahasa, dan informasi aplikasi." },
            Self::About => if lang == crate::i18n::Language::English { "Awan Host Manager: version, features, and security." } else { "Awan Host Manager: versi, fitur, dan keamanan." },
        }
    }
}

#[derive(Clone)]
pub struct Host {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    pub key_auth: bool,
    pub saved: bool,
}

pub struct HostForm {
    pub name: String,
    pub address: String,
    pub port: String,
    pub user: String,
    pub key_auth: bool,
}

impl Default for HostForm {
    fn default() -> Self {
        Self {
            name: String::new(), address: String::new(), port: "22".into(),
            user: "ubuntu".into(), key_auth: false,
        }
    }
}

impl HostForm {
    pub fn host(&self) -> Result<Host, String> {
        use crate::i18n::tr;
        if self.name.trim().is_empty() || self.address.trim().is_empty() || self.user.trim().is_empty() {
            return Err(tr(
                "Name, server address, and username are required.",
                "Nama, alamat server, dan username wajib diisi.",
            ).into());
        }
        if self.address.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, ',' | '|' | '/' | '\\')) {
            return Err(tr(
                "Server address must be an IP or hostname without spaces or separator characters.",
                "Alamat server harus berupa IP atau hostname tanpa spasi dan karakter pemisah.",
            ).into());
        }
        let port = self.port.trim().parse::<u16>()
            .ok().filter(|port| *port > 0)
            .ok_or_else(|| tr(
                "Port must be a number between 1 and 65535.",
                "Port harus berupa angka 1 sampai 65535.",
            ).to_owned())?;
        let address = crate::host_store::address_key(&self.address);
        if address.is_empty() || address.len() > 253 {
            return Err(tr(
                "IP address or hostname is invalid or too long.",
                "Alamat IP atau hostname tidak valid / terlalu panjang.",
            ).into());
        }
        Ok(Host {
            name: self.name.trim().to_owned(), address,
            user: self.user.trim().to_owned(), port, key_auth: self.key_auth, saved: false,
        })
    }
}

