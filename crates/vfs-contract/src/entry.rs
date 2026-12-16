//! Observations of physical entries. Logical classification belongs to the VFS.
use super::{
    ContractViolation, Failure, MutationBinding, Operation, StorageError, StorageKind, StoragePath,
};
use getset::{CopyGetters, Getters};
use std::{sync::LazyLock, time::SystemTime};
use thiserror::Error;

static FILE: LazyLock<StorageKind> = LazyLock::new(StorageKind::file);
static DIRECTORY: LazyLock<StorageKind> = LazyLock::new(StorageKind::directory);
static SYMLINK: LazyLock<StorageKind> = LazyLock::new(StorageKind::symlink);

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum EntryError {
    #[error("the backend root must be a directory")]
    RootNotDirectory,
    #[error("only a regular file can have a byte length")]
    UnexpectedSize,
}

/// A canonical observation with independent kind and metadata.
/// A missing size on a regular file means its length is unknown.
#[derive(Clone, Debug, Eq, PartialEq, Getters, CopyGetters)]
pub struct Entry {
    #[getset(get = "pub")]
    path: StoragePath,
    #[getset(get = "pub")]
    storage_kind: StorageKind,
    #[getset(get_copy = "pub")]
    size: Option<u64>,
    #[getset(get_copy = "pub")]
    modified: Option<SystemTime>,
}

impl Entry {
    pub fn new(
        path: StoragePath,
        storage_kind: StorageKind,
        size: Option<u64>,
        modified: Option<SystemTime>,
    ) -> Result<Self, EntryError> {
        if path.is_root() && storage_kind != *DIRECTORY {
            return Err(EntryError::RootNotDirectory);
        }
        if size.is_some() && storage_kind != *FILE {
            return Err(EntryError::UnexpectedSize);
        }
        Ok(Self {
            path,
            storage_kind,
            size,
            modified,
        })
    }

    /// Classify only by physical root, independent of optional metadata.
    pub fn is_file(&self) -> bool {
        self.storage_kind == *FILE
    }

    pub fn is_directory(&self) -> bool {
        self.storage_kind == *DIRECTORY
    }

    pub fn is_symlink(&self) -> bool {
        self.storage_kind == *SYMLINK
    }

    pub fn into_parts(self) -> (StoragePath, StorageKind, Option<u64>, Option<SystemTime>) {
        (self.path, self.storage_kind, self.size, self.modified)
    }
}

/// A success response bound to a canonical operation. Capture this before
/// dispatch, using the resolver's observations, never the response itself.
/// Address and category checks cannot prove object identity or freshness.
#[derive(Clone, Debug)]
pub struct EntryExpectation {
    operation: Operation,
    path: StoragePath,
    kind: Option<StorageKind>,
}

impl EntryExpectation {
    /// Stat must describe the observed entry. Size and timestamps may change.
    pub fn for_stat(observed: &Entry) -> Self {
        Self {
            operation: Operation::Stat,
            path: observed.path.clone(),
            kind: Some(observed.storage_kind.clone()),
        }
    }

    /// A committed write returns a regular file at the publication address.
    pub fn for_write(path: StoragePath) -> Self {
        Self {
            operation: Operation::Write,
            path,
            kind: Some(FILE.clone()),
        }
    }

    /// Single-directory creation returns the requested directory.
    pub fn for_directory(path: StoragePath) -> Self {
        Self {
            operation: Operation::CreateDirectory,
            path,
            kind: Some(DIRECTORY.clone()),
        }
    }

    /// Rename always reports the destination. Parent pinning allows a different
    /// source kind to win a race after the last check. Atomic slot binding does not.
    pub fn for_rename(
        destination: StoragePath,
        source: &StorageKind,
        binding: MutationBinding,
    ) -> Self {
        let kind = match binding {
            MutationBinding::ParentPinned => None,
            MutationBinding::FinalSlotAtomic => Some(source.clone()),
        };
        Self {
            operation: Operation::Rename,
            path: destination,
            kind,
        }
    }

    /// An invalid success after dispatch cannot establish rollback. Mutation
    /// failures carry an unknown outcome, while stat remains unchanged.
    pub fn validate(&self, entry: &Entry) -> Result<(), StorageError> {
        if entry.path != self.path
            || self
                .kind
                .as_ref()
                .is_some_and(|kind| kind != entry.storage_kind())
        {
            return Err(StorageError::after_dispatch(
                self.operation,
                Failure::Contract(ContractViolation::InvalidEntry),
                None,
            ));
        }
        Ok(())
    }
}
