# Executed only on the connected Linux host. No installation or persistent agent.
# The app sends this file, one page script (live_remote.py or system_remote.py)
# and remote_main.py joined together as a single `python3 -c` program.
import os
import selectors
import signal
import subprocess
import sys
import time

LIMIT = 2 * 1024 * 1024
rows = []
ID_LANG = os.environ.get('AWAN_LANG') == 'id'
# Admin tools live in sbin, which is often missing from a non-root PATH.
SEARCH_PATH = os.environ.get('PATH', os.defpath) + ':/usr/sbin:/sbin'
SUDO = None

def tr(en, id_s):
    return id_s if ID_LANG else en

def run(args, env=None, seconds=15, check=True):
    process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, env=env, start_new_session=True)
    output, errors = bytearray(), bytearray()
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ, output)
    selector.register(process.stderr, selectors.EVENT_READ, errors)
    deadline = time.monotonic() + seconds
    try:
        while selector.get_map():
            if time.monotonic() > deadline:
                raise ValueError(tr('Server command exceeded its time limit.', 'Perintah server melewati batas waktu.'))
            for key, _ in selector.select(0.2):
                block = os.read(key.fileobj.fileno(), 8192)
                if not block:
                    selector.unregister(key.fileobj)
                else:
                    key.data.extend(block)
                    if len(output) + len(errors) > LIMIT:
                        raise ValueError(tr('Output exceeded 2 MiB. Narrow down the data selection.', 'Output melebihi 2 MiB. Persempit pilihan data.'))
        code = process.wait(timeout=max(0.1, deadline - time.monotonic()))
        if code and check:
            raise ValueError(errors[:8192].decode('utf-8', 'replace') or tr('Command failed: exit ', 'Perintah gagal: exit ') + str(code))
        return output.decode('utf-8', 'replace')
    finally:
        selector.close()
        if process.poll() is None:
            # A privileged child cannot be signalled by this account; it ends
            # on its own once its output pipe closes.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except PermissionError:
                pass
            process.wait()
        process.stdout.close()
        process.stderr.close()

def root_command(args):
    return args if os.geteuid() == 0 else ['sudo', '-n', '--'] + args

def have_root():
    """Whether root reads work without asking for a password."""
    global SUDO
    if os.geteuid() == 0:
        return True
    if SUDO is None:
        try:
            SUDO = subprocess.run(['sudo', '-n', 'true'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, timeout=5).returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            SUDO = False
    return SUDO

def privileged(args):
    """`args` run as root when that needs no password, otherwise as this account."""
    return root_command(args) if have_root() else args

def add(key, value):
    rows.append([key, str(value)])
