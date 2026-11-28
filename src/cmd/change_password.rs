use std::path::PathBuf;

use clap::Args as ClapArgs;
use cocryptfs::storage::s3::ConnectionError;

use super::{
    args::{S3Args, connection},
    password_input,
};

#[derive(ClapArgs)]
pub(super) struct Args {
    #[command(flatten)]
    s3: S3Args,
    #[arg(long, default_value = "cocryptfs/")]
    prefix: String,
    #[arg(long, env = "COCRYPTFS_PASSWORD_FILE")]
    password_file: Option<PathBuf>,
    #[arg(long)]
    new_password_file: Option<PathBuf>,
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let Args {
        s3,
        prefix,
        password_file,
        new_password_file,
    } = args;
    let old_password =
        password_input::read(password_file.as_deref(), "Current volume password: ", false)?;
    let new_password =
        password_input::read(new_password_file.as_deref(), "New volume password: ", true)?;
    tokio::runtime::Runtime::new()?.block_on(cocryptfs::volume::Volume::change_password(
        connection(s3)?,
        &prefix,
        &old_password,
        &new_password,
    ))?;
    println!("Volume password changed");
    Ok(())
}
