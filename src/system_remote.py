import base64
import collections
import glob
import grp
import hashlib
import pwd
import re
import shutil

CRON_OFF = '#awan-off '
LOG_SIZES = (100, 300, 1000)
LOG_BYTES = 600000
KEY_PATTERN = re.compile(r'(?:^|\s)((?:ssh|ecdsa|sk)-[A-Za-z0-9@._-]+)\s+([A-Za-z0-9+/=]{20,})')
SSHD_DEFAULTS = {
    'permitrootlogin': 'prohibit-password',
    'passwordauthentication': 'yes',
    'permitemptypasswords': 'no',
    'pubkeyauthentication': 'yes',
    'maxauthtries': '6',
    'port': '22',
}

def which(name):
    return shutil.which(name, path=SEARCH_PATH)

def quiet(args, seconds=10):
    """Completed process, or None when it could not run at all."""
    try:
        return subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, timeout=seconds)
    except (OSError, subprocess.TimeoutExpired):
        return None

def unit_is(verb, unit):
    systemctl = which('systemctl')
    result = quiet([systemctl, verb, '--quiet', unit]) if systemctl else None
    return result is not None and result.returncode == 0

def journal_complete():
    """Whether this account can read the whole system journal."""
    if have_root():
        return True
    for name in ('adm', 'systemd-journal', 'wheel'):
        try:
            if grp.getgrnam(name).gr_gid in os.getgroups():
                return True
        except KeyError:
            pass
    return False

def services(fields):
    systemctl = which('systemctl')
    if not systemctl:
        add('systemd_error', tr('This server does not use systemd.', 'Server ini tidak memakai systemd.'))
        return
    try:
        listed = run([systemctl, 'list-units', '--type=service', '--all', '--no-legend', '--no-pager', '--plain'])
        files = run([systemctl, 'list-unit-files', '--type=service', '--no-legend', '--no-pager'])
    except (OSError, ValueError) as error:
        add('systemd_error', str(error))
        return
    enabled = {}
    for line in files.splitlines():
        parts = line.split()
        if len(parts) >= 2:
            enabled[parts[0]] = parts[1]
    seen = set()
    found = []
    for line in listed.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 4 or not parts[0].endswith('.service') or parts[1] == 'not-found':
            continue
        unit, active, sub = parts[0], parts[2], parts[3]
        state = enabled.get(unit)
        if state is None and '@' in unit:
            state = enabled.get(unit.split('@')[0] + '@.service')
        seen.add(unit)
        found.append(['service', unit, active, sub, state or '', parts[4].strip() if len(parts) > 4 else ''])
    # Installed but never loaded units are missing from list-units.
    for unit, state in enabled.items():
        if unit not in seen and not unit.endswith('@.service') and state != 'alias':
            found.append(['service', unit, 'inactive', 'dead', state, ''])
    rows.extend(found[:1500])

def process_stats():
    result = {}
    for name in os.listdir('/proc'):
        if not name.isdigit():
            continue
        try:
            with open('/proc/' + name + '/stat', 'rb') as source:
                data = source.read().decode('utf-8', 'replace')
            opened, closed = data.index('('), data.rindex(')')
            values = data[closed + 2:].split()
            # comm, state, cpu ticks, start time, resident pages
            result[int(name)] = (data[opened + 1:closed], values[0], int(values[11]) + int(values[12]),
                                 int(values[19]), max(0, int(values[21])))
        except (OSError, ValueError, IndexError):
            continue
    return result

def processes(fields):
    ticks = os.sysconf('SC_CLK_TCK')
    page = os.sysconf('SC_PAGE_SIZE')
    first = process_stats()
    started = time.monotonic()
    time.sleep(0.8)
    second = process_stats()
    elapsed = max(0.1, time.monotonic() - started)
    with open('/proc/uptime') as source:
        uptime = float(source.read().split()[0])
    users = {}
    found = []
    for pid, (name, state, used, start, resident) in second.items():
        if pid == os.getpid():
            continue
        before = first.get(pid)
        # A reused PID has another start time; its delta would be meaningless.
        cpu = 100.0 * (used - before[2]) / ticks / elapsed if before and before[3] == start else 0.0
        found.append((max(0.0, cpu), resident * page, pid, state, max(0, int(uptime - start / ticks)), name))
    add('process_total', len(found))
    add('cores', os.cpu_count() or 1)
    try:
        with open('/proc/meminfo') as source:
            add('memory_total', int(source.readline().split()[1]) * 1024)
    except (OSError, ValueError, IndexError):
        pass
    busiest = sorted(found, key=lambda item: item[0], reverse=True)[:300]
    largest = sorted(found, key=lambda item: item[1], reverse=True)[:300]
    for cpu, memory, pid, state, age, name in sorted(set(busiest + largest), reverse=True):
        try:
            with open('/proc/' + str(pid) + '/cmdline', 'rb') as source:
                command = source.read(600).replace(b'\0', b' ').decode('utf-8', 'replace').strip()[:300]
            uid = os.stat('/proc/' + str(pid)).st_uid
        except OSError:
            continue
        # Idle kernel threads have no command line and only add noise.
        if not command and cpu == 0:
            continue
        if uid not in users:
            try:
                users[uid] = pwd.getpwuid(uid).pw_name
            except KeyError:
                users[uid] = str(uid)
        rows.append(['proc', str(pid), users[uid], str(round(cpu, 1)), str(memory), state, str(age), name, command])

def log_files():
    found = []
    base = '/var/log'
    for root, folders, names in os.walk(base):
        depth = root[len(base):].count(os.sep)
        folders[:] = sorted(name for name in folders if name != 'journal') if depth < 1 else []
        for name in names:
            if not (name.endswith('.log') or name in ('syslog', 'messages', 'secure', 'dmesg')):
                continue
            path = os.path.join(root, name)
            try:
                size = os.path.getsize(path)
            except OSError:
                continue
            if size:
                found.append((path, size))
    for path, size in sorted(found)[:120]:
        rows.append(['file', path, str(size)])

def logs(fields):
    source, target, count = fields[0], fields[1], int(fields[2])
    if count not in LOG_SIZES:
        raise ValueError(tr('Unsupported line count.', 'Jumlah baris tidak didukung.'))
    add('query', source + '|' + target + '|' + str(count))
    log_files()
    if source == 'file':
        if not target:
            return
        path = os.path.realpath(target)
        if not path.startswith('/var/log/'):
            raise ValueError(tr('Only files under /var/log can be read here.', 'Hanya file di bawah /var/log yang dapat dibaca di sini.'))
        output = run(privileged([which('tail') or 'tail', '-n', str(count), '--', path]))
    else:
        journalctl = which('journalctl')
        if not journalctl:
            add('log_error', tr('journalctl is not available; choose a log file instead.', 'journalctl tidak tersedia; pilih file log.'))
            return
        args = [journalctl, '--no-pager', '-q', '-n', str(count), '-o', 'short-iso']
        if source == 'errors':
            args += ['-p', 'err']
        elif source == 'auth':
            for name in ('sshd', 'sshd-session', 'sudo', 'su', 'systemd-logind'):
                args += ['-t', name]
        elif source == 'kernel':
            args += ['-k']
        elif source == 'unit':
            if not target:
                return
            args += ['-u', target]
        elif source != 'all':
            raise ValueError(tr('Unknown log source.', 'Sumber log tidak dikenal.'))
        if not journal_complete():
            add('limited', '1')
        output = run(privileged(args))
    kept, size = [], 0
    for line in reversed(output.splitlines()[-count:]):
        line = line[:2000]
        size += len(line.encode('utf-8', 'replace'))
        if size > LOG_BYTES:
            add('truncated', '1')
            break
        kept.append(line)
    for line in reversed(kept):
        rows.append(['line', line])

def crontab_rows(source, text):
    for line in text.splitlines()[:300]:
        stripped = line.strip()
        if not stripped:
            continue
        disabled = stripped.startswith(CRON_OFF)
        entry = stripped[len(CRON_OFF):] if disabled else stripped
        if entry.startswith('#') or re.match(r'^[A-Za-z_][A-Za-z0-9_]*\s*=', entry):
            continue
        rows.append(['cron', source, '0' if disabled else '1', line])

def schedules(fields):
    crontab = which('crontab')
    if not crontab:
        add('cron_error', tr('cron is not installed on the server.', 'cron belum terpasang di server.'))
    else:
        result = quiet([crontab, '-l'])
        if result is None:
            add('cron_error', tr('crontab did not answer.', 'crontab tidak merespons.'))
        elif result.returncode == 0:
            crontab_rows('user', result.stdout.decode('utf-8', 'replace'))
        elif b'no crontab' not in result.stderr:
            add('cron_error', result.stderr.decode('utf-8', 'replace').strip())
        if os.geteuid() != 0:
            if have_root():
                result = quiet(root_command([crontab, '-l', '-u', 'root']))
                if result is not None and result.returncode == 0:
                    crontab_rows('root', result.stdout.decode('utf-8', 'replace'))
            else:
                add('root_cron_hidden', '1')
    for path in ['/etc/crontab'] + sorted(glob.glob('/etc/cron.d/*')):
        try:
            with open(path, encoding='utf-8', errors='replace') as source:
                crontab_rows(path, source.read(65536))
        except OSError:
            pass
    systemctl = which('systemctl')
    if not systemctl:
        return
    try:
        listed = run([systemctl, 'list-units', '--type=timer', '--all', '--no-legend', '--no-pager', '--plain'])
        units = [line.split()[0] for line in listed.splitlines() if line.split() and line.split()[0].endswith('.timer')][:60]
        if not units:
            return
        shown = run([systemctl, 'show'] + units + ['--property=Id,Description,Unit,ActiveState,NextElapseUSecRealtime,LastTriggerUSec'])
    except (OSError, ValueError) as error:
        add('timer_error', str(error))
        return
    for block in shown.split('\n\n'):
        values = dict(line.split('=', 1) for line in block.splitlines() if '=' in line)
        if values.get('Id'):
            rows.append(['timer', values['Id'], values.get('Unit', ''), values.get('ActiveState', ''),
                         values.get('NextElapseUSecRealtime', ''), values.get('LastTriggerUSec', ''), values.get('Description', '')])

def sshd_file(path, found, depth):
    """First value wins, as in OpenSSH; a Match block ends the global part."""
    with open(path, encoding='utf-8', errors='replace') as source:
        for line in source:
            parts = line.split('#', 1)[0].replace('=', ' ').split()
            if len(parts) < 2:
                continue
            key = parts[0].lower()
            if key == 'match':
                return
            if key == 'include':
                for pattern in parts[1:]:
                    if not pattern.startswith('/'):
                        pattern = '/etc/ssh/' + pattern
                    for child in sorted(glob.glob(pattern)):
                        if depth < 3:
                            sshd_file(child, found, depth + 1)
            elif key in SSHD_DEFAULTS:
                found.setdefault(key, parts[1].lower())

def sshd_settings():
    found = {}
    source = 'files'
    binary = which('sshd')
    if binary and have_root():
        result = quiet(root_command([binary, '-T']))
        if result is not None and result.returncode == 0:
            for line in result.stdout.decode('utf-8', 'replace').splitlines():
                parts = line.split()
                if len(parts) >= 2 and parts[0] in SSHD_DEFAULTS:
                    found.setdefault(parts[0], parts[1].lower())
            source = 'effective'
    if source == 'files':
        try:
            sshd_file('/etc/ssh/sshd_config', found, 0)
        except OSError as error:
            add('sshd_error', str(error))
            return
    add('sshd_source', source)
    for key, default in SSHD_DEFAULTS.items():
        add('sshd_' + key, found.get(key, default))

def firewall_state():
    ufw, firewalld = which('ufw'), which('firewall-cmd')
    if ufw:
        result = quiet(root_command([ufw, 'status']))
        if result is not None and result.returncode == 0:
            active = result.stdout.startswith(b'Status: active')
        else:
            try:
                with open('/etc/ufw/ufw.conf') as source:
                    active = any(line.strip().lower() == 'enabled=yes' for line in source)
            except OSError:
                add('firewall', 'ufw:unknown')
                return
        add('firewall', 'ufw:active' if active else 'ufw:inactive')
    elif firewalld:
        add('firewall', 'firewalld:active' if unit_is('is-active', 'firewalld') else 'firewalld:inactive')
    else:
        add('firewall', 'none')

def intrusion_protection():
    client = which('fail2ban-client')
    if not client:
        add('fail2ban', 'missing')
        return
    active = unit_is('is-active', 'fail2ban')
    add('fail2ban', 'active' if active else 'inactive')
    if active and have_root():
        result = quiet(root_command([client, 'status', 'sshd']))
        if result is not None and result.returncode == 0:
            match = re.search(rb'Currently banned:\s*(\d+)', result.stdout)
            if match:
                add('banned', match.group(1).decode())

def automatic_updates():
    if which('apt-config'):
        dump = quiet([which('apt-config'), 'dump', 'APT::Periodic::Unattended-Upgrade'])
        status = quiet(['dpkg-query', '-W', '-f=${db:Status-Status}', 'unattended-upgrades'])
        enabled = (dump is not None and re.search(rb'"[1-9]', dump.stdout) is not None
                   and status is not None and status.stdout.strip() == b'installed')
        add('auto_updates', 'on' if enabled else 'off')
    elif which('dnf'):
        timers = ('dnf-automatic.timer', 'dnf-automatic-install.timer', 'dnf5-automatic.timer')
        add('auto_updates', 'on' if any(unit_is('is-enabled', unit) for unit in timers) else 'off')
    else:
        add('auto_updates', 'unknown')

def accounts():
    sudo_users, sudo_groups = set(), set()
    for name in ('sudo', 'wheel', 'admin'):
        try:
            group = grp.getgrnam(name)
            sudo_users.update(group.gr_mem)
            sudo_groups.add(group.gr_gid)
        except KeyError:
            pass
    count = 0
    for user in pwd.getpwall():
        if user.pw_uid == 0 and user.pw_name != 'root':
            rows.append(['extra_root', user.pw_name])
        if user.pw_uid != 0 and not 1000 <= user.pw_uid < 65534:
            continue
        if user.pw_shell.endswith(('nologin', 'false')) or count >= 100:
            continue
        count += 1
        admin = user.pw_uid == 0 or user.pw_name in sudo_users or user.pw_gid in sudo_groups
        rows.append(['account', user.pw_name, str(user.pw_uid), user.pw_shell, '1' if admin else '0'])

def sign_ins():
    accepted = []
    journalctl = which('journalctl')
    if not journalctl or not journal_complete():
        add('failed_hidden', '1')
    else:
        try:
            output = run(privileged([journalctl, '--no-pager', '-q', '-o', 'short-iso', '-n', '5000',
                                     '--since', '24 hours ago', '-t', 'sshd', '-t', 'sshd-session']))
            failed, sources = 0, collections.Counter()
            lines = output.splitlines()
            for line in lines:
                message = line.split(': ', 1)[-1]
                if message.startswith('Accepted '):
                    accepted.append(line)
                elif message.startswith(('Failed password', 'Invalid user')):
                    failed += 1
                    match = re.search(r'from (\S+)', message)
                    if match:
                        sources[match.group(1)] += 1
            add('failed_logins', failed)
            if len(lines) >= 5000:
                add('failed_capped', '1')
            for address, count in sources.most_common(5):
                rows.append(['attacker', address, str(count)])
        except (OSError, ValueError) as error:
            add('failed_error', str(error))
    last = which('last')
    result = quiet([last, '-n', '12', '-i', '-w']) if last else None
    if result is not None and result.returncode == 0:
        history = [line for line in result.stdout.decode('utf-8', 'replace').splitlines()
                   if line.strip() and not line.startswith(('reboot', 'wtmp', 'shutdown'))]
    else:
        history = list(reversed(accepted[-10:]))
    for line in history[:10]:
        rows.append(['login', line.strip()[:200]])

def authorized_keys():
    add('key_user', pwd.getpwuid(os.geteuid()).pw_name)
    try:
        with open(os.path.expanduser('~/.ssh/authorized_keys'), encoding='utf-8', errors='replace') as source:
            lines = source.read(262144).splitlines()
    except FileNotFoundError:
        return
    except OSError as error:
        add('keys_error', str(error))
        return
    for line in lines[:200]:
        text = line.strip()
        match = None if text.startswith('#') else KEY_PATTERN.search(text)
        if not match:
            continue
        blob = match.group(2).rstrip('=')
        try:
            digest = hashlib.sha256(base64.b64decode(blob + '=' * (-len(blob) % 4))).digest()
        except ValueError:
            continue
        fingerprint = 'SHA256:' + base64.b64encode(digest).decode().rstrip('=')
        options = text[:match.start()].strip()
        rows.append(['key', match.group(1), text[match.end():].strip(), fingerprint, '1' if options else '0', line])

def security(fields):
    for check in (sshd_settings, firewall_state, intrusion_protection, automatic_updates, accounts, sign_ins, authorized_keys):
        try:
            check()
        except Exception as error:
            add(check.__name__ + '_error', str(error))
    add('reboot_required', '1' if os.path.exists('/var/run/reboot-required') else '0')

def disk(fields):
    if not fields[0].startswith('/'):
        raise ValueError(tr('Use an absolute folder path.', 'Gunakan path folder absolut.'))
    path = os.path.normpath(fields[0])
    add('path', fields[0])
    if not have_root():
        add('limited', '1')
    # du exits non-zero when some folders are unreadable; the rest is still useful.
    output = run(privileged([which('du') or 'du', '-x', '-a', '-k', '-d', '1', '--', path]), seconds=40, check=False)
    found = []
    for line in output.splitlines():
        size, _, name = line.partition('\t')
        if not size.isdigit() or not name:
            continue
        if os.path.normpath(name) == path:
            add('total', int(size) * 1024)
        else:
            found.append((int(size) * 1024, name))
    for size, name in sorted(found, reverse=True)[:40]:
        kind = 'd' if os.path.isdir(name) and not os.path.islink(name) else 'f'
        rows.append(['entry', kind, str(size), name])

HANDLERS = {
    'services': services,
    'processes': processes,
    'logs': logs,
    'schedules': schedules,
    'security': security,
    'disk': disk,
}
