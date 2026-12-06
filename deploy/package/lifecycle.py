#!/usr/bin/python3
"""Debian maintainer script; DPKG_ROOT confines fixture installs, never host commands."""
import json
import os
from pathlib import Path
import shutil
import shlex
import re
import subprocess
import sys
import time
import urllib.request

ROOT = Path(os.environ.get('DPKG_ROOT', '/') or '/')
LIVE = ROOT == Path('/')
DASHBOARD = ('turtle-shell.service', 'turtle-shell-helper.service')
WORKERS = ('dsh.service', 'opencode-web.service')
SERVICES = (*DASHBOARD, *WORKERS)


def path(value):
    return ROOT / value.lstrip('/')


def protected(value, mode=0o755):
    target = path(value)
    # Reject substituted ancestors before privileged writes, including final component.
    for component in (target, *target.parents):
        if component.is_symlink():
            raise RuntimeError('Refusing symbolic link in package state path')
    target.mkdir(parents=True, exist_ok=True, mode=mode)
    target.chmod(mode)
    if LIVE:
        os.chown(target, 0, 0)
    return target


def copy_tree(source, destination):
    shutil.copytree(source, destination, symlinks=True)
    # shutil preserves modes but drops UIDs; restore service ownership for rollback.
    if LIVE:
        for parent, directories, files in os.walk(source, followlinks=False):
            for entry in ['.', *directories, *files]:
                original = Path(parent) / entry
                copied = destination / original.relative_to(source)
                info = original.lstat()
                os.chown(copied, info.st_uid, info.st_gid, follow_symlinks=False)


def service(*args, check=True):
    if LIVE and path('/run/systemd/system').is_dir():
        subprocess.run(['systemctl', *args], check=check, stdout=subprocess.DEVNULL)


def service_state():
    if not LIVE or not path('/run/systemd/system').is_dir():
        return {}
    return {name: {key: subprocess.run(['systemctl', 'is-' + key, name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
                   for key in ('active', 'enabled')} for name in SERVICES}


def restore_workers(backup):
    states = json.loads((backup / 'services.json').read_text()) if (backup / 'services.json').exists() else {}
    for name in WORKERS:
        unit = path('/etc/systemd/system') / name
        unit.unlink(missing_ok=True)
        if (backup / name).exists():
            shutil.copy2(backup / name, unit)
    service('daemon-reload', check=False)
    for name in WORKERS:
        if states.get(name, {}).get('enabled'):
            service('enable', name, check=False)
        if states.get(name, {}).get('active'):
            service('start', name, check=False)


def current_backup():
    pointer = path('/var/lib/huou07-package/transaction.json')
    if not pointer.exists():
        return None
    name = json.loads(pointer.read_text())['backup']
    if not name.isdigit():
        raise RuntimeError('Invalid package backup identifier')
    return path('/var/backups/turtle-shell') / name


def prepare():
    protected('/var/lib/huou07-package', 0o700)
    pending = path('/var/lib/huou07-package/pending.json')
    if pending.exists():
        rollback()
    base = protected('/var/backups/turtle-shell', 0o700)
    backup = base / str(time.time_ns())
    backup.mkdir(mode=0o700)
    states = service_state()
    for key in ('active', 'enabled'):
        (backup / (key + '-units')).write_text(''.join(name + '\n' for name in SERVICES if states.get(name, {}).get(key)))
    restored = path('/var/lib/huou07-package/units-restored')
    if restored.exists():
        path('/var/lib/huou07-package/adoption.json').unlink(missing_ok=True)
        restored.unlink()
    (backup / 'services.json').write_text(json.dumps(states))
    known = {
        'turtle-shell.service': ('ExecStart=/usr/bin/python3 /opt/turtle-shell/current/web/app.py', 'ExecStart=/opt/turtle-shell/current/bin/ts-server'),
        'turtle-shell-helper.service': ('ExecStart=/opt/turtle-shell/current/bin/ts-server helper',),
        'dsh.service': ('ExecStart=/usr/bin/python3 /usr/local/libexec/ts/dsh-dashboard-launcher.py', 'ExecStart=/usr/bin/python3 /opt/turtle-shell/current/libexec/dsh-dashboard-launcher.py'),
        'opencode-web.service': ('ExecStart=/home/huou07/.local/bin/opencode web --hostname 127.0.0.1 --port 4097',),
    }
    for name in SERVICES:
        unit = path('/etc/systemd/system') / name
        if unit.exists() or unit.is_symlink():
            if unit.is_symlink() or not any(line in unit.read_text().splitlines() for line in known[name]):
                raise RuntimeError('Refusing to adopt an unrelated systemd override')
            shutil.copy2(unit, backup / name)
        if name in WORKERS:
            dropins = path('/etc/systemd/system') / (name + '.d')
            for item in dropins.glob('*.conf'):
                keys = {line.split('=', 1)[0].strip() for line in item.read_text().splitlines() if '=' in line}
                if keys & {'User', 'Group', 'SupplementaryGroups', 'ExecStart', 'ExecStartPre', 'CapabilityBoundingSet', 'RootDirectory', 'RootImage'}:
                    raise RuntimeError('A native service drop-in overrides the managed launcher; reconcile it before installation')
    old = path('/opt/turtle-shell/current')
    if old.exists() or old.is_symlink():
        if old.is_symlink():
            link = os.readlink(old)
            resolved = (path(link) if link.startswith('/') else old.parent / link).resolve()
        else:
            resolved = old.resolve()
        releases = path('/opt/turtle-shell/releases').resolve()
        if resolved.parent != releases or not resolved.is_dir():
            raise RuntimeError('Current release is outside protected release directory')
        copy_tree(resolved, backup / 'release')
    # Stop both SQLite writers before copying a restorable, consistent state directory.
    try:
        for name in SERVICES:
            if states.get(name, {}).get('active'):
                service('stop', name)
        for name, value in [('state', '/var/lib/turtle-shell'), ('control', '/var/lib/ts-control')]:
            source = path(value)
            if source.is_symlink():
                raise RuntimeError('Refusing symbolic link state directory')
            if source.is_dir():
                copy_tree(source, backup / name)
    except Exception:
        for name in reversed(SERVICES):
            if states.get(name, {}).get('active'):
                service('start', name, check=False)
        raise
    pointer = path('/var/lib/huou07-package/transaction.new')
    pointer.write_text(json.dumps({'backup': backup.name}))
    pointer.replace(path('/var/lib/huou07-package/transaction.json'))
    pending.write_text(json.dumps({'backup': backup.name}))
    adoption = path('/var/lib/huou07-package/adoption.json')
    if not adoption.exists():
        adoption.write_text(json.dumps({'backup': backup.name}))


def activate(target):
    parent = protected('/opt/turtle-shell')
    temporary = parent / 'current.new'
    temporary.unlink(missing_ok=True)
    temporary.symlink_to(target)
    temporary.replace(parent / 'current')


def rollback():
    backup = current_backup()
    if backup is None:
        raise RuntimeError('No package rollback snapshot')
    for name in SERVICES:
        service('stop', name, check=False)
    release = backup / 'release'
    if release.is_dir():
        # A durable release copy survives dpkg removing files from an older version.
        restored = protected('/opt/turtle-shell/releases') / ('rollback-' + backup.name)
        if not restored.exists():
            copy_tree(release, restored)
        activate('/opt/turtle-shell/releases/' + restored.name)
    else:
        path('/opt/turtle-shell/current').unlink(missing_ok=True)
    for name in SERVICES:
        unit = path('/etc/systemd/system') / name
        unit.unlink(missing_ok=True)
        if (backup / name).exists():
            shutil.copy2(backup / name, unit)
    for name, value in [('state', '/var/lib/turtle-shell'), ('control', '/var/lib/ts-control')]:
        saved = backup / name
        if saved.is_dir():
            destination = path(value)
            # Retain failed-version data for diagnosis, never delete user state.
            failed = destination.with_name(destination.name + '.failed-' + backup.name + '-' + str(time.time_ns()))
            if destination.exists():
                destination.rename(failed)
            if not destination.exists():
                copy_tree(saved, destination)
    service('daemon-reload')
    states = json.loads((backup / 'services.json').read_text()) if (backup / 'services.json').exists() else {}
    for name in SERVICES:
        service('enable' if states.get(name, {}).get('enabled') else 'disable', name, check=False)
    if release.is_dir():
        if (release / 'bin/ts-server').exists():
            service('start', 'turtle-shell-helper.service', check=False)
        service('start', 'turtle-shell.service', check=False)
    for name in WORKERS:
        if states.get(name, {}).get('active'):
            service('start', name, check=False)
    path('/var/lib/huou07-package/pending.json').unlink(missing_ok=True)


def configure():
    if LIVE:
        if subprocess.run(['getent', 'group', 'ts-dsh-link'], stdout=subprocess.DEVNULL).returncode:
            subprocess.run(['addgroup', '--system', 'ts-dsh-link'], check=True, stdout=subprocess.DEVNULL)
        result = subprocess.run(['getent', 'passwd', 'turtle-shell'], capture_output=True, text=True)
        if result.returncode:
            subprocess.run(['adduser', '--system', '--group', '--no-create-home', '--home', '/nonexistent', 'turtle-shell'], check=True, stdout=subprocess.DEVNULL)
        else:
            fields = result.stdout.strip().split(':')
            if int(fields[2]) >= 1000 or fields[5] != '/nonexistent' or fields[6] != '/usr/sbin/nologin':
                raise RuntimeError('Existing dashboard account is not a dedicated service identity')
    state = protected('/var/lib/turtle-shell', 0o750)
    protected('/var/lib/ts-control', 0o700)
    protected('/var/lib/ts-private', 0o711)
    nas = protected('/var/lib/ts-private/nas', 0o700)
    if LIVE:
        import pwd
        account = pwd.getpwnam('turtle-shell')
        os.chown(state, account.pw_uid, account.pw_gid)
        os.chown(nas, account.pw_uid, account.pw_gid)
    version = path('/usr/lib/turtle-shell/version').read_text().strip()
    if not version or '/' in version or version in ('.', '..'):
        raise RuntimeError('Invalid installed release version')
    preserve_native_network(current_backup())
    for name in SERVICES:
        path('/etc/systemd/system').mkdir(parents=True, exist_ok=True)
        path('/etc/systemd/system/' + name).unlink(missing_ok=True)
    activate('/opt/turtle-shell/releases/' + version)
    try:
        service('daemon-reload')
        service('enable', *DASHBOARD)
        service('restart', 'turtle-shell-helper.service')
        service('restart', 'turtle-shell.service')
        if LIVE:
            backup = current_backup()
            states = json.loads((backup / 'services.json').read_text()) if backup else {}
            for name in WORKERS:
                previous = states.get(name, {})
                if previous.get('enabled'):
                    service('enable', name)
                if previous.get('active'):
                    service('restart', name)
                    time.sleep(0.5)
                    service('is-active', '--quiet', name)
        if LIVE and path('/run/systemd/system').is_dir():
            port = '8765'
            for line in path('/etc/turtle-shell/dashboard.env').read_text().splitlines():
                if line.startswith('PORT='):
                    port = str(int(line[5:]))
            for _ in range(40):
                try:
                    with urllib.request.urlopen('http://127.0.0.1:' + port + '/api/health', timeout=0.5) as response:
                        healthy = response.status == 200 and json.load(response).get('ok') is True
                    if healthy:
                        service('is-active', '--quiet', *DASHBOARD)
                        return
                except (OSError, ValueError):
                    pass
                time.sleep(0.25)
            raise RuntimeError('Dashboard health check failed')
    except Exception:
        raise


def preserve_native_network(backup):
    """Copy only public listener metadata from the adopted unit, never its auth."""
    destination = path('/etc/turtle-shell/native-network.env')
    if destination.is_symlink():
        raise RuntimeError('Refusing symbolic link native network settings')
    if destination.exists() or backup is None:
        return
    unit = backup / 'turtle-shell.service'
    if not unit.is_file():
        return
    settings = {}
    for line in unit.read_text().splitlines():
        if not line.startswith('Environment='):
            continue
        for value in shlex.split(line.split('=', 1)[1]):
            key, sep, item = value.partition('=')
            if not sep:
                continue
            if key == 'LAN_DSH_INTERFACE' and re.fullmatch(r'[A-Za-z0-9_-]{1,15}', item):
                settings[key] = item
            if key == 'OPENCODE_LOCAL_FORWARD_PORT' and item.isdigit() and 1024 <= int(item) <= 65535:
                settings[key] = item
    if settings:
        with destination.open('x') as output:
            output.write(''.join(key+'='+value+'\n' for key, value in sorted(settings.items())))
        destination.chmod(0o644)


def main():
    script = os.environ.get('TS_MAINT_SCRIPT', Path(sys.argv[0]).name)
    for name in ('preinst', 'postinst', 'prerm', 'postrm'):
        if script.endswith('.' + name):
            script = name
            break
    action = sys.argv[1] if len(sys.argv) > 1 else ''
    if script == 'preinst' and action in ('install', 'upgrade'):
        prepare()
    elif script == 'postinst' and action == 'configure':
        try:
            configure()
            path('/var/lib/huou07-package/pending.json').unlink(missing_ok=True)
        except Exception:
            rollback()
            raise
    elif script == 'postinst' and action == 'abort-upgrade':
        if path('/var/lib/huou07-package/pending.json').exists():
            rollback()
    elif script == 'postrm' and action in ('abort-install', 'abort-upgrade'):
        if path('/var/lib/huou07-package/pending.json').exists():
            rollback()
    elif script == 'prerm' and action == 'remove':
        for name in SERVICES:
            service('disable', '--now', name, check=False)
    elif script == 'postrm' and action in ('remove', 'purge'):
        service('daemon-reload', check=False)
        adoption = path('/var/lib/huou07-package/adoption.json')
        if adoption.exists():
            name = json.loads(adoption.read_text())['backup']
            if not name.isdigit():
                raise RuntimeError('Invalid native service adoption snapshot')
            restore_workers(path('/var/backups/turtle-shell') / name)
        # Owner state, NAS, native CLI stores and rollback snapshots are intentionally retained.
    elif script == 'lifecycle.py' and action == 'rollback':
        rollback()


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        print('TS package operation failed: ' + str(error), file=sys.stderr)
        sys.exit(1)
