//! Service contracts use an opaque driver, without any concrete backend dependency.
use vfs_core::application::driver_error::LifecycleFailure;
mod common;

use vfs_contract::Capabilities;
use vfs_core::application::driver_catalog::DriverCatalog;
use vfs_core::application::driver_error::DriverError;
use vfs_core::application::driver_info::DriverInfo;
use vfs_core::application::dto::{InstanceQuery, MountFilter, RemoveInstanceOutcome};
use vfs_core::application::error::InstanceError;
use vfs_core::application::mount_runtime::MountRuntime;
use vfs_core::application::port::{
    DriverFuture, InstanceProvisioner, MountRepository, PreparedConfig, Storage,
};
use vfs_core::application::service::InstanceService;
use vfs_core::domain::namespace::{ChildMountPolicy, Mount, VirtualPath};
use vfs_core::domain::{DriverKey, StorageInstanceId};
use vfs_core::infrastructure::mount_repository::SqliteMountRepository;

use std::{
    collections::BTreeMap,
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct OpaqueDriver {
    info: DriverInfo,
    id: StorageInstanceId,
    opens: AtomicUsize,
    creation_supported: bool,
    creations: AtomicUsize,
}

impl common::Backend for OpaqueDriver {
    fn provisioner(self: Arc<Self>) -> Arc<dyn InstanceProvisioner> {
        self
    }

    fn info(&self) -> &DriverInfo {
        &self.info
    }

    fn open(
        &self,
        context: vfs_core::application::port::OpenContext,
    ) -> DriverFuture<'_, Arc<dyn Storage>> {
        let id = context.instance_id().clone();
        self.opens.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if id != self.id {
                return Err(DriverError::InstanceNotFound(id));
            }
            Err(vfs_core::application::driver_error::LifecycleError::new(
                vfs_core::application::driver_error::LifecycleFailure::Unsupported,
            )
            .into())
        })
    }
}
impl InstanceProvisioner for OpaqueDriver {
    fn prepare(
        &self,
        config: vfs_core::application::dto::InstanceConfig,
    ) -> DriverFuture<'_, PreparedConfig> {
        Box::pin(async move {
            use vfs_core::application::dto::{
                instance_config_string, validate_instance_config_fields,
            };
            self.creations.fetch_add(1, Ordering::SeqCst);
            if !self.creation_supported {
                return Err(vfs_core::application::driver_error::LifecycleError::new(
                    vfs_core::application::driver_error::LifecycleFailure::Unsupported,
                )
                .into());
            }
            validate_instance_config_fields(&config, &["label", "password"])?;
            instance_config_string(&config, "label")?;
            instance_config_string(&config, "password")?;
            Ok(PreparedConfig::new(config, BTreeMap::new()))
        })
    }
}

struct Fixture {
    driver: Arc<OpaqueDriver>,
    records: Arc<common::Records>,
    pool: sqlx::SqlitePool,
    repository: Arc<SqliteMountRepository>,
    service: InstanceService,
    instance: StorageInstanceId,
}

impl Fixture {
    async fn new(failure: Option<LifecycleFailure>) -> TestResult<Self> {
        Self::new_with_creation(failure, false).await
    }

    async fn new_with_creation(
        failure: Option<LifecycleFailure>,
        creation_supported: bool,
    ) -> TestResult<Self> {
        let driver = Arc::new(OpaqueDriver {
            info: DriverInfo::builder()
                .key(DriverKey::parse("acme.opaque")?)
                .name("Opaque test provider".into())
                .version(semver::Version::new(1, 0, 0))
                .child_mount_policy(ChildMountPolicy::Allow)
                .maybe_instance_config_schema(creation_supported.then(|| BTreeMap::from([
            ("type".into(), "object".into()),
            ("properties".into(), serde_json::json!({"label": {"type": "string"}, "password": {"type": "string", "writeOnly": true}})),
            ("required".into(), serde_json::json!(["label", "password"])),
        ])))
                .capabilities(Capabilities::default())
                .build(),
            id: common::id("instance"),
            opens: AtomicUsize::new(0),
            creation_supported,
            creations: AtomicUsize::new(0),
        });
        let instance = driver.id.clone();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        let repository = Arc::new(SqliteMountRepository::from_pool(pool.clone()).await?);
        let mut catalog = DriverCatalog::new();
        common::register(&mut catalog, common::managed(driver.clone()))?;
        let mut records = common::Records::seeded(&catalog, &["instance"])?;
        Arc::get_mut(&mut records)
            .ok_or("exclusive records")?
            .failure = failure;
        let service = InstanceService::new(Arc::new(MountRuntime::new(
            repository.clone(),
            Arc::new(catalog),
            records.clone(),
            None,
        )));
        Ok(Self {
            driver,
            records,
            pool,
            repository,
            service,
            instance,
        })
    }

    async fn mount(
        &self,
        path: &str,
        instance: StorageInstanceId,
        enabled: bool,
    ) -> TestResult<Mount> {
        let mount = Mount::builder()
            .id(vfs_core::domain::namespace::MountId::new())
            .virtual_path(VirtualPath::parse(path)?)
            .instance_id(instance)
            .enabled(enabled)
            .build();
        self.repository.insert(mount.clone()).await?;
        Ok(mount)
    }
}

#[tokio::test]
async fn opaque_provider_is_removed_idempotently_without_opening_storage() -> TestResult {
    let f = Fixture::new(None).await?;
    assert!(f.service.get_instance(&f.instance).await?.is_some());
    assert_eq!(
        f.service
            .list_instances(InstanceQuery::default())
            .await?
            .instances
            .len(),
        1
    );
    assert_eq!(
        f.service.remove_instance(&f.instance).await?,
        RemoveInstanceOutcome::Removed
    );
    assert!(f.service.get_instance(&f.instance).await?.is_none());
    assert!(
        f.service
            .list_instances(InstanceQuery::default())
            .await?
            .instances
            .is_empty()
    );
    assert_eq!(
        f.service.remove_instance(&f.instance).await?,
        RemoveInstanceOutcome::AlreadyAbsent
    );
    assert_eq!(f.driver.opens.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn enabled_disabled_and_root_references_all_block_removal() -> TestResult {
    for (path, enabled) in [("/", true), ("/enabled", true), ("/disabled", false)] {
        let f = Fixture::new(None).await?;
        let mount = f.mount(path, f.instance.clone(), enabled).await?;
        let error = f
            .service
            .remove_instance(&f.instance)
            .await
            .err()
            .ok_or("in use")?;
        assert!(
            matches!(error, InstanceError::InstanceInUse { instance, mounts } if instance == f.instance && mounts == vec![mount.id()])
        );
        assert_eq!(f.records.removals.load(Ordering::SeqCst), 0);
        assert!(f.records.contains(&f.instance));
        assert_eq!(f.repository.list(MountFilter::default()).await?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn all_aliases_are_reported_and_other_instance_identities_do_not_block() -> TestResult {
    let f = Fixture::new(None).await?;
    let last = f.mount("/z", f.instance.clone(), true).await?;
    let first = f.mount("/a", f.instance.clone(), false).await?;
    let error = f
        .service
        .remove_instance(&f.instance)
        .await
        .err()
        .ok_or("aliases")?;
    assert!(
        matches!(error, InstanceError::InstanceInUse { mounts, .. } if mounts == vec![first.id(), last.id()])
    );
    f.repository.remove(first.id()).await?;
    f.repository.remove(last.id()).await?;
    f.mount("/other-driver", StorageInstanceId::generate(), true)
        .await?;
    f.mount("/other-instance", StorageInstanceId::generate(), false)
        .await?;
    assert_eq!(
        f.service.remove_instance(&f.instance).await?,
        RemoveInstanceOutcome::Removed
    );
    assert_eq!(f.repository.list(MountFilter::default()).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn dangling_references_are_not_hidden_by_an_already_absent_driver_record() -> TestResult {
    let f = Fixture::new(None).await?;
    f.records.rows.lock().map_err(|_| "lock")?.clear();
    f.mount("/", f.instance.clone(), false).await?;
    assert!(matches!(
        f.service.remove_instance(&f.instance).await,
        Err(InstanceError::InstanceInUse { .. })
    ));
    assert_eq!(f.records.removals.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn repository_failures_stop_removal_before_the_driver_is_called() -> TestResult {
    let f = Fixture::new(None).await?;
    f.pool.close().await;
    assert!(matches!(
        f.service.remove_instance(&f.instance).await,
        Err(InstanceError::Repository(_))
    ));
    assert_eq!(f.records.removals.load(Ordering::SeqCst), 0);
    assert!(f.records.contains(&f.instance));
    Ok(())
}

#[tokio::test]
async fn unknown_drivers_fail_through_the_same_public_service() -> TestResult {
    let f = Fixture::new(None).await?;
    let missing = DriverKey::parse("missing")?;
    assert!(matches!(
        f.service.instance_config_schema(&missing),
        Err(InstanceError::DriverNotRegistered(_))
    ));
    assert!(matches!(
        f.service
            .create_instance(&missing, BTreeMap::new().into())
            .await,
        Err(InstanceError::DriverNotRegistered(_))
    ));
    let id = StorageInstanceId::generate();
    f.records.seed(id.clone(), missing.clone())?;
    let info = f.service.get_instance(&id).await?.ok_or("offline record")?;
    assert_eq!(info.driver_key, missing);
    assert_eq!(
        f.service
            .list_instances(InstanceQuery::default().with_driver(missing))
            .await?
            .instances,
        vec![info]
    );
    assert!(matches!(
        f.service.open_instance(&id).await,
        Err(InstanceError::DriverNotRegistered(_))
    ));
    assert!(matches!(
        f.service.update_instance(&id, opaque_config()).await,
        Err(InstanceError::DriverNotRegistered(_))
    ));
    assert_eq!(f.records.removals.load(Ordering::SeqCst), 0);
    Ok(())
}

fn opaque_config() -> vfs_core::application::dto::InstanceConfig {
    BTreeMap::from([
        ("label".into(), "demo".into()),
        ("password".into(), "private-input-value".into()),
    ])
    .into()
}

#[tokio::test]
async fn creation_support_is_explicit_and_checked_before_invoking_the_driver() -> TestResult {
    let f = Fixture::new(None).await?;
    assert!(
        f.service
            .instance_config_schema(f.driver.info.key())?
            .is_none()
    );
    let error = f
        .service
        .create_instance(f.driver.info.key(), BTreeMap::new().into())
        .await
        .err()
        .ok_or("unsupported")?;
    assert_eq!(
        error.lifecycle_error().ok_or("lifecycle error")?.failure(),
        vfs_core::application::driver_error::LifecycleFailure::Unsupported
    );
    assert_eq!(f.driver.creations.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn unknown_provider_creation_is_forwarded_without_host_field_or_type_knowledge() -> TestResult
{
    let mut f = Fixture::new_with_creation(None, true).await?;
    f.records.rows.lock().map_err(|_| "lock")?.clear();
    let schema = f
        .service
        .instance_config_schema(f.driver.info.key())?
        .ok_or("schema")?;
    assert_eq!(schema["properties"]["password"]["writeOnly"], true);
    let created = f
        .service
        .create_instance(f.driver.info.key(), opaque_config())
        .await?;
    f.instance = created.id.clone();
    assert_eq!(
        f.service.get_instance(&f.instance).await?,
        Some(created.clone())
    );
    assert_eq!(
        f.service
            .list_instances(InstanceQuery::default())
            .await?
            .instances,
        vec![created.clone()]
    );
    assert!(!format!("{created:?}").contains("private-input-value"));
    assert_eq!(f.driver.creations.load(Ordering::SeqCst), 1);
    assert_eq!(f.driver.opens.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn creation_failures_are_not_retried_or_blindly_compensated() -> TestResult {
    for kind in [LifecycleFailure::Unavailable, LifecycleFailure::Backend] {
        let f = Fixture::new_with_creation(Some(kind), true).await?;
        f.records.rows.lock().map_err(|_| "lock")?.clear();
        let error = f
            .service
            .create_instance(f.driver.info.key(), opaque_config())
            .await
            .err()
            .ok_or("failure")?;
        let storage = error.lifecycle_error().ok_or("domain error")?;
        assert_eq!(storage.failure(), kind);
        assert!(storage.source().is_some());
        assert!(!error.to_string().contains("backend-private-token"));
        assert_eq!(f.driver.creations.load(Ordering::SeqCst), 1);
        assert_eq!(f.records.removals.load(Ordering::SeqCst), 0);
        assert_eq!(f.driver.opens.load(Ordering::SeqCst), 0);
        assert_eq!(
            !f.service
                .list_instances(InstanceQuery::default())
                .await?
                .instances
                .is_empty(),
            kind == LifecycleFailure::Backend
        );
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_and_failed_removals_preserve_domain_categories_and_sources() -> TestResult {
    for kind in [
        LifecycleFailure::Unsupported,
        LifecycleFailure::Unavailable,
        LifecycleFailure::AccessDenied,
    ] {
        let f = Fixture::new(Some(kind)).await?;
        let error = f
            .service
            .remove_instance(&f.instance)
            .await
            .err()
            .ok_or("failure")?;
        let backend = error.lifecycle_error().ok_or("backend error")?;
        assert_eq!(backend.failure(), kind);
        assert!(backend.source().is_some());
        assert!(!error.to_string().contains("backend-private-token"));
        assert!(f.records.contains(&f.instance));
    }
    Ok(())
}

#[tokio::test]
async fn an_uncertain_remote_outcome_is_not_reported_as_confirmed_absence() -> TestResult {
    let f = Fixture::new(Some(LifecycleFailure::Backend)).await?;
    let error = f
        .service
        .remove_instance(&f.instance)
        .await
        .err()
        .ok_or("unknown outcome")?;
    assert_eq!(
        error.lifecycle_error().ok_or("backend")?.failure(),
        LifecycleFailure::Backend
    );
    assert!(f.service.get_instance(&f.instance).await?.is_none());
    Ok(())
}
