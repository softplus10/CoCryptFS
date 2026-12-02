use cocryptfs::storage::s3::ConnectionError;

use super::{
    args::{VolumeArgs, connection},
    password_input,
};

pub(super) fn run(args: VolumeArgs) -> Result<(), ConnectionError> {
    let writer = args.writer_policy();
    writer.validate_sizes()?;
    let runtime = tokio::runtime::Runtime::new()?;
    let password =
        password_input::read(args.password_file.as_deref(), "New volume password: ", true)?;
    let c = connection(args.s3)?;
    runtime.block_on(async {
        if args.create_bucket {
            c.create_bucket().await?;
        }
        cocryptfs::volume::Volume::format_with_metadata(
            c,
            args.prefix,
            &password,
            writer,
            // POSIX effective IDs; no remote identity mapping.
            cocryptfs::format::metadata::Metadata::new(
                unsafe { libc::geteuid() },
                unsafe { libc::getegid() },
                0o755,
            ),
        )
        .await?;
        Ok::<_, ConnectionError>(())
    })?;
    println!("Encrypted S3 volume initialized");
    Ok(())
}
