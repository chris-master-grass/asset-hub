//! Host-side operations which resolve operands before dispatching to a storage port.
use super::{
    self as resolve,
    operand::{
        CreateDirectoryOperand, ListOperand, ListOperandTarget, ReadOperand, RemoveOperand,
        RenameOperand, StatOperand, WriteOperand,
    },
    policy::IntermediateSymlinks,
};
use crate::application::port::{Storage, StorageFileReader, StorageFileWriter, StorageFuture};
use vfs_contract::{
    ContractViolation, DirectoryPage, Entry, Failure, Operation, StorageError, StoragePath,
    adapter::DirectorySelection,
};

/// Per-call inputs for resolving pathname operands on the opened storage instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LookupContext {
    /// An instance-relative base address for relative operands. Each lookup
    /// resolves it from the instance root without following links in the base.
    /// A missing component returns `NotFound`; a non-directory component
    /// returns `NotDirectory`. A later call may select a replacement directory
    /// at the same address. Absolute operands start at the root.
    pub working_directory: StoragePath,
    /// The policy for links before the final component of an operand.
    pub intermediate_symlinks: IntermediateSymlinks,
}

impl Default for LookupContext {
    fn default() -> Self {
        Self {
            working_directory: StoragePath::root(),
            intermediate_symlinks: IntermediateSymlinks::default(),
        }
    }
}

pub(crate) async fn checked_page(
    storage: &(impl Storage + ?Sized),
    bound: &vfs_contract::adapter::BoundListRequest,
) -> Result<DirectoryPage, StorageError> {
    let page = storage.list_page(bound).await?;
    let invalid = |cause| {
        StorageError::without_effects(
            Operation::List,
            Failure::Contract(ContractViolation::InvalidPage),
            cause,
        )
    };
    page.validate_against(bound)
        .map_err(|cause| invalid(Some(Box::new(cause))))?;
    if page
        .entries()
        .iter()
        .any(|entry| !storage.storage_kinds().contains(entry.storage_kind()))
    {
        return Err(invalid(None));
    }
    Ok(page)
}

/// VFS operations on one opened backend namespace. The resolver owns lookup
/// policy and sends the backend canonical requests with its own observations.
pub trait StorageOperations: Storage {
    /// Retrieve metadata for the entry selected by the request's lookup policy.
    fn stat_entry(&self, request: StatOperand, context: LookupContext) -> StorageFuture<'_, Entry> {
        Box::pin(resolve::stat(self, request, context))
    }

    /// Resolve the initial operand or independently verify the cursor's directory.
    fn select_directory<'a>(
        &'a self,
        request: &'a ListOperand,
        context: LookupContext,
    ) -> StorageFuture<'a, DirectorySelection> {
        Box::pin(async move {
            match request.target() {
                ListOperandTarget::Path(_) => {
                    resolve::select_directory(self, request, context).await
                }
                ListOperandTarget::Continue(cursor) => {
                    let selection = self.resume_directory(cursor).await?;
                    if &selection != cursor.selection() {
                        return Err(StorageError::without_effects(
                            Operation::List,
                            Failure::Contract(ContractViolation::InvalidPage),
                            None,
                        ));
                    }
                    Ok(selection)
                }
            }
        })
    }

    /// Select a directory separately before enumerating a page.
    fn list_entries<'a>(
        &'a self,
        request: &'a ListOperand,
        context: LookupContext,
    ) -> StorageFuture<'a, DirectoryPage> {
        Box::pin(async move {
            let selection = self.select_directory(request, context).await?;
            let bound = request.bind_selection(selection).map_err(|cause| {
                StorageError::without_effects(
                    Operation::List,
                    Failure::Contract(ContractViolation::InvalidPage),
                    Some(Box::new(cause)),
                )
            })?;
            checked_page(self, &bound).await
        })
    }

    /// Resolve the request once and open a range-limited stream bound to the selected file.
    /// Check capabilities before acquiring a reader. Empty ranges and offsets at or
    /// past EOF still perform lookup and return a stream at EOF for a regular file.
    fn read_file(
        &self,
        request: ReadOperand,
        context: LookupContext,
    ) -> StorageFuture<'_, Box<dyn StorageFileReader>> {
        Box::pin(resolve::read(self, request, context))
    }

    /// Stage a complete-file write. The target changes only when commit publishes it.
    fn write_file(
        &self,
        request: WriteOperand,
        context: LookupContext,
    ) -> StorageFuture<'_, Box<dyn StorageFileWriter>> {
        Box::pin(resolve::write(self, request, context))
    }

    /// Create a directory in the backend.
    fn create_dir(
        &self,
        request: CreateDirectoryOperand,
        context: LookupContext,
    ) -> StorageFuture<'_, Entry> {
        Box::pin(resolve::create_directory(self, request, context))
    }

    /// Remove one entry of the requested kind, preserving the final link.
    fn remove_entry(
        &self,
        request: RemoveOperand,
        context: LookupContext,
    ) -> StorageFuture<'_, ()> {
        Box::pin(resolve::remove(self, request, context))
    }

    /// Resolve both operands in one instance and perform a single atomic rename.
    /// When both resolve to the same address, a validated replacement succeeds
    /// without changes and a no-replace rename returns `AlreadyExists`.
    fn move_entry(
        &self,
        request: RenameOperand,
        context: LookupContext,
    ) -> StorageFuture<'_, Entry> {
        Box::pin(resolve::rename(self, request, context))
    }
}

impl<T: Storage + ?Sized> StorageOperations for T {}
