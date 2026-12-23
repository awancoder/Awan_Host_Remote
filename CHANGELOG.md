# Changelog

Notes for versions before 0.1.4 are on the [releases page](https://github.com/awancoder/Awan_Host_Remote/releases).

## [0.1.6] - 2026-12-23

### Added
- The MCP server now covers the app's features: services, processes, logs, cron and timers, security checks and SSH keys, disk usage and usage history, installed packages, the Database Browser (browse, query, change, back up), Docker images, volumes, stats, Compose and build cache, file upload and download, Git SSH setup, SSH tunnels, and saved snippets.
- Read-only MCP tools are marked as such. `db_query` only reads; `db_execute` is the separate tool for changes.

### Changed
- `system_maintenance` can also set up Fail2ban and automatic updates, switch the firewall on or off, delete a UFW rule, and clone a Git repository.
- `docker_action` can also create and remove volumes, create networks, prune the build cache, and bring Compose projects up or down.

### Known issues
- The new MCP tools are type-checked but have not yet been run against a live server.
- On PostgreSQL, `db_query` blocks data changes, but administrative functions such as `pg_terminate_backend` can still be called from a `SELECT` when the database account is a superuser.

Restart your MCP client after updating, so it picks up the new tools.

## [0.1.5] - 2026-12-23

### Fixed
- The File Editor no longer turns tabs into spaces when saving. Tabs are still shown as 4 spaces, lines you do not touch are written exactly as they were, and in tab-indented files (including Makefiles) new and edited lines are indented with tabs.
- The File Editor's Copy button keeps the tabs.

### Known issues
- Tabs in the middle of a line are kept for the parts you do not change. A line that is new or completely rewritten (such as a row added to a tab-separated file) gets spaces there.
- Because tabs are shown as spaces, you cannot deliberately replace a tab with spaces in the File Editor.
- Text you select and copy inside the editor has spaces; the Copy button copies the whole file with its tabs.
- On Windows, tabs you paste into the File Editor are drawn with no width until you reopen the file, although they are saved correctly. The Caddy raw editor draws all tabs this way.

## [0.1.4] - 2026-12-23

### Added

**Server management pages**
- **Services**: list systemd units; start, stop, restart, enable or disable at boot, and jump to a unit's log.
- **Processes**: CPU and RAM per process; end or force kill.
- **Ports**: listening TCP/UDP ports with their owners, plus SSH tunnels from any server port to `127.0.0.1` on your computer.
- **Logs**: the system journal and files under `/var/log`, with a line filter.
- **Schedules**: add, pause, and delete cron jobs; view system cron and systemd timers.
- **Security**: checklist, authorized SSH keys, accounts that can sign in, sign-in history, and setup of Fail2ban and automatic updates.
- **Disk usage analysis** from Summary: drill into the largest folders and files of a mounted disk.

**Database Browser**
- **Edit mode** with forms to create and drop databases, tables, and views; rename and truncate tables; change columns, indexes, primary keys, and foreign keys; and insert, edit, duplicate, and delete rows. The browser stays read-only until you switch it on, every form shows its SQL first, and deleting anything asks for confirmation.
- **Structure** tab with the columns, indexes, and foreign keys of a table.

**Files, hosts, and Docker**
- **Editor tabs**: up to 12 open files, each with its own draft and undo history (Ctrl+S, Ctrl+W, Ctrl+Tab).
- **Download** a file, or a folder as `.tar.gz`, to your computer.
- **Import from SSH config** (`~/.ssh/config`).
- **Snippets**: save commands you use often and run them in the active host's terminal.
- **Clear Docker build cache** from the Images tab.

### Changed

- The sidebar is grouped into sections with tabs, and can be dragged wider. The width is remembered.
- Redesigned Summary, File Editor, Docker (containers, images, volumes), Database Browser, Applications and installed packages, Firewall, and host cards.
- New hosts use password sign-in by default.
- The sidebar brand shows the app icon.

### Fixed

- Servers that identify you by username alone (token gateways) now connect, in both the desktop app and the MCP server.
- A saved login without a password now shows as saved right away, and a failed save is reported.
- The add and edit host dialogs stay open, with what you typed, when validation fails.
- Summary no longer shows a number instead of the processor name on x86 servers.
- UFW and firewalld are found even when they are outside the account's `PATH`. When the firewall cannot be read, the page explains why and lets you check again.
- The Database Browser no longer keeps another host's rows on screen when two containers share a name.
- Colored card headers follow the rounded corners.

### Known issues

- The File Editor shows tabs as spaces and writes spaces when saving, which breaks Makefiles. The status bar warns you when a file contains tabs.
- The Services and Logs pages need systemd. Files under `/var/log` can be read without it.
