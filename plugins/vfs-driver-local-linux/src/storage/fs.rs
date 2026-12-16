//! Relative directory traversal and backend-neutral error/metadata conversion.

use vfs_contract::{
    BackendFailure, ContractViolation, Failure, Operation, Rejection, StorageError,
};
use vfs_contract::{Entry, EntryName, StorageKind, StoragePath};

use cap_std::fs::{Dir, Metadata};
use std::io;

pub(super) fn error(operation: Operation, error: io::Error) -> StorageError {
    StorageError::without_effects(
        operation,
        crate::error::io_failure(&error),
        Some(Box::new(error)),
    )
}

pub(super) fn entry(
    operation: Operation,
    path: StoragePath,
    metadata: Metadata,
) -> Result<Entry, StorageError> {
    let (kind, size) = if metadata.file_type().is_symlink() {
        (StorageKind::symlink(), None)
    } else if metadata.is_file() {
        (StorageKind::file(), Some(metadata.len()))
    } else if metadata.is_dir() {
        (StorageKind::directory(), None)
    } else {
        use crate::driver::LinuxLocalDriver as Driver;
        use cap_std::fs::FileTypeExt;
        let ty = metadata.file_type();
        let id = if ty.is_socket() {
            Driver::SOCKET
        } else if ty.is_fifo() {
            Driver::FIFO
        } else if ty.is_block_device() {
            Driver::BLOCK
        } else if ty.is_char_device() {
            Driver::CHARACTER
        } else {
            return Err(StorageError::without_effects(
                operation,
                Failure::Rejected(Rejection::Unsupported),
                None,
            ));
        };
        let special = id.parse().map_err(|cause| {
            StorageError::without_effects(
                operation,
                Failure::Contract(ContractViolation::InvalidDeclaration),
                Some(Box::new(cause)),
            )
        })?;
        (special, None)
    };
    Entry::new(
        path,
        kind,
        size,
        metadata.modified().ok().map(|time| time.into_std()),
    )
    .map_err(|cause| {
        StorageError::without_effects(
            operation,
            Failure::Contract(ContractViolation::InvalidEntry),
            Some(Box::new(cause)),
        )
    })
}

fn list_path_error(operation: Operation, cause: vfs_contract::StoragePathError) -> StorageError {
    StorageError::without_effects(
        operation,
        Failure::Rejected(Rejection::PathTooLong),
        Some(Box::new(cause)),
    )
}

pub(super) fn list_entries(
    dir: &Dir,
    bound: &vfs_contract::adapter::BoundListRequest,
) -> Result<vfs_contract::DirectoryPage, StorageError> {
    let operation = Operation::List;
    let address = bound.selection().address();
    let mut names = std::collections::BTreeSet::new();
    for entry in dir.entries().map_err(|cause| error(operation, cause))? {
        let name = entry
            .map_err(|cause| error(operation, cause))?
            .file_name()
            .into_string()
            .map_err(|_| {
                StorageError::without_effects(
                    operation,
                    Failure::Backend(BackendFailure::UnrepresentableName),
                    None,
                )
            })?;
        let name = EntryName::try_from(name.as_str()).map_err(|cause| {
            StorageError::without_effects(
                operation,
                Failure::Backend(BackendFailure::UnrepresentableName),
                Some(Box::new(cause)),
            )
        })?;
        address
            .join(&name)
            .map_err(|cause| list_path_error(operation, cause))?;
        if bound.after().is_none_or(|after| &name > after) {
            names.insert(name);
            if names.len() > bound.size().get() + 1 {
                names.pop_last();
            }
        }
    }
    let more = names.len() > bound.size().get();
    let entries = names
        .into_iter()
        .take(bound.size().get())
        .map(|name| {
            let metadata = dir
                .symlink_metadata(name.as_str())
                .map_err(|cause| error(operation, cause))?;
            entry(
                operation,
                address
                    .join(&name)
                    .map_err(|cause| list_path_error(operation, cause))?,
                metadata,
            )
        })
        .collect::<Result<_, StorageError>>()?;
    vfs_contract::DirectoryPage::new(bound, entries, more).map_err(|cause| {
        StorageError::without_effects(
            operation,
            Failure::Contract(ContractViolation::InvalidPage),
            Some(Box::new(cause)),
        )
    })
}

pub(super) fn dispatched_error(operation: Operation, source: io::Error) -> StorageError {
    StorageError::after_dispatch(
        operation,
        crate::error::io_failure(&source),
        Some(Box::new(source)),
    )
}
