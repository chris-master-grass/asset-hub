//! Host-side classification never changes how a storage operation is dispatched.
use super::{dto::EntryView, error::EntryError};
use crate::domain::namespace::VirtualPath;
use vfs_contract::{Entry, Operation};
use vfs_entry::{EntryType, EntryTypeRegistry};

type Classifier = dyn Fn(&VirtualPath, &Entry) -> Option<EntryType> + Send + Sync;

pub(super) struct Classification {
    pub registry: EntryTypeRegistry,
    pub classify: Box<Classifier>,
}

impl Classification {
    pub fn view(
        &self,
        path: VirtualPath,
        entry: &Entry,
        operation: Operation,
    ) -> Result<EntryView, EntryError> {
        let entry_type =
            (self.classify)(&path, entry).unwrap_or_else(|| entry.storage_kind().into());
        let kind = self
            .registry
            .storage_kind(&entry_type)
            .map_err(|source| EntryError::Classification { operation, source })?;
        if kind != entry.storage_kind() {
            return Err(EntryError::WrongStorageKind {
                operation,
                entry_type,
            });
        }
        Ok(EntryView::from_storage(path, entry, entry_type))
    }
}
