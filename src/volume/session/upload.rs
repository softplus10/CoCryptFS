//! Bounded immutable-chunk background upload pipeline and error latching.
use super::super::{Error, Loaded, Piece, Result, Volume, resources};
use crate::{
    crypto::{self, naming, objects},
    format::{header::NamingConfig, inode::InodeContent},
    storage::s3::PutResult,
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::task::{JoinError, JoinSet};
use zeroize::Zeroizing;

type UploadResult = std::result::Result<(Piece, Result<()>), JoinError>;

struct Staged {
    piece: Piece,
    ready: bool,
}

pub(super) struct UploadPipeline {
    staged: BTreeMap<u64, Staged>,
    in_flight: JoinSet<(Piece, Result<()>)>,
    error: Option<Error>,
    naming: Option<NamingConfig>,
    allocation: Option<[u8; 16]>,
    next_chunk: u64,
}

impl UploadPipeline {
    pub fn new() -> Self {
        Self {
            staged: BTreeMap::new(),
            in_flight: JoinSet::new(),
            error: None,
            naming: None,
            allocation: None,
            next_chunk: 0,
        }
    }

    pub fn is_idle(&self) -> bool {
        self.error.is_none() && self.in_flight.is_empty()
    }

    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    pub fn record_error(&mut self, error: Error) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    pub fn take_error(&mut self) -> Option<Error> {
        self.error.take()
    }

    pub fn staged_len(&self) -> usize {
        self.staged.len()
    }

    pub fn staged_pieces(&self) -> impl Iterator<Item = &Piece> {
        self.staged.values().map(|s| &s.piece)
    }

    pub fn all_ready(&self) -> bool {
        self.staged.values().all(|s| s.ready)
    }

    /// Uploaded snapshots are immutable: later writes invalidate references,
    /// never mutate the bytes owned by an in-flight task.
    pub fn invalidate_range(&mut self, start: u64, end: u64) {
        self.staged.retain(|_, s| {
            s.piece.offset >= end || s.piece.offset + u64::from(s.piece.len) <= start
        });
    }

    pub fn truncate(&mut self, size: u64) {
        self.staged
            .retain(|_, s| s.piece.offset + u64::from(s.piece.len) <= size);
    }

    pub fn poll(&mut self) {
        while let Some(result) = self.in_flight.try_join_next() {
            self.receive(result);
        }
    }

    pub async fn drain(&mut self) {
        while let Some(result) = self.in_flight.join_next().await {
            self.receive(result);
        }
    }

    pub async fn wait_for_slot(&mut self, parallelism: usize) -> Result<()> {
        self.poll();
        while self.in_flight.len() >= parallelism {
            let result = self.in_flight.join_next().await.ok_or(Error::Invalid)?;
            self.receive(result);
        }
        Ok(())
    }

    pub fn ensure_naming(&mut self, base: &Loaded) -> Result<()> {
        if self.naming.is_none() {
            self.naming = Some(match &base.body.content {
                InodeContent::Chunks(c) => c.naming.clone(),
                _ => NamingConfig {
                    algorithm: naming::algorithm()?,
                    key: crypto::random_array()?,
                },
            });
        }
        if self.allocation.is_none() {
            self.allocation = Some(crypto::random_array()?);
        }
        Ok(())
    }

    pub fn resolve_naming(&self, base: &Loaded) -> Result<NamingConfig> {
        match &self.naming {
            Some(n) => Ok(n.clone()),
            None => match &base.body.content {
                InodeContent::Chunks(c) => Ok(c.naming.clone()),
                _ => Err(Error::Invalid),
            },
        }
    }

    pub fn enqueue(
        &mut self,
        volume: &Arc<Volume>,
        base: &Loaded,
        offset: u64,
        len: u32,
        plain: Zeroizing<Vec<u8>>,
        memory: resources::Memory,
    ) -> Result<()> {
        let piece = Piece {
            offset,
            len,
            allocation: self.allocation.ok_or(Error::Invalid)?,
            index: self.next_chunk,
        };
        self.next_chunk = self.next_chunk.checked_add(1).ok_or(Error::TooLarge)?;
        let name = volume.chunk_name(self.naming.as_ref().ok_or(Error::Invalid)?, &piece)?;
        let key = base.key.clone();
        let suite = base.suite.clone();
        let volume = volume.clone();
        let upload_piece = piece.clone();
        self.in_flight.spawn(async move {
            let _memory = memory;
            let result = async {
                let fs = volume.fs_id;
                let encrypt_name = name.clone();
                let bytes = tokio::task::spawn_blocking(move || {
                    objects::seal_chunk(&key, &fs, &encrypt_name, &suite, &plain)
                })
                .await??;
                match volume.store.put_data(&name, bytes, None).await? {
                    PutResult::Applied(_) => Ok(()),
                    PutResult::Conflict => {
                        Err(Error::Other("immutable chunk name collision".into()))
                    }
                }
            }
            .await;
            (upload_piece, result)
        });
        self.staged.insert(
            offset,
            Staged {
                piece,
                ready: false,
            },
        );
        Ok(())
    }

    pub fn reset(&mut self) {
        self.staged.clear();
        self.naming = None;
        self.allocation = None;
        self.next_chunk = 0;
    }

    fn receive(&mut self, result: UploadResult) {
        match result {
            Ok((piece, result)) => {
                let current = self
                    .staged
                    .get(&piece.offset)
                    .is_some_and(|s| s.piece == piece);
                match result {
                    Ok(()) => {
                        if current {
                            self.staged.get_mut(&piece.offset).unwrap().ready = true;
                        }
                    }
                    Err(e) => {
                        if current {
                            self.staged.remove(&piece.offset);
                        }
                        self.record_error(e);
                    }
                }
            }
            Err(e) => {
                // A panicked/cancelled task lacks its piece identity. Discard
                // uncertain references; a later retry can re-read local bytes.
                self.staged.retain(|_, s| s.ready);
                self.record_error(e.into());
            }
        }
    }
}
