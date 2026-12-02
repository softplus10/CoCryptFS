use std::{path::PathBuf, time::Duration};

use clap::Args;
use cocryptfs::storage::s3::{Connection, ConnectionConfig, ConnectionError};

#[derive(Args)]
pub(super) struct S3Args {
    #[arg(long, env = "S3_BUCKET")]
    pub(super) bucket: String,
    /// Signing region; use auto for Cloudflare R2.
    #[arg(long, env = "S3_REGION", default_value = "us-east-1")]
    pub(super) region: String,
    /// S3-compatible base URL; omitted for the standard AWS S3 regional endpoint.
    #[arg(long, env = "S3_ENDPOINT_URL")]
    pub(super) endpoint_url: Option<String>,
    /// Address buckets as endpoint/bucket instead of bucket.endpoint.
    #[arg(long, env = "S3_FORCE_PATH_STYLE", default_value_t = false)]
    pub(super) force_path_style: bool,
    /// Per-S3-operation deadline, including SDK retries (not the whole transfer).
    #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..))]
    pub(super) timeout_seconds: u64,
}

#[derive(Args)]
pub(super) struct VolumeArgs {
    #[command(flatten)]
    pub(super) s3: S3Args,
    #[arg(long, default_value = "cocryptfs/")]
    pub(super) prefix: String,
    /// Password file; omit for hidden terminal input. A trailing LF/CRLF is removed.
    #[arg(long, env = "COCRYPTFS_PASSWORD_FILE")]
    pub(super) password_file: Option<PathBuf>,
    /// Plaintext bytes per independently authenticated/readable data record.
    #[arg(long, default_value_t = cocryptfs::volume::DEFAULT_CHUNK_SIZE)]
    pub(super) chunk_size: usize,
    /// Plaintext target per S3 data pack, between chunk-size and 64 MiB.
    #[arg(long, default_value_t = cocryptfs::volume::DEFAULT_PACK_SIZE)]
    pub(super) pack_size: usize,
    #[arg(long, default_value_t = cocryptfs::volume::WriterPolicy::default().parallelism)]
    pub(super) parallelism: usize,
    /// Test/development setup only: explicitly create a missing bucket at format.
    #[arg(long)]
    pub(super) create_bucket: bool,
}
impl VolumeArgs {
    pub(super) fn writer_policy(&self) -> cocryptfs::volume::WriterPolicy {
        cocryptfs::volume::WriterPolicy {
            chunk_size: self.chunk_size,
            pack_size: self.pack_size,
            parallelism: self.parallelism,
        }
    }
}

pub(super) fn connection(args: S3Args) -> Result<Connection, ConnectionError> {
    Connection::new(ConnectionConfig {
        bucket: args.bucket,
        region: args.region,
        endpoint_url: args.endpoint_url,
        force_path_style: args.force_path_style,
        timeout: Duration::from_secs(args.timeout_seconds),
    })
}

/// Authentication shared by key administration commands.
#[derive(Args)]
pub(super) struct KeyArgs {
    #[command(flatten)]
    pub(super) s3: S3Args,
    #[arg(long, default_value = "cocryptfs/")]
    pub(super) prefix: String,
    #[arg(long, env = "COCRYPTFS_PASSWORD_FILE")]
    pub(super) password_file: Option<PathBuf>,
    /// Keyslot UUID. Required when the header has more than one slot.
    #[arg(long)]
    pub(super) slot: Option<uuid::Uuid>,
}
