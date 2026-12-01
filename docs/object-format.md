# Inode v8 and data-chunk v2 formats

Experimental; inode v1–v7 are rejected. Inode v8 replaces whole-chunk runs with partial-object slice extents, retaining encrypted file extent/version trees, sparse holes,
link counts, symbolic links, directory leases and numeric POSIX metadata. Header remains v4.
Code lives in `src/format/{header,inode,data_chunk}.rs`. The experimental
[S3/FUSE layer](s3-fuse.md) implements inline directory entries and conditional
object publication and basic POSIX metadata. Multi-object transactions remain deferred.

## Inode envelope

`COCFSINO` + the 16-byte framing convention in [header format](header-format.md),
version 8, followed by canonical Postcard:

```
InodeObject {
  wrapped_inode_key: SealedRegion,
  protected: SealedRegion,          // profile shared by inode body AND its chunks
  extensions: Vec<Extension>,
}
```

The random 32-byte inode key is wrapped using a master-key-derived wrapping key.
Distinct body and chunk keys are derived from that inode key using HKDF. Wrapping
and body profiles are independently described by the envelope. Creation currently
uses the selected AEAD for both. Both supported AEADs are allowed for wrapping.

Decrypted body has its own `COCFSINB` frame, version 8:

```
InodeBody {
  id: [u8;16], kind:u8, generation:u64,
  content: InodeContent,
  metadata: Metadata,
  lease: Option<DirectoryLease>,
  deleted:bool, nlink:u32,
  mutations:Vec<Mutation>,
  extensions: Vec<Extension>,
}
DirectoryLease { owner:[u8;16], expires_at:Timestamp }
Mutation { generation:u64, size_changed:bool, attribute_fields:u8, ranges:Vec<(u64,u64)> }
InodeContent = Inline(Vec<u8>) | Chunks(ChunkedContent) | Indexed(FileRoot)
ChunkedContent {
  naming: NamingConfig,             // per-file secret, not the global naming key
  size:u64,
  extents:Vec<ChunkSlice>,
}
ChunkSlice {
  offset:u64, len:u32,               // logical file range
  allocation:[u8;16], index:u64,     // physical object identity
  chunk_offset:u32, chunk_len:u32,   // source offset and complete plaintext length
}
```

Postcard enum tags: Inline=0, Chunks=1, Indexed=2. Kind: file=1, directory=2,
symlink=3. Chunks and Indexed are regular-file-only. Directory payload encoding
is specified in the [S3/FUSE guide](s3-fuse.md).

Extents are ordered and nonoverlapping, within the authenticated file size.
Gaps read as sparse zeroes and require no objects or hole descriptors. Empty files
use Inline([]); a large all-hole file has an empty extent list. Each slice must
fit its source object (`chunk_offset + len <= chunk_len`); references to the same
physical object must agree on `chunk_len`. Naming inputs are allocation ID and
chunk index, independent of logical position and inode generation.

Flat representation limits: inode frame <=1 MiB, inline <=64 KiB, at most 4,096
extents, logical size <=i64::MAX. A physical chunk has 1 byte through 64 MiB
plaintext (format safety bound); the current writer uses an 8 MiB target by
default and never pads smaller writes. Publication promotes files to the
[file index](file-index.md) before the flat limits are reached. Object extensions
have at most 4,096 bytes each and otherwise follow the header extension rules.

For an 8 MiB object A with a 4 KiB overwrite at 1 MiB, the next inode contains:

```text
file [0, 1 MiB)              -> A [0, 1 MiB)
file [1 MiB, 1 MiB + 4 KiB)  -> B [0, 4 KiB)       # new object
file [1 MiB + 4 KiB, 8 MiB)  -> A [1 MiB + 4 KiB, 8 MiB)
```

Only B uploads; writing this patch requires no GET of A. New data uploads before
the inode's If-Match CAS. A remains live until its final reference disappears.
Adjacent slices of the same physical object with contiguous source offsets are
merged. Automatic data compaction is not performed on fsync. Slice fragmentation
and small-object request counts remain separate tradeoffs.

AEAD authenticates complete objects: a cold read still downloads/decrypts all of
A before selecting bytes. A read request groups slices by physical object and
fetches each once. Flat reads cache all mapped slices of a fetched object; indexed
reads group the references found in visited leaves. Separate cold index paths can
therefore fetch a shared object again. This is not authenticated S3 Range reading.

## Complete object hierarchy

```text
Volume header (v4)
├── filesystem_id, keyslots -> master key
└── encrypted config -> root_inode, global naming config
    └── inode object (v8; ETag CAS)
        ├── wrapped_inode_key
        ├── protected (encrypted InodeBody)
        │   ├── id, kind, generation
        │   ├── metadata: uid, gid, mode, atime, mtime, ctime, created
        │   ├── lease?, deleted, nlink
        │   ├── mutations: generation, size_changed, attribute_fields, ranges
        │   ├── content
        │   │   ├── Inline: bytes (small file / directory payload / symlink)
        │   │   ├── Chunks: naming, size, ordered ChunkSlice[]
        │   │   └── Indexed: FileRoot
        │   │       ├── size, allocated, naming, inline
        │   │       ├── extents root -> COW branch/leaf pages -> slice records
        │   │       └── versions root + flags -> mutation generations
        │   └── extensions
        └── extensions

Data object: nonce | ciphertext | tag
Directory payload: name -> child inode id/kind (inline or directory index)
```

The volume header and directory payload schemas are unchanged. Inode v7 and
file-index page v1 are rejected; development volumes must be recreated or exported
using their old client. There is no compatibility reader or automatic migration.

## Compact data chunks

```
nonce | ciphertext | tag
```

There is **no magic, frame, version, algorithm descriptor, or extension array in
chunk bytes**. The authenticated inode envelope supplies the suite, and its body
supplies the expected plaintext length. This context is mandatory for parsing.
XChaCha20-Poly1305 overhead is 24+16=40 bytes, AES-256-GCM-SIV overhead is 12+16=28.
Chunks are borrowed slices when parsed; authentication produces owned plaintext.

All chunks referenced by an inode use its common encryption profile. Changing
that profile requires rewriting the referenced chunks. Each encryption uses a
fresh OS-generated nonce. Nonce/tag bytes are per object; profile parameters are
fixed per inode. Shared recipients need the inode location, inode key, filesystem
ID and expected inode ID; the encrypted inode gives them chunk naming information.
No sharing service or grant serialization is implemented.

## Authentication context

AAD is raw domain then canonical Postcard tuple. Version is u16; expected chunk
plaintext length is u32. `metadata` in these contexts excludes the region's own
ciphertext. Every context binds the trusted filesystem ID and exact S3 key.

- `CoCryptFS/inode-key\0`: `(7, fs_id, object_key,
  (wrapping_algorithm, wrapping_nonce, extensions))`.
- `CoCryptFS/inode-body\0`: `(7, fs_id, object_key,
  (full_wrapped_key_region, body_algorithm, body_nonce, extensions))`.
- `CoCryptFS/data-chunk\0`: `(2, fs_id, object_key,
  (common_algorithm, chunk_nonce, expected_plaintext_length))`.

Chunk AAD excludes logical file offset/generation to allow immutable reuse.
AEAD prevents swapping locations or metadata, but does not prevent replay of an
entire old, valid inode/header. Generation alone does not solve rollback.

## Publication boundary

Storage integration uploads new chunks create-only (`If-None-Match:*`)
then publish the inode with ETag `If-Match`. On conflict, rebase/merge while
retaining staged chunks. Raw S3 ETags are concurrency tokens, not AEAD integrity
checks. The S3/FUSE prototype implements conditional publication and parent-directory
CAS retry. Disjoint same-file writes are merged; append conflicts use first-CAS-wins.
Offline GC is available; online GC remains separate work. Interrupted namespace operations are not automatically recovered.

Metadata fields and snapshot/merge policies are defined in
[concurrency and metadata](concurrency-and-metadata.md).

Directory-only lease acquisition and ETag fencing are described in
[directory leases](directory-leases.md). No automatic operation recovery is implemented.

Mutation records form a compact last-writer map, ordered by generation. Byte
intervals do not overlap across records; EOF and each explicit attribute bit have
only one last-writer record. Bits 0..4 identify mode, uid, gid, atime and mtime.
The map has no age cutoff. Small files use the flat inode map; larger maps
promote into the separately encrypted [version tree](file-index.md), with EOF and
attribute generations in its inode descriptor. See the concurrency contract for merge and ABA semantics.
