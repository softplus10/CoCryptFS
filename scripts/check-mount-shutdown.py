#!/usr/bin/env python3
"""Real FUSE shutdown checks without S3. AutoUnmount-only checks require root."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--binary', required=True)
parser.add_argument('--auto-unmount-only', action='store_true')
args = parser.parse_args()
binary = str(Path(args.binary).resolve())
helper_binary = shutil.which('fusermount3')
assert helper_binary, 'fusermount3 is required'


def is_mounted(path):
    # stat-based ismount() can report False on ENOTCONN before the watcher
    # has actually detached a crashed FUSE mount (notably on Python 3.14).
    encoded = b''.join(f'\\{byte:03o}'.encode() if byte in b' \t\n\\' else bytes([byte])
                       for byte in os.fsencode(path))
    for line in Path('/proc/self/mountinfo').read_bytes().splitlines():
        fields = line.split()
        if len(fields) > 4 and fields[4] == encoded:
            return True
    return False


def wait(predicate, message):
    deadline = time.monotonic() + 10
    while not predicate():
        assert time.monotonic() < deadline, message
        time.sleep(.01)


@contextmanager
def mounted(*options):
    with tempfile.TemporaryDirectory(prefix='simultafs-shutdown-') as directory:
        root = Path(directory)
        mount = root/'mount space\\slash'
        mount.mkdir()
        helper = root/'fusermount'
        command = shlex.quote(helper_binary)
        if args.auto_unmount_only and os.environ.get('SIMULTAFS_FUSE_TRACE'):
            command = 'strace -ff -s 256 -o '+shlex.quote(str(root/'trace'))+' '+command
        delegate = '#!/bin/sh\nexec '+command+' "$@"\n'
        helper.write_text(delegate)
        helper.chmod(0o700)
        with open(root/'log', 'w+') as log:
            process = subprocess.Popen([binary, 'mount_test', str(mount), *options],
                                       env=dict(os.environ, FUSERMOUNT_PATH=str(helper)),
                                       stdout=log, stderr=log)
            try:
                wait(lambda: is_mounted(mount) or process.poll() is not None,
                     'mount did not start')
                assert process.poll() is None, (root/'log').read_text()
                assert (mount/'README.txt').read_text().startswith('SimultaFS')
                yield process, mount, helper, root/'log', delegate
            except BaseException:
                print((root/'log').read_text(), file=sys.stderr)
                for trace in root.glob('trace.*'):
                    print(str(trace)+':\n'+trace.read_text()[-30000:], file=sys.stderr)
                raise
            finally:
                if is_mounted(mount):
                    subprocess.run([helper_binary, '-u', '-z', str(mount)], check=True)
                if process.poll() is None:
                    # Test cleanup must not depend on the shutdown being tested.
                    process.kill()
                    process.wait(timeout=10)


def exited(process, mount, log, code=0):
    assert process.wait(timeout=10) == code, log.read_text()
    assert not is_mounted(mount), 'mount remained after exit'


if args.auto_unmount_only:
    assert os.geteuid() == 0, 'run this mode as root; no host fuse.conf change is needed'
    for access in ('--allow-root', '--allow-other'):
        with mounted(access, '--auto-unmount') as (process, mount, _, log, _):
            process.kill()
            assert process.wait(timeout=10) == -signal.SIGKILL
            wait(lambda: not is_mounted(mount), 'AutoUnmount did not clean up after SIGKILL')
            assert list(mount.iterdir()) == [], log.read_text()
    print('AutoUnmount checks passed: allow-root and allow-other, SIGKILL cleanup')
else:
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, None):
        with mounted() as (process, mount, _, log, _):
            if sig is None:
                subprocess.run([helper_binary, '-u', str(mount)], check=True)
            else:
                process.send_signal(sig)
            exited(process, mount, log)

    with mounted() as (process, mount, _, log, _):
        fd = os.open(mount, os.O_RDONLY | os.O_DIRECTORY)
        try:
            process.send_signal(signal.SIGTERM)
            wait(lambda: not is_mounted(mount), 'signal did not detach mount')
            process.send_signal(signal.SIGHUP)
            wait(lambda: 'close open files' in log.read_text(), 'missing FUSE wait diagnostic')
            assert process.poll() is None
        finally:
            os.close(fd)
        exited(process, mount, log)

    for sig in (signal.SIGTERM, None):
        with mounted('--shutdown-timeout', '1') as (process, mount, _, log, _):
            fd = os.open(mount, os.O_RDONLY | os.O_DIRECTORY)
            try:
                started = time.monotonic()
                if sig is None:
                    subprocess.run([helper_binary, '-u', '-z', str(mount)], check=True)
                else:
                    process.send_signal(sig)
                wait(lambda: not is_mounted(mount), 'mount not detached')
                if sig is None:
                    wait(lambda: 'mount shutdown:' in log.read_text(),
                         'external lazy unmount was not observed')
                # Repeated signals cannot extend the original deadline.
                process.send_signal(signal.SIGHUP)
                process.send_signal(signal.SIGTERM)
                exited(process, mount, log, code=1)
                assert time.monotonic()-started < 4
                assert 'deadline exceeded' in log.read_text(), log.read_text()
                assert 'uncommitted data may be lost' in log.read_text()
            finally:
                os.close(fd)

    assert os.geteuid() != 0, 'helper failure checks need the unprivileged mount path'
    with mounted() as (process, mount, helper, log, delegate):
        helper.write_text('#!/bin/sh\nif [ "$1" = "-u" ]; then exit 1; fi\n'+delegate.split('\n', 1)[1])
        process.send_signal(signal.SIGTERM)
        wait(lambda: 'signal-triggered unmount failed' in log.read_text(), 'failure not logged')
        assert process.poll() is None and is_mounted(mount)
        helper.write_text(delegate)
        process.send_signal(signal.SIGTERM)
        exited(process, mount, log)
        assert 'after an earlier unmount error' in log.read_text()

    # A failed request must keep observing subsequent external detachment,
    # even when no further signal arrives and an open FD delays FUSE destroy.
    with mounted() as (process, mount, helper, log, delegate):
        fd = os.open(mount, os.O_RDONLY | os.O_DIRECTORY)
        try:
            helper.write_text('#!/bin/sh\nif [ "$1" = "-u" ]; then exit 1; fi\n'+delegate.split('\n', 1)[1])
            process.send_signal(signal.SIGTERM)
            wait(lambda: 'signal-triggered unmount failed' in log.read_text(), 'failure not logged')
            subprocess.run([helper_binary, '-u', '-z', str(mount)], check=True)
            wait(lambda: 'mount shutdown: waiting for FUSE connection' in log.read_text(),
                 'failed request hid external detachment')
            process.send_signal(signal.SIGHUP)
            wait(lambda: 'mount shutdown still in progress: waiting for FUSE connection' in log.read_text(),
                 'repeated signal did not report the FUSE wait')
            assert log.read_text().count('signal-triggered unmount failed') == 1
            assert log.read_text().count('; requesting unmount') == 1
            assert process.poll() is None
        finally:
            os.close(fd)
        exited(process, mount, log)

    with mounted() as (process, mount, helper, log, delegate):
        helper.write_text('#!/bin/sh\nfor target do :; done\nif [ "$1" = "-u" ]; then '+shlex.quote(helper_binary)
                          +' -u "$target"; fi\n'+delegate.split('\n', 1)[1])
        process.send_signal(signal.SIGTERM)
        exited(process, mount, log)
        assert 'signal-triggered unmount failed' in log.read_text(), log.read_text()

    # Refuse a replacement mount on both the first request and a retry.
    for failed_request in (False, True):
        with mounted() as (process, mount, helper, log, delegate):
            fd = os.open(mount, os.O_RDONLY | os.O_DIRECTORY)
            replacement = None
            try:
                if failed_request:
                    helper.write_text('#!/bin/sh\nif [ "$1" = "-u" ]; then exit 1; fi\n'+delegate.split('\n', 1)[1])
                    process.send_signal(signal.SIGTERM)
                    wait(lambda: 'signal-triggered unmount failed' in log.read_text(), 'failure not logged')
                subprocess.run([helper_binary, '-u', '-z', str(mount)], check=True)
                helper.write_text(delegate)
                replacement = subprocess.Popen([binary, 'mount_test', str(mount)], stdout=subprocess.DEVNULL,
                                               stderr=subprocess.DEVNULL)
                wait(lambda: is_mounted(mount), 'replacement mount did not start')
                process.send_signal(signal.SIGTERM)
                wait(lambda: 'mount shutdown: waiting for FUSE connection' in log.read_text(),
                     'replacement left shutdown in Unmount phase')
                failures = log.read_text().count('signal-triggered unmount failed')
                assert failures == int(failed_request), log.read_text()
                process.send_signal(signal.SIGHUP)
                wait(lambda: 'mount shutdown still in progress: waiting for FUSE connection' in log.read_text(),
                     'replacement did not report the FUSE wait')
                assert log.read_text().count('signal-triggered unmount failed') == failures
                assert replacement.poll() is None and is_mounted(mount)
            finally:
                os.close(fd)
                if replacement is not None:
                    subprocess.run([helper_binary, '-u', '-z', str(mount)], check=True)
                    assert replacement.wait(timeout=10) == 0
            exited(process, mount, log)
    print('Mount shutdown checks passed: INT/TERM/HUP, external unmount, open FD wait, '
          'deadline, retry, race, replacement mount protection')
