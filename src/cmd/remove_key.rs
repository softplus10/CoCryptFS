use super::{
    args::{KeyArgs, connection},
    password_input,
};
use clap::Args as ClapArgs;
use cocryptfs::{storage::s3::ConnectionError, volume::HeaderSession};

#[derive(ClapArgs)]
pub(super) struct Args {
    #[command(flatten)]
    key: KeyArgs,
    /// UUID of the slot to delete. --slot must identify a surviving slot.
    #[arg(long)]
    target_slot: uuid::Uuid,
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let password = password_input::read(
        args.key.password_file.as_deref(),
        "Remaining keyslot password: ",
        false,
    )?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let mut header = HeaderSession::open(connection(args.key.s3)?, &args.key.prefix).await?;
        header
            .remove_key(
                args.key.slot.map(|id| *id.as_bytes()),
                &password,
                *args.target_slot.as_bytes(),
            )
            .await?;
        println!("Removed keyslot: {}", args.target_slot);
        Ok(())
    })
}
