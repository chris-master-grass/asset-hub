#![allow(dead_code)]
use vfs_contract::{Failure, Rejection};
use vfs_core::resolve::StorageOperations;
use vfs_core::resolve::path::RootedPath;

use vfs_contract::StoragePath;
use vfs_core::application::port::{Storage, StorageFileReader};

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn memory_config(
    size: u64,
    unit: vfs_driver_memory::CapacityUnit,
) -> vfs_core::application::dto::InstanceConfig {
    vfs_core::application::dto::InstanceConfig::from([
        ("capacity_size".into(), size.into()),
        ("capacity_unit".into(), unit.as_str().into()),
    ])
}

pub fn path(value: &str) -> TestResult<StoragePath> {
    Ok(StoragePath::try_from(value)?)
}

pub async fn pool() -> TestResult<sqlx::SqlitePool> {
    Ok(sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?)
}

pub async fn put(storage: &dyn Storage, name: &str, bytes: &[u8]) -> TestResult {
    let mut writer = storage
        .write_file(
            vfs_core::resolve::operand::WriteOperand::new(
                path(name)?.to_rooted_expr(),
                vfs_contract::WriteMode::CreateNew,
                vfs_contract::Publication::Staged,
            ),
            Default::default(),
        )
        .await?;
    writer.write_chunk(bytes).await?;
    writer.commit().await?;
    Ok(())
}

pub async fn collect(reader: &mut dyn StorageFileReader) -> TestResult<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.next_chunk().await? {
        assert!(!chunk.is_empty());
        bytes.extend(chunk);
    }
    assert!(reader.next_chunk().await?.is_none());
    Ok(bytes)
}

pub async fn get(storage: &dyn Storage, name: &str) -> TestResult<Vec<u8>> {
    collect(
        storage
            .read_file(
                vfs_core::resolve::operand::ReadOperand::new(
                    path(name)?.to_rooted_expr(),
                    vfs_contract::ReadRange::FULL,
                ),
                Default::default(),
            )
            .await?
            .as_mut(),
    )
    .await
}

pub async fn mkdir(storage: &dyn Storage, name: &str) -> TestResult {
    storage
        .create_dir(
            vfs_core::resolve::operand::CreateDirectoryOperand::new(
                path(name)?.to_rooted_expr(),
                vfs_core::resolve::operand::CreateDirectoryMode::Recursive,
            ),
            Default::default(),
        )
        .await?;
    Ok(())
}

pub async fn exists(storage: &dyn Storage, name: &str) -> TestResult<bool> {
    match storage
        .stat_entry(
            vfs_core::resolve::operand::StatOperand::new(
                path(name)?.to_rooted_expr(),
                vfs_core::resolve::policy::SymlinkAction::Preserve,
            ),
            Default::default(),
        )
        .await
    {
        Ok(_) => Ok(true),
        Err(error) if error.failure() == Failure::Rejected(Rejection::NotFound) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub async fn registry(
    driver: &dyn vfs_core::application::port::Driver,
    pool: sqlx::SqlitePool,
) -> Result<
    vfs_core::application::host_instance_registry::HostInstanceRegistry,
    Box<dyn std::error::Error>,
> {
    let provisioner = driver.provisioner();
    Ok(vfs_core::application::host_instance_registry::HostInstanceRegistry::new(
        driver.info(), provisioner,
        std::sync::Arc::new(vfs_core::infrastructure::instance_record_repository::SqliteInstanceRecordRepository::from_pool(pool).await?), None))
}
