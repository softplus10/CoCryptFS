//! Mount-local, bounded close writeback. No on-disk format or recovery journal.
use super::{
    Error, FileSession, Result,
    inode_cache::InodeCache,
    resources::{Memory, Resources},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};
use tokio::{runtime::Handle, sync::Notify, task::JoinSet};

pub type Session = Arc<Mutex<FileSession>>;
type Id = [u8; 16];

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunState {
    Idle,
    Queued,
    Running,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Active,
    Stopping,
    Stopped,
}

struct LatchedError {
    error: Arc<Error>,
    observed: bool,
}

impl LatchedError {
    fn new(error: Error) -> Self {
        Self {
            error: Arc::new(error),
            observed: false,
        }
    }

    fn clone_error(&self) -> Error {
        self.error.clone_preserving_errno("background writeback")
    }
}

struct Entry {
    session: Weak<Mutex<FileSession>>,
    pending: Option<Session>,
    requested: u64,
    finished: u64,
    run: RunState,
    explicit: bool,
    waiters: usize,
    failure: Option<LatchedError>,
    _memory: Memory,
}

impl Entry {
    fn is_active_or_referenced(&self) -> bool {
        self.pending.is_some()
            || self.run == RunState::Running
            || self.waiters != 0
            || self.session.strong_count() != 0
    }

    fn can_prune(&self) -> bool {
        self.pending.is_none()
            && self.run == RunState::Idle
            && self.waiters == 0
            && self.session.strong_count() == 0
    }

    fn has_progress_pending(&self) -> bool {
        self.run == RunState::Running || (self.failure.is_none() && self.requested > self.finished)
    }

    fn enqueue_if_idle(&mut self, id: Id, ready: &mut VecDeque<Id>) {
        if self.run == RunState::Idle {
            self.run = RunState::Queued;
            ready.push_back(id);
        }
    }
}

struct State {
    entries: HashMap<Id, Entry>,
    limit: usize,
    lifecycle: Lifecycle,
    fatal: Option<Arc<Error>>,
    ready: VecDeque<Id>,
}

impl State {
    fn fatal_error(&self) -> Option<Error> {
        self.fatal
            .as_ref()
            .map(|e| e.clone_preserving_errno("background writeback"))
    }
}

pub struct Writeback {
    state: Mutex<State>,
    changed: Notify,
    resources: Arc<Resources>,
    inode_cache: Arc<InodeCache>,
}

struct Waiter {
    queue: Arc<Writeback>,
    id: Id,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.entries.get_mut(&self.id) {
            entry.waiters = entry.waiters.saturating_sub(1);
        }
        Writeback::prune_one(&mut state, self.id);
    }
}

impl Writeback {
    pub fn new(resources: Arc<Resources>, inode_cache: Arc<InodeCache>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                entries: HashMap::new(),
                limit: 65_536,
                lifecycle: Lifecycle::Active,
                fatal: None,
                ready: VecDeque::new(),
            }),
            changed: Notify::new(),
            resources,
            inode_cache,
        })
    }

    pub fn set_limit(&self, limit: usize) -> Result<()> {
        if limit < 2 {
            return Err(Error::Invalid);
        }
        let mut state = self.state.lock().unwrap();
        Self::prune(&mut state);
        if state.entries.len() > limit {
            return Err(Error::NoMemory);
        }
        state.limit = limit;
        Ok(())
    }

    fn prune(state: &mut State) {
        state.entries.retain(|_, e| e.is_active_or_referenced());
    }

    fn prune_one(state: &mut State, id: Id) {
        if state.entries.get(&id).is_some_and(Entry::can_prune) {
            state.entries.remove(&id);
        }
    }

    /// Pair with dropping the last external session reference. Either this or
    /// worker completion removes clean bookkeeping, regardless of the race.
    pub fn forget_closed(&self, id: Id) {
        Self::prune_one(&mut self.state.lock().unwrap(), id);
    }

    /// Reserve queue bookkeeping before an open can accept writes. Only weak
    /// ownership is needed until a flush/release schedules the inode.
    pub fn track(&self, id: Id, session: &Session) -> Result<Session> {
        let mut state = self.state.lock().unwrap();
        if state.lifecycle != Lifecycle::Active {
            return Err(Error::Other("mount is shutting down".into()));
        }
        Self::prune_one(&mut state, id);
        if let Some(session) = state.entries.get(&id).and_then(|e| e.session.upgrade()) {
            return Ok(session);
        }
        if state.entries.len() >= state.limit {
            Self::prune(&mut state);
            if state.entries.len() >= state.limit {
                return Err(Error::NoMemory);
            }
        }
        let memory = match self.resources.memory(1024) {
            Err(Error::NoMemory) => {
                Self::prune(&mut state);
                self.resources.memory(1024)?
            }
            other => other?,
        };
        state.entries.insert(
            id,
            Entry {
                session: Arc::downgrade(session),
                pending: None,
                requested: 0,
                finished: 0,
                run: RunState::Idle,
                explicit: false,
                waiters: 0,
                failure: None,
                _memory: memory,
            },
        );
        Ok(session.clone())
    }

    /// Does not acquire the inode mutex or wait for network I/O. Known failures
    /// stay latched; another close must not silently retry a failed generation.
    pub fn submit(&self, id: Id, session: &Session) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(error) = state.fatal_error() {
            return Err(error);
        }
        if state.lifecycle != Lifecycle::Active {
            return Err(Error::Other("mount is shutting down".into()));
        }
        let State { entries, ready, .. } = &mut *state;
        let entry = entries.get_mut(&id).ok_or(Error::Missing)?;
        entry.pending = Some(session.clone());
        if let Some(failure) = &entry.failure {
            return Err(failure.clone_error());
        }
        entry.requested = entry.requested.checked_add(1).ok_or(Error::TooLarge)?;
        entry.enqueue_if_idle(id, ready);
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }

    pub async fn sync(self: &Arc<Self>, id: Id) -> Result<()> {
        let target = {
            let mut state = self.state.lock().unwrap();
            if state.lifecycle != Lifecycle::Active {
                return Err(Error::Other("mount is shutting down".into()));
            }
            if let Some(error) = state.fatal_error() {
                return Err(error);
            }
            let State { entries, ready, .. } = &mut *state;
            let entry = entries.get_mut(&id).ok_or(Error::Missing)?;
            if let Some(failure) = &mut entry.failure
                && !failure.observed
            {
                failure.observed = true;
                return Err(failure.clone_error());
            }
            entry.failure = None;
            entry.pending = Some(entry.session.upgrade().ok_or(Error::Missing)?);
            entry.requested = entry.requested.checked_add(1).ok_or(Error::TooLarge)?;
            entry.explicit = true;
            entry.waiters += 1;
            let target = entry.requested;
            entry.enqueue_if_idle(id, ready);
            target
        };
        let _waiter = Waiter {
            queue: self.clone(),
            id,
        };
        self.changed.notify_waiters();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.state.lock().unwrap();
                if let Some(error) = state.fatal_error() {
                    return Err(error);
                }
                let entry = state.entries.get_mut(&id).ok_or(Error::Missing)?;
                if let Some(failure) = &mut entry.failure {
                    failure.observed = true;
                    return Err(failure.clone_error());
                }
                if entry.finished >= target {
                    return Ok(());
                }
            }
            changed.await;
        }
    }

    /// Mount-wide explicit barrier, including closed inodes retained by errors.
    pub async fn sync_all(self: &Arc<Self>) -> Result<()> {
        let sessions: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .entries
            .iter()
            .filter_map(|(id, entry)| entry.session.upgrade().map(|session| (*id, session)))
            .collect();
        let mut first = None;
        for (id, _session) in sessions {
            if let Err(error) = self.sync(id).await {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Used only after a resource reservation rejected a write before accepting
    /// bytes. Callers release their inode mutex before waiting on other work.
    pub async fn wait_for_progress(&self) -> bool {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        {
            let state = self.state.lock().unwrap();
            if state.fatal.is_some()
                || state.lifecycle == Lifecycle::Stopped
                || !state.entries.values().any(Entry::has_progress_pending)
            {
                return false;
            }
        }
        changed.await;
        true
    }

    /// Stop admission and drain queued work. Failed entries are reported without
    /// automatic retry. The mount process can inspect shutdown_result afterward.
    pub async fn shutdown(&self) -> Result<()> {
        {
            let mut state = self.state.lock().unwrap();
            if state.lifecycle == Lifecycle::Active {
                state.lifecycle = Lifecycle::Stopping;
                let State { entries, ready, .. } = &mut *state;
                for (&id, entry) in entries.iter_mut() {
                    if entry.failure.is_none()
                        && let Some(session) = entry.session.upgrade()
                    {
                        entry.pending = Some(session);
                        entry.requested = entry.requested.checked_add(1).ok_or(Error::TooLarge)?;
                        entry.enqueue_if_idle(id, ready);
                    }
                }
            }
        }
        self.changed.notify_waiters();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.state.lock().unwrap().lifecycle == Lifecycle::Stopped {
                return self.shutdown_result();
            }
            changed.await;
        }
    }

    pub fn shutdown_result(&self) -> Result<()> {
        let state = self.state.lock().unwrap();
        if state.lifecycle != Lifecycle::Stopped {
            return Err(Error::Other("writeback was not drained".into()));
        }
        if let Some(error) = state.fatal_error() {
            return Err(error);
        }
        if let Some(failure) = state.entries.values().find_map(|e| e.failure.as_ref()) {
            return Err(failure.clone_error());
        }
        Ok(())
    }

    /// One coordinator and a bounded set of blocking jobs. Inode mutexes never
    /// block Tokio's async workers, which must keep chunk uploads making progress.
    pub async fn run(self: Arc<Self>, runtime: Handle, parallelism: usize) {
        let mut jobs = JoinSet::new();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            while jobs.len() < parallelism.max(1) {
                let next = {
                    let mut state = self.state.lock().unwrap();
                    state.ready.pop_front().and_then(|id| {
                        let e = state.entries.get_mut(&id)?;
                        let session = e.pending.as_ref()?.clone();
                        e.run = RunState::Running;
                        let explicit = std::mem::take(&mut e.explicit);
                        Some((id, e.requested, explicit, session))
                    })
                };
                let Some((id, target, explicit, session)) = next else {
                    break;
                };
                let runtime = runtime.clone();
                let inode_cache = self.inode_cache.clone();
                jobs.spawn_blocking(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut working = session.lock().unwrap();
                        let result = runtime.block_on(async {
                            if explicit {
                                working.commit().await
                            } else {
                                working.commit_background().await
                            }
                        });
                        if result.is_ok() {
                            inode_cache.published(&working.base);
                        }
                        result
                    }))
                    .unwrap_or_else(|_| Err(Error::Other("writeback worker panicked".into())));
                    (id, target, result)
                });
            }
            {
                let mut state = self.state.lock().unwrap();
                if state.lifecycle == Lifecycle::Stopping && jobs.is_empty() {
                    state.lifecycle = Lifecycle::Stopped;
                    drop(state);
                    self.changed.notify_waiters();
                    return;
                }
            }
            if jobs.is_empty() {
                changed.await;
                continue;
            }
            tokio::select! {
                _ = changed => {},
                result = jobs.join_next() => {
                    let mut state = self.state.lock().unwrap();
                    match result {
                        Some(Ok((id, target, result))) => {
                            let State { entries, ready, .. } = &mut *state;
                            if let Some(entry) = entries.get_mut(&id) {
                                entry.run = RunState::Idle;
                                entry.finished = target;
                                if let Err(error) = result {
                                    log::error!("background inode commit failed ({id:02x?}): {error:?}");
                                    entry.failure = Some(LatchedError::new(error));
                                } else if entry.finished >= entry.requested {
                                    entry.pending = None;
                                } else {
                                    entry.enqueue_if_idle(id, ready);
                                }
                            }
                            Self::prune_one(&mut state, id);
                        },
                        _ => {
                            state.fatal = Some(Arc::new(Error::Other("writeback coordinator lost a worker".into())));
                            state.lifecycle = Lifecycle::Stopped;
                            drop(state);
                            self.changed.notify_waiters();
                            return;
                        }
                    }
                    drop(state);
                    self.changed.notify_waiters();
                }
            }
        }
    }
}
