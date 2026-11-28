use super::{
    args::{KeyArgs, connection},
    password_input,
};
use clap::Args as ClapArgs;
use cocryptfs::{storage::s3::ConnectionError, volume::HeaderSession};
use std::path::PathBuf;

#[derive(ClapArgs)]
pub(super) struct Args {
    #[command(flatten)]
    key: KeyArgs,
    #[arg(long)]
    new_password_file: Option<PathBuf>,
}

/// Add a password wrapper for the same master key.
pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let password = password_input::read(
        args.key.password_file.as_deref(),
        "Current volume password: ",
        false,
    )?;
    let new_password = password_input::read(
        args.new_password_file.as_deref(),
        "New volume password: ",
        true,
    )?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let mut header = HeaderSession::open(connection(args.key.s3)?, &args.key.prefix).await?;
        let id = header
            .add_key(
                args.key.slot.map(|id| *id.as_bytes()),
                &password,
                &new_password,
            )
            .await?;
        println!("Added keyslot: {}", uuid::Uuid::from_bytes(id));
        Ok(())
    })
}
