//! Local anonymous plaintext spool and bounded read-ahead chunk caching.
use super::super::{Error, Loaded, Piece, Result, Volume, pieces, resources};
use crate::{
    crypto::objects,
    format::inode::{self, InodeContent},
};
use std::{
    collections::BTreeSet,
    fs::File,
    os::{fd::AsRawFd, unix::fs::FileExt},
    sync::Arc,
};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

type ReadTasks = JoinSet<Result<(u64, Piece, Zeroizing<Vec<u8>>, resources::Memory)>>;

pub(super) struct SpoolStore {
    file: File,
    accounting: resources::Spool,
    cached: BTreeSet<u64>,
    visible_size: u64,
}

impl SpoolStore {
    pub fn new(resources: Arc<resources::Resources>, file: File, size: u64) -> Result<Self> {
        let mut accounting = resources::Spool::new(resources);
        if size <= inode::MAX_INLINE_SIZE as u64 {
            accounting.charge(0, size)?;
        }
        Ok(Self {
            file,
            accounting,
            cached: BTreeSet::new(),
            visible_size: size,
        })
    }

    pub fn visible_size(&self) -> u64 {
        self.visible_size
    }

    pub fn cached_len(&self) -> usize {
        self.cached.len()
    }

    #[cfg(test)]
    pub fn is_cache_empty(&self) -> bool {
        self.cached.is_empty()
    }

    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> Result<()> {
        self.file.read_exact_at(buf, offset)?;
        Ok(())
    }

    pub fn write_all_at(&self, bytes: &[u8], offset: u64) -> Result<()> {
        self.file.write_all_at(bytes, offset)?;
        Ok(())
    }

    pub fn charge(&mut self, start: u64, end: u64) -> Result<()> {
        self.accounting.charge(start, end)
    }

    pub fn set_len(&mut self, size: u64) -> Result<()> {
        self.file.set_len(size)?;
        self.accounting.truncate(size);
        self.visible_size = self.visible_size.min(size);
        Ok(())
    }

    pub fn reset_after_commit(&mut self, size: u64) {
        self.visible_size = size;
        self.cached.clear();
    }

    /// Punch holes in the local spool when the session is clean.
    /// Returns true if holes were actually punched and cache entries evicted.
    pub fn evict_clean(&mut self, size: u64) -> bool {
        if size <= inode::MAX_INLINE_SIZE as u64 {
            return false;
        }
        // Failure to punch leaves the accounting intact; it must not turn a
        // confirmed remote commit into a failed barrier.
        let result = unsafe {
            libc::fallocate(
                self.file.as_raw_fd(),
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                0,
                size as i64,
            )
        };
        if result == 0 {
            self.accounting.clear();
            self.cached.clear();
            true
        } else {
            false
        }
    }

    pub async fn ensure_range(
        &mut self,
        volume: &Arc<Volume>,
        base: &Loaded,
        start: u64,
        end: u64,
        working_memory: &mut resources::Memory,
        other_meta_count: usize,
    ) -> Result<()> {
        let (naming, all, _index_memory) = match &base.body.content {
            InodeContent::Chunks(c) => (c.naming.clone(), pieces(&base.body), vec![]),
            InodeContent::Indexed(root) if root.size > inode::MAX_INLINE_SIZE as u64 => {
                let naming = root.naming.clone();
                let (pieces, memory) = volume.indexed_read_pieces(base, start, end).await?;
                (naming, pieces, memory)
            }
            _ => return Ok(()),
        };
        let selected: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|(_, p)| p.offset < end && p.offset + u64::from(p.len) > start)
            .map(|(i, _)| i)
            .collect();
        let mut wanted = BTreeSet::new();
        for i in selected {
            for (j, p) in all.iter().enumerate().skip(i).take(4) {
                if !self.cached.contains(&p.offset) && p.offset < self.visible_size {
                    wanted.insert(j);
                }
            }
        }
        let reservation: Vec<_> = wanted
            .iter()
            .map(|&i| {
                let p = &all[i];
                (
                    p.offset,
                    (p.offset + u64::from(p.len)).min(self.visible_size),
                )
            })
            .collect();
        self.accounting.charge_many(&reservation)?;
        let mut tasks = JoinSet::new();
        for i in wanted {
            let piece = all[i].clone();
            let name = volume.chunk_name(&naming, &piece)?;
            let key = base.key.clone();
            let suite = base.suite.clone();
            let task_volume = volume.clone();
            tasks.spawn(async move {
                let memory = task_volume
                    .resources
                    .work_memory(u64::from(piece.len) * 3 + 256)?;
                let bytes = task_volume
                    .store
                    .get_data(&name, piece.len as usize + 64)
                    .await?
                    .ok_or(Error::ChunkMissing)?
                    .bytes;
                let plaintext = objects::open_chunk(
                    &key,
                    &task_volume.fs_id,
                    &name,
                    &suite,
                    piece.len,
                    &bytes,
                )?;
                Ok::<_, Error>((piece.offset, piece, plaintext, memory))
            });
            if tasks.len() >= volume.parallelism {
                self.receive_read(&mut tasks, working_memory, other_meta_count)
                    .await?;
            }
        }
        while !tasks.is_empty() {
            self.receive_read(&mut tasks, working_memory, other_meta_count)
                .await?;
        }
        Ok(())
    }

    async fn receive_read(
        &mut self,
        tasks: &mut ReadTasks,
        working_memory: &mut resources::Memory,
        other_meta_count: usize,
    ) -> Result<()> {
        let (offset, piece, bytes, _memory) =
            tasks.join_next().await.ok_or(Error::Invalid)???;
        let len = (self.visible_size - piece.offset).min(u64::from(piece.len)) as usize;
        self.file.write_all_at(&bytes[..len], piece.offset)?;
        let count = self.cached.len() + other_meta_count + 1;
        working_memory.resize((count as u64).checked_mul(128).ok_or(Error::TooLarge)?)?;
        self.cached.insert(offset);
        Ok(())
    }
}
