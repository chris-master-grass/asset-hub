use crate::{Capacity, CapacityUnit, MemoryDriverError, MemoryStorage};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::Mutex;
use vfs_core::application::driver_error::{DriverError, InstanceConfigErrorKind};
use vfs_core::application::driver_error::{LifecycleError, LifecycleFailure};
use vfs_core::application::driver_info::DriverInfo;
use vfs_core::application::dto::{
    InstanceConfig, InstanceConfigSchema, instance_config_string, instance_config_u64,
    validate_instance_config_fields,
};
use vfs_core::application::port::{
    Driver, DriverFuture, InstanceProvisioner, OpenContext, PreparedConfig, Storage,
};
use vfs_core::domain::namespace::ChildMountPolicy;
use vfs_core::domain::{DriverKey, StorageInstanceId};

/// Repeated opens on this driver share volatile contents. Deleting an instance
/// retains its data until the driver is dropped. Existing handles may outlive it.
pub struct MemoryDriver {
    info: DriverInfo,
    opened: Mutex<BTreeMap<StorageInstanceId, Arc<MemoryStorage>>>,
}
impl MemoryDriver {
    pub const KEY: &'static str = "memory";
    pub fn new() -> Result<Self, MemoryDriverError> {
        Ok(Self {
            info: DriverInfo::builder()
                .key(DriverKey::parse(Self::KEY).map_err(MemoryDriverError::from)?)
                .name("Memory storage".into())
                .version(semver::Version::new(0, 1, 0))
                .child_mount_policy(ChildMountPolicy::Allow)
                .maybe_instance_config_schema(instance_config_schema())
                .capabilities(MemoryStorage::supported_capabilities())
                .build(),
            opened: Mutex::default(),
        })
    }
}
impl Driver for MemoryDriver {
    fn provisioner(&self) -> Arc<dyn InstanceProvisioner> {
        Arc::new(MemoryProvisioner)
    }
    fn info(&self) -> &DriverInfo {
        &self.info
    }
    fn open(&self, context: OpenContext) -> DriverFuture<'_, Arc<dyn Storage>> {
        Box::pin(async move {
            let config = context.config();
            let capacity = capacity(config)?;
            let mut opened = self.opened.lock().await;
            let storage = match opened.entry(context.instance_id().clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Arc::new(MemoryStorage::new(capacity)))
                }
            };
            if storage.capacity() != capacity {
                return Err(LifecycleError::new(LifecycleFailure::InvalidRecord).into());
            }
            Ok(storage.clone() as Arc<dyn Storage>)
        })
    }
}
fn capacity(config: &InstanceConfig) -> Result<Capacity, DriverError> {
    validate_instance_config_fields(config, &["capacity_size", "capacity_unit"])?;
    let size = instance_config_u64(config, "capacity_size")?;
    let unit: CapacityUnit = instance_config_string(config, "capacity_unit")?
        .parse()
        .map_err(|_| DriverError::InvalidInstanceConfig {
            field: "capacity_unit".into(),
            kind: InstanceConfigErrorKind::InvalidValue,
        })?;
    Capacity::new(size, unit).map_err(|_| DriverError::InvalidInstanceConfig {
        field: "capacity_size".into(),
        kind: InstanceConfigErrorKind::InvalidValue,
    })
}
struct MemoryProvisioner;
impl InstanceProvisioner for MemoryProvisioner {
    fn prepare(&self, config: InstanceConfig) -> DriverFuture<'_, PreparedConfig> {
        Box::pin(async move {
            let capacity = capacity(&config)?;
            let details = BTreeMap::from([
                ("capacity_size".into(), capacity.size().into()),
                ("capacity_unit".into(), capacity.unit().as_str().into()),
            ]);
            Ok(PreparedConfig::new(config, details))
        })
    }
}
fn instance_config_schema() -> Option<InstanceConfigSchema> {
    Some(BTreeMap::from([
        ("type".into(), "object".into()),
        (
            "properties".into(),
            serde_json::json!({
                "capacity_size": {"x-immutable": true, "type": "integer", "minimum": 1, "maximum": i64::MAX, "format": "uint64"},
                "capacity_unit": {"x-immutable": true, "type": "string", "enum": ["B", "KiB", "MiB", "GiB", "TiB"]}
            }),
        ),
        (
            "required".into(),
            serde_json::json!(["capacity_size", "capacity_unit"]),
        ),
        ("additionalProperties".into(), false.into()),
    ]))
}
