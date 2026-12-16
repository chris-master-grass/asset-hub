//! Mount management use cases.

use crate::{
    application::{
        dto::{MountFilter, MountRequest, MountView},
        error::MountError,
        mount_runtime::MountRuntime,
    },
    domain::{
        StorageInstanceId,
        namespace::{Mount, MountId, MountTable, VirtualPath},
    },
};

use std::sync::Arc;

pub struct MountService {
    runtime: Arc<MountRuntime>,
}

impl MountService {
    pub fn new(runtime: Arc<MountRuntime>) -> Self {
        Self { runtime }
    }

    async fn restore(&self, mounts: Vec<Mount>) -> Result<MountTable, MountError> {
        let policies = self.runtime.policies(&mounts).await?;
        Ok(MountTable::restore(mounts, |id| policies.get(id).copied())?)
    }

    /// Initialize an empty namespace with an enabled root referencing an existing instance.
    ///
    /// Existing definitions are validated and retained, even if `instance` differs.
    /// Invalid non-empty data is reported, never replaced. This does not create
    /// or open a storage instance.
    pub async fn initialize_root(
        &self,
        instance: StorageInstanceId,
    ) -> Result<MountId, MountError> {
        let _write = self.runtime.namespace_write.lock().await;
        let mounts = self.runtime.repository.list(MountFilter::default()).await?;
        if !mounts.is_empty() {
            return Ok(self.restore(mounts).await?.root().id());
        }
        let key = self.runtime.driver_key(&instance).await?;
        if self.runtime.drivers.get(&key).is_none() {
            return Err(MountError::DriverNotRegistered(key));
        }

        let root = Mount::builder()
            .id(MountId::new())
            .virtual_path(VirtualPath::root())
            .instance_id(instance)
            .enabled(true)
            .build();
        let id = root.id();
        let _invalidation = self.runtime.changing_mounts();
        self.runtime.repository.insert(root).await?;
        Ok(id)
    }

    /// Validate namespace rules and obtain a validated instance handle before
    /// persisting a mount. Aliases reuse the runtime's retained storage handle.
    ///
    /// An empty namespace accepts only `/`. Separate runtimes sharing a database
    /// must coordinate their namespace changes externally.
    pub async fn mount(&self, request: MountRequest) -> Result<MountView, MountError> {
        let _write = self.runtime.namespace_write.lock().await;
        let key = self.runtime.driver_key(&request.instance_id).await?;
        let driver = self
            .runtime
            .drivers
            .get(&key)
            .ok_or(MountError::DriverNotRegistered(key))?;
        let mount = Mount::builder()
            .id(MountId::new())
            .virtual_path(request.virtual_path)
            .instance_id(request.instance_id)
            .enabled(true)
            .build();
        let mounts = self.runtime.repository.list(MountFilter::default()).await?;
        if mounts.is_empty() {
            MountTable::new(mount.clone())?;
        } else {
            let mut policies = self.runtime.policies(&mounts).await?;
            let mut table = MountTable::restore(mounts, |id| policies.get(id).copied())?;
            policies.insert(
                mount.instance_id().clone(),
                driver.info().child_mount_policy(),
            );
            table.insert(mount.clone(), |id| policies.get(id).copied())?;
        }
        self.runtime
            .storage(mount.instance_id(), driver.as_ref())
            .await?;
        let _invalidation = self.runtime.changing_mounts();
        self.runtime.repository.insert(mount.clone()).await?;
        Ok(mount.into())
    }

    /// Remove a mount without deleting its storage instance.
    pub async fn unmount(&self, id: MountId) -> Result<(), MountError> {
        let _write = self.runtime.namespace_write.lock().await;
        let mut table = self
            .restore(self.runtime.repository.list(MountFilter::default()).await?)
            .await?;
        table.remove(id)?;
        let _invalidation = self.runtime.changing_mounts();
        self.runtime.repository.remove(id).await?;
        Ok(())
    }

    /// Enable an existing mount.
    pub async fn enable(&self, id: MountId) -> Result<MountView, MountError> {
        self.set_enabled(id, true).await
    }

    /// Disable a mount while retaining its definition.
    pub async fn disable(&self, id: MountId) -> Result<MountView, MountError> {
        self.set_enabled(id, false).await
    }

    /// Retrieve persisted settings without opening the backing instance.
    pub async fn get_mount(&self, id: MountId) -> Result<MountView, MountError> {
        let mount = self.runtime.repository.get(id).await?.ok_or(
            crate::application::error::MountRepositoryError::NotFound(id),
        )?;
        Ok(mount.into())
    }

    /// List mounts matching all supplied filter conditions.
    pub async fn list_mounts(&self, filter: MountFilter) -> Result<Vec<MountView>, MountError> {
        Ok(self
            .runtime
            .repository
            .list(filter)
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn set_enabled(&self, id: MountId, enabled: bool) -> Result<MountView, MountError> {
        let _write = self.runtime.namespace_write.lock().await;
        let mut table = self
            .restore(self.runtime.repository.list(MountFilter::default()).await?)
            .await?;
        if enabled {
            table.enable(id)?;
        } else {
            table.disable(id)?;
        }
        let _invalidation = self.runtime.changing_mounts();
        self.runtime.repository.set_enabled(id, enabled).await?;
        self.get_mount(id).await
    }
}
