//! Foreground FUSE sessions with orderly termination and optional forced exit.
use std::{
    ffi::CString,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

use fuser::{Config, Filesystem, Session, SessionUnmounter};
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    iterator::{Handle, Signals},
};

use crate::shutdown::{Phase, Shutdown};

#[derive(clap::Args)]
pub(super) struct Access {
    /// Permit other local users; kernel uid/gid/mode checks remain enabled.
    #[arg(long, group = "mount_access")]
    allow_other: bool,
    /// Permit root as well as the mount owner; kernel permission checks remain enabled.
    #[arg(long, group = "mount_access", conflicts_with = "allow_other")]
    allow_root: bool,
    /// Clean up after a crash; requires --allow-root or --allow-other and fusermount support.
    #[arg(long, requires = "mount_access")]
    auto_unmount: bool,
}

impl Access {
    pub(super) fn apply(&self, config: &mut Config) {
        if self.allow_other {
            config.acl = fuser::SessionACL::All;
        } else if self.allow_root {
            config.acl = fuser::SessionACL::RootAndOwner;
        }
        if self.auto_unmount {
            config.mount_options.push(fuser::MountOption::AutoUnmount);
        }
    }
}

// Wake the signal thread on every exit path, including a session panic.
struct CloseSignals(Handle);

impl Drop for CloseSignals {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct FinishShutdown<'a>(&'a Shutdown);

impl Drop for FinishShutdown<'_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

// fuser 0.19 consumes its mount handle even if unmount fails. Recovery mirrors
// its syscall/helper choice, only while the original mount still occupies this path.
struct UnmountRequest {
    first: Option<SessionUnmounter>,
    mountpoint: PathBuf,
    mount_id: Option<u64>,
}

impl UnmountRequest {
    fn new(first: SessionUnmounter, mountpoint: &Path) -> Self {
        Self {
            first: Some(first),
            mountpoint: mountpoint.into(),
            mount_id: mount_id(mountpoint).ok().flatten(),
        }
    }

    fn request(&mut self) -> io::Result<()> {
        let current = mount_id(&self.mountpoint)?;
        match (self.mount_id, current) {
            (_, None) => return Ok(()), // Already detached by another caller.
            (Some(original), Some(current)) if original == current => {}
            (Some(_), Some(_)) => {
                log::info!(
                    "mount identity changed; leaving replacement untouched and waiting for the original FUSE connection to end"
                );
                return Ok(());
            }
            _ => {
                return Err(io::Error::other(
                    "mount identity changed or is unknown; refusing to unmount a different filesystem",
                ));
            }
        }
        if let Some(mut first) = self.first.take() {
            return first.unmount();
        }
        retry_unmount(&self.mountpoint)
    }
}

fn retry_unmount(mountpoint: &Path) -> io::Result<()> {
    // Match fuser's direct Linux unmount path, including for root without a
    // fusermount binary. Unprivileged callers fall back to the setuid helper.
    let path = CString::new(mountpoint.as_os_str().as_bytes())?;
    // SAFETY: path is NUL-terminated and remains valid through the syscall.
    if unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::EPERM) {
        return Err(error);
    }
    let helpers = std::env::var_os("FUSERMOUNT_PATH")
        .map(|path| vec![path])
        .unwrap_or_else(|| vec!["fusermount3".into(), "fusermount".into()]);
    for helper in helpers {
        let output = match Command::new(helper)
            .args(["-u", "-q", "-z", "--"])
            .arg(mountpoint)
            .output()
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if output.status.success() {
            return Ok(());
        }
        return Err(io::Error::other(format!(
            "fusermount retry failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "fusermount helper unavailable for retry",
    ))
}

fn mount_id(mountpoint: &Path) -> io::Result<Option<u64>> {
    // Linux mountinfo escapes whitespace and backslashes in mount paths. Match
    // bytes so non-UTF-8 mountpoints work as well. Refuse ambiguous stacked mounts.
    let mut encoded = Vec::new();
    for &byte in mountpoint.as_os_str().as_bytes() {
        match byte {
            b' ' | b'\t' | b'\n' | b'\\' => {
                encoded.extend_from_slice(format!("\\{byte:03o}").as_bytes())
            }
            _ => encoded.push(byte),
        }
    }
    let mounts = std::fs::read("/proc/self/mountinfo")?;
    let mut found = None;
    for line in mounts.split(|&byte| byte == b'\n') {
        let fields: Vec<_> = line.split(|&byte| byte == b' ').take(5).collect();
        if fields.len() == 5 && fields[4] == encoded {
            if found.is_some() {
                return Err(io::Error::other(
                    "stacked mounts at mountpoint; cannot safely retry",
                ));
            }
            found = Some(
                std::str::from_utf8(fields[0])
                    .ok()
                    .and_then(|id| id.parse().ok())
                    .ok_or_else(|| io::Error::other("invalid mount ID"))?,
            );
        }
    }
    Ok(found)
}

pub(super) fn mount<FS: Filesystem>(
    filesystem: FS,
    mountpoint: &Path,
    config: &Config,
    shutdown: &Shutdown,
) -> io::Result<()> {
    thread::scope(|scope| {
        // Both guards run before the scoped threads are implicitly joined.
        let _finish = FinishShutdown(shutdown);
        let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
        let close = CloseSignals(signals.handle());
        let mut session = Session::new(filesystem, mountpoint, config)?;
        let mut unmounter = UnmountRequest::new(session.unmount_callable(), mountpoint);
        let original_id = unmounter.mount_id;
        thread::Builder::new()
            .name("mount-deadline".into())
            .spawn_scoped(scope, move || {
                shutdown.watch(|| {
                    original_id.is_some()
                        && mount_id(mountpoint).is_ok_and(|current| current != original_id)
                })
            })?;
        let worker = thread::Builder::new()
            .name("mount-signals".into())
            .spawn_scoped(scope, move || {
                let mut requested = false;
                let mut failed = false;
                for signal in signals.forever() {
                    let needs_unmount = shutdown.needs_unmount();
                    if requested || !needs_unmount {
                        shutdown.report();
                    }
                    requested = true;
                    if !needs_unmount {
                        continue;
                    }
                    shutdown.begin(Phase::Unmount);
                    log::info!("received signal {signal}; requesting unmount");
                    match unmounter.request() {
                        Ok(()) => {
                            shutdown.begin(Phase::Fuse);
                        }
                        Err(error) => {
                            failed = true;
                            log::warn!("signal-triggered unmount failed: {error}; send another termination signal to retry or unmount externally");
                        }
                    }
                }
                failed
            })?;

        // Session completion includes filesystem destroy, Drop and runtime drop.
        let result = session.run();
        drop(close);
        let failed = worker
            .join()
            .map_err(|_| io::Error::other("mount signal thread panicked"))?;
        if failed && result.is_ok() {
            log::info!("FUSE session ended successfully after an earlier unmount error");
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires root, /dev/fuse and FUSERMOUNT_PATH set to a nonexistent helper"]
    fn root_retry_without_helper() {
        // SAFETY: geteuid has no pointer arguments or preconditions.
        assert_eq!(unsafe { libc::geteuid() }, 0);
        let helper = std::env::var_os("FUSERMOUNT_PATH").expect("set a nonexistent helper path");
        assert!(!Path::new(&helper).exists());
        struct Empty;
        impl Filesystem for Empty {}

        let path = std::env::temp_dir().join(format!(
            "simultafs-root-retry-{}",
            uuid::Uuid::from_bytes(simultafs::crypto::random_uuid().unwrap())
        ));
        std::fs::create_dir(&path).unwrap();
        let mut session = Session::new(Empty, &path, &Config::default()).unwrap();
        let mut request = UnmountRequest::new(session.unmount_callable(), &path);
        // Exercise the recovery state after fuser's one-shot handle was consumed.
        drop(request.first.take());
        request.request().unwrap();
        assert_eq!(mount_id(&path).unwrap(), None);
        drop(session);
        std::fs::remove_dir(path).unwrap();
    }
}
