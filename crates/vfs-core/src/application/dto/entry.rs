//! Requests and namespace views using absolute virtual paths.

use crate::domain::namespace::{MountTable, VirtualPath, VirtualPathError};
use vfs_contract::WriteMode;
use vfs_contract::{DirectoryCursor, Entry, PageSize, StorageKind, adapter::DirectorySelection};

use std::{sync::Arc, time::SystemTime};

/// Namespace entries can shadow backend entries at mount boundaries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryOrigin {
    Storage,
    MountPoint { enabled: bool },
    SyntheticDir,
}

#[derive(Clone, Debug)]
pub struct EntryView {
    pub path: VirtualPath,
    storage_kind: StorageKind,
    entry_type: vfs_entry::EntryType,
    size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub origin: EntryOrigin,
}

impl EntryView {
    /// Physical kind observed by the driver, independent of logical classification.
    pub fn storage_kind(&self) -> &StorageKind {
        &self.storage_kind
    }

    /// The registered logical type in the tree rooted at this entry's storage kind.
    pub fn entry_type(&self) -> &vfs_entry::EntryType {
        &self.entry_type
    }

    pub fn size(&self) -> Option<u64> {
        self.size
    }

    pub(in crate::application) fn from_storage(
        path: VirtualPath,
        entry: &Entry,
        entry_type: vfs_entry::EntryType,
    ) -> Self {
        Self {
            path,
            storage_kind: entry.storage_kind().clone(),
            entry_type,
            size: entry.size(),
            modified: entry.modified(),
            origin: EntryOrigin::Storage,
        }
    }

    pub(crate) fn dir(path: VirtualPath, origin: EntryOrigin) -> Self {
        Self {
            path,
            storage_kind: StorageKind::directory(),
            entry_type: vfs_entry::EntryType::directory(),
            size: None,
            modified: None,
            origin,
        }
    }
}

/// Name-ordered live pagination after merging backend and namespace children.
#[derive(Default)]
pub struct DirQuery {
    pub cursor: Option<VfsDirectoryCursor>,
    pub size: PageSize,
}

/// A virtual directory checkpoint. Its backend checkpoint, if present, belongs
/// to the bound instance and is never used as a virtual namespace address.
#[derive(Clone)]
pub struct VfsDirectoryCursor {
    pub(crate) path: VirtualPath,
    pub(crate) mounts: Arc<MountTable>,
    pub(crate) after: String,
    pub(crate) backend: Option<BackendDirectory>,
}

#[derive(Clone)]
pub(crate) struct BackendDirectory {
    pub(crate) storage: Arc<dyn crate::application::port::Storage>,
    pub(crate) selection: DirectorySelection,
    pub(crate) after: Option<DirectoryCursor>,
}

pub struct DirPage {
    pub entries: Vec<EntryView>,
    pub continuation: Option<VfsDirectoryCursor>,
}

pub struct ReadFileRequest {
    pub path: VirtualPath,
    pub range: vfs_contract::ReadRange,
}

pub struct WriteFileRequest {
    /// Select staged or atomic publication. An unsupported guarantee fails before staging.
    pub publication: vfs_contract::Publication,
    pub path: VirtualPath,
    pub mode: WriteMode,
}

/// An absolute VFS operand. Routing uses the canonical address and retains
/// the caller's trailing slash as an instance-local directory requirement.
pub struct CreateDirRequest {
    pub(crate) path: VirtualPath,
    pub(crate) mode: crate::resolve::operand::CreateDirectoryMode,
    pub(crate) trailing_slash: bool,
}

impl CreateDirRequest {
    pub fn new(
        path: &str,
        mode: crate::resolve::operand::CreateDirectoryMode,
    ) -> Result<Self, VirtualPathError> {
        Ok(Self {
            path: VirtualPath::parse(path)?,
            mode,
            trailing_slash: path.ends_with('/'),
        })
    }
}

/// An instance-local removal routed by an absolute VFS path.
pub struct RemoveEntryRequest {
    pub(crate) path: VirtualPath,
    pub(crate) kind: vfs_contract::RemoveKind,
    pub(crate) trailing_slash: bool,
}

impl RemoveEntryRequest {
    pub fn new(path: &str, kind: vfs_contract::RemoveKind) -> Result<Self, VirtualPathError> {
        Ok(Self {
            path: VirtualPath::parse(path)?,
            kind,
            trailing_slash: path.ends_with('/'),
        })
    }
}

/// A rename routed within a single VFS mount.
pub struct MoveEntryRequest {
    pub(crate) source: VirtualPath,
    pub(crate) destination: VirtualPath,
    pub(crate) mode: vfs_contract::RenameMode,
    pub(crate) source_slash: bool,
    pub(crate) destination_slash: bool,
}

impl MoveEntryRequest {
    pub fn new(
        source: &str,
        destination: &str,
        mode: vfs_contract::RenameMode,
    ) -> Result<Self, VirtualPathError> {
        Ok(Self {
            source: VirtualPath::parse(source)?,
            destination: VirtualPath::parse(destination)?,
            mode,
            source_slash: source.ends_with('/'),
            destination_slash: destination.ends_with('/'),
        })
    }
}
