# R2 chunk-slice filesystem benchmark — 2026-12-01

The current inode v8 implementation completed all 27 measured profiles on the
user-provided R2 test bucket. For 512 KiB of four-worker 4 KiB writes with fsync
after every write, measured client RX + TX was 1.38 MiB, compared with
2.57 GiB in the previous inode v7 run: 1909× less traffic
(99.948% reduction). Whole fio invocation time fell from
365.10 s to 37.59 s. The earlier one-worker timeout and eight-worker
connection-reset cases both completed in this run.

## Method and comparison limits

- One R2 run; current source at `4ccff342942ab8b07b932aa51d8469ffcdae8f76`. The binary is the same
  functional code built at `f52f71c`, SHA-256
  `71d1341a46aa9188fee7d524d2cd74a813bbe7507ad25709ff63325a82ebd280`; intervening commits only add benchmark tooling/reports.
- Historical R2 baseline: `dfbdaafdc800b3252d7fc13ddeff04b31e4b66b0`, from the
  earlier 2026-12-01 benchmark. This is not a contemporaneous paired A/B test or
  a median of repeated R2 runs. Network/provider load can affect latency and
  throughput; the [MinIO comparison](chunk-slices-minio-2026-12-01.md) uses paired
  three-run measurements.
- Same fio command builder and workload settings as `scripts/bench-fio.py`:
  `fio-3.41`, psync, iodepth 1, buffered I/O, random seed 42.
- Memory 2,048 MiB, spool 4,096 MiB, chunk target 8 MiB, per-file parallelism 8,
  shared S3 request limit 64. The filesystem's usual memory default is 512 MiB;
  this run does not validate eight writers at that default.
- Jobs 4/1/8, with every-fsync random writes first, sequential cases afterward,
  and streaming last. Only profile order changed from the standard script.
- Sequential files: 64 MiB/job, 1 MiB I/O. Random files: 16 MiB/job, 4 KiB I/O,
  32 overwrites/job. Streaming file: 512 MiB.
- Fresh mounts clear client sessions, not R2/backend caches. Warm fio passes hold
  anchor descriptors but fio still opens/closes its own descriptors and performs
  remote metadata operations. Their whole invocation time is not network-free.
- RX/TX are private container eth0 deltas over each complete fio invocation,
  including metadata, HTTP/TLS, TCP ACKs and setup/teardown requests. No loopback
  traffic is added. These are wire counters, not plaintext chunk byte counters.
- fio IOPS measures its I/O runtime; wall time also includes process/file
  setup/teardown. Periodic fsync p95 is separate from write-call latency. The
  four-worker every-fsync histogram contains 124 periodic fsync samples; final
  end_fsync also contributes to runtime.

## Four-worker 512 KiB overwrite case

| Metric | Historical inode v7 | Current inode v8 | Unit |
| --- | ---: | ---: | --- |
| Client RX (responses, ACKs, etc.) | 1,562.21 | 0.25 | MiB |
| Client TX (data, inode metadata, requests, etc.) | 1,064.83 | 1.13 | MiB |
| RX + TX | 2,627.05 | 1.38 | MiB |
| Whole fio invocation | 365.10 | 37.59 | s |
| fio-reported write + fsync throughput | 0.36 | 4.18 | IOPS |
| Periodic fsync p95 | 5,872.03 | 1,518.34 | ms |

The TX total is now approximately 1.13 MiB instead of approximately 1.04 GiB.
Encrypted chunk overhead, inode metadata and protocol traffic account for the difference from the 512 KiB user
payload. The observed RX total is smaller than one old 8 MiB data object,
consistent with removing whole-object downloads on this write path.

Wire traffic fell much more than elapsed time: an fsync still uploads new data
and conditionally publishes the inode through remote requests. This run does not
isolate the remaining network/service/request scheduling latency.

## Every-fsync random writes by concurrency

| Jobs | User bytes | Historical wall time | Current wall time | Current fio IOPS | Current RX + TX |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 128 KiB | failed | 28.66 s | 1.23 | 0.34 MiB |
| 4 | 512 KiB | 365.10 s | 37.59 s | 4.18 | 1.38 MiB |
| 8 | 1024 KiB | failed | 39.33 s | 9.92 | 2.76 MiB |

Historical failed cases remain failures in the CSV rather than being assigned
zero throughput. Their earlier errors were an 8 MiB PUT operation timeout for one
worker and a PUT connection reset for eight workers. Current success on one run
does not establish that transient provider failures can never recur.

## All end-to-end throughput profiles

MiB/s from total user bytes divided by whole invocation/stream wall time. fio-only
runtime bandwidth, latency, CPU, RSS and separate RX/TX counters are retained in
the CSV. These wall-time values include remote opens/stat/close and sync barriers.
Several read/append cases are slower than the historical run; the single-run,
noncontemporaneous comparison does not establish their cause.

| Profile | Historical MiB/s | Current MiB/s |
| --- | ---: | ---: |
| `randwrite-every-4` | 0.00 | 0.01 |
| `randread-fresh-mount-4` | 3.55 | 6.61 |
| `randread-warm-open-handles-4` | 10.11 | 7.73 |
| `randwrite-final-4` | 0.01 | 0.05 |
| `seq-final-4` | 6.45 | 6.14 |
| `read-fresh-mount-4` | 7.78 | 5.17 |
| `read-warm-open-handles-4` | 39.46 | 36.19 |
| `seq-every-4` | 3.63 | 3.21 |
| `randwrite-every-1` | failed | 0.00 |
| `randread-fresh-mount-1` | 3.09 | 4.08 |
| `randread-warm-open-handles-1` | 5.78 | 5.78 |
| `randwrite-final-1` | 0.02 | 0.03 |
| `seq-final-1` | 5.31 | 5.00 |
| `read-fresh-mount-1` | 5.94 | 4.46 |
| `read-warm-open-handles-1` | 22.71 | 21.92 |
| `seq-every-1` | 1.10 | 1.09 |
| `randwrite-every-8` | failed | 0.03 |
| `randread-fresh-mount-8` | 2.25 | 3.95 |
| `randread-warm-open-handles-8` | 9.25 | 9.35 |
| `randwrite-final-8` | 0.01 | 0.06 |
| `seq-final-8` | 5.74 | 6.18 |
| `read-fresh-mount-8` | 5.48 | 5.04 |
| `read-warm-open-handles-8` | 38.08 | 33.82 |
| `seq-every-8` | 3.60 | 5.70 |
| `streaming-append-final-fsync` | 8.94 | 8.62 |
| `streaming-read-fresh-mount` | 5.45 | 5.78 |
| `streaming-read-warm-open-handle` | 1140.90 | 1051.13 |

## Verification, artifacts and cleanup

All 27 measured profiles and six seed-write profiles completed without fio I/O or
mount-shutdown errors. The 512 MiB streaming file's SHA-256 matched after remount
and on the warm-handle read. A separate 16 MiB deterministic file also passed
three partial overwrites (including one crossing an 8 MiB boundary), truncate to
12 MiB + 123 bytes, re-extension to 16 MiB with zeroes, and a full SHA-256 check
after a fresh mount. This readback probe is separate from the timed fio profiles.

[Historical/current CSV](chunk-slices-r2-2026-12-01.csv) contains all 54 rows.
Full fio JSON, exact per-profile command arrays, logs and settings remain locally
under `.runtime/chunk-slices-r2-20261201/`. The random-first runner uses the same
commands as the repository's fio script; `--jobs 4,1,8 --memory-mib 2048` reproduces
the workload set with the standard script's default profile order.

Only this run's generated UUID prefix was swept after all its FUSE handles and
mounts closed. Cleanup deleted 1938 objects
(2738295840 listed bytes), then verified zero objects
remaining under that prefix. No bucket-wide or unrelated-prefix deletion was used.
The temporary local benchmark container was removed after cleanup.
