//! Fixed maintenance commands; no user-supplied text is interpolated into them.
use crate::i18n::{Language, current};

pub fn command() -> String {
    let id = current() == Language::Indonesian;
    let script = if id {
        r#"exec </dev/null
set -e
as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo -- "$@"; fi
}
if command -v apt-get >/dev/null 2>&1; then
    printf '\n[Awan] Memperbarui metadata APT...\n'
    as_root apt-get -o APT::Update::Error-Mode=any update
    printf '\n[Awan] Memperbarui paket terpasang...\n'
    as_root env DEBIAN_FRONTEND=noninteractive apt-get -y \
        -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade
elif command -v dnf >/dev/null 2>&1; then
    printf '\n[Awan] Memperbarui paket menggunakan DNF...\n'
    as_root dnf upgrade --refresh -y
else
    printf '\n[Awan] Sistem belum didukung. Diperlukan APT atau DNF.\n' >&2
    exit 2
fi
printf '\n[Awan] Perintah update selesai. Tidak ada reboot otomatis.\n'
if [ -f /var/run/reboot-required ]; then
    printf '[Awan] Server melaporkan bahwa reboot diperlukan.\n'
fi
"#
    } else {
        r#"exec </dev/null
set -e
as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo -- "$@"; fi
}
if command -v apt-get >/dev/null 2>&1; then
    printf '\n[Awan] Updating APT metadata...\n'
    as_root apt-get -o APT::Update::Error-Mode=any update
    printf '\n[Awan] Upgrading installed packages...\n'
    as_root env DEBIAN_FRONTEND=noninteractive apt-get -y \
        -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold upgrade
elif command -v dnf >/dev/null 2>&1; then
    printf '\n[Awan] Upgrading packages via DNF...\n'
    as_root dnf upgrade --refresh -y
else
    printf '\n[Awan] Unsupported system. APT or DNF is required.\n' >&2
    exit 2
fi
printf '\n[Awan] Update finished. No automatic reboot was performed.\n'
if [ -f /var/run/reboot-required ]; then
    printf '[Awan] The server reports that a reboot is required.\n'
fi
"#
    };
    format!("/bin/sh -c '{}'", script.replace('\'', "'\"'\"'"))
}

pub fn os_upgrade_command() -> String {
    let id = current() == Language::Indonesian;
    let msg_unsupported = if id {
        "[Awan] Perintah do-release-upgrade tidak ditemukan. Upgrade rilis OS otomatis saat ini hanya mendukung Ubuntu."
    } else {
        "[Awan] do-release-upgrade was not found. Automatic OS release upgrades currently support Ubuntu only."
    };
    let msg_prep = if id {
        "[Awan] Memastikan paket saat ini mutakhir sebelum Upgrade OS..."
    } else {
        "[Awan] Ensuring current packages are up to date before OS upgrade..."
    };
    let msg_start = if id {
        "[Awan] Memulai Upgrade OS (do-release-upgrade non-interactive)..."
    } else {
        "[Awan] Starting OS upgrade (non-interactive do-release-upgrade)..."
    };
    let msg_done = if id {
        "[Awan] Upgrade OS selesai. Periksa status layanan dan lakukan reboot jika diminta."
    } else {
        "[Awan] OS upgrade finished. Check service status and reboot if required."
    };
    let script = format!(r#"exec </dev/null
set -e
as_root() {{
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo -- "$@"; fi
}}
if ! command -v do-release-upgrade >/dev/null 2>&1; then
    printf '\n{msg_unsupported}\n' >&2
    exit 2
fi
printf '\n{msg_prep}\n'
as_root apt-get -o APT::Update::Error-Mode=any update
as_root env DEBIAN_FRONTEND=noninteractive apt-get -y \
    -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold dist-upgrade
printf '\n{msg_start}\n'
as_root env \
    DEBIAN_FRONTEND=noninteractive \
    APT_LISTCHANGES_FRONTEND=none \
    NEEDRESTART_MODE=a \
    DPKG_FORCE=confdef,confold \
    RELEASE_UPGRADER_NO_SCREEN=1 \
    do-release-upgrade -f DistUpgradeViewNonInteractive
printf '\n{msg_done}\n'
"#);
    format!("/bin/sh -c '{}'", script.replace('\'', "'\"'\"'"))
}

pub fn fix_packages_command() -> String {
    let id = current() == Language::Indonesian;
    let m_meta = if id { "[Awan] Memperbarui metadata APT..." } else { "[Awan] Updating APT metadata..." };
    let m_pend = if id { "[Awan] Menyelesaikan konfigurasi paket tertunda..." } else { "[Awan] Configuring pending packages..." };
    let m_init = if id { "[Awan] Meng-upgrade paket initramfs-tools ke versi rilis terbaru..." } else { "[Awan] Upgrading initramfs-tools packages to the latest release..." };
    let m_hook_off = if id { "[Awan] Menonaktifkan sementara hook dhcpcd yang memblokir dpkg selama upgrade..." } else { "[Awan] Temporarily disabling dhcpcd hook blocking dpkg during upgrade..." };
    let m_fix = if id { "[Awan] Memperbaiki dependensi paket rusak (apt-get -f install)..." } else { "[Awan] Fixing broken package dependencies (apt-get -f install)..." };
    let m_dist = if id { "[Awan] Menyelesaikan sinkronisasi paket (apt-get dist-upgrade)..." } else { "[Awan] Completing package sync (apt-get dist-upgrade)..." };
    let m_hook_perm = if id { "[Awan] Hook dhcpcd masih tidak kompatibel pada boot disk lokal; menonaktifkan eksekusi hook dhcpcd dan membuat ulang initramfs..." } else { "[Awan] dhcpcd hook remains incompatible on local-disk boot; keeping it disabled and regenerating initramfs..." };
    let m_dnf = if id { "[Awan] Memeriksa dan menyinkronkan paket DNF..." } else { "[Awan] Checking and syncing DNF packages..." };
    let m_unsup = if id { "[Awan] Sistem belum didukung. Diperlukan APT/dpkg atau DNF." } else { "[Awan] Unsupported system. APT/dpkg or DNF is required." };
    let m_done = if id { "[Awan] Perbaikan paket selesai." } else { "[Awan] Package repair completed." };

    let script = format!(r#"exec </dev/null
set -e
as_root() {{
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo -- "$@"; fi
}}
if command -v apt-get >/dev/null 2>&1 && command -v dpkg >/dev/null 2>&1; then
    printf '\n{m_meta}\n'
    as_root apt-get -o APT::Update::Error-Mode=any update
    printf '\n{m_pend}\n'
    as_root env DEBIAN_FRONTEND=noninteractive dpkg --force-confdef --force-confold --configure dhcpcd-base 2>/dev/null || true
    as_root env DEBIAN_FRONTEND=noninteractive dpkg --force-confdef --force-confold --configure -a || true

    initramfs_status=$(dpkg-query -W -f='${{Status}}' initramfs-tools 2>/dev/null || true)
    if [ "$initramfs_status" != "install ok installed" ]; then
        printf '\n{m_init}\n'
        as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y \
            -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold \
            initramfs-tools initramfs-tools-core initramfs-tools-bin dhcpcd-base || true
    fi

    dhcpcd_hook=/usr/share/initramfs-tools/hooks/dhcpcd
    hook_disabled=0
    initramfs_status=$(dpkg-query -W -f='${{Status}}' initramfs-tools 2>/dev/null || true)
    if [ "$initramfs_status" != "install ok installed" ] && [ -x "$dhcpcd_hook" ]; then
        if ! grep -qs '^BOOT=nfs' /etc/initramfs-tools/initramfs.conf; then
            printf '\n{m_hook_off}\n'
            as_root chmod -x "$dhcpcd_hook"
            hook_disabled=1
        fi
    fi

    printf '\n{m_fix}\n'
    as_root env DEBIAN_FRONTEND=noninteractive apt-get -f install -y \
        -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold
    printf '\n{m_dist}\n'
    as_root env DEBIAN_FRONTEND=noninteractive apt-get dist-upgrade -y \
        -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold
    as_root env DEBIAN_FRONTEND=noninteractive dpkg --force-confdef --force-confold --configure -a

    if [ "$hook_disabled" = 1 ] && [ -f "$dhcpcd_hook" ]; then
        as_root chmod +x "$dhcpcd_hook"
        if ! as_root update-initramfs -u; then
            printf '\n{m_hook_perm}\n'
            as_root chmod -x "$dhcpcd_hook"
            as_root update-initramfs -u
        fi
    fi
elif command -v dnf >/dev/null 2>&1; then
    printf '\n{m_dnf}\n'
    as_root dnf distro-sync -y
else
    printf '\n{m_unsup}\n' >&2
    exit 2
fi
printf '\n{m_done}\n'
"#);
    format!("/bin/sh -c '{}'", script.replace('\'', "'\"'\"'"))
}
