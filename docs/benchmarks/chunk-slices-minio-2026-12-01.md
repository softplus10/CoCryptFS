# MinIO chunk-slice comparison — 2026-12-01

Partial-object references remove the old whole-chunk rewrite/download amplification.
For four workers doing 32 positioned 4 KiB overwrites each with fsync after every
write (512 KiB total user data), median loopback traffic fell from
2580.47 MiB to 1.25 MiB
(2059× less, 99.951% reduction). Median fio throughput rose
4.29×. This does not imply the
same improvement for every workload: several sequential/cached profiles declined.

## Method

- Before: `dfbdaafdc800b3252d7fc13ddeff04b31e4b66b0`; after: `f52f71c331c56823a2327c0b0078f9b12fcbd934`.
- Exact preserved before binary matches the earlier benchmark SHA-256:
  `66e7e728d4bcb56961d4add677942cceffda380978b6da149b4066b7dcbdbfc4`.
- After binary SHA-256: `71d1341a46aa9188fee7d524d2cd74a813bbe7507ad25709ff63325a82ebd280`.
- Intel(R) Core(TM) Ultra 7 155H; 22 logical CPUs; Linux `6.12.0-264.21.1.el10_3.x86_64`.
- `fio-3.41`; `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `minio version DEVELOPMENT.GOGET (commit-id=DEVELOPMENT.GOGET)`.
- Release builds with the repository's thin LTO / one codegen unit settings.
- Same MinIO process and private container loopback; separate new volume/prefix
  for every run. No R2 or other remote storage was used.
- Order: before-1, after-1, after-2, before-2, before-3, after-3.
- Jobs 1/4/8; chunk target 8 MiB; per-file parallelism 8; mount memory 2,048 MiB;
  spool 4,096 MiB; shared S3 request limit 64. The normal memory default remains
  512 MiB; these runs do not establish that eight writers fit that default.
- Sequential files: 64 MiB/job, 1 MiB I/O. Random files: 16 MiB/job, 4 KiB I/O;
  32 overwrites/job, seed 42. Streaming file: 512 MiB.
- `psync`, iodepth 1, buffered I/O. Fresh mount clears filesystem sessions but
  does not flush host/MinIO caches. Warm reads retain anchor file descriptors.
- Each version completed 27 measured profiles × 3 runs, excluding seed writes:
  162 successful measured results. Streaming read SHA-256 checks passed.
- Values below are medians of three run-level results. Percentiles are medians
  of run-level fio percentiles, not pooled latency distributions. Every-sync
  four-worker runs have 124 periodic-fsync samples each; final end_fsync time is
  also included in runtime. This is an exploratory short-run comparison.

## Primary results

Four-worker small-write rows refer to the 512 KiB workload above. Streaming rows
use one file/worker. The traffic metric includes metadata, requests, responses and
TCP overhead. Loopback RX and TX each observe the same total traffic; only RX is
used, never RX + TX. This is not a separate client-upload byte counter and is not
directly interchangeable with the earlier R2 eth0 direction counters.

| Metric | Before | After | Unit |
| --- | ---: | ---: | --- |
| Loopback traffic | 2580.47 | 1.25 | MiB |
| 4 KiB write + fsync | 26.98 | 115.63 | IOPS |
| Periodic fsync p95 | 147.85 | 43.78 | ms |
| fio process wall time | 5.18 | 1.67 | s |
| Filesystem process CPU | 9.90 | 0.15 | CPU s |
| Mount process peak RSS | 105.15 | 74.10 | MiB |
| 512 MiB streaming write + final fsync | 378.37 | 372.79 | MiB/s |
| 512 MiB streaming read, fresh mount | 241.95 | 401.86 | MiB/s |
| 512 MiB streaming read, warm handle | 996.45 | 863.23 | MiB/s |

The 4 KiB + fsync IOPS ranges were 23.76–27.22 before and
67.90–149.53 after. Whole fio invocation wall time improved
3.10×, less than the
fio IOPS ratio because process startup/teardown matters for short runs.

512 MiB streaming write throughput changed -1.5%.
Single-worker sequential write with fsync per 1 MiB changed
-20.8%,
and warm streaming reads changed
-13.4%.
These declines are included rather than treating slice references as a universal
throughput improvement. Three short runs do not isolate their cause or establish
long-run regression significance. Large gains are concentrated in partial overwrites.

## All throughput profiles

MiB/s. fio profiles use fio-reported bandwidth (including their configured sync
barriers); streaming profiles use end-to-end wall time. fio launch overhead is
separately present in the raw CSV's wall-time columns.

| Profile | Before MiB/s | After MiB/s | Change |
| --- | ---: | ---: | ---: |
| `streaming-append-final-fsync` | 378.37 | 372.79 | -1.5% |
| `streaming-read-fresh-mount` | 241.95 | 401.86 | +66.1% |
| `streaming-read-warm-open-handle` | 996.45 | 863.23 | -13.4% |
| `seq-final-1` | 263.37 | 326.53 | +24.0% |
| `read-fresh-mount-1` | 402.52 | 537.82 | +33.6% |
| `read-warm-open-handles-1` | 1684.21 | 1488.37 | -11.6% |
| `seq-every-1` | 34.28 | 27.14 | -20.8% |
| `randread-fresh-mount-1` | 150.94 | 161.62 | +7.1% |
| `randread-warm-open-handles-1` | 313.73 | 347.83 | +10.9% |
| `randwrite-final-1` | 0.80 | 1.30 | +62.5% |
| `randwrite-every-1` | 0.04 | 0.18 | +397.6% |
| `seq-final-4` | 565.12 | 519.27 | -8.1% |
| `read-fresh-mount-4` | 787.69 | 955.22 | +21.3% |
| `read-warm-open-handles-4` | 5019.61 | 5333.33 | +6.3% |
| `seq-every-4` | 87.10 | 78.79 | -9.5% |
| `randread-fresh-mount-4` | 500.00 | 450.70 | -9.9% |
| `randread-warm-open-handles-4` | 901.41 | 1066.67 | +18.3% |
| `randwrite-final-4` | 1.83 | 4.63 | +152.8% |
| `randwrite-every-4` | 0.11 | 0.45 | +328.5% |
| `seq-final-8` | 457.55 | 622.11 | +36.0% |
| `read-fresh-mount-8` | 763.04 | 825.81 | +8.2% |
| `read-warm-open-handles-8` | 4785.05 | 5688.89 | +18.9% |
| `seq-every-8` | 61.46 | 132.95 | +116.3% |
| `randread-fresh-mount-8` | 479.40 | 547.01 | +14.1% |
| `randread-warm-open-handles-8` | 609.52 | 895.10 | +46.9% |
| `randwrite-final-8` | 1.77 | 6.13 | +246.0% |
| `randwrite-every-8` | 0.09 | 0.78 | +723.6% |

## Direct S3 baseline

512 MiB, 8 MiB objects, eight concurrent requests; GET verifies complete payloads.
These measurements omit FUSE, encryption and local spooling.

| Point | PUT MiB/s | Verified GET MiB/s |
| --- | ---: | ---: |
| s3-baseline-start | 591.24 | 1688.96 |
| s3-baseline-end | 572.73 | 1786.88 |

## Reproduction and artifacts

Build the two source revisions separately with the same toolchain and retain both
binaries. Use the current `scripts/bench-fio.py` as the driver for both. Configure a
disposable MinIO bucket using the repository's normal `S3_*` environment, then run:

```sh
python3 scripts/bench-fio.py \
  --binary /path/to/selected/cocryptfs \
  --password-file /path/to/password \
  --label after-1 \
  --work-dir /tmp/cocryptfs-after-1 \
  --output /tmp/cocryptfs-after-1.json \
  --memory-mib 2048
```

Use unique work/output paths for every run. Run versions in the order above.
The before client uses inode v7, the after client inode v8; every run formats its
own new volume, so incompatible volumes are never shared between versions.

[Per-run results CSV](chunk-slices-minio-2026-12-01.csv) contains all 162 measured
rows, including CPU time, RSS, traffic and latency. Full fio JSON, commands, logs,
binaries and comparison JSON are retained locally under
`.runtime/chunk-slices-bench-20261201/`. The owned MinIO dataset and temporary
container are removed after measurement; they are not needed to inspect results.
