//! Mount-process shutdown progress and an optional wall-clock exit deadline.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Unmount,
    Fuse,
    Writeback,
    Runtime,
}

impl Phase {
    fn description(self) -> &'static str {
        match self {
            Self::Unmount => "requesting unmount",
            Self::Fuse => {
                "waiting for FUSE connection to end; close open files, directories and mappings"
            }
            Self::Writeback => "draining writeback",
            Self::Runtime => "stopping runtime and outstanding workers",
        }
    }
}

struct State {
    started: Option<Instant>,
    phase: Phase,
    finished: bool,
}

pub(crate) struct Shutdown {
    timeout: Option<Duration>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Shutdown {
    pub(crate) fn new(timeout: Option<Duration>) -> Self {
        Self {
            timeout,
            state: Mutex::new(State {
                started: None,
                phase: Phase::Unmount,
                finished: false,
            }),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn begin(&self, phase: Phase) {
        let mut state = self.state.lock().unwrap();
        let first = state.started.is_none();
        state.started.get_or_insert_with(Instant::now);
        // A racing signal must not relabel active writeback as a FUSE wait.
        if first || phase > state.phase {
            state.phase = phase;
            log::info!("mount shutdown: {}", phase.description());
        }
        self.changed.notify_all();
    }

    pub(crate) fn report(&self) {
        let state = self.state.lock().unwrap();
        log::warn!(
            "mount shutdown still in progress: {}",
            state.phase.description()
        );
    }

    pub(crate) fn needs_unmount(&self) -> bool {
        self.state.lock().unwrap().phase == Phase::Unmount
    }

    pub(crate) fn finish(&self) {
        self.state.lock().unwrap().finished = true;
        self.changed.notify_all();
    }

    pub(crate) fn watch(&self, detached: impl Fn() -> bool) {
        let mut state = self.state.lock().unwrap();
        while !state.finished {
            let mut wait = Duration::from_secs(1);
            if let (Some(timeout), Some(started)) = (self.timeout, state.started) {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    let phase = state.phase.description();
                    drop(state);
                    log::error!(
                        "mount shutdown deadline exceeded while {phase}; uncommitted data may be lost; forcing exit without further cleanup"
                    );
                    // Async cancellation cannot stop FUSE threads or running
                    // spawn_blocking commits, and Drop would drain again.
                    std::process::exit(1);
                }
                wait = wait.min(remaining);
            }
            state = self.changed.wait_timeout(state, wait).unwrap().0;
            if !state.finished && state.phase < Phase::Fuse {
                drop(state);
                // Keep observing after a failed request too: an external lazy
                // unmount can detach the mount while open FDs delay destroy.
                if detached() {
                    self.begin(Phase::Fuse);
                }
                state = self.state.lock().unwrap();
            }
        }
    }
}
