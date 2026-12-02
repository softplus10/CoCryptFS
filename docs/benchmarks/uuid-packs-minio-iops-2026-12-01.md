# UUID pack MinIO IOPS comparison — 2026-12-01

Paired local MinIO measurements compare inode v8 partial-object references with
the inode v9 UUID pack working tree. This run measures 4 KiB random I/O only.

Final-only fsync writes improved 5.28–6.89× in fio-reported IOPS. Every-write
fsync was essentially unchanged with four/eight workers; the single-worker case
fell 11.0%, from 65.29 to 58.09 IOPS. The change benefits batching, with no general
improvement established for individually durable writes.

The final-only current profiles last just 51–214 ms inside fio. Including whole
fio process wall time gives a smaller 1.75–2.21× final-only improvement. These are
bounded batch measurements, not sustained random-write IOPS as metadata grows.
The configured 1 ms partial-pack coalescing window is a possible contributor to
single-worker sync overhead; this comparison does not isolate its causal effect.

## Method

- Baseline: `f52f71c331c56823a2327c0b0078f9b12fcbd934` (preserved release binary from the chunk-slice comparison).
- Current: `feat/uuid-data-packs` working tree on `8ec5728c97256e459f143527f00c766c31b71f95`.
- SHA-256, baseline: `71d1341a46aa9188fee7d524d2cd74a813bbe7507ad25709ff63325a82ebd280`.
- SHA-256, current: `8df162efe79251f35ecd8a94e5680f9885b165280e0836a29dac5b77f364243b`.
- Intel(R) Core(TM) Ultra 7 155H; Linux `6.12.0-264.21.1.el10_3.x86_64`; `fio-3.41`; `rustc 1.100.0 (0ef1bc386 2026-11-09)`.
- `minio version DEVELOPMENT.GOGET (commit-id=DEVELOPMENT.GOGET)`; one MinIO process on private container loopback.
- Both release builds use thin LTO and one codegen unit. Same driver and machine, separate new encrypted volume per run.
- Order: slices-1, packs-1, packs-2, slices-2, slices-3, packs-3. Three repetitions per version.
- 1/4/8 workers, one separate 16 MiB file per worker; 4 KiB I/O, psync, iodepth 1, buffered I/O, seed 42.
- Writes: 256 overwrites per worker (1 MiB user data per worker), fresh seeded files per policy. Every-write fsync also sets end_fsync; final-only fsync batches all writes.
- Read passes cover the complete 16 MiB/job. A fresh mount resets filesystem sessions, but host/MinIO caches are retained; the first pass warms the file as it proceeds. Second pass keeps anchor descriptors open.
- Chunk target 8 MiB, parallelism 8, memory budget 2,048 MiB, default spool budget 4,096 MiB and request limit 64.
- 72 successful measured profiles and 36 successful seed-write profiles; no R2 tests in this run.
- Tables show medians of three run-level results. IOPS are aggregate across workers and reported by fio; process startup/teardown is separately recorded in CSV as wall IOPS.
- This run uses 256 writes/job rather than the previous report’s 32; do not directly compare these absolute values with that older workload. Short cached/final-only profiles still have launch and millisecond-resolution sensitivity.

## IOPS

| Profile | Workers | v8 slices | v9 packs | Ratio |
| --- | ---: | ---: | ---: | ---: |
| `randwrite-every` | 1 | 65.29 | 58.09 | 0.89× |
| `randwrite-final` | 1 | 688.17 | 4,740.74 | 6.89× |
| `randread-fresh-mount` | 1 | 39,384.62 | 40,156.86 | 1.02× |
| `randread-warm-open-handles` | 1 | 85,333.33 | 97,523.81 | 1.14× |
| `randwrite-every` | 4 | 134.01 | 140.20 | 1.05× |
| `randwrite-final` | 4 | 1,630.57 | 8,827.59 | 5.41× |
| `randread-fresh-mount` | 4 | 111,455.78 | 119,591.24 | 1.07× |
| `randread-warm-open-handles` | 4 | 207,392.41 | 188,321.84 | 0.91× |
| `randwrite-every` | 8 | 195.57 | 194.71 | 1.00× |
| `randwrite-final` | 8 | 1,937.56 | 10,240.00 | 5.28× |
| `randread-fresh-mount` | 8 | 112,219.18 | 106,389.61 | 0.95× |
| `randread-warm-open-handles` | 8 | 186,181.82 | 215,578.95 | 1.16× |

`fresh-mount` read IOPS describe a whole first pass, including later cache hits;
they are not per-request remote cache-miss IOPS. Warm values measure the retained
local session cache through FUSE. Final-only writes include their configured end
fsync in fio runtime and do not establish per-write remote durability.

## Sync latency and small-write traffic

Percentiles below are medians of run-level p95 values, not pooled percentiles.
Loopback RX observes the total HTTP traffic once; do not add loopback RX and TX.

| Workers | v8 fsync p95 ms | v9 fsync p95 ms | v8 traffic MiB | v9 traffic MiB |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 17.43 | 20.05 | 4.30 | 4.28 |
| 4 | 35.39 | 34.87 | 17.26 | 16.83 |
| 8 | 52.17 | 49.55 | 34.67 | 33.87 |

## Reproduction and artifacts

Build both revisions separately and preserve their binaries. Configure a disposable
MinIO bucket through the usual S3_* environment, then run each label in the order above:

```sh
python3 scripts/bench-fio.py \
  --binary /path/to/cocryptfs --password-file /path/to/password \
  --label packs-1 --work-dir /tmp/packs-1 --output /tmp/packs-1.json \
  --random-only --random-ios 256 --memory-mib 2048 --timeout 300
```

[Per-run CSV](uuid-packs-minio-iops-2026-12-01.csv) contains all measured rows.
Full fio JSON, commands, logs, source SHA-256 manifest, run metadata and both
binaries are retained under `.runtime/packs-iops-20261201/`. Disposable MinIO
data and the owned test container are removed after measurement.
