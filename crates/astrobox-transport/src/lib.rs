use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use astrobox_types::TransportKind;
use async_trait::async_trait;
use serde::Serialize;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("not connected")]
    NotConnected,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("bluetooth error: {0}")]
    Bluetooth(String),
}

#[derive(Debug, Clone)]
pub struct ConnectTarget {
    pub address: String,
    pub name: String,
    pub transport: TransportKind,
    pub channels: Vec<u8>,
    pub mtu: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScannedDevice {
    pub address: String,
    pub name: Option<String>,
    pub transport: TransportKind,
    pub rssi: Option<i16>,
    pub services: Vec<String>,
}

#[async_trait]
pub trait LinkSender: Send + Sync {
    async fn send_chunks(&self, chunks: Vec<Vec<u8>>) -> Result<(), TransportError>;
}

#[async_trait]
trait LinkCloser: Send + Sync {
    async fn close(&self);
}

pub struct Link {
    pub address: String,
    pub transport: TransportKind,
    pub sender: Arc<dyn LinkSender>,
    reader: Option<mpsc::UnboundedReceiver<Vec<u8>>>,
    pump: JoinHandle<()>,
    closer: Option<Box<dyn LinkCloser>>,
}

impl Link {
    pub fn take_reader(&mut self) -> Result<mpsc::UnboundedReceiver<Vec<u8>>> {
        self.reader
            .take()
            .ok_or_else(|| anyhow::anyhow!("reader already taken"))
    }

    pub async fn close(mut self) {
        self.pump.abort();
        if let Some(closer) = self.closer.take() {
            closer.close().await;
        }
    }
}

pub async fn connect(target: &ConnectTarget) -> Result<Link> {
    match target.transport {
        TransportKind::Spp => platform::connect_spp(target).await,
        TransportKind::Ble => platform::connect_ble(target).await,
        TransportKind::Auto => match platform::connect_spp(target).await {
            Ok(link) => Ok(link),
            Err(spp_error) => {
                log::warn!(
                    "SPP connect failed for {}, trying BLE: {spp_error:#}",
                    target.address
                );
                platform::connect_ble(target).await
            }
        },
    }
}

pub async fn scan(duration: Duration, transport: TransportKind) -> Result<Vec<ScannedDevice>> {
    match transport {
        TransportKind::Spp => platform::scan_spp(duration).await,
        TransportKind::Ble => platform::scan_ble(duration).await,
        TransportKind::Auto => {
            let half = duration / 2;
            let mut devices = platform::scan_spp(half).await.unwrap_or_default();
            devices.extend(platform::scan_ble(half).await.unwrap_or_default());
            devices.sort_by(|a, b| a.address.cmp(&b.address));
            devices.dedup_by(|a, b| a.address == b.address && a.transport == b.transport);
            Ok(devices)
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use bluer::rfcomm::{Profile, ReqError, Role, SocketAddr, Stream};
    use bluer::{
        Adapter as SppAdapter, AdapterEvent, Address, DiscoveryFilter, DiscoveryTransport, Session,
        Uuid as SppUuid,
    };
    use bluest::{Adapter as BleAdapter, Characteristic, Device, Uuid};
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, WriteHalf};
    use tokio::sync::Mutex;

    const SPP_SERVICE_UUID: &str = "00001101-0000-1000-8000-00805f9b34fb";
    const BLE_XIAOMI_SERVICE: &str = "fe95";
    const BLE_XIAOMI_SENT: &str = "005f";
    const BLE_XIAOMI_RECV: &str = "005e";
    const BLE_XIAOMI_PROBE: &str = "0050";
    const BLE_VIVO_SERVICE: &str = "0000276008c211e190730e8ac72e1011";
    const BLE_VIVO_SENT: &str = "0000276008c211e190730e8ac72e0011";
    const BLE_VIVO_RECV: &str = "0000276008c211e190730e8ac72e0012";

    struct SppSender {
        writer: Arc<Mutex<WriteHalf<Stream>>>,
    }

    #[async_trait]
    impl LinkSender for SppSender {
        async fn send_chunks(&self, chunks: Vec<Vec<u8>>) -> Result<(), TransportError> {
            let mut writer = self.writer.lock().await;
            for chunk in chunks {
                writer.write_all(&chunk).await?;
            }
            writer.flush().await?;
            Ok(())
        }
    }

    struct BleSender {
        characteristic: Characteristic,
        max_len: usize,
    }

    #[async_trait]
    impl LinkSender for BleSender {
        async fn send_chunks(&self, chunks: Vec<Vec<u8>>) -> Result<(), TransportError> {
            for chunk in chunks {
                for part in chunk.chunks(self.max_len.max(1)) {
                    self.characteristic
                        .write_without_response(part)
                        .await
                        .map_err(|error| TransportError::Bluetooth(error.to_string()))?;
                }
            }
            Ok(())
        }
    }

    struct BleCloser {
        adapter: BleAdapter,
        device: Device,
    }

    #[async_trait]
    impl LinkCloser for BleCloser {
        async fn close(&self) {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                self.adapter.disconnect_device(&self.device),
            )
            .await;
        }
    }

    fn channels(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for channel in input {
            if *channel != 0 && !out.contains(channel) {
                out.push(*channel);
            }
        }
        if out.is_empty() {
            out.extend([5, 1]);
        }
        out
    }

    fn compact(uuid: &Uuid) -> String {
        uuid.to_string()
            .chars()
            .filter(|value| *value != '-')
            .flat_map(char::to_lowercase)
            .collect()
    }

    fn emits_xiaomi(uuid: &Uuid) -> bool {
        compact(uuid).contains(BLE_XIAOMI_SERVICE)
    }

    fn emits_vivo(uuid: &Uuid) -> bool {
        compact(uuid) == BLE_VIVO_SERVICE
    }

    async fn spp_adapter() -> Result<SppAdapter> {
        let session = Session::new()
            .await
            .map_err(|error| anyhow::anyhow!("failed to create bluetooth session: {error}"))?;
        session
            .default_adapter()
            .await
            .map_err(|error| anyhow::anyhow!("failed to get bluetooth adapter: {error}"))
    }

    async fn connect_spp_uuid(addr: Address) -> Result<Stream> {
        let uuid = SPP_SERVICE_UUID
            .parse::<SppUuid>()
            .map_err(|error| anyhow::anyhow!("invalid SPP UUID: {error}"))?;
        let session = Session::new()
            .await
            .map_err(|error| anyhow::anyhow!("failed to create bluetooth session: {error}"))?;
        let adapter = session
            .default_adapter()
            .await
            .map_err(|error| anyhow::anyhow!("failed to get bluetooth adapter: {error}"))?;
        let device = adapter
            .device(addr)
            .map_err(|error| anyhow::anyhow!("failed to open {addr}: {error}"))?;
        let mut profile = session
            .register_profile(Profile {
                uuid,
                name: Some("astroboxd SPP".to_string()),
                role: Some(Role::Client),
                require_authentication: Some(false),
                require_authorization: Some(false),
                ..Default::default()
            })
            .await
            .map_err(|error| anyhow::anyhow!("failed to register SPP profile: {error}"))?;

        let accept = async move {
            while let Some(request) = profile.next().await {
                if request.device() == addr {
                    return request
                        .accept()
                        .map_err(|error| anyhow::anyhow!("failed to accept RFCOMM: {error}"));
                }
                request.reject(ReqError::Rejected);
            }
            Err(anyhow::anyhow!(
                "SPP profile closed before an RFCOMM socket arrived"
            ))
        };

        tokio::time::timeout(Duration::from_secs(12), async {
            tokio::select! {
                connected = device.connect_profile(&uuid) => {
                    connected.map_err(|error| anyhow::anyhow!("ConnectProfile failed: {error}"))?;
                    Err(anyhow::anyhow!("ConnectProfile finished without an RFCOMM socket"))
                }
                stream = accept => stream,
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("timed out connecting through the SPP service"))?
    }

    pub async fn connect_spp(target: &ConnectTarget) -> Result<Link> {
        let addr: Address = target
            .address
            .parse()
            .map_err(|error| anyhow::anyhow!("invalid bluetooth address: {error}"))?;
        let channels = channels(&target.channels);
        let mut stream = None;
        let mut last_error = None;

        log::info!("connecting SPP to {addr}");
        match connect_spp_uuid(addr).await {
            Ok(value) => {
                log::info!("connected SPP service on {addr}");
                stream = Some(value);
            }
            Err(error) => {
                log::warn!("SPP service connect failed: {error:#}");
                last_error = Some(error);
            }
        }

        if stream.is_none() {
            for channel in channels {
                log::info!("trying RFCOMM channel {channel} on {addr}");
                let socket = SocketAddr::new(addr, channel);
                match tokio::time::timeout(Duration::from_secs(12), Stream::connect(socket)).await {
                    Ok(Ok(value)) => {
                        log::info!("connected RFCOMM channel {channel} on {addr}");
                        stream = Some(value);
                        break;
                    }
                    Ok(Err(error)) => {
                        log::warn!("RFCOMM channel {channel} failed: {error}");
                        last_error = Some(error.into());
                    }
                    Err(_) => {
                        log::warn!("RFCOMM channel {channel} timed out");
                        last_error = Some(anyhow::anyhow!("channel {channel} timed out"));
                    }
                }
            }
        }

        let stream = stream.ok_or_else(|| {
            anyhow::anyhow!(
                "SPP connection failed: {}",
                last_error
                    .map(|error| error.to_string())
                    .unwrap_or_default()
            )
        })?;
        let (mut reader, writer) = tokio::io::split(stream);
        let (tx, rx) = mpsc::unbounded_channel();
        let pump = tokio::spawn(async move {
            let mut buffer = vec![0u8; 8192];
            loop {
                match reader.read(&mut buffer).await {
                    Ok(0) => break,
                    Ok(count) => {
                        if tx.send(buffer[..count].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Link {
            address: addr.to_string(),
            transport: TransportKind::Spp,
            sender: Arc::new(SppSender {
                writer: Arc::new(Mutex::new(writer)),
            }),
            reader: Some(rx),
            pump,
            closer: None,
        })
    }

    pub async fn scan_spp(duration: Duration) -> Result<Vec<ScannedDevice>> {
        let adapter = spp_adapter().await?;
        adapter
            .set_discovery_filter(DiscoveryFilter {
                transport: DiscoveryTransport::BrEdr,
                ..Default::default()
            })
            .await
            .map_err(|error| anyhow::anyhow!("failed to set discovery filter: {error}"))?;
        let mut events = adapter
            .discover_devices()
            .await
            .map_err(|error| anyhow::anyhow!("failed to start discovery: {error}"))?;
        let deadline = tokio::time::Instant::now() + duration;
        let mut found = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, events.next()).await {
                Ok(Some(AdapterEvent::DeviceAdded(addr))) => {
                    let name = match adapter.device(addr) {
                        Ok(device) => device.name().await.unwrap_or(None),
                        Err(_) => None,
                    };
                    if !found
                        .iter()
                        .any(|item: &ScannedDevice| item.address == addr.to_string())
                    {
                        found.push(ScannedDevice {
                            address: addr.to_string(),
                            name,
                            transport: TransportKind::Spp,
                            rssi: None,
                            services: vec!["spp".to_string()],
                        });
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => break,
            }
        }
        found.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(found)
    }

    async fn ble_adapter() -> Result<BleAdapter> {
        BleAdapter::default()
            .await
            .ok_or_else(|| anyhow::anyhow!("no Bluetooth LE adapter"))
    }

    async fn find_ble_device(adapter: &BleAdapter, address: &str) -> Result<Device> {
        if let Ok(connected) = adapter.connected_devices().await {
            if let Some(device) = connected
                .into_iter()
                .find(|device| device.id().to_string().eq_ignore_ascii_case(address))
            {
                return Ok(device);
            }
        }
        let mut scan = adapter
            .scan(&[])
            .await
            .map_err(|error| anyhow::anyhow!("failed to scan for {address}: {error}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("Bluetooth LE device not found: {address}");
            }
            match tokio::time::timeout(remaining, scan.next()).await {
                Ok(Some(item)) if item.device.id().to_string().eq_ignore_ascii_case(address) => {
                    return Ok(item.device);
                }
                Ok(Some(_)) => {}
                Ok(None) => anyhow::bail!("Bluetooth LE scan ended before {address} was found"),
                Err(_) => anyhow::bail!("Bluetooth LE device not found: {address}"),
            }
        }
    }

    async fn find_characteristic(
        device: &Device,
    ) -> Result<(Characteristic, Characteristic, Option<Characteristic>)> {
        let services = device
            .discover_services()
            .await
            .map_err(|error| anyhow::anyhow!("service discovery failed: {error}"))?;
        let mut recv = None;
        let mut sent = None;
        let mut probe = None;
        for service in services {
            let service_uuid = service.uuid();
            let xiaomi = emits_xiaomi(&service_uuid);
            let vivo = emits_vivo(&service_uuid);
            if !xiaomi && !vivo {
                continue;
            }
            let characteristics = service
                .discover_characteristics()
                .await
                .map_err(|error| anyhow::anyhow!("characteristic discovery failed: {error}"))?;
            for characteristic in characteristics {
                let uuid = compact(&characteristic.uuid());
                if xiaomi && uuid.contains(BLE_XIAOMI_RECV) {
                    recv = Some(characteristic);
                } else if xiaomi && uuid.contains(BLE_XIAOMI_SENT) {
                    sent = Some(characteristic);
                } else if xiaomi && uuid.contains(BLE_XIAOMI_PROBE) {
                    probe = Some(characteristic);
                } else if vivo && uuid == BLE_VIVO_RECV {
                    recv = Some(characteristic);
                } else if vivo && uuid == BLE_VIVO_SENT {
                    sent = Some(characteristic);
                }
            }
        }
        match (recv, sent) {
            (Some(recv), Some(sent)) => Ok((recv, sent, probe)),
            _ => anyhow::bail!("no compatible BLE characteristics found"),
        }
    }

    pub async fn connect_ble(target: &ConnectTarget) -> Result<Link> {
        let adapter = ble_adapter().await?;
        let device = find_ble_device(&adapter, &target.address).await?;
        let address = device.id().to_string();
        adapter
            .connect_device(&device)
            .await
            .map_err(|error| anyhow::anyhow!("BLE connect failed: {error}"))?;
        let _ = device.pair().await;

        let (recv, sent, probe) = match find_characteristic(&device).await {
            Ok(value) => value,
            Err(error) => {
                let _ = adapter.disconnect_device(&device).await;
                return Err(error);
            }
        };
        if let Some(probe) = probe {
            let _ = tokio::time::timeout(Duration::from_secs(5), probe.read()).await;
        }
        let max_len = sent
            .max_write_len_async()
            .await
            .unwrap_or(244)
            .clamp(20, target.mtu.unwrap_or(244) as usize);

        let (tx, rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let pump = tokio::spawn(async move {
            let mut notifications = match recv.notify().await {
                Ok(value) => value,
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            while let Some(item) = notifications.next().await {
                match item {
                    Ok(bytes) => {
                        if tx.send(bytes).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        ready_rx
            .await
            .map_err(|_| anyhow::anyhow!("BLE notify task stopped"))?
            .map_err(|error| anyhow::anyhow!("BLE notify failed: {error}"))?;

        Ok(Link {
            address,
            transport: TransportKind::Ble,
            sender: Arc::new(BleSender {
                characteristic: sent,
                max_len,
            }),
            reader: Some(rx),
            pump,
            closer: Some(Box::new(BleCloser { adapter, device })),
        })
    }

    pub async fn scan_ble(duration: Duration) -> Result<Vec<ScannedDevice>> {
        let adapter = ble_adapter().await?;
        let mut stream = adapter
            .scan(&[])
            .await
            .map_err(|error| anyhow::anyhow!("failed to start BLE scan: {error}"))?;
        let deadline = tokio::time::Instant::now() + duration;
        let mut found = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, stream.next()).await {
                Ok(Some(item)) => {
                    let address = item.device.id().to_string();
                    let name = item
                        .adv_data
                        .local_name
                        .clone()
                        .or_else(|| item.device.name().ok().filter(|value| !value.is_empty()));
                    let services: Vec<String> = item
                        .adv_data
                        .services
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    if !found.iter().any(|entry: &ScannedDevice| {
                        entry.address == address && entry.transport == TransportKind::Ble
                    }) {
                        found.push(ScannedDevice {
                            address,
                            name,
                            transport: TransportKind::Ble,
                            rssi: item.rssi,
                            services,
                        });
                    }
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        found.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(found)
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::*;

    pub async fn connect_spp(_target: &ConnectTarget) -> Result<Link> {
        Err(anyhow::anyhow!("SPP is only implemented on Linux"))
    }

    pub async fn connect_ble(_target: &ConnectTarget) -> Result<Link> {
        Err(anyhow::anyhow!("BLE is only implemented on Linux"))
    }

    pub async fn scan_spp(_duration: Duration) -> Result<Vec<ScannedDevice>> {
        Err(anyhow::anyhow!("scan is only implemented on Linux"))
    }

    pub async fn scan_ble(_duration: Duration) -> Result<Vec<ScannedDevice>> {
        Err(anyhow::anyhow!("scan is only implemented on Linux"))
    }
}
