//! Requests, filters and views for mount management.

use crate::domain::{
    StorageInstanceId,
    namespace::{Mount, MountId, VirtualPath},
};

/// Attach an existing storage instance at a virtual path, initially enabled.
pub struct MountRequest {
    pub virtual_path: VirtualPath,
    pub instance_id: StorageInstanceId,
}

/// Persisted mount settings; this view does not imply backend health.
#[derive(Debug)]
pub struct MountView {
    pub id: MountId,
    pub virtual_path: VirtualPath,
    pub instance_id: StorageInstanceId,
    pub enabled: bool,
}

impl From<Mount> for MountView {
    fn from(mount: Mount) -> Self {
        Self {
            id: mount.id(),
            virtual_path: mount.virtual_path().clone(),
            instance_id: mount.instance_id().clone(),
            enabled: mount.enabled(),
        }
    }
}

/// Optional mount criteria, combined with AND. The default matches all mounts.
#[derive(Debug, Default)]
#[must_use]
pub struct MountFilter {
    instance_id: Option<StorageInstanceId>,
    enabled: Option<bool>,
}

impl MountFilter {
    /// Restrict results to the exact, case-sensitive storage instance identity.
    pub fn instance_id(mut self, id: StorageInstanceId) -> Self {
        self.instance_id = Some(id);
        self
    }

    /// Restrict results to the given configured enabled state.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = Some(enabled);
        self
    }

    pub fn get_instance_id(&self) -> Option<&StorageInstanceId> {
        self.instance_id.as_ref()
    }

    pub fn get_enabled(&self) -> Option<bool> {
        self.enabled
    }
}
