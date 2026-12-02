//! Whole-file clones share immutable data, with private inodes and index pages.
use super::{Error, Loaded, Result, Volume, namespace::validate_name};
use crate::{
    crypto::{self, SecretKey},
    format::{directory::Entry, inode, metadata::Timestamp},
};
use std::sync::Arc;

impl Volume {
    /// Clone one committed regular-file version into a new directory entry.
    /// Local uncommitted writes are excluded. Data records are never fetched or
    /// rewritten; indexed extent metadata is copied into privately keyed pages.
    /// Like create, failed publication can leave unreachable objects for offline GC.
    pub async fn clone_file(
        &self,
        source: [u8; 16],
        parent: [u8; 16],
        name: &str,
    ) -> Result<Loaded> {
        validate_name(name)?;
        if self.lookup(parent, name).await?.is_some() {
            return Err(Error::Exists);
        }
        let source = self
            .read_consistent(source, |mut loaded| async move {
                match loaded.body.kind {
                    inode::FILE => {}
                    inode::DIRECTORY => return Err(Error::IsDirectory),
                    _ => return Err(Error::Unsupported),
                }
                self.hydrate_file(&mut loaded).await?;
                Ok(loaded)
            })
            .await?;
        let bytes = match &source.body.content {
            inode::InodeContent::Inline(bytes) => bytes.len() as u64,
            inode::InodeContent::Chunks(chunks) => chunks.extents.len() as u64 * 512,
            inode::InodeContent::Indexed(_) => return Err(Error::Invalid),
        };
        let memory = Arc::new(self.resources.memory(bytes + 4096)?);
        let mut body = source.body;
        body.id = crypto::random_uuid()?;
        body.generation = 0;
        body.mutations.clear();
        body.nlink = 1;
        body.metadata.ctime = Timestamp::now();
        body.metadata.created = body.metadata.ctime;
        let loaded = Loaded {
            body,
            key: Arc::new(SecretKey::generate()?),
            suite: source.suite,
            etag: String::new(),
            index: None,
            _memory: memory,
        };
        // No source index state is carried across: its pages remain private and
        // may be retired by source writers immediately after this call.
        let loaded = self
            .publish_file_expected(&loaded, loaded.body.clone(), None)
            .await?;
        self.edit_entry(
            parent,
            name,
            None,
            Some(Entry {
                name: name.into(),
                id: loaded.body.id,
                kind: inode::FILE,
            }),
        )
        .await?;
        Ok(loaded)
    }
}
