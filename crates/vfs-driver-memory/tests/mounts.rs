use vfs_contract::{BackendFailure, Failure, Rejection};
use vfs_core::application::mount_runtime::MountRuntime;
use vfs_core::resolve::operand::CreateDirectoryMode;
mod common;

use common::*;
use std::{num::NonZeroUsize, sync::Arc};
use vfs_contract::StorageKind;
use vfs_contract::WriteMode;
use vfs_core::application::driver_catalog::DriverCatalog;
use vfs_core::application::driver_error::DriverError;
use vfs_core::application::dto::{
    CreateDirRequest, DirQuery, EntryOrigin, MountFilter, MountRequest, MoveEntryRequest,
    ReadFileRequest, RemoveEntryRequest, WriteFileRequest,
};
use vfs_core::application::error::EntryError;
use vfs_core::application::port::MountRepository;
use vfs_core::application::service::{EntryService, MountService};
use vfs_core::domain::StorageInstanceId;
use vfs_core::domain::namespace::{MountTableError, VirtualPath};
use vfs_core::infrastructure::mount_repository::SqliteMountRepository;
use vfs_driver_memory::{CapacityUnit, MemoryDriver};

struct Fixture {
    registry: vfs_core::application::host_instance_registry::HostInstanceRegistry,
    root: vfs_core::application::dto::InstanceInfo,
    repository: Arc<SqliteMountRepository>,
    mounts: MountService,
    entries: EntryService,
}

fn virtual_path(value: &str) -> TestResult<VirtualPath> {
    Ok(VirtualPath::parse(value)?)
}
async fn fixture() -> TestResult<Fixture> {
    let pool = pool().await?;
    let driver = Arc::new(MemoryDriver::new()?);
    let registry = common::registry(driver.as_ref(), pool.clone()).await?;
    let records = Arc::new(vfs_core::infrastructure::instance_record_repository::SqliteInstanceRecordRepository::from_pool(pool.clone()).await?);
    let root = registry
        .create(common::memory_config(64, CapacityUnit::KiB))
        .await?;
    let repository = Arc::new(SqliteMountRepository::from_pool(pool).await?);
    let mut catalog = DriverCatalog::new();
    vfs_core::testing::register_driver(&mut catalog, driver.clone())?;
    let catalog = Arc::new(catalog);
    let runtime = Arc::new(MountRuntime::new(
        repository.clone(),
        catalog,
        records,
        None,
    ));
    let mounts = MountService::new(runtime.clone());
    let entries = EntryService::new(runtime);
    mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/")?,
            instance_id: root.id.clone(),
        })
        .await?;
    Ok(Fixture {
        registry,
        root,
        repository,
        mounts,
        entries,
    })
}

async fn write(entries: &EntryService, value: &str, bytes: &[u8]) -> TestResult {
    let mut writer = entries
        .write_file(WriteFileRequest {
            path: virtual_path(value)?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    writer.write_chunk(bytes).await?;
    let entry = writer.commit().await?;
    assert_eq!(entry.path, virtual_path(value)?);
    Ok(())
}

async fn read(entries: &EntryService, value: &str) -> TestResult<Vec<u8>> {
    let mut reader = entries
        .read_file(ReadFileRequest {
            path: virtual_path(value)?,
            range: vfs_contract::ReadRange::new(0, None)?,
        })
        .await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next_chunk().await? {
        bytes.extend(chunk);
    }
    Ok(bytes)
}

#[tokio::test]
async fn mount_disable_enable_unmount_remount_preserves_instance_and_open_streams() -> TestResult {
    let f = fixture().await?;
    let instance = f
        .registry
        .create(common::memory_config(8, CapacityUnit::KiB))
        .await?;
    let mounted = f
        .mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/ram")?,
            instance_id: instance.id.clone(),
        })
        .await?;
    write(&f.entries, "/ram/file", b"data").await?;
    let mut writer = f
        .entries
        .write_file(WriteFileRequest {
            path: virtual_path("/ram/pending")?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    writer.write_chunk(b"pending").await?;
    let mut reader = f
        .entries
        .read_file(ReadFileRequest {
            path: virtual_path("/ram/file")?,
            range: vfs_contract::ReadRange::new(0, None)?,
        })
        .await?;
    f.mounts.disable(mounted.id).await?;
    assert!(matches!(
        f.entries
            .read_file(ReadFileRequest {
                path: virtual_path("/ram/file")?,
                range: vfs_contract::ReadRange::new(0, None)?,
            })
            .await,
        Err(EntryError::Table(MountTableError::Disabled(_)))
    ));
    assert_eq!(reader.next_chunk().await?.ok_or("chunk")?, b"data");
    f.mounts.enable(mounted.id).await?;
    assert_eq!(read(&f.entries, "/ram/file").await?, b"data");
    f.mounts.unmount(mounted.id).await?;
    assert!(f.registry.get(instance.id.clone()).await?.is_some());
    writer.commit().await?;
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/ram")?,
            instance_id: instance.id.clone(),
        })
        .await?;
    assert_eq!(read(&f.entries, "/ram/pending").await?, b"pending");
    let root_id = f
        .mounts
        .list_mounts(MountFilter::default())
        .await?
        .into_iter()
        .find(|mount| mount.virtual_path.is_root())
        .ok_or("root")?
        .id;
    assert!(matches!(
        f.mounts.unmount(root_id).await,
        Err(vfs_core::application::error::MountError::Table(
            MountTableError::RootCannotBeRemoved
        ))
    ));
    Ok(())
}

#[tokio::test]
async fn missing_instances_and_duplicate_paths_do_not_persist_failed_mounts() -> TestResult {
    let f = fixture().await?;
    let failure = f
        .mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/missing")?,
            instance_id: StorageInstanceId::generate(),
        })
        .await;
    assert!(matches!(
        failure,
        Err(vfs_core::application::error::MountError::Driver(
            DriverError::InstanceNotFound(_)
        ))
    ));
    assert_eq!(f.repository.list(MountFilter::default()).await?.len(), 1);
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/ram")?,
            instance_id: f.root.id.clone(),
        })
        .await?;
    assert!(
        f.mounts
            .mount(MountRequest {
                virtual_path: virtual_path("//ram/")?,
                instance_id: f.root.id.clone()
            })
            .await
            .is_err()
    );
    assert_eq!(f.repository.list(MountFilter::default()).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn nested_mounts_overlay_backend_entries_and_synthesize_missing_parents() -> TestResult {
    let f = fixture().await?;
    write(&f.entries, "/virtual", b"shadowed backend file").await?;
    let instance = f
        .registry
        .create(common::memory_config(1, CapacityUnit::KiB))
        .await?;
    let nested = f
        .mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/virtual/ram")?,
            instance_id: instance.id.clone(),
        })
        .await?;
    write(&f.entries, "/virtual/ram/file", b"nested").await?;
    let view = f.entries.stat_entry(&virtual_path("/virtual")?).await?;
    assert_eq!(view.origin, EntryOrigin::SyntheticDir);
    assert_eq!(view.storage_kind(), &StorageKind::directory());
    let page = f
        .entries
        .list_entries(&virtual_path("/virtual")?, DirQuery::default())
        .await?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].path, virtual_path("/virtual/ram")?);
    assert_eq!(read(&f.entries, "/virtual/ram/file").await?, b"nested");
    f.mounts.disable(nested.id).await?;
    assert!(
        f.entries
            .read_file(ReadFileRequest {
                path: virtual_path("/virtual/ram/file")?,
                range: vfs_contract::ReadRange::new(0, None)?,
            })
            .await
            .is_err()
    );
    f.mounts.unmount(nested.id).await?;
    assert_eq!(
        read(&f.entries, "/virtual").await?,
        b"shadowed backend file"
    );
    Ok(())
}

#[tokio::test]
async fn same_instance_can_be_mounted_twice_but_moves_cannot_cross_mount_boundaries() -> TestResult
{
    let f = fixture().await?;
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/alias")?,
            instance_id: f.root.id.clone(),
        })
        .await?;
    write(&f.entries, "/file", b"shared").await?;
    assert_eq!(read(&f.entries, "/alias/file").await?, b"shared");
    assert!(matches!(
        f.entries
            .move_entry(MoveEntryRequest::new(
                "/file",
                "/alias/new",
                vfs_contract::RenameMode::NoReplace
            )?)
            .await,
        Err(EntryError::CrossMountMove)
    ));
    assert!(matches!(
        f.entries
            .remove_entry(RemoveEntryRequest::new(
                "/alias",
                vfs_contract::RemoveKind::EmptyDirectory
            )?)
            .await,
        Err(EntryError::MountBoundary(_))
    ));
    Ok(())
}

#[tokio::test]
async fn remove_and_rename_use_explicit_kinds_and_keep_vfs_namespace_owned_entries() -> TestResult {
    use vfs_contract::{RemoveKind, RenameMode};

    let f = fixture().await?;
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/virtual/mount")?,
            instance_id: f.root.id.clone(),
        })
        .await?;
    write(&f.entries, "/file", b"retained").await?;
    for path in ["/", "/virtual", "/virtual/mount"] {
        assert!(matches!(
            f.entries
                .remove_entry(RemoveEntryRequest::new(path, RemoveKind::EmptyDirectory)?)
                .await,
            Err(EntryError::MountBoundary(_))
        ));
        assert!(matches!(
            f.entries
                .move_entry(MoveEntryRequest::new("/file", path, RenameMode::Replace)?)
                .await,
            Err(EntryError::MountBoundary(_))
        ));
    }
    assert!(
        matches!(f.entries.remove_entry(RemoveEntryRequest::new("/file/", RemoveKind::NonDirectory)?).await,
        Err(error) if error.storage_error().is_some_and(|error| error.failure() == Failure::Rejected(Rejection::NotDirectory)))
    );
    assert!(
        matches!(f.entries.move_entry(MoveEntryRequest::new("/file", "/target/", RenameMode::NoReplace)?).await,
        Err(error) if error.storage_error().is_some_and(|error| error.failure() == Failure::Rejected(Rejection::NotDirectory)))
    );
    assert_eq!(read(&f.entries, "/file").await?, b"retained");
    f.entries
        .create_dir(CreateDirRequest::new(
            "/directory",
            CreateDirectoryMode::Single,
        )?)
        .await?;
    f.entries
        .move_entry(MoveEntryRequest::new(
            "/directory/",
            "/target/",
            RenameMode::NoReplace,
        )?)
        .await?;
    f.entries
        .remove_entry(RemoveEntryRequest::new(
            "/target/",
            RemoveKind::EmptyDirectory,
        )?)
        .await?;
    f.entries
        .remove_entry(RemoveEntryRequest::new("/file", RemoveKind::NonDirectory)?)
        .await?;
    Ok(())
}

#[tokio::test]
async fn create_dir_preserves_vfs_mount_boundaries_in_both_modes() -> TestResult {
    let f = fixture().await?;
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/gap/ram")?,
            instance_id: f.root.id.clone(),
        })
        .await?;
    for name in ["/", "/gap", "/gap/ram"] {
        for recursive in [false, true] {
            let error = f
                .entries
                .create_dir(CreateDirRequest::new(
                    name,
                    if recursive {
                        vfs_core::resolve::operand::CreateDirectoryMode::Recursive
                    } else {
                        vfs_core::resolve::operand::CreateDirectoryMode::Single
                    },
                )?)
                .await
                .err()
                .ok_or("expected protected namespace entry")?;
            assert!(
                matches!(error, EntryError::MountBoundary(path) if path == virtual_path(name)?)
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn create_dir_at_the_application_entry_preserves_a_trailing_slash() -> TestResult {
    use vfs_core::resolve::operand::CreateDirectoryMode::{Recursive, Single};

    let f = fixture().await?;
    let mut writer = f
        .entries
        .write_file(WriteFileRequest {
            path: virtual_path("/file")?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    writer.commit().await?;
    for (name, rejection) in [
        ("/file", Rejection::AlreadyExists),
        ("/file/", Rejection::NotDirectory),
    ] {
        assert!(
            matches!(f.entries.create_dir(CreateDirRequest::new(name, Single)?).await,
            Err(error) if error.storage_error().is_some_and(|error| error.failure() == Failure::Rejected(rejection)))
        );
    }
    f.entries
        .create_dir(CreateDirRequest::new("/parent/child/", Recursive)?)
        .await?;
    Ok(())
}

#[tokio::test]
async fn capacity_and_unsupported_attribute_failures_reach_vfs_as_domain_errors() -> TestResult {
    let f = fixture().await?;
    let instance = f
        .registry
        .create(common::memory_config(3, CapacityUnit::B))
        .await?;
    f.mounts
        .mount(MountRequest {
            virtual_path: virtual_path("/small")?,
            instance_id: instance.id.clone(),
        })
        .await?;
    let mut writer = f
        .entries
        .write_file(WriteFileRequest {
            path: virtual_path("/small/file")?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    let error = writer
        .write_chunk(b"full")
        .await
        .err()
        .ok_or("quota error")?;
    assert_eq!(
        error.storage_error().ok_or("domain")?.failure(),
        Failure::Backend(BackendFailure::CapacityExceeded)
    );
    assert!(
        matches!(writer.abort().await, Err(error) if error.storage_error().is_some_and(|error| error.failure() == Failure::Backend(BackendFailure::Closed)))
    );
    let error = f
        .entries
        .attribute("/small", vfs_contract::AttributeAction::GetPermissions)
        .await
        .err()
        .ok_or("unsupported")?;
    assert_eq!(
        error.storage_error().ok_or("domain")?.failure(),
        Failure::Rejected(Rejection::Unsupported)
    );
    let error = f
        .entries
        .attribute(
            "/small",
            vfs_contract::AttributeAction::list_xattrs(NonZeroUsize::MIN),
        )
        .await
        .err()
        .ok_or("unsupported")?;
    assert_eq!(
        error.storage_error().ok_or("domain")?.failure(),
        Failure::Rejected(Rejection::Unsupported)
    );
    Ok(())
}

#[tokio::test]
async fn root_initialization_requires_an_existing_instance() -> TestResult {
    let driver = Arc::new(MemoryDriver::new()?);
    let repository = Arc::new(SqliteMountRepository::in_memory().await?);
    let mut catalog = DriverCatalog::new();
    vfs_core::testing::register_driver(&mut catalog, driver)?;
    let records = Arc::new(vfs_core::infrastructure::instance_record_repository::SqliteInstanceRecordRepository::from_pool(pool().await?).await?);
    let runtime = Arc::new(MountRuntime::new(
        repository.clone(),
        Arc::new(catalog),
        records,
        None,
    ));
    let mounts = MountService::new(runtime);
    assert!(matches!(
        mounts.initialize_root(StorageInstanceId::generate()).await,
        Err(vfs_core::application::error::MountError::Driver(
            DriverError::InstanceNotFound(_)
        ))
    ));
    assert!(repository.list(MountFilter::default()).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn commit_and_rename_classify_the_published_path_without_changing_file_io() -> TestResult {
    use vfs_entry::{EntryType, EntryTypeRegistry};
    let f = fixture().await?;
    let image = EntryType::try_from("media:image")?;
    let mut types = EntryTypeRegistry::builder();
    types.register(image.clone(), EntryType::file());
    let selected = image.clone();
    let entries = f.entries.with_entry_types(types, move |path, _| {
        path.as_str().ends_with(".png").then(|| selected.clone())
    })?;
    let mut writer = entries
        .write_file(WriteFileRequest {
            path: virtual_path("/image.png")?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    writer.write_chunk(b"data").await?;
    let published = writer.commit().await?;
    assert_eq!(published.entry_type(), &image);
    assert_eq!(published.size(), Some(4));
    let moved = entries
        .move_entry(MoveEntryRequest::new(
            "/image.png",
            "/plain",
            vfs_contract::RenameMode::NoReplace,
        )?)
        .await?;
    assert_eq!(moved.entry_type(), &EntryType::file());
    assert_eq!(moved.storage_kind(), published.storage_kind());
    assert_eq!(read(&entries, "/plain").await?, b"data");
    Ok(())
}

#[tokio::test]
async fn classification_failure_after_commit_leaves_the_file_published_and_writer_closed()
-> TestResult {
    use vfs_contract::Operation;
    use vfs_entry::{EntryType, EntryTypeRegistry};

    let entries = fixture()
        .await?
        .entries
        .with_entry_types(EntryTypeRegistry::builder(), |_, _| {
            Some(EntryType::directory())
        })?;
    let mut writer = entries
        .write_file(WriteFileRequest {
            path: virtual_path("/published")?,
            mode: WriteMode::CreateNew,
            publication: vfs_contract::Publication::Atomic,
        })
        .await?;
    writer.write_chunk(b"published once").await?;
    assert!(matches!(
        writer.commit().await,
        Err(EntryError::WrongStorageKind {
            operation: Operation::Write,
            ..
        })
    ));
    assert!(matches!(
        writer.commit().await,
        Err(EntryError::Storage(error)) if error.failure() == Failure::Backend(BackendFailure::Closed)
    ));
    assert_eq!(read(&entries, "/published").await?, b"published once");
    Ok(())
}
