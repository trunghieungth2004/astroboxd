# Architecture

## Boundary

`astroboxd` owns:

- BlueZ BR/EDR and BLE adapters;
- profile storage and auth-key storage;
- device sessions and driver dispatch;
- Xiaomi authentication and SAR;
- MASS install jobs;
- the install history and event journal.

`astroboxctl` owns no protocol state. It connects to the Unix socket, sends JSON-RPC requests, prints results, and exits.

## Process model

```text
systemd --user
  └── astroboxd
        ├── listener task
        ├── ECS thread
        ├── IPC connection tasks
        ├── device session tasks
        ├── install tasks
        └── SQLite state
```

The ECS runtime is a dedicated thread because `astrobox-core` uses it as the synchronization point for device components. It is initialized once.

Each connection gets an independent reader task. Installation runs in a separate task so `install.start` can return immediately.

## Device profiles

```rust
DeviceProfile {
    id,
    name,
    address,
    driver,
    transport,
    model,
    auto_connect,
    last_seen,
    last_connected,
    options,
}
```

Profiles are driver-neutral. Driver-specific settings live in `options`, currently SAR version, RFCOMM fallback channels, force-Android, MTU, and a future Vivo open-id.

No device address or model is hardcoded.

## Discovery

`astrobox-transport` supports:

- BR/EDR discovery through BlueZ `discover_devices`;
- BLE discovery through `bluest` `Adapter::scan`;
- `auto`, which scans BR/EDR then BLE and merges results.

A result contains:

```text
address
name
transport
rssi
services
```

The daemon adds `saved`, `profileId`, and a best-effort `driverHint`. Saved matches update `last_seen`.

## Transport layer

```rust
connect(ConnectTarget) -> Link
```

`Link` exposes a `LinkSender` and an `mpsc` reader.

- SPP: BlueZ RFCOMM through the SPP service UUID, with channel fallback.
- BLE: `bluest` GATT connection, characteristic discovery, notification subscription, and bounded writes.
- Auto: SPP first, BLE second.

Transport detection finds Xiaomi service `fe95` and characteristics `005e`/`005f`, and Vivo service `2760...`/characteristics for the reserved driver.

The transport layer never knows about Xiaomi protobuf packets.

## Driver layer

```rust
trait DeviceDriver {
    fn capabilities() -> Capabilities;
    async fn connect(profile, authkey, link) -> Session;
}

trait DeviceSession {
    fn capabilities();
    fn is_closed();
    async fn list_apps();
    async fn open_app();
    async fn remove_app();
    async fn install();
    async fn close();
}
```

The `XiaomiDriver` adapter:

1. takes the link reader;
2. spawns the packet loop into `astrobox-core`’s dispatcher;
3. calls `create_device` with the actual transport (`SPP` or `BLE`);
4. wraps the resulting install/app systems in `XiaomiSession`.

The session closes its reader task, removes the ECS device, and closes the transport.

`DriverRegistry` currently registers `xiaomi`. The `vivo` driver name is reserved and returns a clear “driver not implemented” error.

## Sessions

```text
State {
    sessions: HashMap<profile_id, Session>,
    connecting: HashSet<profile_id>,
}
```

Sessions can coexist. Every device operation accepts an optional selector and otherwise uses:

1. the only connected session;
2. the last-used profile;
3. the default profile;
4. the only saved profile.

A session whose transport reader has ended is reported as closed. `reap()` removes it, closes the link, and writes `device.disconnected`.

## Install flow

1. Resolve the target session.
2. Verify the driver advertises install capability.
3. Reject if a job is already running for that device.
4. Read the local file.
5. Infer the resource type and, for RPK, read `manifest.json` from the ZIP.
6. Insert a `queued` job in SQLite.
7. Mark it `running` and call the session’s `install`.
8. Update progress in SQLite from the MASS callback.
9. Mark it `succeeded` or `failed`; emit an event.

Unfinished jobs are marked failed on daemon startup.

## Storage

SQLite database: `$XDG_STATE_HOME/astroboxd/astroboxd.sqlite3`.

Tables:

```text
profiles
secrets
settings
jobs
events
```

The database is mode `0600`; the directory is mode `0700`. Auth keys are stored only in `secrets` and never serialized to IPC.

Legacy `config.toml` and `secrets.json` are migrated into the database once. The old files are renamed `.migrated`.

## IPC

Unix socket, mode `0600`, peer UID verified with `SO_PEERCRED`.

Framing is newline-delimited JSON-RPC 2.0. The client allocates monotonically increasing IDs and ignores unrelated responses.

Methods include device, install, config, and event operations. Events are stored in SQLite and consumed with `events.poll`; the CLI implements `events --follow` by polling with a cursor.

## Auto-connect

At startup, the daemon reads `auto_connect`. If enabled, it selects:

1. a profile with `auto_connect = true`;
2. otherwise the last-used profile.

It attempts the connect with a bounded retry and a wake scan after failures. It does not continuously scan or keep a timer running.

## Failure handling

- Failed authentication closes the link and removes the partial ECS device.
- A closed transport reader marks the session closed.
- A reconnect attempt for an existing session returns it rather than duplicating it.
- A second connect while one is in progress is rejected.
- A daemon restart fails interrupted jobs.
- A missing driver or auth key produces a typed request error.

## Why not the AstroBox Local API

The old HTTP Local API was embedded in the desktop app and proxied through webview handlers. Its failure modes included port bind conflicts, disabled control after restart, missing frontend handlers before load, and file-picker coupling.

The headless daemon removes HTTP, webview, and the UI from the control path.
