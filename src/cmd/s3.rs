use std::time::Duration;

use clap::Subcommand;
use cocryptfs::storage::s3::ConnectionError;

use super::args::{S3Args, connection};

#[derive(Subcommand)]
pub(super) enum Command {
    /// Verify bucket access using a signed HeadBucket request.
    Check(S3Args),
    /// Scan current object sizes without downloading inode or data bodies.
    Usage {
        #[command(flatten)]
        s3: S3Args,
        #[arg(long, default_value = "cocryptfs/")]
        prefix: String,
        #[arg(long, default_value_t = 1_000_000)]
        max_objects: usize,
    },
}

pub(super) fn run(command: Command) -> Result<(), ConnectionError> {
    match command {
        Command::Check(args) => tokio::runtime::Runtime::new()?.block_on(check_s3(args)),
        Command::Usage {
            s3,
            prefix,
            max_objects,
        } => {
            let usage = tokio::runtime::Runtime::new()?
                .block_on(connection(s3)?.usage(&prefix, max_objects))?;
            println!(
                "Current listed objects: {}\nCurrent listed bytes: {}\nScanned at Unix seconds: {}\nNo fixed capacity or quota is inferred; this is a cached scan estimate.",
                usage.objects, usage.bytes, usage.scanned_at
            );
            Ok(())
        }
    }
}

async fn check_s3(args: S3Args) -> Result<(), ConnectionError> {
    let timeout_seconds = args.timeout_seconds;
    let timeout = Duration::from_secs(timeout_seconds);
    let bucket = args.bucket.clone();
    tokio::time::timeout(timeout, async {
        let connection = connection(args)?;
        connection.check_bucket().await
    })
    .await
    .map_err(|_| {
        format!(
            "S3 connection check timed out after {} seconds",
            timeout_seconds
        )
    })??;
    println!("S3 bucket access verified: {bucket}");
    Ok(())
}
