use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use astrobox_types::{
    DeviceProfile, DriverKind, DriverOptions, EventRecord, JobRecord, TransportKind,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct LegacyConfig {
    #[serde(default)]
    devices: Vec<LegacyDevice>,
    #[serde(default)]
    default_device: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LegacyDevice {
    id: String,
    name: String,
    address: String,
    #[serde(default = "default_sar_version")]
    sar_version: u32,
    #[serde(default = "default_channels")]
    channels: Vec<u8>,
}

#[derive(Debug, Deserialize, Default)]
struct LegacySecrets {
    #[serde(default)]
    devices: BTreeMap<String, String>,
}

fn default_sar_version() -> u32 {
    2
}

fn default_channels() -> Vec<u8> {
    vec![5, 1]
}

pub struct Store {
    root: PathBuf,
    db_path: PathBuf,
}

impl Store {
    pub fn from_env() -> Result<Self> {
        let root = std::env::var_os("ASTROBOX_STATE_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_STATE_HOME")
                    .map(|value| PathBuf::from(value).join("astroboxd"))
            })
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|value| PathBuf::from(value).join(".local/state/astroboxd"))
            })
            .context("HOME or XDG_STATE_HOME is required")?;
        Self::new(root)
    }

    pub fn new(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let store = Self {
            db_path: root.join("astroboxd.sqlite3"),
            root,
        };
        store.init()?;
        if store.db_path.exists() {
            fs::set_permissions(&store.db_path, fs::Permissions::from_mode(0o600))?;
        }
        store.migrate_legacy()?;
        if store.db_path.exists() {
            fs::set_permissions(&store.db_path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn conn(&self) -> Result<Connection> {
        let conn = Connection::open(&self.db_path)
            .with_context(|| format!("failed to open {}", self.db_path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(conn)
    }

    fn init(&self) -> Result<()> {
        let conn = self.conn()?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS profiles (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                address TEXT NOT NULL UNIQUE,
                driver TEXT NOT NULL,
                transport TEXT NOT NULL,
                model TEXT,
                auto_connect INTEGER NOT NULL DEFAULT 0,
                last_seen INTEGER,
                last_connected INTEGER,
                options TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS secrets (
                id TEXT PRIMARY KEY,
                authkey TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS jobs (
                id TEXT PRIMARY KEY,
                device_id TEXT NOT NULL,
                path TEXT NOT NULL,
                resource_type TEXT NOT NULL,
                package TEXT,
                status TEXT NOT NULL,
                progress REAL NOT NULL,
                message TEXT,
                started_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                payload TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            ",
        )?;
        Ok(())
    }

    fn migrate_legacy(&self) -> Result<()> {
        let config_path = self.root.join("config.toml");
        let secrets_path = self.root.join("secrets.json");
        if !config_path.exists() {
            return Ok(());
        }

        let count: i64 = self
            .conn()?
            .query_row("SELECT COUNT(*) FROM profiles", [], |row| row.get(0))?;
        if count > 0 {
            return Ok(());
        }

        let config: LegacyConfig = toml::from_str(&fs::read_to_string(&config_path)?)
            .with_context(|| format!("invalid legacy {}", config_path.display()))?;
        let secrets: LegacySecrets = if secrets_path.exists() {
            serde_json::from_str(&fs::read_to_string(&secrets_path)?)
                .with_context(|| format!("invalid legacy {}", secrets_path.display()))?
        } else {
            LegacySecrets::default()
        };

        let conn = self.conn()?;
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        for device in &config.devices {
            let profile = DeviceProfile {
                id: device.id.clone(),
                name: device.name.clone(),
                address: device.address.clone(),
                driver: DriverKind::Xiaomi,
                transport: TransportKind::Spp,
                model: None,
                auto_connect: false,
                last_seen: None,
                last_connected: None,
                options: DriverOptions {
                    sar_version: device.sar_version,
                    channels: device.channels.clone(),
                    ..DriverOptions::default()
                },
            };
            if let Err(error) = insert_profile(&conn, &profile) {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(error);
            }
            if let Some(authkey) = secrets.devices.get(&device.id) {
                conn.execute(
                    "INSERT INTO secrets (id, authkey) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET authkey = excluded.authkey",
                    params![device.id, authkey],
                )?;
            }
        }
        if let Some(default) = &config.default_device {
            set_setting_on(&conn, "default_device", default)?;
            set_setting_on(&conn, "last_device", default)?;
        } else if let Some(last) = config.devices.last() {
            set_setting_on(&conn, "last_device", &last.id)?;
        }
        conn.execute_batch("COMMIT;")?;

        let _ = fs::rename(&config_path, self.root.join("config.toml.migrated"));
        if secrets_path.exists() {
            let _ = fs::rename(&secrets_path, self.root.join("secrets.json.migrated"));
        }
        Ok(())
    }

    pub fn profiles(&self) -> Result<Vec<DeviceProfile>> {
        let conn = self.conn()?;
        let mut statement = conn.prepare(
            "SELECT id, name, address, driver, transport, model, auto_connect,
                    last_seen, last_connected, options
             FROM profiles ORDER BY name COLLATE NOCASE, address",
        )?;
        let rows = statement.query_map([], profile_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn profile(&self, selector: &str) -> Result<Option<DeviceProfile>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, name, address, driver, transport, model, auto_connect,
                    last_seen, last_connected, options
             FROM profiles WHERE id = ?1 OR address = ?1 COLLATE NOCASE",
            params![selector],
            profile_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn default_device(&self) -> Result<Option<String>> {
        self.setting("default_device")
    }

    pub fn last_device(&self) -> Result<Option<String>> {
        self.setting("last_device")
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn()?;
        set_setting_on(&conn, key, value)?;
        Ok(())
    }

    pub fn auto_connect(&self) -> Result<bool> {
        Ok(self
            .setting("auto_connect")?
            .map(|value| value == "true")
            .unwrap_or(false))
    }

    pub fn set_default(&self, id: &str) -> Result<()> {
        self.set_setting("default_device", id)
    }

    pub fn set_last_device(&self, id: &str) -> Result<()> {
        self.set_setting("last_device", id)
    }

    pub fn add_profile(&self, profile: &DeviceProfile, authkey: Option<&str>) -> Result<()> {
        let mut conn = self.conn()?;
        let transaction = conn.transaction()?;
        let old: Option<String> = transaction
            .query_row(
                "SELECT id FROM profiles WHERE address = ?1 COLLATE NOCASE AND id <> ?2",
                params![profile.address, profile.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(old) = old {
            transaction.execute("DELETE FROM profiles WHERE id = ?1", params![old])?;
            transaction.execute("DELETE FROM secrets WHERE id = ?1", params![old])?;
            for key in ["default_device", "last_device"] {
                let current: Option<String> = transaction
                    .query_row(
                        "SELECT value FROM settings WHERE key = ?1",
                        params![key],
                        |row| row.get(0),
                    )
                    .optional()?;
                if current.as_deref() == Some(old.as_str()) {
                    transaction.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
                }
            }
        }
        insert_profile(&transaction, profile)?;
        if let Some(authkey) = authkey {
            if !authkey.trim().is_empty() {
                transaction.execute(
                    "INSERT INTO secrets (id, authkey) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET authkey = excluded.authkey",
                    params![profile.id, authkey],
                )?;
            }
        }
        let default: Option<String> = transaction
            .query_row(
                "SELECT value FROM settings WHERE key = 'default_device'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if default.is_none() {
            set_setting_on(&transaction, "default_device", &profile.id)?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn remove_profile(&self, selector: &str) -> Result<bool> {
        let Some(profile) = self.profile(selector)? else {
            return Ok(false);
        };
        let mut conn = self.conn()?;
        let transaction = conn.transaction()?;
        transaction.execute("DELETE FROM profiles WHERE id = ?1", params![profile.id])?;
        transaction.execute("DELETE FROM secrets WHERE id = ?1", params![profile.id])?;
        for key in ["default_device", "last_device"] {
            let current: Option<String> = transaction
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?;
            if current.as_deref() == Some(profile.id.as_str()) {
                transaction.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    pub fn authkey(&self, id: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT authkey FROM secrets WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn has_authkey(&self, id: &str) -> bool {
        self.authkey(id).ok().flatten().is_some()
    }

    pub fn touch_seen(&self, id: &str, at: u64) -> Result<()> {
        self.conn()?.execute(
            "UPDATE profiles SET last_seen = ?2 WHERE id = ?1",
            params![id, at],
        )?;
        Ok(())
    }

    pub fn touch_connected(&self, id: &str, at: u64) -> Result<()> {
        self.conn()?.execute(
            "UPDATE profiles SET last_connected = ?2, last_seen = ?2 WHERE id = ?1",
            params![id, at],
        )?;
        Ok(())
    }

    pub fn record_event(&self, kind: &str, payload: &Value) -> Result<i64> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO events (kind, payload, created_at) VALUES (?1, ?2, ?3)",
            params![kind, serde_json::to_string(payload)?, now_ms()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn events_since(&self, after: i64, limit: usize) -> Result<Vec<EventRecord>> {
        let conn = self.conn()?;
        let mut statement = conn.prepare(
            "SELECT id, kind, payload, created_at FROM events
             WHERE id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit as i64], |row| {
            let payload: String = row.get(2)?;
            Ok(EventRecord {
                id: row.get(0)?,
                kind: row.get(1)?,
                payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                created_at: row.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn insert_job(&self, job: &JobRecord) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO jobs (id, device_id, path, resource_type, package, status,
                               progress, message, started_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                job.id,
                job.device_id,
                job.path,
                job.resource_type,
                job.package,
                job.status,
                job.progress,
                job.message,
                job.started_at,
                job.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn update_job(
        &self,
        id: &str,
        status: &str,
        progress: f32,
        message: Option<&str>,
    ) -> Result<()> {
        self.conn()?.execute(
            "UPDATE jobs SET status = ?2, progress = ?3, message = ?4, updated_at = ?5
             WHERE id = ?1",
            params![id, status, progress, message, now_ms()],
        )?;
        Ok(())
    }

    pub fn job(&self, id: &str) -> Result<Option<JobRecord>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, device_id, path, resource_type, package, status,
                    progress, message, started_at, updated_at
             FROM jobs WHERE id = ?1",
            params![id],
            job_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn latest_job(&self, device_id: Option<&str>) -> Result<Option<JobRecord>> {
        let conn = self.conn()?;
        match device_id {
            Some(device_id) => conn
                .query_row(
                    "SELECT id, device_id, path, resource_type, package, status,
                            progress, message, started_at, updated_at
                     FROM jobs WHERE device_id = ?1 ORDER BY started_at DESC LIMIT 1",
                    params![device_id],
                    job_from_row,
                )
                .optional()
                .map_err(Into::into),
            None => conn
                .query_row(
                    "SELECT id, device_id, path, resource_type, package, status,
                            progress, message, started_at, updated_at
                     FROM jobs ORDER BY started_at DESC LIMIT 1",
                    [],
                    job_from_row,
                )
                .optional()
                .map_err(Into::into),
        }
    }

    pub fn jobs(&self, limit: usize) -> Result<Vec<JobRecord>> {
        let conn = self.conn()?;
        let mut statement = conn.prepare(
            "SELECT id, device_id, path, resource_type, package, status,
                    progress, message, started_at, updated_at
             FROM jobs ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], job_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn running_job(&self, device_id: &str) -> Result<Option<JobRecord>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, device_id, path, resource_type, package, status,
                    progress, message, started_at, updated_at
             FROM jobs WHERE device_id = ?1 AND status IN ('queued', 'running')
             ORDER BY started_at DESC LIMIT 1",
            params![device_id],
            job_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn fail_interrupted_jobs(&self) -> Result<()> {
        self.conn()?.execute(
            "UPDATE jobs SET status = 'failed',
                    message = COALESCE(message, 'daemon restarted before completion'),
                    updated_at = ?1
             WHERE status IN ('queued', 'running')",
            params![now_ms()],
        )?;
        Ok(())
    }
}

fn insert_profile(conn: &Connection, profile: &DeviceProfile) -> Result<()> {
    conn.execute(
        "INSERT INTO profiles (id, name, address, driver, transport, model,
                               auto_connect, last_seen, last_connected, options)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name,
             address = excluded.address,
             driver = excluded.driver,
             transport = excluded.transport,
             model = excluded.model,
             auto_connect = excluded.auto_connect,
             last_seen = excluded.last_seen,
             last_connected = excluded.last_connected,
             options = excluded.options",
        params![
            profile.id,
            profile.name,
            profile.address,
            profile.driver.as_str(),
            profile.transport.as_str(),
            profile.model,
            profile.auto_connect as i32,
            profile.last_seen,
            profile.last_connected,
            serde_json::to_string(&profile.options)?
        ],
    )?;
    Ok(())
}

fn set_setting_on(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn profile_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceProfile> {
    let driver: String = row.get(3)?;
    let transport: String = row.get(4)?;
    let options: String = row.get(9)?;
    Ok(DeviceProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        address: row.get(2)?,
        driver: match driver.as_str() {
            "vivo" => DriverKind::Vivo,
            _ => DriverKind::Xiaomi,
        },
        transport: match transport.as_str() {
            "spp" => TransportKind::Spp,
            "ble" => TransportKind::Ble,
            _ => TransportKind::Auto,
        },
        model: row.get(5)?,
        auto_connect: row.get::<_, i32>(6)? != 0,
        last_seen: row.get(7)?,
        last_connected: row.get(8)?,
        options: serde_json::from_str(&options).unwrap_or_default(),
    })
}

fn job_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    Ok(JobRecord {
        id: row.get(0)?,
        device_id: row.get(1)?,
        path: row.get(2)?,
        resource_type: row.get(3)?,
        package: row.get(4)?,
        status: row.get(5)?,
        progress: row.get(6)?,
        message: row.get(7)?,
        started_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
