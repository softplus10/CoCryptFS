//! Foreground FUSE sessions with orderly termination on SIGINT/SIGTERM.
use std::{io, path::Path, thread};

use fuser::{Config, Filesystem, Session};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    iterator::{Handle, Signals},
};

// Wake the signal thread on every exit path, including a session panic.
struct CloseSignals(Handle);

impl Drop for CloseSignals {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub(super) fn mount<FS: Filesystem>(
    filesystem: FS,
    mountpoint: &Path,
    config: &Config,
) -> io::Result<()> {
    // Register before mounting so termination during setup remains pending.
    let mut signals = Signals::new([SIGINT, SIGTERM])?;
    let mut session = Session::new(filesystem, mountpoint, config)?;
    let mut unmounter = session.unmount_callable();

    thread::scope(|scope| {
        // Declared inside the scope so it wakes the worker before scope joins it.
        let close = CloseSignals(signals.handle());
        let worker = thread::Builder::new()
            .name("mount-signals".into())
            .spawn_scoped(scope, move || {
                let mut result = Ok(());
                let mut requested = false;
                for signal in signals.forever() {
                    if requested {
                        continue;
                    }
                    requested = true;
                    log::info!("received signal {signal}; unmounting and draining writeback");
                    if let Err(error) = unmounter.unmount() {
                        log::error!("signal-triggered unmount failed: {error}");
                        result = Err(error);
                    }
                }
                result
            })?;

        // Keep running until all FUSE workers finish and destroy/Drop drains
        // writeback. Repeated signals must not interrupt that drain.
        let result = session.run();
        drop(close);
        let signal_result = worker
            .join()
            .map_err(|_| io::Error::other("mount signal thread panicked"))?;
        result.and(signal_result)
    })
}
