#![allow(dead_code)]
use std::{
    collections::{BTreeMap, HashMap},
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use vfs_core::application::driver_error::DriverError;
use vfs_core::application::driver_error::{LifecycleError, LifecycleFailure};
use vfs_core::application::driver_info::DriverInfo;
use vfs_core::application::dto::*;
use vfs_core::application::port::*;
use vfs_core::domain::{DriverKey, StorageInstanceId};

pub trait Backend: Send + Sync + 'static {
    fn provisioner(self: Arc<Self>) -> Arc<dyn InstanceProvisioner> {
        Arc::new(Provisioner)
    }
    fn info(&self) -> &DriverInfo;
    fn open(&self, context: OpenContext) -> DriverFuture<'_, Arc<dyn Storage>>;
}
struct Managed<T>(Arc<T>);
impl<T: Backend> Driver for Managed<T> {
    fn info(&self) -> &DriverInfo {
        self.0.info()
    }
    fn provisioner(&self) -> Arc<dyn InstanceProvisioner> {
        self.0.clone().provisioner()
    }
    fn open(&self, context: OpenContext) -> DriverFuture<'_, Arc<dyn Storage>> {
        self.0.open(context)
    }
}
pub struct Provisioner;
impl InstanceProvisioner for Provisioner {
    fn prepare(&self, config: InstanceConfig) -> DriverFuture<'_, PreparedConfig> {
        Box::pin(async move { Ok(PreparedConfig::new(config, BTreeMap::new())) })
    }
}
pub trait IntoDriver {
    fn into_driver(self) -> Arc<dyn Driver>;
}
impl<T: Backend> IntoDriver for Arc<T> {
    fn into_driver(self) -> Arc<dyn Driver> {
        Arc::new(Managed(self))
    }
}
impl IntoDriver for Arc<dyn Driver> {
    fn into_driver(self) -> Arc<dyn Driver> {
        self
    }
}
pub fn managed(value: impl IntoDriver) -> Arc<dyn Driver> {
    value.into_driver()
}
pub fn register(
    catalog: &mut vfs_core::application::driver_catalog::DriverCatalog,
    value: impl IntoDriver,
) -> Result<(), vfs_core::application::error::DriverCatalogError> {
    let mut future = Box::pin(catalog.register(managed(value), Default::default()));
    match std::future::Future::poll(
        future.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) {
        std::task::Poll::Ready(result) => result,
        std::task::Poll::Pending => Err(
            vfs_core::application::error::DriverCatalogError::Initialization(failure(
                LifecycleFailure::Unsupported,
            )),
        ),
    }
}
fn failure(kind: LifecycleFailure) -> DriverError {
    LifecycleError::with_source(kind, std::io::Error::other("backend-private-token")).into()
}

/// Reuse a generated UUID for a named test fixture within this test binary.
pub fn id(label: &str) -> StorageInstanceId {
    static IDS: std::sync::LazyLock<Mutex<HashMap<String, StorageInstanceId>>> =
        std::sync::LazyLock::new(Mutex::default);
    IDS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(label.to_owned())
        .or_insert_with(StorageInstanceId::generate)
        .clone()
}

/// Host-owned records with isolated persistence fault injection.
#[derive(Default)]
pub struct Records {
    pub rows: Mutex<HashMap<StorageInstanceId, InstanceRecord>>,
    pub removals: AtomicUsize,
    pub failure: Option<LifecycleFailure>,
    pub suspend_remove: AtomicBool,
    pub uncertain_remove: AtomicBool,
}
impl Records {
    pub fn seeded(
        catalog: &vfs_core::application::driver_catalog::DriverCatalog,
        known: &[&str],
    ) -> Result<Arc<Self>, Box<dyn std::error::Error>> {
        let drivers = catalog.list();
        let [driver] = drivers.as_slice() else {
            return Err("expected one driver".into());
        };
        let records = Self::default();
        for label in known {
            records.seed(id(label), driver.info().key().clone())?;
        }
        Ok(Arc::new(records))
    }
    pub fn seed(
        &self,
        id: StorageInstanceId,
        key: DriverKey,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let record = InstanceRecord::new(
            id.clone(),
            key,
            1,
            1,
            r#"{"parameters":{},"secret_paths":[],"details":{}}"#.into(),
            0,
            0,
        )?;
        let mut rows = self.rows.lock().map_err(|_| "lock")?;
        if rows.contains_key(&id) {
            return Err("duplicate fixture ID".into());
        }
        rows.insert(id, record);
        Ok(())
    }
    pub fn contains(&self, reference: &StorageInstanceId) -> bool {
        self.rows
            .lock()
            .is_ok_and(|rows| rows.contains_key(reference))
    }
}
impl InstanceRecordRepository for Records {
    fn get(&self, reference: StorageInstanceId) -> DriverFuture<'_, Option<InstanceRecord>> {
        Box::pin(async move {
            Ok(self
                .rows
                .lock()
                .map_err(|_| failure(LifecycleFailure::Backend))?
                .get(&reference)
                .cloned())
        })
    }
    fn driver_key(&self, id: StorageInstanceId) -> DriverFuture<'_, Option<DriverKey>> {
        Box::pin(async move { Ok(self.get(id).await?.map(|row| row.driver_key().clone())) })
    }
    fn list(&self, query: InstanceQuery) -> DriverFuture<'_, InstanceRecordPage> {
        Box::pin(async move {
            let rows = self
                .rows
                .lock()
                .map_err(|_| failure(LifecycleFailure::Backend))?;
            let mut records: Vec<_> = rows
                .values()
                .filter(|r| {
                    query.driver().is_none_or(|key| r.driver_key() == key)
                        && query.after().is_none_or(|after| r.id() > after)
                })
                .cloned()
                .collect();
            records.sort_by(|a, b| a.id().cmp(b.id()));
            let more = records.len() > query.limit().get();
            records.truncate(query.limit().get());
            let next_after = more
                .then(|| records.last().map(|r| r.id().clone()))
                .flatten();
            Ok(InstanceRecordPage {
                records,
                next_after,
            })
        })
    }
    fn insert(&self, record: InstanceRecord) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            if self.failure.is_none() || self.failure == Some(LifecycleFailure::Backend) {
                let mut rows = self
                    .rows
                    .lock()
                    .map_err(|_| failure(LifecycleFailure::Backend))?;
                if rows.contains_key(record.id()) {
                    return Err(failure(LifecycleFailure::Conflict));
                }
                rows.insert(record.id().clone(), record);
            }
            if let Some(kind) = self.failure {
                return Err(failure(kind));
            }
            Ok(())
        })
    }
    fn update(&self, record: InstanceRecord, revision: u64) -> DriverFuture<'_, ()> {
        Box::pin(async move {
            let mut rows = self
                .rows
                .lock()
                .map_err(|_| failure(LifecycleFailure::Backend))?;
            if rows.get(record.id()).is_none_or(|old| {
                old.revision() != revision || old.driver_key() != record.driver_key()
            }) {
                return Err(failure(LifecycleFailure::Conflict));
            }
            rows.insert(record.id().clone(), record);
            Ok(())
        })
    }
    fn remove(&self, reference: StorageInstanceId) -> DriverFuture<'_, RemoveInstanceOutcome> {
        Box::pin(async move {
            self.removals.fetch_add(1, Ordering::SeqCst);
            if self.suspend_remove.load(Ordering::SeqCst) {
                pending::<()>().await;
            }
            if self.uncertain_remove.load(Ordering::SeqCst) {
                return Err(failure(LifecycleFailure::Backend));
            }
            if self.failure.is_none() || self.failure == Some(LifecycleFailure::Backend) {
                let removed = self
                    .rows
                    .lock()
                    .map_err(|_| failure(LifecycleFailure::Backend))?
                    .remove(&reference)
                    .is_some();
                if self.failure.is_none() {
                    return Ok(if removed {
                        RemoveInstanceOutcome::Removed
                    } else {
                        RemoveInstanceOutcome::AlreadyAbsent
                    });
                }
            }
            Err(failure(self.failure.unwrap_or(LifecycleFailure::Backend)))
        })
    }
}

/// Small no-follow namespace for testing service routing and byte-stream calls.
pub struct TestLookup {
    pub operation: vfs_contract::Operation,
    pub scope: LookupScope,
    pub size: u64,
    pub response: Option<storage::Entry>,
    pub read: Option<Box<dyn Fn() -> Box<dyn StorageFileReader> + Send + Sync>>,
    pub write: Option<Box<dyn Fn() -> Box<dyn StorageFileWriter> + Send + Sync>>,
}

use vfs_contract as storage;

impl TestLookup {
    pub fn new(operation: storage::Operation, size: u64) -> Self {
        Self {
            operation,
            scope: LookupScope::default(),
            size,
            response: None,
            read: None,
            write: None,
        }
    }

    fn bind(
        &self,
        path: storage::StoragePath,
        kind: storage::StorageKind,
    ) -> Result<ObservedEntry, storage::StorageError> {
        let entry = storage::Entry::new(
            path,
            kind.clone(),
            (kind == storage::StorageKind::file()).then_some(self.size),
            None,
        )
        .map_err(|cause| {
            storage::StorageError::without_effects(
                self.operation,
                storage::Failure::Contract(storage::ContractViolation::InvalidEntry),
                Some(Box::new(cause)),
            )
        })?;
        Ok(self.scope.bind(entry, ()))
    }

    fn reject(&self, reason: storage::Rejection) -> storage::StorageError {
        storage::StorageError::without_effects(
            self.operation,
            storage::Failure::Rejected(reason),
            None,
        )
    }

    pub fn selection() -> storage::adapter::DirectorySelection {
        storage::adapter::DirectorySelection::from_lookup(
            storage::StoragePath::root(),
            storage::adapter::DirectoryIdentity::from_bytes([1; 16]),
        )
    }
}

impl OperationLookup for TestLookup {
    fn operation(&self) -> storage::Operation {
        self.operation
    }

    fn root(&mut self) -> StorageFuture<'_, ObservedEntry> {
        Box::pin(async {
            self.bind(
                storage::StoragePath::root(),
                storage::StorageKind::directory(),
            )
        })
    }

    fn observe<'a>(
        &'a mut self,
        parent: &'a ObservedEntry,
        name: &'a storage::EntryName,
    ) -> StorageFuture<'a, ObservedEntry> {
        Box::pin(async move {
            if self.operation == storage::Operation::Write {
                return Err(self.reject(storage::Rejection::NotFound));
            }
            let path = parent
                .entry()
                .path()
                .join(name)
                .map_err(|_| self.reject(storage::Rejection::PathTooLong))?;
            self.bind(path, storage::StorageKind::file())
        })
    }

    fn read_link<'a>(&'a self, _: &'a ObservedEntry) -> StorageFuture<'a, storage::LinkTarget> {
        Box::pin(async { Err(self.reject(storage::Rejection::NotSymlink)) })
    }

    fn verify(&self) -> StorageFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn execute_stat<'a>(
        &'a self,
        slot: Option<EntrySlot<'a>>,
        entry: &'a ObservedEntry,
        request: storage::StatRequest,
    ) -> StorageFuture<'a, storage::Entry> {
        Box::pin(async move {
            let op = storage::Operation::Stat;
            let error = |failure| storage::StorageError::without_effects(op, failure, None);
            if [
                Some(entry),
                slot.map(|slot| slot.parent),
                slot.and_then(|slot| slot.entry),
            ]
            .into_iter()
            .flatten()
            .any(|entry| self.scope.get::<()>(entry).is_none())
            {
                return Err(error(storage::Failure::Backend(
                    storage::BackendFailure::Stale,
                )));
            }
            if self.operation != op
                || entry.entry().path() != request.path()
                || slot.is_none() != request.path().is_root()
            {
                return Err(error(storage::Failure::InvalidBinding));
            }
            if let Some(slot) = slot {
                slot.validate(&self.scope, op, request.path())?;
                if !slot
                    .entry
                    .is_some_and(|candidate| std::ptr::eq(candidate, entry))
                {
                    return Err(error(storage::Failure::InvalidBinding));
                }
            }
            self.verify().await?;
            Ok(self
                .response
                .clone()
                .unwrap_or_else(|| entry.entry().clone()))
        })
    }

    fn execute_rename<'a>(
        &'a self,
        _: EntrySlot<'a>,
        _: EntrySlot<'a>,
        _: storage::RenameRequest,
    ) -> StorageFuture<'a, storage::Entry> {
        Box::pin(async move {
            self.response
                .clone()
                .ok_or_else(|| self.reject(storage::Rejection::Unsupported))
        })
    }

    fn execute_read<'a>(
        &'a self,
        _: EntrySlot<'a>,
        _: storage::ReadRequest,
    ) -> StorageFuture<'a, Box<dyn StorageFileReader>> {
        Box::pin(async move {
            self.read
                .as_ref()
                .map(|open| open())
                .ok_or_else(|| self.reject(storage::Rejection::Unsupported))
        })
    }

    fn execute_write<'a>(
        &'a self,
        _: EntrySlot<'a>,
        _: storage::WriteRequest,
    ) -> StorageFuture<'a, Box<dyn StorageFileWriter>> {
        Box::pin(async move {
            self.write
                .as_ref()
                .map(|open| open())
                .ok_or_else(|| self.reject(storage::Rejection::Unsupported))
        })
    }

    fn select_directory<'a>(
        &'a self,
        _: Option<EntrySlot<'a>>,
        _: &'a ObservedEntry,
        _: storage::ListRequest,
    ) -> StorageFuture<'a, storage::adapter::DirectorySelection> {
        Box::pin(async { Ok(Self::selection()) })
    }
}
