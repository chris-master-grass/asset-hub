//! Directory-handle based local storage, with staged complete-file writes.

use vfs_contract::{
    BackendFailure, DirectoryCursor, DirectoryPage, Failure, Operation, StorageError,
    adapter::{BoundListRequest, DirectorySelection},
};
use vfs_core::application::port::{DirectoryBindings, OperationLookup, Storage, StorageFuture};

use cap_std::fs::Dir;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod attributes;
mod file_reader;
mod file_writer;
mod fs;
mod lookup;

const CHUNK_SIZE: usize = 64 * 1024;

async fn blocking<T: Send + 'static>(
    context: Operation,
    may_publish: bool,
    operation: impl FnOnce() -> Result<T, StorageError> + Send + 'static,
) -> Result<T, StorageError> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| {
            let kind = if error.is_cancelled() {
                Failure::Backend(BackendFailure::Cancelled)
            } else {
                Failure::Backend(BackendFailure::Other)
            };
            if may_publish {
                StorageError::after_dispatch(context, kind, Some(Box::new(error)))
            } else {
                StorageError::without_effects(context, kind, Some(Box::new(error)))
            }
        })?
}

/// An opened directory capability. Metadata operations apply their explicit lookup policy.
///
/// Directory handles pin the accessed directories even if paths are renamed.
/// Reads and writes retain their own resources independently of this object.
pub struct LinuxLocalStorage {
    kinds: Arc<vfs_contract::StorageKindRegistry>,
    root: PathBuf,
    dir: Arc<Dir>,
    directory_bindings: Arc<DirectoryBindings<Dir>>,
}

impl LinuxLocalStorage {
    pub(crate) async fn open(
        root: PathBuf,
        kinds: Arc<vfs_contract::StorageKindRegistry>,
    ) -> Result<Self, vfs_core::application::driver_error::LifecycleError> {
        use vfs_core::application::driver_error::{LifecycleError, LifecycleFailure};
        let path = root.clone();
        let dir = tokio::task::spawn_blocking(move || {
            Dir::open_ambient_dir(path, cap_std::ambient_authority())
        })
        .await
        .map_err(|source| LifecycleError::with_source(LifecycleFailure::Unavailable, source))?
        .map_err(|source| LifecycleError::with_source(LifecycleFailure::Backend, source))?;
        Ok(Self {
            kinds,
            root,
            dir: Arc::new(dir),
            directory_bindings: Arc::new(DirectoryBindings::default()),
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Storage for LinuxLocalStorage {
    fn storage_kinds(&self) -> &vfs_contract::StorageKindRegistry {
        &self.kinds
    }
    fn capabilities(&self) -> vfs_contract::Capabilities {
        crate::driver::LinuxLocalDriver::supported_capabilities()
    }

    fn chunk_size(&self) -> NonZeroUsize {
        NonZeroUsize::new(CHUNK_SIZE).unwrap_or(NonZeroUsize::MIN)
    }

    fn begin_lookup(&self, operation: Operation) -> StorageFuture<'_, Box<dyn OperationLookup>> {
        Box::pin(async move {
            Ok(Box::new(lookup::LocalLookup::new(
                self.dir.clone(),
                self.directory_bindings.clone(),
                operation,
            )) as Box<dyn OperationLookup>)
        })
    }

    fn resume_directory<'a>(
        &'a self,
        cursor: &'a DirectoryCursor,
    ) -> StorageFuture<'a, DirectorySelection> {
        let selection = cursor.selection().clone();
        let root = self.dir.clone();
        let bindings = self.directory_bindings.clone();
        Box::pin(blocking(Operation::List, false, move || {
            let dir = lookup::reopen_listing_directory(&root, &selection, true)?;
            bindings.verify(&selection, &dir, true, lookup::same_directory)?;
            Ok(selection)
        }))
    }

    fn list_page<'a>(&'a self, bound: &'a BoundListRequest) -> StorageFuture<'a, DirectoryPage> {
        let bound = bound.clone();
        let root = self.dir.clone();
        let bindings = self.directory_bindings.clone();
        Box::pin(blocking(Operation::List, false, move || {
            let resuming = bound.after().is_some();
            let selection = bound.selection();
            let dir = lookup::reopen_listing_directory(&root, selection, resuming)?;
            bindings.verify(selection, &dir, resuming, lookup::same_directory)?;
            let page = fs::list_entries(&dir, &bound)?;
            let current = lookup::reopen_listing_directory(&root, selection, resuming)?;
            if !lookup::same_directory(&dir, &current)? {
                return Err(lookup::list_replaced(resuming));
            }
            Ok(page)
        }))
    }
}
