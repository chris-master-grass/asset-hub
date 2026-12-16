//! Driver-independent instance views and mount-reference protection.

use crate::application::driver_error::DriverError;
use crate::application::driver_error::{LifecycleError, LifecycleFailure};
use crate::application::dto::{
    InstanceConfig, InstanceConfigSchema, InstanceInfo, InstancePage, InstanceQuery, MountFilter,
    RemoveInstanceOutcome,
};
use crate::application::error::InstanceError;
use crate::application::host_instance_registry::HostInstanceRegistry;
use crate::application::mount_runtime::MountRuntime;
use crate::application::port::{Driver, Storage};
use crate::domain::{DriverKey, StorageInstanceId};
use std::sync::Arc;

/// Global host instance management. Mount changes and removal are serialized
/// within the shared runtime. Hosts sharing a database across runtimes must
/// also coordinate writes across those runtime boundaries.
pub struct InstanceService {
    runtime: Arc<MountRuntime>,
}

impl InstanceService {
    pub fn new(runtime: Arc<MountRuntime>) -> Self {
        Self { runtime }
    }

    fn driver(&self, key: &DriverKey) -> Result<&Arc<dyn Driver>, InstanceError> {
        self.runtime
            .drivers
            .get(key)
            .ok_or_else(|| InstanceError::DriverNotRegistered(key.clone()))
    }

    /// Discover one driver's creation fields, without knowing its concrete type.
    pub fn instance_config_schema(
        &self,
        driver_key: &DriverKey,
    ) -> Result<Option<InstanceConfigSchema>, InstanceError> {
        Ok(self
            .driver(driver_key)?
            .info()
            .instance_config_schema()
            .cloned())
    }

    /// Select the driver by key, then forward parameters for authoritative validation.
    /// The host assigns the ID and persists the immutable driver association.
    pub async fn create_instance(
        &self,
        driver_key: &DriverKey,
        config: InstanceConfig,
    ) -> Result<InstanceInfo, InstanceError> {
        let driver = self.driver(driver_key)?;
        if driver.info().instance_config_schema().is_none() {
            return Err(
                DriverError::from(LifecycleError::new(LifecycleFailure::Unsupported)).into(),
            );
        }
        Ok(self
            .runtime
            .host_registry(driver.as_ref())
            .create(config)
            .await?)
    }

    /// Read the stored public view even if the driver is offline or uninstalled.
    pub async fn get_instance(
        &self,
        id: &StorageInstanceId,
    ) -> Result<Option<InstanceInfo>, InstanceError> {
        Ok(self
            .runtime
            .records
            .get(id.clone())
            .await?
            .as_ref()
            .map(HostInstanceRegistry::info))
    }

    /// Page over the global ID order, optionally filtered by driver.
    pub async fn list_instances(
        &self,
        query: InstanceQuery,
    ) -> Result<InstancePage, InstanceError> {
        let page = self.runtime.records.list(query).await?;
        Ok(InstancePage {
            instances: page
                .records
                .iter()
                .map(HostInstanceRegistry::info)
                .collect(),
            next_after: page.next_after,
        })
    }

    /// Open or reuse the storage handle selected by the persisted driver key.
    pub async fn open_instance(
        &self,
        id: &StorageInstanceId,
    ) -> Result<Arc<dyn Storage>, InstanceError> {
        let driver = self.driver(&self.runtime.driver_key(id).await?)?;
        Ok(self.runtime.storage(id, driver.as_ref()).await?)
    }

    /// Replace instance configuration. Immutable fields cannot
    /// change; mount references permit mutable updates. Existing cache invalidation also covers errors/cancellation.
    pub async fn update_instance(
        &self,
        instance: &StorageInstanceId,
        config: InstanceConfig,
    ) -> Result<InstanceInfo, InstanceError> {
        let driver = self.driver(&self.runtime.driver_key(instance).await?)?;
        let registry = self.runtime.host_registry(driver.as_ref());
        let _invalidation = self.runtime.changing_instance(instance.clone());
        Ok(registry.update(instance.clone(), config).await?)
    }

    /// Remove an unreferenced registration, retaining backend and session semantics
    /// defined by Driver. Never unmount, open storage, or infer absence from errors.
    /// Referenced IDs are rejected even if their driver record is already absent.
    /// Evict runtime retention before/after removal, including errors and cancellation.
    pub async fn remove_instance(
        &self,
        instance: &StorageInstanceId,
    ) -> Result<RemoveInstanceOutcome, InstanceError> {
        let _write = self.runtime.namespace_write.lock().await;
        let mut mounts = self
            .runtime
            .repository
            .list(MountFilter::default().instance_id(instance.clone()))
            .await?;
        mounts.sort_by(|a, b| a.virtual_path().as_str().cmp(b.virtual_path().as_str()));
        if !mounts.is_empty() {
            return Err(InstanceError::InstanceInUse {
                instance: instance.clone(),
                mounts: mounts.into_iter().map(|mount| mount.id()).collect(),
            });
        }
        let _invalidation = self.runtime.changing_instance(instance.clone());
        Ok(self.runtime.records.remove(instance.clone()).await?)
    }
}
