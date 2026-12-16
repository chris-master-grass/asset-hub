use ah_vfs::application::mount_runtime::MountRuntime;
use vfs_contract::{ContractViolation, Failure, Operation, Rejection, StorageError};
mod common;

use ah_vfs::application::driver_catalog::DriverCatalog;
use ah_vfs::application::driver_info::DriverInfo;
use ah_vfs::application::dto::*;
use ah_vfs::application::error::EntryError;
use ah_vfs::application::port::{DriverFuture, Storage, StorageFuture};
use ah_vfs::application::service::{EntryService, MountService};
use ah_vfs::domain::namespace::{ChildMountPolicy, VirtualPath};
use ah_vfs::domain::{DriverInstance, DriverKey, InstanceId};
use ah_vfs::infrastructure::mount_repository::SqliteMountRepository;
use vfs_contract::{
    BackendFailure, DirectoryPage, Entry, PageSize, StorageKind, StoragePath,
    adapter::{BoundListRequest, DirectoryIdentity, DirectorySelection},
};

use std::{
    error::Error,
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Clone)]
enum Response {
    Normal,
    WrongBinding,
    RepeatedFirstPage(Arc<AtomicBool>),
    RetiredAfterScan,
}

struct TestDriver {
    info: DriverInfo,
    response: Response,
}
fn test_capabilities() -> vfs_contract::Capabilities {
    vfs_contract::Capabilities::default()
        .with_stat(true)
        .with_list(true)
}
struct TestStorage {
    instance: InstanceId,
    response: Response,
    retired: AtomicBool,
}

impl common::Backend for TestDriver {
    fn info(&self) -> &DriverInfo {
        &self.info
    }
    fn open(
        &self,
        context: ah_vfs::application::port::OpenContext,
    ) -> DriverFuture<'_, Arc<dyn Storage>> {
        let instance = context.instance_id().clone();
        Box::pin(async move {
            Ok(Arc::new(TestStorage {
                instance,
                response: self.response.clone(),
                retired: AtomicBool::new(false),
            }) as Arc<dyn Storage>)
        })
    }
}

fn invalid_metadata(
    operation: Operation,
    cause: impl Error + Send + Sync + 'static,
) -> StorageError {
    StorageError::without_effects(
        operation,
        Failure::Contract(ContractViolation::InvalidResponse),
        Some(Box::new(cause)),
    )
}

impl Storage for TestStorage {
    fn capabilities(&self) -> vfs_contract::Capabilities {
        test_capabilities()
    }

    fn is_stale(&self) -> bool {
        self.retired.load(Ordering::Relaxed)
    }
    fn chunk_size(&self) -> NonZeroUsize {
        NonZeroUsize::MIN
    }
    fn begin_lookup(
        &self,
        operation: Operation,
    ) -> StorageFuture<'_, Box<dyn ah_vfs::application::port::OperationLookup>> {
        let size = if self.instance.as_str() == "leaf" {
            42
        } else {
            7
        };
        Box::pin(async move { Ok(Box::new(common::TestLookup::new(operation, size)) as _) })
    }

    fn resume_directory<'a>(
        &'a self,
        _: &'a vfs_contract::DirectoryCursor,
    ) -> StorageFuture<'a, DirectorySelection> {
        Box::pin(async { Ok(common::TestLookup::selection()) })
    }

    fn list_page<'a>(&'a self, bound: &'a BoundListRequest) -> StorageFuture<'a, DirectoryPage> {
        Box::pin(async move {
            if matches!(self.response, Response::RetiredAfterScan) && bound.after().is_some() {
                self.retired.store(true, Ordering::Relaxed);
            }
            if matches!(self.response, Response::WrongBinding) {
                let request = vfs_contract::ListRequest::new(StoragePath::root(), bound.size());
                let wrong = DirectorySelection::from_lookup(
                    StoragePath::root(),
                    DirectoryIdentity::from_bytes([2; 16]),
                );
                let wrong = request.into_bound(wrong).map_err(|cause| {
                    StorageError::without_effects(
                        Operation::List,
                        Failure::InvalidBinding,
                        Some(Box::new(cause)),
                    )
                })?;
                return DirectoryPage::new(&wrong, vec![], false)
                    .map_err(|cause| invalid_metadata(Operation::List, cause));
            }
            let first;
            let bound = if matches!(&self.response, Response::RepeatedFirstPage(repeat) if repeat.load(Ordering::Relaxed))
            {
                first = vfs_contract::ListRequest::new(
                    bound.selection().address().clone(),
                    bound.size(),
                )
                .into_bound(bound.selection().clone())
                .map_err(|cause| invalid_metadata(Operation::List, cause))?;
                &first
            } else {
                bound
            };
            let mut names = ["a", "docs", "z"]
                .into_iter()
                .filter(|name| bound.after().is_none_or(|after| *name > after.as_str()));
            // A backend can deliberately return short pages.
            let entries = names
                .next()
                .map(|name| {
                    let path = StoragePath::try_from(name)
                        .map_err(|cause| invalid_metadata(Operation::List, cause))?;
                    Entry::new(path, StorageKind::file(), Some(1), None)
                        .map_err(|cause| invalid_metadata(Operation::List, cause))
                })
                .transpose()?
                .into_iter()
                .collect();
            DirectoryPage::new(bound, entries, names.next().is_some())
                .map_err(|cause| invalid_metadata(Operation::List, cause))
        })
    }
}

async fn services(response: Response) -> TestResult<(EntryService, MountService)> {
    let key = DriverKey::parse("fake")?;
    let mut drivers = DriverCatalog::new();
    common::register(
        &mut drivers,
        common::managed(Arc::new(TestDriver {
            info: DriverInfo::builder()
                .capabilities(test_capabilities())
                .key(key.clone())
                .name("Test".into())
                .version(semver::Version::new(0, 1, 0))
                .child_mount_policy(ChildMountPolicy::Allow)
                .build(),
            response,
        })),
    )?;
    let drivers = Arc::new(drivers);
    let repository = Arc::new(SqliteMountRepository::in_memory().await?);
    let runtime = Arc::new({
        let drivers = drivers;
        let records = common::Records::seeded(&drivers, &["root", "leaf"])?;
        MountRuntime::new(repository, drivers, records, None)
    });
    let files = EntryService::new(runtime.clone());
    let mounts = MountService::new(runtime);
    mounts
        .initialize_root(DriverInstance::new(key, InstanceId::parse("root")?))
        .await?;
    Ok((files, mounts))
}

#[tokio::test]
async fn resolves_the_deepest_driver_instance_and_maps_metadata_to_virtual_paths() -> TestResult {
    let (files, mounts) = services(Response::Normal).await?;
    mounts
        .mount(MountRequest {
            virtual_path: VirtualPath::parse("/docs")?,
            driver_instance: DriverInstance::new(
                DriverKey::parse("fake")?,
                InstanceId::parse("leaf")?,
            ),
        })
        .await?;
    let entry = files
        .stat_entry(&VirtualPath::parse("/docs/inside")?)
        .await?;
    assert_eq!(entry.path.as_str(), "/docs/inside");
    assert_eq!(entry.size(), Some(42));
    assert_eq!(
        files
            .stat_entry(&VirtualPath::parse("/docs-old")?)
            .await?
            .size(),
        Some(7)
    );
    Ok(())
}

#[tokio::test]
async fn namespace_pagination_keeps_overlay_order_and_validates_virtual_checkpoints() -> TestResult
{
    let (files, mounts) = services(Response::Normal).await?;
    let mounted = mounts
        .mount(MountRequest {
            virtual_path: VirtualPath::parse("/docs")?,
            driver_instance: DriverInstance::new(
                DriverKey::parse("fake")?,
                InstanceId::parse("leaf")?,
            ),
        })
        .await?;
    let root = VirtualPath::root();
    let size = PageSize::new(1)?;
    let first = files
        .list_entries(&root, DirQuery { cursor: None, size })
        .await?;
    assert_eq!(first.entries[0].path.as_str(), "/a");
    let cursor = first.continuation.ok_or("expected virtual checkpoint")?;
    assert!(matches!(
        files
            .list_entries(
                &VirtualPath::parse("/docs")?,
                DirQuery {
                    cursor: Some(cursor.clone()),
                    size
                }
            )
            .await,
        Err(EntryError::CursorPathMismatch)
    ));
    let second = files
        .list_entries(
            &root,
            DirQuery {
                cursor: Some(cursor.clone()),
                size,
            },
        )
        .await?;
    assert_eq!(second.entries[0].path.as_str(), "/docs");
    assert_eq!(
        second.entries[0].origin,
        EntryOrigin::MountPoint { enabled: true }
    );
    let third = files
        .list_entries(
            &root,
            DirQuery {
                cursor: second.continuation,
                size,
            },
        )
        .await?;
    assert_eq!(third.entries[0].path.as_str(), "/z");
    assert!(third.continuation.is_none());
    mounts.disable(mounted.id).await?;
    assert!(
        matches!(files.list_entries(&root, DirQuery { cursor: Some(cursor), size }).await,
        Err(EntryError::Storage(error)) if error.failure() == Failure::Backend(BackendFailure::Stale))
    );
    Ok(())
}

#[tokio::test]
async fn virtual_cursor_rejects_a_retired_instance() -> TestResult {
    let (files, _) = services(Response::RetiredAfterScan).await?;
    let root = VirtualPath::root();
    let size = PageSize::new(1)?;
    let first = files
        .list_entries(&root, DirQuery { cursor: None, size })
        .await?;
    let cursor = first.continuation.ok_or("expected continuation")?;
    assert!(
        matches!(files.list_entries(&root, DirQuery { cursor: Some(cursor), size }).await,
        Err(EntryError::Storage(error)) if error.failure() == Failure::Backend(BackendFailure::Stale))
    );
    Ok(())
}

#[tokio::test]
async fn adapter_must_resume_the_directory_requested_by_the_cursor() -> TestResult {
    use ah_vfs::resolve::StorageOperations;
    use ah_vfs::resolve::operand::{ListOperand, ListOperandTarget};
    use vfs_contract::{DirectoryCursor, EntryName, MutationOutcome};

    let storage = TestStorage {
        instance: InstanceId::parse("root")?,
        response: Response::Normal,
        retired: AtomicBool::new(false),
    };
    let cursor = DirectoryCursor::from_checkpoint(
        DirectorySelection::from_lookup(
            StoragePath::root(),
            DirectoryIdentity::from_bytes([2; 16]),
        ),
        EntryName::try_from("a")?,
    )?;
    let request = ListOperand::new(ListOperandTarget::Continue(cursor), PageSize::DEFAULT);
    let error = storage
        .select_directory(&request, Default::default())
        .await
        .err()
        .ok_or("wrong directory identity accepted")?;
    assert_eq!(
        error.failure(),
        Failure::Contract(ContractViolation::InvalidPage)
    );
    assert_eq!(error.outcome(), MutationOutcome::Unchanged);
    Ok(())
}

#[tokio::test]
async fn page_from_another_binding_is_rejected() -> TestResult {
    let (files, _) = services(Response::WrongBinding).await?;
    assert!(matches!(
        files
            .list_entries(&VirtualPath::root(), Default::default())
            .await,
        Err(EntryError::Storage(error))
            if error.failure() == Failure::Contract(ContractViolation::InvalidPage)
    ));
    Ok(())
}

#[tokio::test]
async fn repeated_first_page_is_rejected_by_direct_and_mounted_listing() -> TestResult {
    use ah_vfs::resolve::StorageOperations;
    use ah_vfs::resolve::operand::{ListOperand, ListOperandTarget};
    use ah_vfs::resolve::path::PathExpr;
    use vfs_contract::{DirectoryPageError, MutationOutcome};

    let repeat = Arc::new(AtomicBool::new(true));
    let response = Response::RepeatedFirstPage(repeat.clone());
    let size = PageSize::new(1)?;
    let storage = TestStorage {
        instance: InstanceId::parse("root")?,
        response: response.clone(),
        retired: AtomicBool::new(false),
    };
    let first = ListOperand::new(ListOperandTarget::Path(PathExpr::parse("/")?), size);
    let page = storage.list_entries(&first, Default::default()).await?;
    let cursor = page.continuation().ok_or("expected storage continuation")?;
    let next = ListOperand::new(ListOperandTarget::Continue(cursor), size);
    let direct_error = storage
        .list_entries(&next, Default::default())
        .await
        .err()
        .ok_or("direct listing accepted the first page again")?;

    // The mounted listing may look ahead before returning its first page.
    repeat.store(false, Ordering::Relaxed);
    let (files, _) = services(response).await?;
    let root = VirtualPath::root();
    let page = files
        .list_entries(&root, DirQuery { cursor: None, size })
        .await?;
    let cursor = page.continuation.ok_or("expected virtual continuation")?;
    repeat.store(true, Ordering::Relaxed);
    let EntryError::Storage(virtual_error) = files
        .list_entries(
            &root,
            DirQuery {
                cursor: Some(cursor),
                size,
            },
        )
        .await
        .err()
        .ok_or("virtual listing accepted the first page again")?
    else {
        return Err("expected storage error from virtual listing".into());
    };

    for error in [direct_error, virtual_error] {
        assert_eq!(error.operation(), Operation::List);
        assert_eq!(
            error.failure(),
            Failure::Contract(ContractViolation::InvalidPage)
        );
        assert_eq!(error.outcome(), MutationOutcome::Unchanged);
        assert_eq!(
            error.source().and_then(|source| source.downcast_ref()),
            Some(&DirectoryPageError::BeforeCursor),
        );
    }
    Ok(())
}

#[tokio::test]
async fn virtual_only_ancestors_support_pagination_without_a_storage_address() -> TestResult {
    let (files, mounts) = services(Response::Normal).await?;
    let parent = VirtualPath::parse("/cloud:archive")?;
    let mut ids = Vec::new();
    for name in ["b", "a"] {
        let mounted = mounts
            .mount(MountRequest {
                virtual_path: parent.join(name)?,
                driver_instance: DriverInstance::new(
                    DriverKey::parse("fake")?,
                    InstanceId::parse("leaf")?,
                ),
            })
            .await?;
        ids.push(mounted.id);
    }
    assert_eq!(
        files.stat_entry(&parent).await?.origin,
        EntryOrigin::SyntheticDir
    );
    let size = PageSize::new(1)?;
    let first = files
        .list_entries(&parent, DirQuery { cursor: None, size })
        .await?;
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].path, parent.join("a")?);
    let cursor = first.continuation.ok_or("expected a second mount")?;
    let second = files
        .list_entries(
            &parent,
            DirQuery {
                cursor: Some(cursor.clone()),
                size,
            },
        )
        .await?;
    assert_eq!(second.entries.len(), 1);
    assert_eq!(second.entries[0].path, parent.join("b")?);
    assert!(second.continuation.is_none());
    assert!(matches!(
        files
            .list_entries(&parent.join("missing")?, DirQuery::default())
            .await,
        Err(EntryError::InvalidStorageAddress(_))
    ));
    mounts.disable(ids[0]).await?;
    assert!(matches!(
        files.list_entries(&parent, DirQuery { cursor: Some(cursor), size }).await,
        Err(EntryError::Storage(error)) if error.failure() == Failure::Backend(BackendFailure::Stale)
    ));
    Ok(())
}

#[tokio::test]
async fn mount_points_and_synthetic_dirs_keep_distinct_namespace_behavior() -> TestResult {
    let (files, mounts) = services(Response::Normal).await?;
    let nested = VirtualPath::parse("/docs/nested")?;
    let mounted = mounts
        .mount(MountRequest {
            virtual_path: nested.clone(),
            driver_instance: DriverInstance::new(
                DriverKey::parse("fake")?,
                InstanceId::parse("leaf")?,
            ),
        })
        .await?;
    let ancestor = VirtualPath::parse("/docs")?;
    let root = files.stat_entry(&VirtualPath::root()).await?;
    assert_eq!(root.origin, EntryOrigin::MountPoint { enabled: true });
    assert_eq!(root.storage_kind(), &StorageKind::directory());
    let synthetic = files.stat_entry(&ancestor).await?;
    assert_eq!(synthetic.origin, EntryOrigin::SyntheticDir);
    assert_eq!(synthetic.storage_kind(), &StorageKind::directory());
    let leaf = files.stat_entry(&nested).await?;
    assert_eq!(leaf.origin, EntryOrigin::MountPoint { enabled: true });
    assert_eq!(leaf.storage_kind(), &StorageKind::directory());

    for path in [VirtualPath::root(), ancestor.clone(), nested.clone()] {
        let error = files
            .read_file(ReadFileRequest {
                path: path.clone(),
                range: vfs_contract::ReadRange::new(0, None)?,
            })
            .await
            .err()
            .ok_or("namespace dir is not a file")?;
        assert_eq!(
            error.storage_error().ok_or("storage error")?.failure(),
            Failure::Rejected(Rejection::IsDirectory)
        );
        assert!(matches!(
            files.create_dir(CreateDirRequest::new(path.as_str(), ah_vfs::resolve::operand::CreateDirectoryMode::Recursive)?).await,
            Err(EntryError::MountBoundary(boundary)) if boundary == path
        ));
    }

    mounts.disable(mounted.id).await?;
    // A disabled submount still creates and shadows its synthetic ancestor.
    let page = files.list_entries(&ancestor, DirQuery::default()).await?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].path, nested);
    assert_eq!(
        page.entries[0].origin,
        EntryOrigin::MountPoint { enabled: false }
    );
    assert!(matches!(files.stat_entry(&nested).await,
        Err(EntryError::Table(ah_vfs::domain::namespace::MountTableError::Disabled(id))) if id == mounted.id
    ));
    let error = files
        .read_file(ReadFileRequest {
            path: nested,
            range: vfs_contract::ReadRange::new(0, None)?,
        })
        .await
        .err()
        .ok_or("disabled mount")?;
    assert!(matches!(error,
        EntryError::Table(ah_vfs::domain::namespace::MountTableError::Disabled(id)) if id == mounted.id
    ));
    Ok(())
}

#[tokio::test]
async fn logical_subtypes_preserve_file_metadata_and_are_consistent_across_views() -> TestResult {
    use vfs_entry::{EntryType, EntryTypeRegistry};
    let (files, _mounts) = services(Response::Normal).await?;
    let image = EntryType::try_from("media:image")?;
    let png = EntryType::try_from("media:png")?;
    let mut types = EntryTypeRegistry::builder();
    types.register(png.clone(), image.clone());
    types.register(image.clone(), EntryType::file());
    let selected = png.clone();
    let files = files.with_entry_types(types, move |path, _| {
        (path.as_str() == "/a").then(|| selected.clone())
    })?;
    let view = files.stat_entry(&VirtualPath::parse("/a")?).await?;
    assert_eq!(view.entry_type(), &png);
    assert_eq!(view.storage_kind(), &StorageKind::file());
    assert_eq!(view.size(), Some(7));
    assert!(files.entry_types().is_a(view.entry_type(), &image)?);
    let page = files
        .list_entries(&VirtualPath::root(), DirQuery::default())
        .await?;
    assert_eq!(page.entries[0].entry_type(), &png);
    assert_eq!(page.entries[1].entry_type(), &EntryType::file());
    Ok(())
}

#[tokio::test]
async fn listing_classifies_only_the_entries_returned_on_this_page() -> TestResult {
    use vfs_entry::{EntryType, EntryTypeRegistry};
    let (files, _mounts) = services(Response::Normal).await?;
    let unknown = EntryType::try_from("media:unknown")?;
    let files = files.with_entry_types(EntryTypeRegistry::builder(), move |path, _| {
        (path.as_str() == "/docs").then(|| unknown.clone())
    })?;
    let root = VirtualPath::root();
    let size = PageSize::new(1)?;
    let first = files
        .list_entries(&root, DirQuery { cursor: None, size })
        .await?;
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].path.as_str(), "/a");
    let cursor = first.continuation.ok_or("expected a second page")?;
    assert!(matches!(
        files
            .list_entries(
                &root,
                DirQuery {
                    cursor: Some(cursor),
                    size
                }
            )
            .await,
        Err(EntryError::Classification {
            operation: Operation::List,
            ..
        })
    ));
    Ok(())
}

#[tokio::test]
async fn unknown_or_cross_tree_classification_fails_explicitly() -> TestResult {
    use vfs_entry::{EntryType, EntryTypeRegistry};
    let (files, _mounts) = services(Response::Normal).await?;
    let unknown = EntryType::try_from("media:unknown")?;
    let files = files.with_entry_types(EntryTypeRegistry::builder(), move |path, _| {
        Some(if path.as_str() == "/a" {
            unknown.clone()
        } else {
            EntryType::directory()
        })
    })?;
    assert!(matches!(
        files.stat_entry(&VirtualPath::parse("/a")?).await,
        Err(EntryError::Classification { .. })
    ));
    assert!(matches!(
        files.stat_entry(&VirtualPath::parse("/b")?).await,
        Err(EntryError::WrongStorageKind { .. })
    ));
    Ok(())
}
