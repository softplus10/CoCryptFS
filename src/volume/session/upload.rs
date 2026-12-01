//! Bounded immutable-chunk background upload pipeline and error latching.
use super::super::{Error, Loaded, Piece, Result, Volume, data_naming, resources};
use crate::{
    crypto::{self, naming, objects},
    format::header::NamingConfig,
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
        if start >= end {
            return;
        }
        let mut affected: Vec<_> = self
            .staged
            .range(start..end)
            .map(|(&offset, _)| offset)
            .collect();
        if let Some((&offset, staged)) = self.staged.range(..start).next_back()
            && staged.piece.offset + u64::from(staged.piece.len) > start
        {
            affected.push(offset);
        }
        for offset in affected {
            let staged = self.staged.remove(&offset).unwrap();
            for piece in [
                staged.piece.clip(0, start),
                staged.piece.clip(end, u64::MAX),
            ]
            .into_iter()
            .flatten()
            {
                self.staged.insert(
                    piece.offset,
                    Staged {
                        piece,
                        ready: staged.ready,
                    },
                );
            }
        }
    }

    pub fn truncate(&mut self, size: u64) {
        self.invalidate_range(size, u64::MAX);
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
            self.naming = Some(match data_naming(&base.body) {
                Some(n) => n.clone(),
                None => NamingConfig {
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
            None => data_naming(&base.body).cloned().ok_or(Error::Invalid),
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
            chunk_offset: 0,
            chunk_len: len,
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
                let same_object = |s: &Staged| {
                    s.piece.allocation == piece.allocation && s.piece.index == piece.index
                };
                match result {
                    Ok(()) => {
                        // Clipping preserves logical placement. Search only
                        // this task's original span, including split successors.
                        for (_, s) in self
                            .staged
                            .range_mut(piece.offset..piece.offset + u64::from(piece.len))
                        {
                            if same_object(s) {
                                s.ready = true;
                            }
                        }
                    }
                    Err(e) => {
                        self.staged.retain(|_, s| !same_object(s));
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
