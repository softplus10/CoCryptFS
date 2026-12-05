#!/usr/bin/env python3
"""Bounded fio profiles on a new encrypted volume in a disposable S3 prefix.

S3_* configure the backend. Each worker uses a different file on one mount.
Fresh mounts clear SimultaFS caches, not the backend's or host's caches.
Warm reads retain open handles between passes to preserve the session cache.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True)
    parser.add_argument('--password-file', required=True)
    parser.add_argument('--work-dir', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--label', required=True)
    parser.add_argument('--jobs', default='1,4,8')
    parser.add_argument('--seq-mib', type=int, default=64)
    parser.add_argument('--random-mib', type=int, default=16)
    parser.add_argument('--random-ios', type=int, default=32)
    parser.add_argument('--stream-mib', type=int, default=512)
    parser.add_argument('--chunk-size', type=int, default=8 * 1048576)
    parser.add_argument('--parallelism', type=int, default=8)
    parser.add_argument('--memory-mib', type=int, default=2048,
                        help='mount budget for multi-job tests (filesystem default: 512 MiB)')
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--skip-stream', action='store_true')
    parser.add_argument('--random-only', action='store_true',
                        help='run only 4 KiB random read/write profiles and their seed writes')
    parser.add_argument('--continue-on-error', action='store_true',
                        help='record failed profiles and continue on a fresh mount')
    args = parser.parse_args()
    jobs = [int(n) for n in args.jobs.split(',')]
    if min(*jobs, args.seq_mib, args.random_mib, args.random_ios, args.stream_mib,
           args.chunk_size, args.parallelism, args.memory_mib, args.timeout) <= 0:
        parser.error('job counts, sizes, operation counts and timeout must be positive')
    if args.random_ios > args.random_mib * 256:
        parser.error('random-ios must fit within the random working set')
    work = Path(args.work_dir).resolve()
    work.mkdir(parents=True, exist_ok=False)
    mount, cache = work / 'mount', work / 'cache'
    mount.mkdir()
    cache.mkdir(mode=0o700)
    binary = str(Path(args.binary).resolve())
    prefix = 'fio-' + uuid.uuid4().hex + '/'
    common = ['--password-file', str(Path(args.password_file).resolve()),
              '--prefix', prefix, '--chunk-size', str(args.chunk_size),
              '--parallelism', str(args.parallelism)]
    result = {'label': args.label, 'prefix': prefix, 'settings': vars(args),
              'fio_version': subprocess.check_output(['fio', '--version'], text=True).strip(),
              'kernel': os.uname().release, 'results': []}
    output = Path(args.output).resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    process = None
    mount_log = open(work / 'mount.log', 'ab')

    def save():
        output.write_text(json.dumps(result, indent=2) + '\n')

    def start():
        nonlocal process
        assert process is None
        process = subprocess.Popen([binary, 'mount', str(mount), *common,
                                    '--cache-dir', str(cache), '--memory-mib', str(args.memory_mib)],
                                   stdout=mount_log, stderr=mount_log)
        deadline = time.monotonic() + 180
        while not os.path.ismount(mount):
            if process.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('mount failed; inspect ' + str(work / 'mount.log'))
            time.sleep(.05)

    def stop():
        nonlocal process
        if process is None:
            return
        if os.path.ismount(mount):
            subprocess.run(['fusermount3', '-u', str(mount)], check=True, timeout=60)
        code = process.wait(timeout=300)
        process = None
        if code:
            result.setdefault('shutdown_errors', []).append(code)
            save()
            if not args.continue_on_error:
                raise RuntimeError(f'mount shutdown returned {code}; inspect mount.log')

    def fresh():
        stop()
        start()

    def fio(name, workers, pattern, rw, mib, bs, *, ios=None, every_sync=False,
            final_sync=False, setup=False):
        print(f'START {args.label} {name} jobs={workers}', flush=True)
        raw = work / (name + '.json')
        command = ['fio', '--name=' + name, '--directory=' + str(mount),
                   '--filename_format=' + pattern + '.$jobnum',
                   '--ioengine=psync', '--iodepth=1', '--thread=1',
                   '--numjobs=' + str(workers), '--group_reporting=1', '--exitall_on_error=1',
                   '--direct=0', '--invalidate=0', '--fallocate=none',
                   '--rw=' + rw, '--bs=' + bs, '--size=' + str(mib) + 'M',
                   '--randrepeat=1', '--randseed=42', '--unlink=0',
                   '--lat_percentiles=1', '--clat_percentiles=0',
                   '--percentile_list=50:95:99', '--output-format=json',
                   '--output=' + str(raw), '--eta=never']
        if 'read' in rw:
            command += ['--readonly', '--allow_file_create=0']
        if ios is not None:
            command += ['--number_ios=' + str(ios)]
        if every_sync:
            command += ['--fsync=1']
        if final_sync:
            command += ['--end_fsync=1']
        (work / (name + '.command.json')).write_text(json.dumps(command, indent=2))
        def cpu_seconds():
            fields = Path(f'/proc/{process.pid}/stat').read_text().split()
            return (int(fields[13]) + int(fields[14])) / os.sysconf('SC_CLK_TCK')
        def network_bytes():
            counters = {}
            for line in Path('/proc/net/dev').read_text().splitlines()[2:]:
                interface, values = line.split(':', 1)
                fields = values.split()
                counters[interface.strip()] = {'rx': int(fields[0]), 'tx': int(fields[8])}
            return counters
        cpu_before = cpu_seconds()
        network_before = network_bytes()
        (work / 'active-profile.json').write_text(json.dumps({
            'case': name, 'jobs': workers, 'started_at_unix': time.time(),
            'network_before': network_before, 'state': 'running'}))
        begin = time.perf_counter()
        with open(work / (name + '.log'), 'w') as log:
            completed = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT,
                                       timeout=args.timeout)
        seconds = time.perf_counter() - begin
        raw_text = raw.read_text()
        payload = json.JSONDecoder().raw_decode(raw_text[raw_text.index('{'):])[0]
        if completed.returncode or any(job['error'] for job in payload['jobs']):
            result['results'].append({'case': name, 'jobs': workers, 'success': False,
                                      'setup': setup, 'exit': completed.returncode,
                                      'fio_errors': [job['error'] for job in payload['jobs']],
                                      'wall_seconds': seconds, 'raw_json': str(raw)})
            save()
            print('FAILED ' + json.dumps(result['results'][-1]), flush=True)
            if not args.continue_on_error:
                raise RuntimeError('fio profile failed: ' + name)
            return False
        filesystem_cpu = cpu_seconds() - cpu_before
        network_after = network_bytes()
        network_delta = {interface: {direction: values[direction] - network_before[interface][direction]
                                    for direction in ['rx', 'tx']}
                         for interface, values in network_after.items()
                         if interface in network_before}
        peak_rss = next(int(line.split()[1]) for line in
                        Path(f'/proc/{process.pid}/status').read_text().splitlines()
                        if line.startswith('VmHWM:'))
        assert len(payload['jobs']) == 1, 'expected fio group reporting'
        job = payload['jobs'][0]
        assert job['error'] == 0, job['error']
        data = job['read' if 'read' in rw else 'write']
        row = {'case': name, 'jobs': workers, 'rw': rw, 'bs': bs,
               'file_mib_per_job': mib, 'io_bytes': data['io_bytes'],
               'total_ios': data['total_ios'], 'wall_seconds': seconds,
               'wall_mib_s': data['io_bytes'] / 1048576 / seconds,
               'fio_mib_s': data['bw_bytes'] / 1048576, 'fio_iops': data['iops'],
               'fio_runtime_ms': data['runtime'],
               'filesystem_cpu_seconds': filesystem_cpu,
               'mount_process_peak_rss_kib': peak_rss,
               'container_network_bytes': network_delta,
               'io_latency_ns': data.get('lat_ns'), 'sync': job.get('sync'),
               'fsync_policy': 'every-write' if every_sync else 'final' if final_sync else 'none',
               'raw_json': str(raw), 'setup': setup, 'success': True}
        result['results'].append(row)
        save()
        (work / 'active-profile.json').write_text(json.dumps({'case': name, 'state': 'done'}))
        print('DONE ' + json.dumps({k: row[k] for k in
              ['case', 'jobs', 'wall_seconds', 'wall_mib_s', 'fio_iops', 'total_ios']}), flush=True)
        return True

    def reads(workers, pattern, mib, rw, bs):
        fresh()
        paths = sorted(mount.glob(pattern + '.*'))
        assert len(paths) == workers, (pattern, paths)
        # fio closes its own descriptors after each invocation. These anchors
        # keep the shared session and its plaintext cache alive for pass two.
        anchors = [os.open(path, os.O_RDONLY) for path in paths]
        try:
            for state in ['fresh-mount', 'warm-open-handles']:
                if not fio(f'{rw}-{state}-{workers}', workers, pattern, rw, mib, bs):
                    return False
        finally:
            for descriptor in anchors:
                os.close(descriptor)

    try:
        subprocess.run([binary, 'format', *common], check=True, timeout=180)
        if not args.skip_stream and not args.random_only:
            fresh()
            block = os.urandom(1048576)
            digest = hashlib.sha256()
            begin = time.perf_counter()
            with open(mount / 'streaming', 'xb', buffering=0) as stream:
                for _ in range(args.stream_mib):
                    assert stream.write(block) == len(block)
                    digest.update(block)
                written = time.perf_counter()
                os.fsync(stream.fileno())
                committed = time.perf_counter()
            result['results'].append({'case': 'streaming-append-final-fsync', 'jobs': 1,
                                      'io_bytes': args.stream_mib * 1048576,
                                      'write_seconds': written - begin,
                                      'fsync_seconds': committed - written,
                                      'wall_seconds': committed - begin,
                                      'wall_mib_s': args.stream_mib / (committed - begin),
                                      'sha256': digest.hexdigest()})
            save()
            print('DONE ' + json.dumps(result['results'][-1]), flush=True)
            fresh()
            with open(mount / 'streaming', 'rb', buffering=0) as stream:
                for state in ['fresh-mount', 'warm-open-handle']:
                    stream.seek(0)
                    begin = time.perf_counter()
                    actual = hashlib.file_digest(stream, 'sha256').hexdigest()
                    seconds = time.perf_counter() - begin
                    assert actual == digest.hexdigest(), 'streaming read checksum mismatch'
                    result['results'].append({'case': 'streaming-read-' + state, 'jobs': 1,
                                              'io_bytes': args.stream_mib * 1048576,
                                              'wall_seconds': seconds,
                                              'wall_mib_s': args.stream_mib / seconds,
                                              'sha256': actual, 'verified': True})
                    save()
                    print('DONE ' + json.dumps(result['results'][-1]), flush=True)
        for workers in jobs:
            if not args.random_only:
                fresh()
                sequential = f'seq-final-{workers}'
                if fio(sequential, workers, sequential, 'write', args.seq_mib, '1M', final_sync=True):
                    reads(workers, sequential, args.seq_mib, 'read', '1M')
                fresh()
                fio(f'seq-every-{workers}', workers, f'seq-every-{workers}',
                    'write', args.seq_mib, '1M', every_sync=True, final_sync=True)
            for policy in ['final', 'every']:
                fresh()
                pattern = f'random-{policy}-{workers}'
                if not fio('seed-' + pattern, workers, pattern, 'write', args.random_mib,
                           '1M', final_sync=True, setup=True):
                    continue
                if policy == 'final':
                    reads(workers, pattern, args.random_mib, 'randread', '4k')
                fresh()
                fio('randwrite-' + policy + '-' + str(workers), workers, pattern,
                    'randwrite', args.random_mib, '4k', ios=args.random_ios,
                    every_sync=policy == 'every', final_sync=True)
        result['completed'] = True
    finally:
        try:
            stop()
        finally:
            mount_log.close()
            result['successful'] = (result.get('completed', False)
                                    and all(row.get('success', True) for row in result['results'])
                                    and not result.get('shutdown_errors'))
            save()
    print('Completed ' + args.label + ': ' + str(output), flush=True)


if __name__ == '__main__':
    main()
