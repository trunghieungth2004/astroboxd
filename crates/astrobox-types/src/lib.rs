use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    Xiaomi,
    Vivo,
}

impl Default for DriverKind {
    fn default() -> Self {
        Self::Xiaomi
    }
}

impl DriverKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Xiaomi => "xiaomi",
            Self::Vivo => "vivo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Auto,
    Spp,
    Ble,
}

impl Default for TransportKind {
    fn default() -> Self {
        Self::Auto
    }
}

impl TransportKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Spp => "spp",
            Self::Ble => "ble",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverOptions {
    #[serde(default = "default_sar_version")]
    pub sar_version: u32,
    #[serde(default = "default_channels")]
    pub channels: Vec<u8>,
    #[serde(default)]
    pub force_android: bool,
    #[serde(default)]
    pub mtu: Option<u16>,
    #[serde(default)]
    pub vivo_open_id: Option<String>,
}

fn default_sar_version() -> u32 {
    2
}

fn default_channels() -> Vec<u8> {
    vec![5, 1]
}

impl Default for DriverOptions {
    fn default() -> Self {
        Self {
            sar_version: default_sar_version(),
            channels: default_channels(),
            force_android: false,
            mtu: None,
            vivo_open_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub id: String,
    pub name: String,
    pub address: String,
    #[serde(default)]
    pub driver: DriverKind,
    #[serde(default)]
    pub transport: TransportKind,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub auto_connect: bool,
    #[serde(default)]
    pub last_seen: Option<u64>,
    #[serde(default)]
    pub last_connected: Option<u64>,
    #[serde(default)]
    pub options: DriverOptions,
}

impl DeviceProfile {
    pub fn display(&self) -> String {
        format!("{} ({})", self.name, self.address)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub apps: bool,
    pub install: bool,
    pub watchface: bool,
    pub notifications: bool,
}

impl Capabilities {
    pub fn xiaomi() -> Self {
        Self {
            apps: true,
            install: true,
            watchface: true,
            notifications: true,
        }
    }

    pub fn none() -> Self {
        Self {
            apps: false,
            install: false,
            watchface: false,
            notifications: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    pub package: String,
    pub name: String,
    pub version_code: u32,
    pub can_remove: bool,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    QuickApp,
    Watchface,
}

impl ResourceType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::QuickApp => "quick_app",
            Self::Watchface => "watchface",
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallPayload {
    pub data: Vec<u8>,
    pub resource: ResourceType,
    pub package: Option<String>,
    pub watchface_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub device_id: String,
    pub path: String,
    pub resource_type: String,
    pub package: Option<String>,
    pub status: String,
    pub progress: f32,
    pub message: Option<String>,
    pub started_at: u64,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub kind: String,
    pub payload: serde_json::Value,
    pub created_at: u64,
}
