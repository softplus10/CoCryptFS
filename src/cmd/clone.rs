use std::path::PathBuf;

use clap::Args as ClapArgs;
use cocryptfs::{format::inode, storage::s3::ConnectionError, volume::Volume};

use super::{
    args::{S3Args, connection},
    password_input,
};

#[derive(ClapArgs)]
pub(super) struct Args {
    /// Regular file path within the volume; only committed contents are cloned.
    source: String,
    /// New file path within the same volume. Parent directories must exist.
    destination: String,
    /// Repack visible contents into fresh records/keys for a future sharing grant.
    #[arg(long, requires = "cache_dir")]
    for_share: bool,
    /// Private local staging directory, required by --for-share.
    #[arg(long, requires = "for_share")]
    cache_dir: Option<PathBuf>,
    #[command(flatten)]
    s3: S3Args,
    #[arg(long, default_value = "cocryptfs/")]
    prefix: String,
    #[arg(long)]
    slot: Option<uuid::Uuid>,
    #[arg(long, env = "COCRYPTFS_PASSWORD_FILE")]
    password_file: Option<PathBuf>,
}

// Paths are volume-relative, with an optional leading slash. Do not follow
// symlinks or accept dot components: this command cannot escape through aliases.
pub(super) fn components(path: &str) -> Result<Vec<&str>, ConnectionError> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let parts: Vec<_> = path.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || matches!(*p, "." | "..") || p.len() > 255 || p.contains('\0'))
    {
        return Err("clone paths must name files without empty, dot or parent components".into());
    }
    Ok(parts)
}

pub(super) async fn resolve(volume: &Volume, parts: &[&str]) -> Result<[u8; 16], ConnectionError> {
    let mut id = volume.root;
    for (index, part) in parts.iter().enumerate() {
        let entry = volume
            .lookup(id, part)
            .await?
            .ok_or("clone path does not exist")?;
        if index + 1 < parts.len() && entry.kind != inode::DIRECTORY {
            return Err("clone path parent must be a directory; symlinks are not followed".into());
        }
        id = entry.id;
    }
    Ok(id)
}

pub(super) fn run(args: Args) -> Result<(), ConnectionError> {
    let source = components(&args.source)?;
    let destination = components(&args.destination)?;
    let (name, parents) = destination
        .split_last()
        .ok_or("missing clone destination")?;
    let password = password_input::read(args.password_file.as_deref(), "Volume password: ", false)?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let volume = Volume::open(
            connection(args.s3)?,
            args.prefix,
            &password,
            args.slot.map(|id| *id.as_bytes()),
            8 * 1024 * 1024,
            cocryptfs::volume::DEFAULT_PACK_SIZE,
            8,
        )
        .await?;
        let source = resolve(&volume, &source).await?;
        let parent = resolve(&volume, parents).await?;
        if args.for_share {
            volume
                .clone_file_for_share(
                    source,
                    parent,
                    name,
                    args.cache_dir
                        .as_deref()
                        .ok_or("--for-share requires --cache-dir")?,
                )
                .await?;
        } else {
            volume.clone_file(source, parent, name).await?;
        }
        Ok::<_, ConnectionError>(())
    })?;
    println!("Cloned {} -> {}", args.source, args.destination);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_paths_reject_ambiguous_components() {
        assert_eq!(components("/dir/file").unwrap(), ["dir", "file"]);
        assert_eq!(components("file").unwrap(), ["file"]);
        for path in ["", "/", "//file", "a/", "a//b", "./a", "a/../b", "a\0b"] {
            assert!(components(path).is_err(), "{path:?}");
        }
    }
}
