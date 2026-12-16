use vfs_core::application::mount_runtime::MountRuntime;
mod common;

use vfs_core::application::driver_catalog::DriverCatalog;
use vfs_core::application::driver_error::DriverError;
use vfs_core::application::driver_info::DriverInfo;
use vfs_core::application::dto::MountFilter;
use vfs_core::application::error::{MountError, MountRepositoryError};
use vfs_core::application::port::{DriverFuture, MountRepository, MountRepositoryFuture, Storage};
use vfs_core::application::service::MountService;
use vfs_core::domain::DriverKey;
use vfs_core::domain::namespace::{ChildMountPolicy, Mount, MountId, MountTableError, VirtualPath};

use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct State {
    mounts: Vec<Mount>,
    inserts: usize,
    fail_next_insert: bool,
}

struct TestRepository(Mutex<State>);

impl TestRepository {
    fn new(mounts: Vec<Mount>) -> Self {
        Self(Mutex::new(State {
            mounts,
            inserts: 0,
            fail_next_insert: false,
        }))
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, MountRepositoryError> {
        self.0.lock().map_err(|_| {
            MountRepositoryError::Backend(Box::new(io::Error::other(
                "test repository lock poisoned",
            )))
        })
    }
}

impl MountRepository for TestRepository {
    fn get(&self, id: MountId) -> MountRepositoryFuture<'_, Option<Mount>> {
        Box::pin(async move {
            Ok(self
                .lock()?
                .mounts
                .iter()
                .find(|mount| mount.id() == id)
                .cloned())
        })
    }

    fn list(&self, filter: MountFilter) -> MountRepositoryFuture<'_, Vec<Mount>> {
        Box::pin(async move {
            let mounts: Vec<_> = self
                .lock()?
                .mounts
                .iter()
                .filter(|mount| {
                    filter
                        .get_enabled()
                        .is_none_or(|enabled| mount.enabled() == enabled)
                        && filter
                            .get_instance_id()
                            .is_none_or(|key| mount.instance_id() == key)
                })
                .cloned()
                .collect();
            Ok(mounts)
        })
    }

    fn insert(&self, mount: Mount) -> MountRepositoryFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if std::mem::take(&mut state.fail_next_insert) {
                return Err(MountRepositoryError::Backend(Box::new(io::Error::other(
                    "simulated write failure",
                ))));
            }
            if state
                .mounts
                .iter()
                .any(|existing| existing.id() == mount.id())
            {
                return Err(MountRepositoryError::DuplicateId(mount.id()));
            }
            if state
                .mounts
                .iter()
                .any(|existing| existing.virtual_path() == mount.virtual_path())
            {
                return Err(MountRepositoryError::PathOccupied(
                    mount.virtual_path().clone(),
                ));
            }
            state.mounts.push(mount);
            state.inserts += 1;
            Ok(())
        })
    }

    fn remove(&self, id: MountId) -> MountRepositoryFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let index = state
                .mounts
                .iter()
                .position(|mount| mount.id() == id)
                .ok_or(MountRepositoryError::NotFound(id))?;
            state.mounts.remove(index);
            Ok(())
        })
    }

    fn set_enabled(&self, id: MountId, enabled: bool) -> MountRepositoryFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let mount = state
                .mounts
                .iter_mut()
                .find(|mount| mount.id() == id)
                .ok_or(MountRepositoryError::NotFound(id))?;
            mount.set_enabled(enabled);
            Ok(())
        })
    }
}

struct UnopenedDriver {
    info: DriverInfo,
}

impl common::Backend for UnopenedDriver {
    fn info(&self) -> &DriverInfo {
        &self.info
    }

    fn open(
        &self,
        context: vfs_core::application::port::OpenContext,
    ) -> DriverFuture<'_, Arc<dyn Storage>> {
        let instance_id = context.instance_id().clone();
        Box::pin(async move { Err(DriverError::InstanceNotFound(instance_id)) })
    }
}

fn catalog() -> Result<Arc<DriverCatalog>, Box<dyn std::error::Error>> {
    let mut catalog = DriverCatalog::new();
    for (key, policy) in [
        ("builtin.local", ChildMountPolicy::Allow),
        ("acme.s3", ChildMountPolicy::Deny),
    ] {
        common::register(
            &mut catalog,
            common::managed(Arc::new(UnopenedDriver {
                info: DriverInfo::builder()
                    .capabilities(vfs_contract::Capabilities::default())
                    .key(DriverKey::parse(key)?)
                    .name(key.into())
                    .version(semver::Version::new(0, 1, 0))
                    .child_mount_policy(policy)
                    .build(),
            })),
        )?;
    }
    Ok(Arc::new(catalog))
}

fn records() -> Result<Arc<common::Records>, Box<dyn std::error::Error>> {
    let records = Arc::new(common::Records::default());
    for (id, driver) in [
        ("local", "builtin.local"),
        ("remote", "acme.s3"),
        ("offline", "unavailable.driver"),
    ] {
        records.seed(common::id(id), DriverKey::parse(driver)?)?;
    }
    Ok(records)
}

fn mount(path: &str, id: &str, enabled: bool) -> Result<Mount, Box<dyn std::error::Error>> {
    Ok(Mount::builder()
        .id(MountId::new())
        .virtual_path(VirtualPath::parse(path)?)
        .instance_id(common::id(id))
        .enabled(enabled)
        .build())
}

// These test adapters complete immediately; no runtime is needed to drive them.
fn ready<T>(future: impl Future<Output = T>) -> Result<T, Box<dyn std::error::Error>> {
    let mut future = Box::pin(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => Ok(value),
        Poll::Pending => Err("test adapter unexpectedly yielded".into()),
    }
}

#[test]
fn initialization_creates_one_root_and_is_idempotent() -> TestResult {
    let repository = Arc::new(TestRepository::new(Vec::new()));
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    let instance = common::id("local");
    let id = ready(service.initialize_root(instance.clone()))??;
    let root = ready(repository.get(id))??.ok_or("root missing")?;
    assert!(root.virtual_path().is_root());
    assert!(root.enabled());
    assert_eq!(root.instance_id(), &instance);
    assert_eq!(repository.lock()?.inserts, 1);

    assert_eq!(ready(service.initialize_root(common::id("remote")))??, id);
    let state = repository.lock()?;
    assert_eq!(state.inserts, 1);
    assert_eq!(state.mounts.len(), 1);
    assert_eq!(state.mounts[0].instance_id(), &instance);
    Ok(())
}

#[test]
fn existing_unordered_namespace_is_restored_without_writing_or_reenabling() -> TestResult {
    let root = mount("/", "local", false)?;
    let root_id = root.id();
    let child = mount("/data", "remote", true)?;
    let child_id = child.id();
    let repository = Arc::new(TestRepository::new(vec![child, root]));
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    assert_eq!(
        ready(service.initialize_root(common::id("offline")))??,
        root_id
    );
    assert_eq!(repository.lock()?.inserts, 0);
    assert_eq!(
        ready(repository.get(root_id))??.map(|mount| mount.enabled()),
        Some(false)
    );
    assert_eq!(
        ready(repository.get(child_id))??.map(|mount| mount.enabled()),
        Some(true)
    );
    Ok(())
}

#[test]
fn invalid_existing_data_is_not_replaced_with_a_new_root() -> TestResult {
    let orphan = mount("/data", "local", true)?;
    let orphan_id = orphan.id();
    let repository = Arc::new(TestRepository::new(vec![orphan]));
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    assert!(matches!(
        ready(service.initialize_root(common::id("local")))?,
        Err(MountError::Table(MountTableError::RootRequired))
    ));
    assert_eq!(repository.lock()?.inserts, 0);
    assert_eq!(repository.lock()?.mounts[0].id(), orphan_id);
    Ok(())
}

#[test]
fn missing_parent_driver_policy_does_not_drop_persisted_mounts() -> TestResult {
    let repository = Arc::new(TestRepository::new(vec![
        mount("/", "offline", true)?,
        mount("/data", "remote", true)?,
    ]));
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    assert!(
        matches!(ready(service.initialize_root(common::id("local")))?, Err(MountError::Table(MountTableError::PolicyUnavailable(key))) if key == common::id("offline"))
    );
    assert_eq!(repository.lock()?.inserts, 0);
    assert_eq!(repository.lock()?.mounts.len(), 2);
    Ok(())
}

#[test]
fn new_root_requires_a_registered_driver() -> TestResult {
    let repository = Arc::new(TestRepository::new(Vec::new()));
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    assert!(
        matches!(ready(service.initialize_root(common::id("offline")))?, Err(MountError::DriverNotRegistered(key)) if key.as_str() == "unavailable.driver")
    );
    assert_eq!(repository.lock()?.inserts, 0);
    assert!(repository.lock()?.mounts.is_empty());
    Ok(())
}

#[test]
fn failed_initialization_keeps_namespace_empty_and_can_be_retried() -> TestResult {
    let repository = Arc::new(TestRepository::new(Vec::new()));
    repository.lock()?.fail_next_insert = true;
    let service = MountService::new(Arc::new({
        let drivers = catalog()?;
        let records = records()?;
        MountRuntime::new(repository.clone(), drivers, records, None)
    }));
    let instance = common::id("local");
    assert!(matches!(
        ready(service.initialize_root(instance.clone()))?,
        Err(MountError::Repository(MountRepositoryError::Backend(_)))
    ));
    assert!(repository.lock()?.mounts.is_empty());
    let id = ready(service.initialize_root(instance))??;
    assert_eq!(repository.lock()?.mounts[0].id(), id);
    assert_eq!(repository.lock()?.inserts, 1);
    Ok(())
}
