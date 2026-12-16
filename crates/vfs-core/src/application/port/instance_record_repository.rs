//! Host-owned versioned instance persistence, separate from mount definitions.

use super::{DriverFuture, InstanceRecord, InstanceRecordPage};
use crate::{
    application::dto::{InstanceQuery, RemoveInstanceOutcome},
    domain::{DriverKey, StorageInstanceId},
};

/// The host stores records by global instance ID. Reads never contact backend
/// storage. Invalid records fail the entire fetched page. remove bypasses config
/// decoding so corrupt/unavailable backends do not prevent unregistering records.
pub trait InstanceRecordRepository: Send + Sync {
    fn get(&self, instance: StorageInstanceId) -> DriverFuture<'_, Option<InstanceRecord>>;
    /// Read only routing metadata, even when the configuration is unreadable.
    fn driver_key(&self, id: StorageInstanceId) -> DriverFuture<'_, Option<DriverKey>>;
    fn list(&self, query: InstanceQuery) -> DriverFuture<'_, InstanceRecordPage>;
    fn insert(&self, record: InstanceRecord) -> DriverFuture<'_, ()>;
    /// Atomically replace only the expected revision; mismatch is Conflict, never
    /// an upsert. Revision/timestamp increments are prepared by the host registry.
    fn update(&self, record: InstanceRecord, expected_revision: u64) -> DriverFuture<'_, ()>;
    fn remove(&self, instance: StorageInstanceId) -> DriverFuture<'_, RemoveInstanceOutcome>;
}
