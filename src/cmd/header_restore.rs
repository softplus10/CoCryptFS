use super::{
    args::{KeyArgs, connection},
    password_input,
};
use clap::Args as ClapArgs;
use simultafs::{
    format::header::MAX_SIZE,
    storage::s3::ConnectionError,
    volume::{HeaderSession, RestoreOptions},
};
use std::{fs::File, io::Read, path::PathBuf};

#[derive(ClapArgs)]
pub(super) struct Args {
    #[command(flatten)]
    key: KeyArgs,
    #[arg(long)]
    input: PathBuf,
    /// Expected volume ID from a trusted record, not just the supplied backup.
    #[arg(long)]
    expected_id: uuid::Uuid,
    /// Required to replace an existing header; omitted means create-only.
    #[arg(long)]
    expected_etag: Option<String>,
    /// Assert ALL clients are stopped until completion. Restores old key access.
    #[arg(long, required = true)]
    offline: bool,
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let mut bytes = Vec::new();
    File::open(&args.input)?
        .take(MAX_SIZE as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SIZE {
        return Err("header backup exceeds maximum size".into());
    }
    if !args.offline {
        return Err("header restore requires --offline".into());
    }
    let password = password_input::read(
        args.key.password_file.as_deref(),
        "Backup volume password: ",
        false,
    )?;
    tokio::runtime::Runtime::new()?.block_on(HeaderSession::restore(
        connection(args.key.s3)?,
        &args.key.prefix,
        bytes,
        &password,
        RestoreOptions {
            expected_filesystem_id: *args.expected_id.as_bytes(),
            expected_etag: args.expected_etag,
            slot: args.key.slot.map(|id| *id.as_bytes()),
        },
    ))?;
    println!("Header restored; keyslots and passwords now match the backup");
    Ok(())
}
