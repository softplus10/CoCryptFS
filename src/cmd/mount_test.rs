use std::{os::unix::fs::MetadataExt, path::PathBuf};

use clap::Args as ClapArgs;
use fuser::{Config, MountOption};
use simultafs::storage::s3::ConnectionError;

use crate::handlers;

#[derive(ClapArgs)]
pub(super) struct Args {
    mountpoint: PathBuf,
    #[command(flatten)]
    access: super::mount_session::Access,
    /// Force exit after this many shutdown seconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    shutdown_timeout: Option<u64>,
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
        MountOption::FSName("simultafs".into()),
        MountOption::Subtype("simultafs".into()),
        MountOption::RO,
        MountOption::DefaultPermissions,
        MountOption::NoDev,
        MountOption::NoSuid,
    ];
    args.access.apply(&mut config);
    log::info!(
        "mounting development filesystem at {}",
        mountpoint.display()
    );
    super::mount_session::mount(
        handlers::development::DevFilesystem::new(metadata.uid(), metadata.gid()),
        &mountpoint,
        &config,
        &crate::shutdown::Shutdown::new(args.shutdown_timeout.map(std::time::Duration::from_secs)),
    )?;
    Ok(())
}
