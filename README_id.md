# Awan Host Manager

[English](README.md) | **Bahasa Indonesia**

Aplikasi desktop **Rust native** untuk menghubungkan dan mengelola server Linux lewat SSH: terminal interaktif, file manager dan editor remote, Docker, database di container, firewall, serta instalasi aplikasi - semuanya dari satu jendela, tanpa Electron, WebView, atau browser.

> **🤖 Dibangun 100% dengan bantuan AI.**
> Seluruh kode aplikasi ini - arsitektur, UI, koneksi SSH, skrip server, hingga dokumentasi ini - ditulis oleh AI coding assistant. Pemilik proyek berperan menentukan arah dan fitur, meninjau hasil, serta menjalankan build dan pengujian sendiri. Kode belum diaudit secara independen; tinjau dan uji terlebih dahulu sebelum dipakai pada server produksi.

## Fitur

### Hosts dan Koneksi

- Tambah host dengan nama, IP/hostname, port SSH, username, dan autentikasi **password** atau **private key** (dengan passphrase).
- **Verifikasi host key**: host baru menampilkan fingerprint SHA-256 untuk dicocokkan; host key yang berubah ditolak.
- **Login tersimpan** di Windows Credential Manager atau keyring Linux (GNOME Keyring/KWallet via Secret Service), bukan file plaintext, satu profil per alamat IP. Login yang gagal tidak menimpa login lama.
- Beberapa host dapat terhubung bersamaan; sidebar menampilkan setiap host aktif beserta halamannya.
- **Impor dari SSH config**: menambahkan host yang ada di `~/.ssh/config` (alias, alamat, port, user, path key).

### Summary

Identitas server (hostname, OS, kernel, uptime), pemakaian CPU, RAM, dan disk, serta tombol **Update System**, **Reboot**, dan **Shutdown** dengan konfirmasi. **Analisis pemakaian disk** menelusuri folder dan file terbesar pada disk yang terpasang.

### Terminal

- Terminal interaktif penuh (emulator `alacritty_terminal`): warna ANSI, keyboard, resize PTY, vim, htop, dan aplikasi layar penuh lainnya.
- Panel terminal di bagian bawah setiap halaman: tinggi dapat ditarik, bisa dibuka layar penuh, dan menu klik kanan Salin/Tempel.

### File Editor

- **Explorer** bertingkat untuk folder remote; klik area kosong untuk kembali menargetkan folder Home.
- Buat file/folder, **import** file atau folder dari komputer (maks. 25 MiB per file), salin, tempel, ganti nama, **pindahkan** (pemilih folder tujuan), hapus, dan **chmod** (grid Pemilik/Grup/Lainnya × Baca/Tulis/Eksekusi, preset, rekursif).
- Editor teks dengan syntax highlighting, status tersimpan/belum, dan pemeriksaan konflik sebelum menyimpan.
- Buka sampai 12 file sekaligus dalam **tab**, masing-masing menyimpan draft dan riwayat undo sendiri. Pintasan: Ctrl+S simpan, Ctrl+W tutup tab, Ctrl+Tab tab berikutnya.
- **Karakter tab dipertahankan**: ditampilkan sebagai 4 spasi dan disimpan kembali sebagai tab, sehingga Makefile dan kode berindentasi tab tetap utuh.
- **Preview Markdown** untuk file `.md`.
- **Git**: clone repository, panduan login Git via SSH (GitHub/GitLab) yang menampilkan username, serta Status/Pull/Push pada folder repository.
- Buka folder di terminal, dan jalankan `docker compose up -d --build` langsung dari file compose.
- **Unduh** file, atau folder sebagai `.tar.gz`, ke komputer lewat klik kanan di Explorer.

### Docker

- Daftar container dikelompokkan per **project Compose**, dengan status, image, dan port.
- **Pemakaian CPU dan RAM** per container, total keseluruhan, serta urutan berdasarkan CPU atau RAM tertinggi untuk melihat container yang paling berat.
- Aksi: lihat **log** (follow), **restart**, **stop/start**, **hapus container** yang berhenti (dengan konfirmasi), **exec** perintah, **reload** konfigurasi Caddy/Nginx, **rebuild** per service atau satu project, **down**, dan **buat network** (mis. `edge`). Aksi yang mengganggu layanan selalu meminta konfirmasi.
- **Backup database** (MariaDB/MySQL/PostgreSQL) langsung **diunduh ke komputer Anda** - tidak ada file yang ditinggalkan di server. Password diambil dari variabel environment container itu sendiri.
- Bantuan satu klik bila akun SSH belum masuk grup `docker`.

### Database Browser

Dibuka dari tombol tabel pada container database di halaman Docker.

- Kiri: pohon **database → tabel** dengan perkiraan jumlah baris.
- Tab **Data**: tabel data (virtualized, kolom bisa diubah lebarnya, Shift + scroll untuk geser ke samping) dengan pagination 100 baris dan pengurutan kolom.
- Tab **Structure**: kolom, index, dan foreign key tabel yang dipilih.
- Tab **SQL**: editor query dengan template. SELECT, SHOW, dan EXPLAIN dijalankan dalam sesi read-only.
- **Default hanya baca.** Pindah ke **Mode edit** untuk memunculkan form:
  - membuat dan menghapus database, tabel, dan view; mengganti nama dan truncate tabel;
  - menambah, mengubah, dan menghapus kolom, index, primary key, dan foreign key;
  - menambah, mengubah, menduplikat, dan menghapus baris (ubah dan hapus butuh primary key atau unique index).
- Setiap form menampilkan SQL sebelum dijalankan. Penghapusan meminta konfirmasi, dan menghapus database atau tabel meminta Anda mengetik namanya.

### Firewall

Status UFW/firewalld serta tambah/hapus aturan port dengan konfirmasi dan peringatan bila perubahan dapat memutus akses SSH.

### Services, Processes, dan Ports

- **Services**: unit systemd dengan pencarian dan filter; start, stop, restart, enable/disable saat boot, dan buka log service.
- **Processes**: CPU dan RAM per proses, bisa diurutkan dan dicari; hentikan atau paksa matikan.
- **Ports**: port TCP/UDP yang listening beserta alamat bind dan proses pemiliknya, serta **tunnel SSH** yang membawa port server ke `127.0.0.1` di komputer Anda.

### Logs, Schedules, dan Security

- **Logs**: journal sistem (semua, error, login, kernel, satu service) dan file di `/var/log`, dengan penyaring baris.
- **Schedules**: tambah, jeda, dan hapus cron job akun; lihat cron root/sistem dan systemd timer.
- **Security**: daftar periksa (pengaturan login SSH, firewall, Fail2ban, update otomatis, reboot tertunda, akun root tambahan, login gagal), SSH key yang terdaftar, akun yang bisa login, dan riwayat login.

### Snippets

Perintah yang sering dipakai, disimpan di komputer Anda (teks biasa, jangan berisi rahasia) dan dijalankan di terminal host aktif.

### Applications

Katalog instalasi (Nginx, Docker Engine, Docker Compose, Git, Node.js, Redis, PostgreSQL) dan daftar seluruh paket terpasang yang dapat dicari, dengan install/uninstall melalui APT atau DNF beserta log proses.

### MCP Server

`awan-host-manager --mcp` menjalankan server [Model Context Protocol](https://modelcontextprotocol.io) lewat stdio, sehingga asisten AI dapat bekerja dengan host yang sudah Anda simpan. Tambahkan ke klien MCP Anda:

```json
{
  "mcpServers": {
    "awan-host-manager": { "command": "C:\\path\\to\\awan-host-manager.exe", "args": ["--mcp"] }
  }
}
```

Server ini masuk memakai login yang disimpan aplikasi dan hanya terhubung ke host yang key-nya sudah Anda percayai di sana. Password dan private key yang tersimpan tidak pernah dikirim ke klien, tetapi tool perintah dan file bisa menjangkau apa pun yang bisa dijangkau akun SSH, jadi sambungkan hanya asisten yang Anda percayai untuk itu. Di komputer Anda, `download_file` dan `db_backup` membuat file baru dan `upload_file` mengirim file lokal ke server.

| Area | Tool |
| ---- | ---- |
| Host dan server | `list_hosts`, `get_server_summary`, `usage_history`, `disk_usage`, `exec_ssh_command`, `system_maintenance` |
| File | `list_remote_dir`, `read_remote_file`, `write_remote_file`, `manage_remote_fs`, `download_file`, `upload_file` |
| Service dan proses | `list_services`, `service_action`, `list_processes`, `kill_process` |
| Log, jadwal, keamanan | `read_logs`, `list_schedules`, `manage_cron`, `security_audit`, `manage_ssh_key` |
| Jaringan | `get_firewall_ports`, `open_tunnel`, `list_tunnels`, `close_tunnel` |
| Docker | `docker_list`, `docker_action`, `docker_resources`, `docker_stats` |
| Database | `db_browse`, `db_query`, `db_execute`, `db_backup` |
| Aplikasi dan Git | `list_packages`, `caddy_list`, `caddy_read`, `caddy_save`, `caddy_delete`, `git_ssh`, `list_snippets` |

Tool yang hanya membaca ditandai read-only, sehingga klien Anda bisa mengizinkannya tanpa ikut mengizinkan perubahan. `db_query` hanya menjalankan satu statement baca dalam sesi read-only; semua yang mengubah data lewat `db_execute`. Periksa apa yang akan dijalankan asisten sebelum menyetujui perubahan.

Menambah atau menghapus host tersimpan dan setup mail Stalwart hanya ada di aplikasi.

### Pengaturan

Tema terang/gelap, bahasa tampilan (**Indonesia / English**) dengan ikon bendera, serta tautan ke **Awan Apps** dan **Contribute**.

## Prinsip yang Dipegang

- **Data nyata saja**: semua halaman membaca dari server yang terhubung; tidak ada host demo atau data contoh. Informasi yang tidak bisa diambil ditampilkan sebagai tidak tersedia beserta penyebabnya.
- **Tidak ada kredensial plaintext**: login SSH di Credential Manager / keyring OS; password database tidak pernah diketik, ditampilkan, atau disimpan oleh aplikasi.
- **Konfirmasi untuk tindakan berisiko**: reboot, shutdown, stop/restart/rebuild/down container, hapus container, perubahan firewall, penghapusan file, dan query yang mengubah database.
- **Ringan dan responsif**: semua operasi jaringan berjalan di background dengan channel SSH terpisah per jenis pekerjaan, buffer dan output dibatasi, daftar besar hanya merender baris yang terlihat, dan polling berhenti saat halaman tidak aktif atau host terputus.

## Kebutuhan

**Komputer lokal**

- Rust **1.89+** (edition 2024) dan toolchain native platform. Di Windows dengan MSVC: Microsoft C++ Build Tools dan Windows SDK.
- Di Ubuntu/Linux: driver Vulkan dan library X11/Wayland (lihat [Ubuntu / Linux](#ubuntu--linux)).
- Login tersimpan tersedia di **Windows** (Credential Manager) dan **Linux** (keyring desktop via Secret Service). Tanpa keyring yang berjalan, atau di macOS, login manual tetap bisa dipakai.

**Server**

- Linux dengan SSH.
- **Python 3** untuk Summary, Firewall, halaman pengelolaan server, dan operasi file/folder.
- **systemd** untuk halaman Services dan Logs (file log di `/var/log` tetap bisa dibaca tanpa systemd).
- **Docker** (dan Docker Compose) untuk halaman Docker; `mariadb`/`mysql` atau `psql` di dalam container database untuk Database Browser dan backup.
- APT atau DNF untuk halaman Applications. Tindakan yang membutuhkan root memakai `sudo`.

Aplikasi tidak pernah memasang tool di server secara otomatis; instalasi hanya terjadi bila diminta dari halaman Applications.

## Menjalankan

```powershell
cargo run            # build debug lalu buka aplikasi
cargo run --release  # versi teroptimasi
```

Pemakaian pertama mengunduh dependency dan melakukan build, jadi butuh waktu lebih lama.

### Ubuntu / Linux

Build langsung di Ubuntu (atau WSL2 dengan WSLg); cross-compile dari Windows tidak didukung.

```bash
sudo apt install build-essential pkg-config clang cmake \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev \
  libvulkan1 mesa-vulkan-drivers
cargo run --release
```

Login tersimpan memerlukan keyring desktop yang berjalan (`gnome-keyring` atau KWallet); jika keyring terkunci, sistem akan meminta Anda membukanya.

Paket `.deb` (berisi binary, entri menu aplikasi, dan ikon):

```bash
cargo install cargo-deb
cargo deb                                   # hasil: target/debian/awan-host-manager_<versi>_amd64.deb
sudo apt install ./target/debian/awan-host-manager_*.deb
```

## Teknologi

| Bagian                        | Library                                                                            |
| ----------------------------- | ---------------------------------------------------------------------------------- |
| UI native                     | [gpui-kit](https://crates.io/crates/gpui-kit) (gpui + gpui-component, ikon Lucide) |
| SSH                           | [russh](https://crates.io/crates/russh)                                            |
| Runtime async                 | [Tokio](https://tokio.rs)                                                          |
| Emulator terminal             | [alacritty_terminal](https://crates.io/crates/alacritty_terminal)                  |
| Pembersihan rahasia di memori | [zeroize](https://crates.io/crates/zeroize)                                        |

## Struktur Kode

| File                                      | Isi                                                                                              |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `src/main.rs`                             | Entry point dan pembukaan jendela.                                                               |
| `src/app.rs`                              | Seluruh UI: sidebar, halaman, dialog, dan alur antar fitur.                                      |
| `src/model.rs`                            | Daftar halaman dan model host.                                                                   |
| `src/i18n.rs`                             | Teks UI bahasa Indonesia dan Inggris.                                                            |
| `src/ssh.rs`                              | Sesi SSH, verifikasi host key, PTY, dan channel background per jenis pekerjaan.                  |
| `src/terminal.rs`                         | Status sesi per host dan antrean permintaan ke SSH.                                              |
| `src/terminal_widget.rs`                  | Widget terminal (render grid, keyboard, salin/tempel).                                           |
| `src/host_store.rs`                       | Normalisasi alamat dan penyimpanan login di Windows Credential Manager / Secret Service (Linux). |
| `src/live.rs`, `src/live_remote.py`       | Pembacaan Summary/Firewall dan tindakan server (firewall, reboot/shutdown).                      |
| `src/system.rs`, `src/system_remote.py`   | Services, proses, port, log, jadwal, keamanan, dan pemakaian disk: pembacaan serta tindakan.     |
| `src/app/`                                | UI halaman pengelolaan server, snippets, unduhan, dan impor host.                                 |
| `src/snippets.rs`, `src/ssh_config.rs`    | Perintah tersimpan, dan pembacaan host dari konfigurasi klien OpenSSH.                            |
| `src/mcp.rs`, `src/mcp/`                  | Server MCP (`--mcp`): JSON-RPC lewat stdio beserta tool-nya.                                     |
| `src/remote_file.rs`                      | Baca/simpan file remote dengan pemeriksaan revisi dan penulisan atomik.                          |
| `src/tab_text.rs`                         | Menampilkan tab sebagai spasi di File Editor dan mengembalikannya saat disimpan.                 |
| `src/remote_directory.rs`, `.py`          | Daftar isi folder remote.                                                                        |
| `src/remote_fs.rs`                        | Operasi file manager: buat, hapus, ganti nama, salin, unggah, chmod.                             |
| `src/git_auth.rs`                         | Panduan login Git via SSH.                                                                       |
| `src/packages.rs`, `src/system_update.rs` | Inventaris paket, install/uninstall, update sistem, git clone.                                   |
| `src/docker.rs`                           | Daftar container, statistik CPU/RAM, dan aksi Docker.                                            |
| `src/docker_access.rs`                    | Pemeriksaan akses Docker (grup `docker`).                                                        |
| `src/docker_db.rs`                        | Query database di container untuk Database Browser.                                              |
| `src/db_sql.rs`                           | Penyusun SQL untuk form Database Browser (DDL dan perubahan baris).                              |
| `build.rs`                                | Stack thread utama 8 MB, ikon, dan info versi di Windows.                                        |
| `packaging/linux/`                        | Entri `.desktop` untuk paket `.deb`.                                                             |

## Status

Proyek masih dalam pengembangan aktif. Fitur ditulis oleh AI dan diuji secara manual oleh pemilik proyek; belum ada test otomatis. Gunakan server uji terlebih dahulu untuk tindakan yang mengubah sistem (firewall, paket, Docker, query DDL/DML).

