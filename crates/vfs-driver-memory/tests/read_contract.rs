mod common;

use common::TestResult;
use vfs_core::application::port::Driver;
use vfs_core::testing::{assert_range_read_contract, assert_stat_binding_contract};
use vfs_driver_memory::{CapacityUnit, MemoryDriver};

#[tokio::test]
async fn memory_range_reads_obey_storage_contract() -> TestResult {
    let driver = MemoryDriver::new()?;
    let registry = common::registry(&driver, common::pool().await?).await?;
    let instance = registry
        .create(common::memory_config(1, CapacityUnit::MiB))
        .await?;
    let storage = driver
        .open(registry.open_context(instance.id.clone()).await?)
        .await?;
    assert_stat_binding_contract(storage.as_ref()).await?;
    assert_range_read_contract(storage.as_ref()).await
}
