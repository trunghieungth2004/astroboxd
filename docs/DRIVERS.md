# Drivers

A driver connects a saved profile to a transport and exposes only the capabilities the device supports.

## Contract

```rust
#[async_trait]
pub trait DeviceDriver {
    fn capabilities(&self) -> Capabilities;
    async fn connect(
        &self,
        profile: &DeviceProfile,
        authkey: Option<String>,
        link: Link,
    ) -> Result<Arc<dyn DeviceSession>>;
}
```

```rust
#[async_trait]
pub trait DeviceSession {
    fn capabilities(&self) -> Capabilities;
    fn is_closed(&self) -> bool;
    async fn list_apps(&self) -> Result<Vec<AppEntry>>;
    async fn open_app(&self, package: &str, page: &str) -> Result<()>;
    async fn remove_app(&self, package: &str) -> Result<()>;
    async fn install(&self, payload: InstallPayload, progress: Progress) -> Result<()>;
    async fn close(&self) -> Result<()>;
}
```

A driver receives an already-connected `Link`. It does not select the Bluetooth address or transport.

## Capabilities

```text
apps
install
watchface
notifications
```

The daemon checks capabilities before dispatching CLI requests. A driver without app support returns a capability error instead of exposing broken methods.

## Xiaomi driver

The Xiaomi driver:

1. takes the link receiver;
2. starts the packet loop into `astrobox-core`’s dispatcher;
3. calls `create_device` with the actual transport;
4. returns a session that uses the existing Xiaomi install, resource, and third-party-app systems.

The driver options are:

```text
sar_version
channels
force_android
mtu
```

## Adding a driver

1. Add a `DriverKind` variant in `astrobox-types`.
2. Implement `DeviceDriver` in `crates/astrobox-daemon/src/driver.rs`.
3. Register it in `DriverRegistry::new`.
4. Map transport packets to the protocol core.
5. Return capabilities that match the implementation.
6. Add it to the CLI documentation and validation matrix.

The transport layer already handles SPP and BLE links, including Xiaomi and Vivo GATT service detection.

## Reserved Vivo driver

The `vivo` enum and `vivo_open_id` option exist, but no Vivo driver is registered. Connecting a `vivo` profile currently returns:

```text
driver not implemented: vivo
```

That is intentional: the boundary is ready, but an untested Vivo session is not claimed as supported.

## Testing a new driver

Minimum checks:

- profile scan and save;
- authentication / pairing;
- disconnect and reconnect;
- app list;
- install progress and result;
- link loss during a session;
- daemon restart with an interrupted job.
