#![cfg(target_os = "windows")]
#![allow(dead_code)]

use std::path::Path;
use vfs_core::application::driver_error::{DriverError, InstanceConfigErrorKind};
use vfs_core::application::dto::InstanceConfig;

pub async fn pool() -> Result<sqlx::SqlitePool, Box<dyn std::error::Error>> {
    Ok(sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?)
}

pub fn local_config(root: &Path) -> Result<InstanceConfig, DriverError> {
    let root = root
        .to_str()
        .ok_or_else(|| DriverError::InvalidInstanceConfig {
            field: "root_path".into(),
            kind: InstanceConfigErrorKind::InvalidValue,
        })?;
    Ok(vfs_core::application::dto::InstanceConfig::from([(
        "root_path".into(),
        root.into(),
    )]))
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
