//! Command-line parsing and command execution for the cocryptfs binary.
mod args;
mod change_password;
mod format;
mod gc;
mod mount;
mod mount_test;
mod password_input;
mod s3;

use clap::{Parser, Subcommand};
use cocryptfs::storage::s3::ConnectionError;

#[derive(Parser)]
#[command(
    version,
    about = "CoCryptFS: client-side encrypted filesystem with multi-client access"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Mount the read-only development filesystem in the foreground.
    #[command(name = "mount_test")]
    MountTest(mount_test::Args),
    /// Initialize a new encrypted volume in an unused S3 prefix.
    Format(args::VolumeArgs),
    /// Replace the volume's first password slot using an ETag-conditional write.
    ChangePassword(change_password::Args),
    /// Inspect unreachable objects; deletion requires all clients to be stopped.
    Gc(gc::Args),
    /// Mount an encrypted S3 volume with experimental writable FUSE support.
    Mount(mount::Args),
    /// Inspect S3 connectivity without modifying the bucket.
    S3 {
        #[command(subcommand)]
        command: s3::Command,
    },
}

pub(crate) fn run() -> Result<(), ConnectionError> {
    match Cli::parse().command {
        Command::MountTest(args) => mount_test::run(args),
        Command::Format(args) => format::run(args),
        Command::ChangePassword(args) => change_password::run(args),
        Command::Gc(args) => gc::run(args),
        Command::Mount(args) => mount::run(args),
        Command::S3 { command } => s3::run(command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, error::ErrorKind};

    #[test]
    fn command_definitions_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn mount_selects_the_s3_filesystem_and_requires_a_cache_directory() {
        let cli = Cli::try_parse_from([
            "cocryptfs",
            "mount",
            "/mnt",
            "--bucket",
            "test-bucket",
            "--cache-dir",
            "/cache",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Mount(_)));

        let error = Cli::try_parse_from(["cocryptfs", "mount", "/mnt", "--bucket", "test-bucket"])
            .err()
            .expect("S3 mounts require --cache-dir");
        assert_eq!(error.kind(), ErrorKind::MissingRequiredArgument);
        assert!(error.to_string().contains("--cache-dir"));
    }

    #[test]
    fn mount_test_selects_the_development_filesystem_without_s3_arguments() {
        let cli = Cli::try_parse_from(["cocryptfs", "mount_test", "/mnt"]).unwrap();
        assert!(matches!(cli.command, Command::MountTest(_)));
    }

    #[test]
    fn gc_deletion_still_requires_explicit_offline_mode() {
        let error = Cli::try_parse_from(["cocryptfs", "gc", "--bucket", "test-bucket", "--delete"])
            .err()
            .expect("GC deletion requires --offline");
        assert_eq!(error.kind(), ErrorKind::MissingRequiredArgument);
        assert!(error.to_string().contains("--offline"));

        let cli = Cli::try_parse_from([
            "cocryptfs",
            "gc",
            "--bucket",
            "test-bucket",
            "--delete",
            "--offline",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Gc(_)));
    }
}
