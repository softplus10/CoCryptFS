use std::{os::unix::fs::MetadataExt, path::PathBuf};

use clap::Args as ClapArgs;
use cocryptfs::storage::s3::ConnectionError;
use fuser::{Config, MountOption};

use crate::handlers;

#[derive(ClapArgs)]
pub(super) struct Args {
    mountpoint: PathBuf,
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let mountpoint = args.mountpoint;
    let mountpoint = mountpoint.canonicalize()?;
    let metadata = mountpoint.metadata()?;
    if !metadata.is_dir() {
        return Err("mountpoint must be an existing directory".into());
    }
    if std::fs::read_dir(&mountpoint)?.next().is_some() {
        return Err("mountpoint must be empty".into());
    }

    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::FSName("cocryptfs".into()),
        MountOption::Subtype("cocryptfs".into()),
        MountOption::RO,
        MountOption::DefaultPermissions,
        MountOption::NoDev,
        MountOption::NoSuid,
    ];
    log::info!(
        "mounting development filesystem at {}",
        mountpoint.display()
    );
    fuser::mount(
        handlers::development::DevFilesystem::new(metadata.uid(), metadata.gid()),
        mountpoint,
        &config,
    )?;
    Ok(())
}
