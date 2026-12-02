# Paced small-write packing regression (2026-12-02)

This is a loopback correctness/packing comparison, not a mounted-filesystem or
remote-provider throughput benchmark. No real bucket was accessed. The baseline
is commit `78461a0`; the revised policy is on `feat/pack-flushing`.

The deterministic input is 64 MiB, written as 64 successive 1 MiB calls separated
by a 2 ms sleep, with 8 MiB authenticated records and a final commit. The Tokio
runtime has two workers; the fixture serves local HTTP S3 requests. All runs use
the debug test build. Each committed file is cold-read and checked byte for byte.

| Policy | Pack target | Data PUTs | Largest reservation sample | Write + commit time |
| --- | ---: | ---: | ---: | ---: |
| Original 1 ms timer | 64 MiB | 8 | 48 MiB | 10.75 s |
| Fill / barrier / resource flush | 16 MiB | 4 | 96 MiB | 9.53 s |
| Fill / barrier / resource flush | 32 MiB | 2 | 192 MiB | 9.76 s |
| Fill / barrier / resource flush | 64 MiB | 1 | 192 MiB | 15.39 s |

Reservations were sampled after each write, including inode/session accounting;
rounded values are not a continuous peak measurement. Times are single-run local
debug observations, excluding cold-read verification. CPU, scheduling and local
HTTP costs dominate; these numbers do not predict R2/MinIO throughput.

The selected policy removes the fixed timer. Full packs start immediately;
commit/fsync closes its pending pack before waiting. A full upload window also
flushes an unjoinable pending pack. Snapshot-memory pressure first waits for an
existing upload; if none is running, it flushes the pending pack and waits.
The normal allocation ceiling preserves the existing 25% work headroom. A budget
that cannot fit a single snapshot still fails without publishing local changes.

The default target is 32 MiB: it reduces this workload from eight PUTs to two,
with similar observed completion time to 16 MiB and half the per-pack reservation
of 64 MiB (about 96 versus 192 MiB). Explicit 64 MiB packs remain available for
workloads favoring fewer requests. This is a conservative default, not a claim of
optimal remote-provider throughput. The on-disk format and record size are unchanged.

Reproduce the revised comparison:

```sh
cargo test --locked --lib paced_small_writes_fill_a_pack_before_upload -- --nocapture
cargo test --locked --lib volume::session::tests::packs
```

Additional regression tests cover partial-pack barriers, a full upload window,
small memory budgets with blocked uploads, waiting for uploads from another
inode without inheriting its error, and preserving the next pack while a running
upload can release memory. Existing tests cover concurrent-inode coalescing,
shared-pack failures, CAS retries, source validation and sharing-copy contents.
