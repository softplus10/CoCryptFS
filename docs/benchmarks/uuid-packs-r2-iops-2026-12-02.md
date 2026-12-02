# UUID pack R2 IOPS comparison — 2026-12-01–02 (JST)

A contemporaneous R2 pair compares the preserved inode v8 slice binary with the
same inode v9 UUID pack binary used in the [MinIO IOPS comparison](uuid-packs-minio-iops-2026-12-01.md).

Unlike MinIO, this R2 pair shows mixed changes. Final-only fsync IOPS changed
by +65.7% / -23.9% / -8.7% for 1/4/8 workers. Every-write fsync changed by
-9.3% / -0.5% / +28.0%. A consistent R2 improvement is not established.

Initial 16 MiB file creation/write with the same baseline binary took 7.03 s
in one single-worker seed profile and 47.82 s in the other. This variation is
much larger than local MinIO variation. The pair cannot isolate network/provider
conditions from pack upload concurrency or other implementation effects.

## Method and limits

- Baseline: `f52f71c331c56823a2327c0b0078f9b12fcbd934`; SHA-256 `71d1341a46aa9188fee7d524d2cd74a813bbe7507ad25709ff63325a82ebd280`.
- Current: `feat/uuid-data-packs` working tree on `8ec5728c97256e459f143527f00c766c31b71f95`; SHA-256 `8df162efe79251f35ecd8a94e5680f9885b165280e0836a29dac5b77f364243b`.
- Intel(R) Core(TM) Ultra 7 155H; Linux `6.12.0-264.21.1.el10_3.x86_64`; `fio-3.41`; both binaries are release builds with thin LTO / one codegen unit.
- Started (JST): 2026-12-01T23:34:59.912212+09:00; finished: 2026-12-02T00:11:35.843584+09:00.
- One run per version on the same user-provided R2 test bucket and client, current first then baseline. This is not a repeated-run median; network/provider conditions can vary between and within runs.
- 4/1/8 workers, each on a separate seeded 16 MiB file; psync, iodepth 1, 4 KiB I/O, buffered I/O, seed 42.
- 256 overwrites per worker (1 MiB user writes per worker), with every-write fsync or final-only fsync. Both policies also set end_fsync. Same count/settings as the MinIO IOPS comparison; older R2 reports used only 32 writes/job and are not directly comparable.
- Read passes cover each whole 16 MiB file. Fresh mount clears filesystem sessions; backend caches are not flushed and the pass itself warms local data. Warm pass retains anchor descriptors.
- Chunk target 8 MiB, per-file parallelism 8, memory 2,048 MiB, spool 4,096 MiB and S3 request limit 64.
- IOPS are fio-reported and aggregate across workers. Whole-process wall time includes remote opens/stat/close and startup/teardown; wall IOPS are separately included in CSV.
- Client eth0 RX/TX counters include metadata, TLS/HTTP, TCP ACKs and retransmissions over the whole fio invocation. They are not separate plaintext data counters; loopback is not added.
- 24 measured profiles and 12 seed-write profiles completed with no fio or mount-shutdown errors.

## IOPS

| Profile | Workers | v8 slices | v9 packs | Ratio |
| --- | ---: | ---: | ---: | ---: |
| `randwrite-every` | 1 | 1.44 | 1.31 | 0.91× |
| `randwrite-final` | 1 | 24.24 | 40.16 | 1.66× |
| `randread-fresh-mount` | 1 | 1,098.42 | 816.10 | 0.74× |
| `randread-warm-open-handles` | 1 | 5,826.46 | 5,809.93 | 1.00× |
| `randwrite-every` | 4 | 5.38 | 5.35 | 0.99× |
| `randwrite-final` | 4 | 88.87 | 67.60 | 0.76× |
| `randread-fresh-mount` | 4 | 2,029.73 | 1,930.48 | 0.95× |
| `randread-warm-open-handles` | 4 | 27,629.01 | 13,641.97 | 0.49× |
| `randwrite-every` | 8 | 7.54 | 9.65 | 1.28× |
| `randwrite-final` | 8 | 129.39 | 118.12 | 0.91× |
| `randread-fresh-mount` | 8 | 1,334.31 | 1,713.00 | 1.28× |
| `randread-warm-open-handles` | 8 | 21,686.30 | 18,164.08 | 0.84× |

First-pass reads include cache hits after initial remote downloads; they are not
a remote cache-miss IOPS benchmark. Warm read fio runtime still includes metadata
operations associated with the retained session. Final-only writes batch all 256
writes/job into one durability barrier, and do not provide per-write durability.

## Every-write fsync latency and wall time

| Workers | v8 p95 ms | v9 p95 ms | v8 fio wall s | v9 fio wall s |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1,002.44 | 1,098.91 | 179.67 | 198.51 |
| 4 | 1,002.44 | 1,027.60 | 196.47 | 199.54 |
| 8 | 1,803.55 | 1,199.57 | 285.43 | 224.42 |

## Verification and cleanup

The separate current-version probe batches 34 positioned 4 KiB changes, including
one crossing an 8 MiB boundary, then truncates to 12 MiB + 123 bytes and extends
back to 16 MiB. A SHA-256 check after a fresh mount verifies retained slices,
record Range GETs and zero holes. This probe is outside timed profiles.

Verified SHA-256: `282500405e9c92241d8d02e7a67fa06190d8514eb8c2f8456bd492bfed018b9b`.

After all mounts closed, cleanup used individual DeleteObject requests followed by DeleteObjects batches ([R2 compatibility](https://developers.cloudflare.com/r2/api/s3/api/)). Only exact keys returned for this run’s two generated UUID prefixes were deleted. Both prefixes were listed again and contained zero remaining objects. No bucket-wide deletion was used. Counts of the earlier in-flight individual deletions are not combined with the final batch counts.

## Reproduction and artifacts

Configure the test R2 endpoint/bucket through the usual S3_* environment and run
each binary once in the order above, with a separate work/output path:

```sh
python3 scripts/bench-fio.py \
  --binary /path/to/cocryptfs --password-file /path/to/password \
  --label r2-packs-1 --jobs 4,1,8 --random-only --random-ios 256 \
  --memory-mib 2048 --timeout 900 --continue-on-error \
  --work-dir /tmp/r2-packs-1 --output /tmp/r2-packs-1.json
```

[Per-profile CSV](uuid-packs-r2-iops-2026-12-02.csv) retains all 24 measured rows.
Full fio JSON, command arrays, source hash manifest, logs, readback and prefix
cleanup reports remain in `.runtime/packs-iops-r2-20261201/`. The preserved
binaries are under `.runtime/packs-iops-20261201/bin/`. The owned local test
container was removed after verification and cleanup.
