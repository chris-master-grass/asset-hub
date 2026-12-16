//! Conversions at storage adapter boundaries.
use super::{BackendFailure, EntryName, StoragePath};

/// Decode a name observed on the backend without normalizing its spelling.
pub fn decode_entry_name(bytes: &[u8]) -> Result<EntryName, BackendFailure> {
    let text = std::str::from_utf8(bytes).map_err(|_| BackendFailure::UnrepresentableName)?;
    EntryName::try_from(text).map_err(|_| BackendFailure::UnrepresentableName)
}

/// Owned components for binding lookup slots and directory cursors.
pub trait StoragePathExt {
    fn name(&self) -> Option<EntryName>;
    fn entry_names(&self) -> impl DoubleEndedIterator<Item = EntryName> + '_;
    fn split_name(&self) -> Option<(&str, &str)>;
}

impl StoragePathExt for StoragePath {
    fn name(&self) -> Option<EntryName> {
        self.entry_names().next_back()
    }

    fn entry_names(&self) -> impl DoubleEndedIterator<Item = EntryName> + '_ {
        self.components().map(|part| {
            // StoragePath validates each component with EntryName's rules.
            #[allow(clippy::expect_used)]
            EntryName::try_from(part).expect("validated storage path component")
        })
    }

    fn split_name(&self) -> Option<(&str, &str)> {
        let name = self.last_name()?;
        Some((
            self.as_str()
                .rsplit_once('/')
                .map_or("", |(parent, _)| parent),
            name,
        ))
    }
}
