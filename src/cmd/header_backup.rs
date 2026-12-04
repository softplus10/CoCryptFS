use super::args::{S3Args, connection};
use clap::Args as ClapArgs;
use simultafs::{storage::s3::ConnectionError, volume::HeaderSession};
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

#[derive(ClapArgs)]
pub(super) struct Args {
    #[command(flatten)]
    s3: S3Args,
    #[arg(long, default_value = "cocryptfs/")]
    prefix: String,
    /// New private file; existing files are never overwritten.
    #[arg(long)]
    output: PathBuf,
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let session = tokio::runtime::Runtime::new()?
        .block_on(HeaderSession::open(connection(args.s3)?, &args.prefix))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&args.output)?;
    file.write_all(session.bytes())?;
    file.sync_all()?;
    println!("Encrypted header saved to {}", args.output.display());
    println!(
        "Volume ID: {}",
        uuid::Uuid::from_bytes(session.header().filesystem_id)
    );
    println!("ETag: {}", session.etag());
    println!("Header only; metadata is not authenticated. Old backups retain old key access.");
    Ok(())
}
