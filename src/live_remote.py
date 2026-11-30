# Executed only on the connected Linux host. No installation or persistent agent.
import calendar
import os
import platform
import re
import selectors
import shutil
import signal
import subprocess
import sys
import time

LIMIT = 2 * 1024 * 1024
rows = []
ID_LANG = os.environ.get('AWAN_LANG') == 'id'

def tr(en, id_s):
    return id_s if ID_LANG else en

def run(args, env=None):
    process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, env=env, start_new_session=True)
    output, errors = bytearray(), bytearray()
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ, output)
    selector.register(process.stderr, selectors.EVENT_READ, errors)
    deadline = time.monotonic() + 15
    try:
        while selector.get_map():
            if time.monotonic() > deadline:
                raise ValueError(tr('Server command exceeded the 15-second limit.', 'Perintah server melewati batas 15 detik.'))
            for key, _ in selector.select(0.2):
                block = os.read(key.fileobj.fileno(), 8192)
                if not block:
                    selector.unregister(key.fileobj)
                else:
                    key.data.extend(block)
                    if len(output) + len(errors) > LIMIT:
                        raise ValueError(tr('Output exceeded 2 MiB. Narrow down the data selection.', 'Output melebihi 2 MiB. Persempit pilihan data.'))
        code = process.wait(timeout=max(0.1, deadline - time.monotonic()))
        if code:
            raise ValueError(errors[:8192].decode('utf-8', 'replace') or tr('Command failed: exit ', 'Perintah gagal: exit ') + str(code))
        return output.decode('utf-8')
    finally:
        selector.close()
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        process.stdout.close()
        process.stderr.close()

def root_command(args):
    return args if os.geteuid() == 0 else ['sudo', '-n', '--'] + args

def add(key, value):
    rows.append([key, str(value)])

def cpu_sample():
    with open('/proc/stat') as source:
        values = list(map(int, source.readline().split()[1:9]))
    return sum(values), values[3] + values[4]

VIRTUAL_FSTYPES = {
    'proc', 'sysfs', 'devtmpfs', 'devpts', 'tmpfs', 'cgroup', 'cgroup2',
    'pstore', 'bpf', 'tracefs', 'debugfs', 'securityfs', 'mqueue',
    'hugetlbfs', 'autofs', 'binfmt_misc', 'overlay', 'squashfs', 'ramfs',
    'fuse.portal', 'fusectl', 'configfs', 'rpc_pipefs', 'nsfs', 'efivarfs',
}

def unescape_mount(value):
    return value.replace('\\040', ' ').replace('\\011', '\t').replace('\\012', '\n').replace('\\134', '\\')

def summary():
    add('hostname', platform.node())
    add('utc_offset', time.localtime().tm_gmtoff)
    try:
        # Global-scope addresses of the server's own interfaces. Container
        # bridges are skipped: their 172.x addresses are not how anyone
        # reaches the server. A cloud VM's public IP is often NAT'ed and
        # absent here; the app shows the address it connected to for that.
        addresses = []
        for line in run(['ip', '-o', 'addr', 'show', 'scope', 'global']).splitlines():
            fields = line.split()
            if len(fields) < 4 or fields[1].startswith(('docker', 'br-', 'veth', 'virbr', 'cni', 'flannel', 'cali')):
                continue
            address = fields[3].split('/')[0]
            if address not in addresses:
                addresses.append(address)
        add('addresses', ' '.join(addresses[:16]))
    except (OSError, ValueError) as error:
        add('addresses_error', str(error))
    add('kernel', platform.release() + ' / ' + platform.machine())
    add('cores', os.cpu_count() or tr('Not available', 'Tidak tersedia'))
    info = {}
    try:
        with open('/etc/os-release') as source:
            info = dict(line.rstrip().split('=', 1) for line in source if '=' in line)
        add('os', info.get('PRETTY_NAME', platform.system()).strip('"'))
    except OSError as error:
        add('os', str(error))
    try:
        model = None
        with open('/proc/cpuinfo') as source:
            for line in source:
                if ':' not in line:
                    continue
                key, _, value = line.partition(':')
                if key.strip().lower() in ('model name', 'hardware', 'model', 'cpu model'):
                    model = value.strip()
                    break
        add('cpu_model', model or tr('Not available', 'Tidak tersedia'))
    except OSError as error:
        add('cpu_model_error', str(error))
    try:
        first = cpu_sample()
        time.sleep(0.25)
        second = cpu_sample()
        total = second[0] - first[0]
        if total <= 0:
            raise ValueError(tr('CPU sample is not available yet.', 'Sampel CPU belum tersedia.'))
        add('cpu', round(max(0, min(100, 100 * (1 - (second[1] - first[1]) / total))), 1))
    except (OSError, ValueError, IndexError) as error:
        add('cpu_error', str(error))
    try:
        with open('/proc/meminfo') as source:
            memory = {line.split(':')[0]: int(line.split()[1]) * 1024 for line in source}
        add('memory_total', memory['MemTotal'])
        add('memory_used', memory['MemTotal'] - memory['MemAvailable'])
        add('swap_total', memory.get('SwapTotal', 0))
        add('swap_used', memory.get('SwapTotal', 0) - memory.get('SwapFree', 0))
    except (OSError, KeyError, ValueError) as error:
        add('memory_error', str(error))
    try:
        disk = shutil.disk_usage('/')
        add('disk_total', disk.total)
        add('disk_used', disk.used)
    except OSError as error:
        add('disk_error', str(error))
    try:
        seen = set()
        with open('/proc/mounts') as source:
            for line in source:
                fields = line.split()
                if len(fields) < 3:
                    continue
                device, mountpoint, fstype = (unescape_mount(fields[0]), unescape_mount(fields[1]), fields[2])
                if fstype in VIRTUAL_FSTYPES or not device.startswith('/') or device in seen:
                    continue
                try:
                    usage = shutil.disk_usage(mountpoint)
                except OSError:
                    continue
                if usage.total <= 0:
                    continue
                seen.add(device)
                rows.append(['disk', mountpoint, device, fstype, str(usage.used), str(usage.total)])
    except OSError as error:
        add('disk_list_error', str(error))
    try:
        # Reads whatever package list APT/DNF already has cached locally; it
        # does not refresh from the network (no implicit `apt-get update` /
        # `dnf makecache`), so this stays fast enough to run on every poll.
        count = None
        if shutil.which('apt-get') and shutil.which('dpkg-query'):
            # Matches `system_update.rs`'s actual command (plain `upgrade`,
            # not `dist-upgrade`): that one never installs/removes packages,
            # so it also never touches anything apt is holding back (new
            # dependencies, phased rollout). Counting with `dist-upgrade`
            # here would report packages Update System can never actually
            # resolve, so the number would never reach 0 no matter how many
            # times it's run.
            output = run(['apt-get', '-s', '-o', 'Debug::NoLocking=true', 'upgrade'])
            count = sum(1 for line in output.splitlines() if line.startswith('Inst '))
        elif shutil.which('dnf'):
            process = subprocess.run(['dnf', 'check-update', '--quiet'], stdout=subprocess.PIPE,
                                      stderr=subprocess.DEVNULL, timeout=20)
            if process.returncode == 0:
                count = 0
            elif process.returncode == 100:
                count = sum(1 for line in process.stdout.decode('utf-8', 'replace').splitlines() if line.strip())
            else:
                raise ValueError(tr('dnf check-update failed: exit ', 'dnf check-update gagal: exit ') + str(process.returncode))
        if count is None:
            add('updates_error', tr('Neither APT nor DNF package manager was found on the server.', 'Package manager APT atau DNF tidak ditemukan di server.'))
        else:
            add('updates_available', count)
    except subprocess.TimeoutExpired:
        add('updates_error', tr('Update check timed out.', 'Pemeriksaan update melewati batas waktu.'))
    except (OSError, ValueError) as error:
        add('updates_error', str(error))
    add('reboot_required', '1' if os.path.exists('/var/run/reboot-required') else '0')
    try:
        os_upgrade = ''
        cache_path = '/var/lib/ubuntu-release-upgrader/release-upgrade-available'
        text = ''
        if os.path.isfile(cache_path):
            with open(cache_path, 'r', encoding='utf-8', errors='replace') as f:
                text = f.read()
        elif shutil.which('do-release-upgrade'):
            proc = subprocess.run(['do-release-upgrade', '-c'], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=5)
            text = proc.stdout or ''
        for line in text.splitlines():
            if 'New release' in line and 'available' in line:
                if "'" in line:
                    parts = line.split("'")
                    if len(parts) >= 2 and parts[1].strip():
                        os_upgrade = parts[1].strip()
                        break
                os_upgrade = line.strip()
                break
        if os_upgrade:
            current_os = info.get('PRETTY_NAME', '').strip('"') + ' ' + info.get('VERSION_ID', '').strip('"')
            release_num = os_upgrade.split()[0] if os_upgrade.split() else os_upgrade
            if os_upgrade in current_os or (release_num and release_num in info.get('VERSION_ID', '').strip('"')):
                os_upgrade = ''
        if os_upgrade:
            add('os_upgrade', os_upgrade)
    except Exception:
        pass
    try:
        with open('/proc/uptime') as source:
            add('uptime', int(float(source.read().split()[0])))
    except (OSError, ValueError) as error:
        add('uptime_error', str(error))

HISTORY_RANGES = (86400, 7 * 86400)
HISTORY_BUCKETS = 288
SA_DIRS = ('/var/log/sysstat', '/var/log/sa')
SA_NAME = re.compile(r'^sa(\d{2}|\d{8})$')

def sa_files(directory, since):
    # Daily files are `saDD`, or `saYYYYMMDD` with `-D`; with HISTORY above
    # 28 they move into `YYYYMM` subfolders and `saDD` becomes a symlink.
    found = {}
    for root, folders, names in os.walk(directory):
        if root != directory:
            folders[:] = []
        for name in names:
            if not SA_NAME.match(name):
                continue
            path = os.path.realpath(os.path.join(root, name))
            try:
                modified = os.stat(path).st_mtime
            except OSError:
                continue
            if modified >= since:
                found[path] = modified
    return sorted(found.items(), key=lambda item: item[1])[-40:]

def sar_timestamp(value):
    value = value.strip()
    if value.isdigit():
        return int(value)
    value = value[:-4] if value.endswith(' UTC') else value
    return calendar.timegm(time.strptime(value, '%Y-%m-%d %H:%M:%S'))

def sysstat_enabled():
    try:
        with open('/etc/default/sysstat') as source:
            if any(re.match(r'^\s*ENABLED=["\']?false', line) for line in source):
                return False
    except OSError:
        pass
    for unit in ('sysstat-collect.timer', 'sysstat'):
        try:
            if subprocess.run(['systemctl', 'is-active', '--quiet', unit], stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5).returncode == 0:
                return True
        except (OSError, subprocess.TimeoutExpired):
            return False
    return False

def history(seconds):
    if seconds not in HISTORY_RANGES:
        raise ValueError(tr('Unknown history range.', 'Rentang riwayat tidak dikenal.'))
    add('range', seconds)
    now = int(time.time())
    add('now', now)
    add('utc_offset', time.localtime().tm_gmtoff)
    for path in ('/etc/sysstat/sysstat', '/etc/sysconfig/sysstat'):
        try:
            with open(path) as source:
                for line in source:
                    match = re.match(r'^\s*HISTORY=["\']?(\d+)', line)
                    if match:
                        add('retention', int(match.group(1)))
        except OSError:
            pass
    if not shutil.which('sadf'):
        add('sysstat', 'missing')
        return
    directory = next((path for path in SA_DIRS if os.path.isdir(path)), None)
    files = sa_files(directory, now - seconds - 86400) if directory else []
    newest = max((modified for _, modified in files), default=0)
    # sysstat writes every 10 minutes; nothing newer than 30 minutes means
    # collection is switched off (Debian's ENABLED="false"), not running, or
    # was only just switched on and has not written its first sample yet.
    if now - newest <= 1800:
        add('sysstat', 'ok')
    else:
        add('sysstat', 'waiting' if sysstat_enabled() else 'inactive')
    samples = {}
    for path, _ in files:
        try:
            output = run(['sadf', '-d', path, '--', '-u', '-r'])
        except (OSError, ValueError) as error:
            add('history_error', os.path.basename(path) + ': ' + str(error))
            continue
        header = None
        for line in output.splitlines():
            if line.startswith('#'):
                header = line.lstrip('# ').split(';')
                continue
            fields = line.split(';')
            if not header or len(fields) != len(header) or 'timestamp' not in header:
                continue
            try:
                stamp = sar_timestamp(fields[header.index('timestamp')])
                if stamp < now - seconds or stamp > now + 600:
                    continue
                sample = samples.setdefault(stamp, [None, None])
                if '%idle' in header:
                    sample[0] = max(0.0, min(100.0, 100.0 - float(fields[header.index('%idle')])))
                if '%memused' in header:
                    used = float(fields[header.index('%memused')])
                    # Same measure as the live card (MemTotal - MemAvailable)
                    # when sysstat reports kbavail; plain %memused otherwise.
                    if 'kbavail' in header and 'kbmemused' in header and used > 0:
                        total = float(fields[header.index('kbmemused')]) * 100.0 / used
                        used = 100.0 * (total - float(fields[header.index('kbavail')])) / total
                    sample[1] = max(0.0, min(100.0, used))
            except (ValueError, ZeroDivisionError):
                continue
    width = seconds / HISTORY_BUCKETS
    buckets = {}
    for stamp, (cpu, memory) in samples.items():
        if cpu is None or memory is None:
            continue
        bucket = buckets.setdefault(int((now - stamp) // width), [0, 0.0, 0.0, 0])
        bucket[0] += 1
        bucket[1] += cpu
        bucket[2] += memory
        bucket[3] = max(bucket[3], now - stamp)
    for index in sorted(buckets, reverse=True):
        count, cpu, memory, ago = buckets[index]
        rows.append(['point', str(max(0, int(ago))), str(round(cpu / count, 1)), str(round(memory / count, 1))])

def ports():
    try:
        output = run(['ss', '-H', '-lntu', '-p'])
        for line in output.splitlines():
            fields = line.split(None, 6)
            if len(fields) >= 6:
                rows.append(['socket', fields[0].upper(), fields[1], fields[4], fields[6] if len(fields) == 7 else tr('Not available / limited permissions', 'Tidak tersedia / izin terbatas')])
    except (OSError, ValueError) as error:
        add('socket_error', str(error))
    found = False
    for name, command in [('ufw', ['ufw', 'status', 'numbered']),
                          ('firewalld', ['firewall-cmd', '--list-all'])]:
        if not shutil.which(command[0]):
            continue
        found = True
        try:
            output = run(root_command(command))
            rows.append(['firewall', name, output])
        except (OSError, ValueError) as error:
            rows.append(['firewall_error', name, str(error)])
    if not found:
        add('firewall_error', tr('Neither UFW nor firewalld was found; access status cannot be inferred from sockets.', 'UFW atau firewalld tidak ditemukan; status akses tidak dapat disimpulkan dari socket.'))

try:
    raw = sys.stdin.buffer.read(100000)
    lines = raw.decode('ascii').splitlines()
    kind = lines[0]
    fields = [bytes.fromhex(line).decode('utf-8') for line in lines[1:]]
    os.environ['LC_ALL'] = 'C'
    if kind == 'summary': summary()
    elif kind == 'ports': ports()
    elif kind == 'history': history(int(fields[0]) if fields else 0)
    else: raise ValueError('Jenis pembacaan tidak dikenal.')
    if len(rows) > 5000 or any(len(row) > 256 for row in rows):
        raise ValueError('Hasil melebihi batas tabel.')
    output = 'AWAN_LIVE_V1\n' + ''.join('\t'.join(str(cell).encode().hex() for cell in row) + '\n' for row in rows) + 'END\n'
    if len(output) > LIMIT:
        raise ValueError('Hasil melebihi 2 MiB. Persempit pilihan data.')
    sys.stdout.write(output)
except Exception as error:
    print('[Awan] ' + str(error), file=sys.stderr)
    sys.exit(1)
