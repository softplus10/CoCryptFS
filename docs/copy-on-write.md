# Whole-file copy-on-write clones

`cocryptfs clone SOURCE DESTINATION` creates a regular file in the same volume,
sharing the source's committed immutable data records. Both paths are relative
to the volume root; one leading `/` is accepted. For example, with the usual S3
connection environment configured:

```sh
cocryptfs clone documents/source.bin documents/copy.bin \
  --prefix test/ --password-file /private/password
```

Omitting `--password-file` prompts privately. `--slot UUID` selects a keyslot when
the volume has multiple slots. Parent directories must exist. Existing destination
entries are never replaced. Dot/parent/empty path components are rejected, and
symlinks are not followed. Directory and symlink cloning are unsupported.

The library entry point is `Volume::clone_file(source_id, parent_id, name)`.
The CLI is an authenticated volume administration operation, using the volume's
S3 credentials/master key; it is not governed by a mounted user's local DAC checks.
This first implementation does not add FUSE FICLONE/FICLONERANGE or range-copy
callbacks or sharing grants. Persistent [offline snapshots](offline-snapshots.md)
copy the committed metadata tree separately and reuse the same data records.

## Keys and record identity

Inode v10 regular-file bodies contain `data: Some(DataContext { id, key })`.
Directories and symlinks contain `None`. The data ID is a nonzero random UUID;
the key is an independent random 32-byte secret. Both live inside the encrypted
inode body. The data key is not separately wrapped there and is never stored in
pack records. In-memory contexts redact keys in Debug and zeroize on drop.

Each clone receives a fresh inode ID and inode key. It copies the source's
data context and extent references. The data-record key derives from the data
key via HKDF label `CoCryptFS/v1/data-record`; metadata pages retain the inode-key
derived `CoCryptFS/v1/data-chunk` key. Record AAD schema 2 binds the stable data ID,
filesystem ID, actual pack object key, record offset, suite, nonce and plaintext
length. It excludes the inode ID, logical file offset and generation. Thus a
clone can authenticate the original ciphertext with its independent inode identity.

Subsequent writes on either file use that retained data context, fresh nonces,
and new immutable records. Updating either file's extents, size, metadata or
mutation history affects only that file's inode. A clone starts at generation
zero with empty history and link count one; uid/gid/mode/atime/mtime are copied,
and creation/ctime are set to the clone time. Hard links to the source are unaffected.
Inline files copy their small contents into the new encrypted inode body;
sparse holes remain holes.

## Publication and concurrency

The operation loads one committed source version and authenticates its metadata.
If concurrent source updates retire index pages during loading, the normal bounded
missing-page refresh retries against a newer source version. Once metadata is
loaded, later source changes do not alter the copy. Uncommitted writes in another
process or mount are excluded; fsync them before invoking clone if needed.

Data records are neither fetched nor uploaded. Large extent indexes are materialized
under the normal memory budget and rebuilt into private pages with the new inode
key. Cloning is proportional to extent metadata, not file bytes; it is not a
constant-time index-root clone. Index roots/pages are not shared, so normal source
page retirement remains safe.

All clone index pages upload before a create-only inode PUT. Only then is the
destination entry published by the existing directory CAS. Competing creates
cannot overwrite an existing name. A failure can leave an unreachable inode or
index pages for offline GC; there is no cross-object transaction/recovery log.
Clones retain no runtime dependency on the source inode.

## Reclamation and compatibility

Runtime commits retain data packs. Exclusive offline GC marks pack references
from all reachable files, including clones, and only deletes a pack after its
last reachable reference disappears. Deleting or overwriting the source cannot
reclaim records still referenced by a clone. Dead records inside live packs
remain until a future compactor is implemented.

Inode envelopes/bodies are v10, record AAD uses schema 2. Header v4, directory
payloads, metadata chunk v2 and file-index page v3 stay unchanged. Inode v1–v9
volumes are rejected; no in-place migration is provided.

Loopback tests cover both cipher suites, zero data I/O during clone, overlapping
independent writes, truncate/re-extension, inline/empty/sparse files, clone chains,
reopening a volume, private indexes after source page retirement, failed and
competing publications, and offline GC through the last clone reference.
