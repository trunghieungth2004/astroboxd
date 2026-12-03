use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{Context, Result};
use astrobox_core::device::xiaomi::SendError;
use astrobox_core::device::xiaomi::components::install::InstallSystem;
use astrobox_core::device::xiaomi::components::mass::SendMassCallbackData;
use astrobox_core::device::xiaomi::components::resource::ResourceSystem;
use astrobox_core::device::xiaomi::components::thirdparty_app::{AppInfo, ThirdpartyAppSystem};
use astrobox_core::device::xiaomi::packet::dispatcher;
use astrobox_core::device::xiaomi::packet::mass::MassDataType;
use astrobox_core::device::xiaomi::r#type::ConnectType;
use astrobox_core::device::{DeviceKind, create_device};
use astrobox_transport::Link;
use astrobox_types::{
    AppEntry, Capabilities, DeviceProfile, DriverKind, InstallPayload, ResourceType,
};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

pub type Progress = Arc<dyn Fn(f32) + Send + Sync>;

#[async_trait]
pub trait DeviceSession: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    fn is_closed(&self) -> bool;
    async fn list_apps(&self) -> Result<Vec<AppEntry>>;
    async fn open_app(&self, package: &str, page: &str) -> Result<()>;
    async fn remove_app(&self, package: &str) -> Result<()>;
    async fn install(&self, payload: InstallPayload, progress: Progress) -> Result<()>;
    async fn close(&self) -> Result<()>;
}

#[async_trait]
pub trait DeviceDriver: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    async fn connect(
        &self,
        profile: &DeviceProfile,
        authkey: Option<String>,
        link: Link,
    ) -> Result<Arc<dyn DeviceSession>>;
}

pub struct DriverRegistry {
    drivers: HashMap<&'static str, Arc<dyn DeviceDriver>>,
}

impl DriverRegistry {
    pub fn new() -> Self {
        let mut drivers: HashMap<&'static str, Arc<dyn DeviceDriver>> = HashMap::new();
        let xiaomi: Arc<dyn DeviceDriver> = Arc::new(XiaomiDriver);
        drivers.insert(DriverKind::Xiaomi.as_str(), xiaomi);
        Self { drivers }
    }

    pub fn capabilities(&self, profile: &DeviceProfile) -> Capabilities {
        self.drivers
            .get(profile.driver.as_str())
            .map(|driver| driver.capabilities())
            .unwrap_or_else(Capabilities::none)
    }

    pub async fn connect(
        &self,
        profile: &DeviceProfile,
        authkey: Option<String>,
        link: Link,
    ) -> Result<Arc<dyn DeviceSession>> {
        let driver = self
            .drivers
            .get(profile.driver.as_str())
            .with_context(|| format!("driver not implemented: {}", profile.driver.as_str()))?;
        driver.connect(profile, authkey, link).await
    }
}

struct XiaomiDriver;

#[async_trait]
impl DeviceDriver for XiaomiDriver {
    fn capabilities(&self) -> Capabilities {
        Capabilities::xiaomi()
    }

    async fn connect(
        &self,
        profile: &DeviceProfile,
        authkey: Option<String>,
        mut link: Link,
    ) -> Result<Arc<dyn DeviceSession>> {
        let authkey = authkey.context("no authkey stored for this Xiaomi device")?;
        let address = profile.address.clone();
        let reader = link.take_reader()?;
        let sender = link.sender.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let closed_for_read = Arc::clone(&closed);
        let read_address = address.clone();
        let read_task = tokio::spawn(async move {
            read_loop(reader, read_address, closed_for_read).await;
        });

        let sender = move |chunks: Vec<Vec<u8>>| {
            let sender = Arc::clone(&sender);
            async move {
                sender
                    .send_chunks(chunks)
                    .await
                    .map_err(|error| SendError::Io(error.to_string()))
            }
        };

        let connect_type = match link.transport {
            astrobox_types::TransportKind::Ble => ConnectType::BLE,
            _ => ConnectType::SPP,
        };
        let chunk_ble = profile.options.mtu.map(|value| value as usize);
        let created = create_device(
            tokio::runtime::Handle::current(),
            DeviceKind::Xiaomi,
            profile.name.clone(),
            address.clone(),
            authkey,
            profile.options.sar_version,
            connect_type,
            Some(0),
            None,
            chunk_ble,
            profile.options.force_android,
            sender,
        )
        .await;

        match created {
            Ok(_) => Ok(Arc::new(XiaomiSession {
                address,
                capabilities: Capabilities::xiaomi(),
                link: Mutex::new(Some(link)),
                read_task: StdMutex::new(Some(read_task)),
                closed,
            })),
            Err(error) => {
                read_task.abort();
                cleanup_device(&address).await;
                link.close().await;
                Err(error)
            }
        }
    }
}

struct XiaomiSession {
    address: String,
    capabilities: Capabilities,
    link: Mutex<Option<Link>>,
    read_task: StdMutex<Option<JoinHandle<()>>>,
    closed: Arc<AtomicBool>,
}

#[async_trait]
impl DeviceSession for XiaomiSession {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    async fn list_apps(&self) -> Result<Vec<AppEntry>> {
        let apps = request_quick_apps(&self.address).await?;
        Ok(apps
            .into_iter()
            .map(|app| AppEntry {
                package: app.package_name,
                name: app.app_name,
                version_code: app.version_code,
                can_remove: app.can_remove,
                fingerprint: BASE64.encode(&app.fingerprint),
            })
            .collect())
    }

    async fn open_app(&self, package: &str, page: &str) -> Result<()> {
        let app = app_info(&self.address, package).await?;
        let page = page.to_string();
        let address = self.address.clone();
        with_thirdparty_system(&address, move |system| {
            system
                .launch_app(&app, &page)
                .map_err(|error| error.to_string())
        })
        .await
    }

    async fn remove_app(&self, package: &str) -> Result<()> {
        let app = app_info(&self.address, package).await?;
        let address = self.address.clone();
        with_thirdparty_system(&address, move |system| {
            system
                .uninstall_app(&app)
                .map_err(|error| error.to_string())
        })
        .await
    }

    async fn install(&self, payload: InstallPayload, progress: Progress) -> Result<()> {
        let resource = match payload.resource {
            ResourceType::QuickApp => MassDataType::ThirdPartyApp,
            ResourceType::Watchface => MassDataType::Watchface,
        };
        let package = payload.package;
        let watchface_id = payload.watchface_id;
        let data = payload.data;
        let address = self.address.clone();
        let future = with_install_system(&address, move |system| {
            let notifier = Arc::clone(&progress);
            system
                .send_install_request_with_progress(
                    resource,
                    data,
                    package.as_deref(),
                    Arc::new(move |event: SendMassCallbackData| {
                        notifier(event.progress.clamp(0.0, 1.0));
                    }),
                    watchface_id.as_deref(),
                )
                .map_err(|error| error.to_string())
        })
        .await?;
        future.await
    }

    async fn close(&self) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(task) = self.read_task.lock().unwrap().take() {
            task.abort();
        }
        cleanup_device(&self.address).await;
        if let Some(link) = self.link.lock().await.take() {
            link.close().await;
        }
        Ok(())
    }
}

async fn read_loop(
    mut reader: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    address: String,
    closed: Arc<AtomicBool>,
) {
    let handle = tokio::runtime::Handle::current();
    while let Some(data) = reader.recv().await {
        dispatcher::on_packet(handle.clone(), address.clone(), data);
    }
    closed.store(true, Ordering::SeqCst);
}

pub async fn cleanup_device(address: &str) {
    let owned = address.to_string();
    let _ = astrobox_core::ecs::with_rt_mut(move |runtime| {
        runtime.remove_device(&owned);
    })
    .await;
    astrobox_core::device::cleanup_device_state(DeviceKind::Xiaomi, address);
}

async fn with_install_system<F, R>(address: &str, f: F) -> Result<R>
where
    F: FnOnce(&mut InstallSystem) -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    let owned = address.to_string();
    astrobox_core::ecs::with_rt_mut(move |runtime| {
        runtime
            .with_device_mut(&owned, |world, entity| {
                let mut system = world
                    .get_mut::<InstallSystem>(entity)
                    .ok_or_else(|| "install system not found".to_string())?;
                f(&mut system)
            })
            .ok_or_else(|| "device not found".to_string())?
    })
    .await
    .map_err(anyhow::Error::msg)
}

async fn with_thirdparty_system<F, R>(address: &str, f: F) -> Result<R>
where
    F: FnOnce(&mut ThirdpartyAppSystem) -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    let owned = address.to_string();
    astrobox_core::ecs::with_rt_mut(move |runtime| {
        runtime
            .with_device_mut(&owned, |world, entity| {
                let mut system = world
                    .get_mut::<ThirdpartyAppSystem>(entity)
                    .ok_or_else(|| "thirdparty app system not found".to_string())?;
                f(&mut system)
            })
            .ok_or_else(|| "device not found".to_string())?
    })
    .await
    .map_err(anyhow::Error::msg)
}

async fn request_quick_apps(address: &str) -> Result<Vec<pb::xiaomi::protocol::AppItem>> {
    let owned = address.to_string();
    let receiver = astrobox_core::ecs::with_rt_mut(move |runtime| {
        runtime
            .with_device_mut(&owned, |world, entity| {
                let mut system = world
                    .get_mut::<ResourceSystem>(entity)
                    .ok_or_else(|| "resource system not found".to_string())?;
                Ok::<_, String>(system.request_quick_app_list())
            })
            .ok_or_else(|| "device not found".to_string())?
    })
    .await
    .map_err(anyhow::Error::msg)?;
    let list = tokio::time::timeout(Duration::from_secs(30), receiver)
        .await
        .context("quick app list timed out")?
        .map_err(anyhow::Error::msg)?
        .map_err(anyhow::Error::msg)?;
    Ok(list)
}

async fn app_info(address: &str, package: &str) -> Result<AppInfo> {
    request_quick_apps(address)
        .await?
        .into_iter()
        .find(|app| app.package_name == package)
        .map(|app| AppInfo {
            package_name: app.package_name,
            fingerprint: app.fingerprint,
        })
        .with_context(|| format!("app not installed: {package}"))
}
