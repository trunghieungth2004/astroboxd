mod driver;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use astrobox_ipc::{Request, Response};
use astrobox_store::Store;
use astrobox_transport::{ConnectTarget, scan};
use astrobox_types::{
    Capabilities, DeviceProfile, DriverKind, InstallPayload, JobRecord, ResourceType, TransportKind,
};
use driver::{DeviceSession, DriverRegistry};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

static CORE_INIT: Once = Once::new();

fn ensure_core() {
    CORE_INIT.call_once(|| {
        astrobox_core::ecs::init_runtime_default();
    });
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct Session {
    profile: DeviceProfile,
    session: Arc<dyn DeviceSession>,
    connected_at: u64,
}

struct State {
    sessions: HashMap<String, Session>,
    connecting: HashSet<String>,
}

pub struct Daemon {
    store: Store,
    socket: PathBuf,
    drivers: DriverRegistry,
    state: Mutex<State>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AddParams {
    id: Option<String>,
    name: Option<String>,
    address: String,
    authkey: Option<String>,
    driver: Option<DriverKind>,
    transport: Option<TransportKind>,
    model: Option<String>,
    auto_connect: Option<bool>,
    sar_version: Option<u32>,
    channels: Option<Vec<u8>>,
    force_android: Option<bool>,
    mtu: Option<u16>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DeviceParams {
    device: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ConnectParams {
    device: Option<String>,
    last: bool,
    saved: bool,
    retry_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DisconnectParams {
    device: Option<String>,
    all: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ScanParams {
    seconds: Option<u64>,
    transport: Option<TransportKind>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct InstallParams {
    path: String,
    device: Option<String>,
    package_name: Option<String>,
    resource_type: Option<String>,
    watchface_id: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AppParams {
    device: Option<String>,
    package: String,
    page: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct StatusParams {
    id: Option<String>,
    device: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct EventsParams {
    after: Option<i64>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ConfigParams {
    key: String,
    value: Option<String>,
}

impl Daemon {
    pub fn new(store: Store, socket: PathBuf) -> Result<Self> {
        ensure_core();
        store.fail_interrupted_jobs()?;
        Ok(Self {
            store,
            socket,
            drivers: DriverRegistry::new(),
            state: Mutex::new(State {
                sessions: HashMap::new(),
                connecting: HashSet::new(),
            }),
        })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub async fn handle(self: &Arc<Self>, request: Request) -> Response {
        let id = request.id;
        let result = match request.method.as_str() {
            "daemon.info" => self.info().await,
            "device.add" => self.add(request.params).await,
            "device.remove" => self.remove(request.params).await,
            "device.list" => self.list().await,
            "device.info" => self.device_info(request.params).await,
            "device.default" => self.set_default(request.params).await,
            "device.scan" => self.scan(request.params).await,
            "device.connect" => self.connect(request.params).await,
            "device.disconnect" => self.disconnect(request.params).await,
            "device.apps.list" => self.apps_list(request.params).await,
            "device.app.open" => self.app_open(request.params).await,
            "device.app.remove" => self.app_remove(request.params).await,
            "install.start" => self.install_start(request.params).await,
            "install.status" => self.install_status(request.params).await,
            "queue.list" => self.queue_list().await,
            "config.get" => self.config_get(request.params).await,
            "config.set" => self.config_set(request.params).await,
            "events.poll" => self.events_poll(request.params).await,
            other => Err(anyhow::anyhow!("unknown method: {other}")),
        };
        match result {
            Ok(value) => Response::ok(id, value),
            Err(error) => Response::err(id, "request_failed", format!("{error:#}")),
        }
    }

    async fn info(&self) -> Result<Value> {
        self.reap().await;
        let state = self.state.lock().await;
        let connected: Vec<Value> = state
            .sessions
            .values()
            .map(|session| {
                json!({
                    "id": session.profile.id,
                    "name": session.profile.name,
                    "address": session.profile.address,
                    "connectedAt": session.connected_at,
                })
            })
            .collect();
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "socket": self.socket,
            "connected": !connected.is_empty(),
            "sessions": connected,
            "stateDir": self.store.root(),
            "autoConnect": self.store.auto_connect().unwrap_or(false),
        }))
    }

    fn capabilities(&self, profile: &DeviceProfile) -> Capabilities {
        self.drivers.capabilities(profile)
    }

    fn profile_view(&self, profile: &DeviceProfile, connected: bool, connecting: bool) -> Value {
        let default = self.store.default_device().ok().flatten();
        json!({
            "id": profile.id,
            "name": profile.name,
            "address": profile.address,
            "driver": profile.driver,
            "transport": profile.transport,
            "model": profile.model,
            "autoConnect": profile.auto_connect,
            "lastSeen": profile.last_seen,
            "lastConnected": profile.last_connected,
            "default": default.as_deref() == Some(profile.id.as_str()),
            "auth": self.store.has_authkey(&profile.id),
            "connected": connected,
            "connecting": connecting,
            "capabilities": self.capabilities(profile),
        })
    }

    async fn add(&self, params: Value) -> Result<Value> {
        let params: AddParams = serde_json::from_value(params)?;
        let id = params.id.clone().unwrap_or_else(|| params.address.clone());
        let existing = self.store.profile(&id)?;
        let name = params
            .name
            .clone()
            .or_else(|| existing.as_ref().map(|value| value.name.clone()))
            .unwrap_or_else(|| format!("Device {}", params.address));
        let mut options = existing
            .as_ref()
            .map(|value| value.options.clone())
            .unwrap_or_default();
        if let Some(value) = params.sar_version {
            options.sar_version = value;
        }
        if let Some(value) = params.channels {
            options.channels = value;
        }
        if let Some(value) = params.force_android {
            options.force_android = value;
        }
        if params.mtu.is_some() {
            options.mtu = params.mtu;
        }
        let profile = DeviceProfile {
            id,
            name,
            address: params.address,
            driver: params
                .driver
                .or_else(|| existing.as_ref().map(|value| value.driver))
                .unwrap_or(DriverKind::Xiaomi),
            transport: params
                .transport
                .or_else(|| existing.as_ref().map(|value| value.transport))
                .unwrap_or(TransportKind::Auto),
            model: params
                .model
                .or_else(|| existing.as_ref().and_then(|value| value.model.clone())),
            auto_connect: params
                .auto_connect
                .or_else(|| existing.as_ref().map(|value| value.auto_connect))
                .unwrap_or(false),
            last_seen: existing.as_ref().and_then(|value| value.last_seen),
            last_connected: existing.as_ref().and_then(|value| value.last_connected),
            options,
        };
        self.store
            .add_profile(&profile, params.authkey.as_deref())?;
        self.emit(
            "device.saved",
            json!({ "id": profile.id, "address": profile.address }),
        )
        .await;
        Ok(json!({ "device": self.profile_view(&profile, false, false) }))
    }

    async fn remove(&self, params: Value) -> Result<Value> {
        let params: DeviceParams = serde_json::from_value(params)?;
        let selector = params.device.context("device is required")?;
        let profile = self.store.profile(&selector)?.context("device not found")?;
        {
            let state = self.state.lock().await;
            if state.sessions.contains_key(&profile.id) || state.connecting.contains(&profile.id) {
                anyhow::bail!("disconnect the device before removing it");
            }
        }
        self.store.remove_profile(&profile.id)?;
        self.emit("device.removed", json!({ "id": profile.id }))
            .await;
        Ok(json!({ "removed": true }))
    }

    async fn list(&self) -> Result<Value> {
        self.reap().await;
        let profiles = self.store.profiles()?;
        let state = self.state.lock().await;
        let items: Vec<Value> = profiles
            .iter()
            .map(|profile| {
                self.profile_view(
                    profile,
                    state.sessions.contains_key(&profile.id),
                    state.connecting.contains(&profile.id),
                )
            })
            .collect();
        Ok(json!({ "devices": items }))
    }

    async fn device_info(&self, params: Value) -> Result<Value> {
        let params: DeviceParams = serde_json::from_value(params)?;
        let profile = self.resolve_profile(params.device.as_deref())?;
        let state = self.state.lock().await;
        Ok(json!({
            "device": self.profile_view(
                &profile,
                state.sessions.contains_key(&profile.id),
                state.connecting.contains(&profile.id),
            )
        }))
    }

    async fn set_default(&self, params: Value) -> Result<Value> {
        let params: DeviceParams = serde_json::from_value(params)?;
        let selector = params.device.context("device is required")?;
        let profile = self.store.profile(&selector)?.context("device not found")?;
        self.store.set_default(&profile.id)?;
        Ok(json!({ "default": profile.id }))
    }

    async fn scan(&self, params: Value) -> Result<Value> {
        let params: ScanParams = serde_json::from_value(params).unwrap_or_default();
        let seconds = params.seconds.unwrap_or(8).clamp(1, 60);
        let transport = params.transport.unwrap_or(TransportKind::Auto);
        let devices = scan(Duration::from_secs(seconds), transport).await?;
        let profiles = self.store.profiles()?;
        let mut items = Vec::new();
        for device in devices {
            let profile = profiles
                .iter()
                .find(|profile| profile.address.eq_ignore_ascii_case(&device.address));
            if let Some(profile) = profile {
                let _ = self.store.touch_seen(&profile.id, now_ms());
            }
            let driver_hint = profile.map(|value| value.driver).or_else(|| {
                let services = device.services.join(" ").to_ascii_lowercase();
                if services.contains("fe95") {
                    Some(DriverKind::Xiaomi)
                } else if services.contains("0000276008c211e190730e8ac72e1011") {
                    Some(DriverKind::Vivo)
                } else {
                    None
                }
            });
            items.push(json!({
                "address": device.address,
                "name": device.name,
                "transport": device.transport,
                "rssi": device.rssi,
                "services": device.services,
                "saved": profile.is_some(),
                "profileId": profile.map(|value| value.id.clone()),
                "driver": profile.map(|value| value.driver),
                "driverHint": driver_hint,
            }));
        }
        Ok(json!({ "devices": items }))
    }

    fn resolve_profile(&self, selector: Option<&str>) -> Result<DeviceProfile> {
        if let Some(selector) = selector {
            return self
                .store
                .profile(selector)?
                .with_context(|| format!("device not found: {selector}"));
        }
        if let Some(last) = self.store.last_device()? {
            if let Some(profile) = self.store.profile(&last)? {
                return Ok(profile);
            }
        }
        if let Some(default) = self.store.default_device()? {
            if let Some(profile) = self.store.profile(&default)? {
                return Ok(profile);
            }
        }
        let profiles = self.store.profiles()?;
        if profiles.len() == 1 {
            return Ok(profiles[0].clone());
        }
        anyhow::bail!("device is required; use --device or save a default")
    }

    async fn saved_profile_from_scan(&self) -> Result<DeviceProfile> {
        let devices = scan(Duration::from_secs(8), TransportKind::Auto).await?;
        let profiles = self.store.profiles()?;
        let last = self.store.last_device()?;
        let default = self.store.default_device()?;
        let mut matches: Vec<DeviceProfile> = Vec::new();
        for device in &devices {
            if let Some(profile) = profiles
                .iter()
                .find(|profile| profile.address.eq_ignore_ascii_case(&device.address))
            {
                let _ = self.store.touch_seen(&profile.id, now_ms());
                if !matches.iter().any(|item| item.id == profile.id) {
                    matches.push(profile.clone());
                }
            }
        }
        matches
            .iter()
            .find(|profile| last.as_deref() == Some(profile.id.as_str()))
            .cloned()
            .or_else(|| {
                matches
                    .iter()
                    .find(|profile| default.as_deref() == Some(profile.id.as_str()))
                    .cloned()
            })
            .or_else(|| matches.into_iter().next())
            .context("no saved device was found in range")
    }

    async fn connect(self: &Arc<Self>, params: Value) -> Result<Value> {
        let params: ConnectParams = serde_json::from_value(params).unwrap_or_default();
        let profile = if params.saved && params.device.is_none() {
            self.saved_profile_from_scan().await?
        } else if params.last && params.device.is_none() {
            let last = self.store.last_device()?.context("no last device")?;
            self.store
                .profile(&last)?
                .context("last device not found")?
        } else {
            self.resolve_profile(params.device.as_deref())?
        };
        {
            let mut state = self.state.lock().await;
            if state.sessions.contains_key(&profile.id) {
                return Ok(json!({
                    "connected": true,
                    "device": self.profile_view(&profile, true, false),
                }));
            }
            if !state.connecting.insert(profile.id.clone()) {
                anyhow::bail!("device is already connecting");
            }
        }

        let retry = params.retry_seconds.unwrap_or(0).min(120);
        let result = self.attempt_connect(&profile, retry).await;
        let mut state = self.state.lock().await;
        state.connecting.remove(&profile.id);
        match result {
            Ok(session) => {
                let connected_at = now_ms();
                state.sessions.insert(
                    profile.id.clone(),
                    Session {
                        profile: profile.clone(),
                        session,
                        connected_at,
                    },
                );
                drop(state);
                self.store.touch_connected(&profile.id, connected_at)?;
                self.store.set_last_device(&profile.id)?;
                self.emit("device.connected", json!({ "id": profile.id }))
                    .await;
                Ok(json!({
                    "connected": true,
                    "device": self.profile_view(&profile, true, false),
                }))
            }
            Err(error) => {
                drop(state);
                self.emit(
                    "device.connect_failed",
                    json!({ "id": profile.id, "error": format!("{error:#}") }),
                )
                .await;
                Err(error)
            }
        }
    }

    async fn attempt_connect(
        self: &Arc<Self>,
        profile: &DeviceProfile,
        retry_seconds: u64,
    ) -> Result<Arc<dyn DeviceSession>> {
        let authkey = self.store.authkey(&profile.id)?;
        let target = ConnectTarget {
            address: profile.address.clone(),
            name: profile.name.clone(),
            transport: profile.transport,
            channels: profile.options.channels.clone(),
            mtu: profile.options.mtu,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(retry_seconds);
        loop {
            let error = match astrobox_transport::connect(&target).await {
                Ok(link) => match self.drivers.connect(profile, authkey.clone(), link).await {
                    Ok(session) => return Ok(session),
                    Err(error) => error,
                },
                Err(error) => error,
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(error);
            }
            let _ = scan(Duration::from_secs(3), profile.transport).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn disconnect(&self, params: Value) -> Result<Value> {
        let params: DisconnectParams = serde_json::from_value(params).unwrap_or_default();
        self.reap().await;
        let ids = if params.all {
            self.state.lock().await.sessions.keys().cloned().collect()
        } else {
            let state = self.state.lock().await;
            let profile = if let Some(selector) = params.device {
                self.store.profile(&selector)?.context("device not found")?
            } else if state.sessions.len() == 1 {
                state
                    .sessions
                    .values()
                    .next()
                    .map(|session| session.profile.clone())
                    .context("no device connected")?
            } else {
                self.resolve_profile(None)?
            };
            vec![profile.id]
        };
        let mut disconnected = Vec::new();
        for id in ids {
            let session = self.state.lock().await.sessions.remove(&id);
            if let Some(session) = session {
                session.session.close().await?;
                disconnected.push(id);
            }
        }
        for id in &disconnected {
            self.emit("device.disconnected", json!({ "id": id })).await;
        }
        Ok(json!({ "disconnected": disconnected }))
    }

    async fn target(
        &self,
        selector: Option<&str>,
    ) -> Result<(DeviceProfile, Arc<dyn DeviceSession>)> {
        self.reap().await;
        let profile = if selector.is_none() {
            let state = self.state.lock().await;
            if state.sessions.len() == 1 {
                state
                    .sessions
                    .values()
                    .next()
                    .map(|session| session.profile.clone())
            } else {
                None
            }
        } else {
            None
        };
        let profile = match profile {
            Some(profile) => profile,
            None => self.resolve_profile(selector)?,
        };
        let session = self
            .state
            .lock()
            .await
            .sessions
            .get(&profile.id)
            .map(|session| Arc::clone(&session.session))
            .with_context(|| format!("device is not connected: {}", profile.display()))?;
        Ok((profile, session))
    }

    async fn apps_list(&self, params: Value) -> Result<Value> {
        let params: DeviceParams = serde_json::from_value(params).unwrap_or_default();
        let (profile, session) = self.target(params.device.as_deref()).await?;
        if !session.capabilities().apps {
            anyhow::bail!("{} does not support app listing", profile.display());
        }
        let apps = session.list_apps().await?;
        Ok(json!({ "apps": apps }))
    }

    async fn app_open(&self, params: Value) -> Result<Value> {
        let params: AppParams = serde_json::from_value(params)?;
        let (profile, session) = self.target(params.device.as_deref()).await?;
        if !session.capabilities().apps {
            anyhow::bail!("{} does not support app launch", profile.display());
        }
        session
            .open_app(&params.package, params.page.as_deref().unwrap_or(""))
            .await?;
        Ok(json!({ "opened": true }))
    }

    async fn app_remove(&self, params: Value) -> Result<Value> {
        let params: AppParams = serde_json::from_value(params)?;
        let (profile, session) = self.target(params.device.as_deref()).await?;
        if !session.capabilities().apps {
            anyhow::bail!("{} does not support app removal", profile.display());
        }
        session.remove_app(&params.package).await?;
        Ok(json!({ "removed": true }))
    }

    async fn install_start(self: &Arc<Self>, params: Value) -> Result<Value> {
        let params: InstallParams = serde_json::from_value(params)?;
        if params.path.trim().is_empty() {
            anyhow::bail!("path is required");
        }
        let path = PathBuf::from(&params.path);
        if !path.is_file() {
            anyhow::bail!("file not found: {}", path.display());
        }
        let (profile, session) = self.target(params.device.as_deref()).await?;
        if !session.capabilities().install {
            anyhow::bail!("{} does not support installs", profile.display());
        }
        if self.store.running_job(&profile.id)?.is_some() {
            anyhow::bail!("an install is already running on {}", profile.display());
        }
        let data = tokio::fs::read(&path).await?;
        let resource_type = params
            .resource_type
            .clone()
            .unwrap_or_else(|| infer_resource_type(&path));
        let package = match resource_type.as_str() {
            "quick_app" | "thirdparty_app" | "rpk" => Some(
                params
                    .package_name
                    .clone()
                    .or_else(|| package_from_rpk(&data).ok())
                    .context("package name is required; add --package or use an RPK manifest")?,
            ),
            _ => params.package_name.clone(),
        };
        let id = format!("{}-{}", now_ms(), profile.id.replace(':', ""));
        let job = JobRecord {
            id: id.clone(),
            device_id: profile.id.clone(),
            path: path.display().to_string(),
            resource_type: resource_type.clone(),
            package: package.clone(),
            status: "queued".to_string(),
            progress: 0.0,
            message: None,
            started_at: now_ms(),
            updated_at: now_ms(),
        };
        self.store.insert_job(&job)?;
        self.store.update_job(&id, "running", 0.0, None)?;
        self.emit("install.queued", json!({ "id": id, "device": profile.id }))
            .await;

        let daemon = Arc::clone(self);
        let payload = InstallPayload {
            data,
            resource: parse_resource_type(&resource_type)?,
            package,
            watchface_id: params.watchface_id,
        };
        let job_for_task = job.clone();
        tokio::spawn(async move {
            let progress_daemon = Arc::clone(&daemon);
            let job_progress = job_for_task.id.clone();
            let progress = Arc::new(move |value: f32| {
                let _ = progress_daemon
                    .store
                    .update_job(&job_progress, "running", value, None);
            });
            let result = session.install(payload, progress).await;
            match result {
                Ok(()) => {
                    let _ = daemon
                        .store
                        .update_job(&job_for_task.id, "succeeded", 1.0, None);
                    daemon
                        .emit(
                            "install.succeeded",
                            json!({ "id": job_for_task.id, "device": job_for_task.device_id }),
                        )
                        .await;
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    let _ =
                        daemon
                            .store
                            .update_job(&job_for_task.id, "failed", 0.0, Some(&message));
                    daemon
                        .emit(
                            "install.failed",
                            json!({
                                "id": job_for_task.id,
                                "device": job_for_task.device_id,
                                "error": message
                            }),
                        )
                        .await;
                }
            }
        });

        Ok(json!({ "job": self.store.job(&id)? }))
    }

    async fn install_status(&self, params: Value) -> Result<Value> {
        let params: StatusParams = serde_json::from_value(params).unwrap_or_default();
        let job = if let Some(id) = params.id {
            self.store.job(&id)?
        } else {
            self.store.latest_job(params.device.as_deref())?
        };
        Ok(json!({ "job": job }))
    }

    async fn queue_list(&self) -> Result<Value> {
        Ok(json!({ "jobs": self.store.jobs(50)? }))
    }

    async fn config_get(&self, params: Value) -> Result<Value> {
        let params: ConfigParams = serde_json::from_value(params).unwrap_or_default();
        let keys = if params.key.is_empty() {
            vec!["default_device", "last_device", "auto_connect"]
        } else {
            vec![params.key.as_str()]
        };
        let mut values = serde_json::Map::new();
        for key in keys {
            values.insert(
                key.to_string(),
                self.store
                    .setting(key)?
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            );
        }
        Ok(Value::Object(values))
    }

    async fn config_set(&self, params: Value) -> Result<Value> {
        let params: ConfigParams = serde_json::from_value(params)?;
        let value = params.value.context("value is required")?;
        match params.key.as_str() {
            "auto_connect" => {
                if value != "true" && value != "false" {
                    anyhow::bail!("auto_connect must be true or false");
                }
                self.store.set_setting("auto_connect", &value)?;
            }
            "default_device" => {
                let profile = self.store.profile(&value)?.context("device not found")?;
                self.store.set_default(&profile.id)?;
            }
            other => anyhow::bail!("setting is read-only or unknown: {other}"),
        }
        Ok(json!({ "ok": true }))
    }

    async fn events_poll(&self, params: Value) -> Result<Value> {
        let params: EventsParams = serde_json::from_value(params).unwrap_or_default();
        let limit = params.limit.unwrap_or(50).clamp(1, 500);
        Ok(json!({ "events": self.store.events_since(params.after.unwrap_or(0), limit)? }))
    }

    async fn emit(&self, kind: &str, payload: Value) {
        let _ = self.store.record_event(kind, &payload);
    }

    async fn reap(&self) {
        let closed: Vec<String> = {
            let state = self.state.lock().await;
            state
                .sessions
                .iter()
                .filter(|(_, session)| session.session.is_closed())
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in closed {
            let session = self.state.lock().await.sessions.remove(&id);
            if let Some(session) = session {
                let _ = session.session.close().await;
                self.emit("device.disconnected", json!({ "id": id })).await;
            }
        }
    }

    pub async fn auto_connect(self: &Arc<Self>) {
        if !self.store.auto_connect().unwrap_or(false) {
            return;
        }
        let profiles = match self.store.profiles() {
            Ok(value) => value,
            Err(_) => return,
        };
        let candidate = profiles
            .iter()
            .find(|profile| profile.auto_connect)
            .cloned()
            .or_else(|| {
                self.store
                    .last_device()
                    .ok()
                    .flatten()
                    .and_then(|id| profiles.iter().find(|profile| profile.id == id).cloned())
            });
        let Some(profile) = candidate else {
            return;
        };
        let _ = self
            .connect(json!({ "device": profile.id, "retrySeconds": 15 }))
            .await;
    }
}

fn infer_resource_type(path: &Path) -> String {
    match path.extension().and_then(|value| value.to_str()) {
        Some("rpk") | Some("rpkg") => "quick_app".to_string(),
        Some("mwz") | Some("bin") => "watchface".to_string(),
        _ => "quick_app".to_string(),
    }
}

fn parse_resource_type(value: &str) -> Result<ResourceType> {
    match value {
        "quick_app" | "thirdparty_app" | "rpk" => Ok(ResourceType::QuickApp),
        "watchface" | "mwz" => Ok(ResourceType::Watchface),
        other => anyhow::bail!("unsupported resource type: {other}"),
    }
}

fn package_from_rpk(data: &[u8]) -> Result<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))?;
    let mut manifest = archive.by_name("manifest.json")?;
    let mut text = String::new();
    manifest.read_to_string(&mut text)?;
    let value: Value = serde_json::from_str(&text)?;
    value
        .get("package")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .context("manifest.json has no package field")
}
