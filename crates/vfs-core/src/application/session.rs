//! Owned streams that keep backend resources alive independently of routing services.

use super::{
    classification::Classification,
    dto::EntryView,
    error::EntryError,
    port::{StorageFileReader, StorageFileWriter},
};
use crate::domain::namespace::VirtualPath;
use std::num::NonZeroUsize;
use std::sync::Arc;

pub struct FileReadHandle {
    reader: Box<dyn StorageFileReader>,
    chunk_size: NonZeroUsize,
}

impl FileReadHandle {
    pub(super) fn new(reader: Box<dyn StorageFileReader>, chunk_size: NonZeroUsize) -> Self {
        Self { reader, chunk_size }
    }
    pub fn chunk_size(&self) -> NonZeroUsize {
        self.chunk_size
    }
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, EntryError> {
        Ok(self.reader.next_chunk().await?)
    }
}

/// Complete-file write with the terminal commit/abort semantics of StorageFileWriter.
pub struct FileWriteHandle {
    types: Arc<Classification>,
    writer: Box<dyn StorageFileWriter>,
    chunk_size: NonZeroUsize,
    path: VirtualPath,
}

impl FileWriteHandle {
    pub(super) fn new(
        types: Arc<Classification>,
        writer: Box<dyn StorageFileWriter>,
        chunk_size: NonZeroUsize,
        path: VirtualPath,
    ) -> Self {
        Self {
            types,
            writer,
            chunk_size,
            path,
        }
    }
    pub fn chunk_size(&self) -> NonZeroUsize {
        self.chunk_size
    }
    pub async fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), EntryError> {
        Ok(self.writer.write_chunk(bytes).await?)
    }
    pub async fn commit(&mut self) -> Result<EntryView, EntryError> {
        let entry = self.writer.commit().await?;
        self.types
            .view(self.path.clone(), &entry, vfs_contract::Operation::Write)
    }
    pub async fn abort(&mut self) -> Result<(), EntryError> {
        Ok(self.writer.abort().await?)
    }
}
