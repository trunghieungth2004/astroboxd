# AstroBox Headless

A headless AstroBox daemon and CLI for Xiaomi wearables, built as a clean, driver-oriented split of the public AstroBox-NG protocol stack. No Tauri, CEF, webview, React frontend, hot-update layer, or file picker.

The daemon owns Bluetooth, device sessions, driver dispatch, installs, profiles, and the event journal. `astroboxctl` is a thin client over a private Unix socket.

## Status

Implemented:

- Generic saved-device profiles with driver, transport, model, auto-connect, and last-seen tracking.
- AstroBox driver registry with a Xiaomi driver.
- SPP and BLE transports.
- Auto transport selection with SPP-to-BLE fallback.
- BR/EDR and BLE discovery.
- Saved-device scan and connect.
- Last-used and default-device selection.
- Automatic startup reconnect when `auto_connect` is enabled.
- Multiple connected devices in one daemon.
- SQLite profiles, secrets, settings, jobs, and events.
- Automatic migration from the old TOML/secrets layout.
- Quick-app install, list, launch, and remove.
- Watchface install.
- Persistent install history.
- Event journal and `events --follow`.
- systemd user service with socket activation.

Reserved:

- Vivo driver. The `vivo` driver name and transport/options boundary exist, but the driver is not registered yet.
- Non-Linux transports. The core is portable; the transport crate currently implements BlueZ.

## Architecture

```text
astroboxctl
    │  JSON-RPC over Unix socket
    ▼
astroboxd
    ├── profile store (SQLite)
    ├── multi-device session map
    ├── driver registry
    │     └── xiaomi driver
    ├── install jobs
    └── event journal
            │
            ▼
     SPP / BLE transport
            │
            ▼
        wearable
```

```text
crates/
  astrobox-types/            Shared profile, driver, transport, job, event types
  astrobox-core/             Xiaomi protocol, auth, SAR, MASS, install
  astrobox-pb/               Generated Xiaomi protobuf bindings
  astrobox-vivo-msgpack/     Protocol dependency of astrobox-core
  astrobox-transport/        SPP + BLE transport, discovery
  astrobox-store/            SQLite profiles, secrets, settings, jobs, events
  astrobox-ipc/              JSON-RPC framing and Unix socket client/server
  astrobox-daemon/           astroboxd, sessions, drivers, install orchestration
  astrobox-cli/              astroboxctl
packaging/systemd/           User service and socket units
docs/                        Architecture, operations, migration, drivers, validation
```

## Generic device model

```text
DeviceProfile
  id
  name
  address
  driver          xiaomi | vivo
  transport       auto | spp | ble
  model
  auto_connect
  last_seen
  last_connected
  options
    sar_version
    channels
    force_android
    mtu
```

No model or address is hardcoded. The Xiaomi defaults are driver defaults, not Watch 6 defaults.

## Discovery and saved devices

Scan both transports:

```bash
astroboxctl device scan --seconds 10 --transport auto
```

Scan only BR/EDR or BLE:

```bash
astroboxctl device scan --seconds 10 --transport spp
astroboxctl device scan --seconds 10 --transport ble
```

Saved devices are marked `saved` in scan output. Scan results update `last_seen` for matching profiles.

Add or update a profile:

```bash
astroboxctl device add \
  --address E8:E6:09:CA:0C:30 \
  --name 'REDMI Watch 6 0C30' \
  --driver xiaomi \
  --transport auto \
  --auto-connect \
  --authkey-stdin
```

The auth key is read from standard input and stored in SQLite with restricted file permissions. It is never returned by `device list`, `device info`, or `daemon.info`.

## Connect

Connect the last device, the default device, or the only saved device:

```bash
astroboxctl device connect
```

Prefer the last-used device:

```bash
astroboxctl device connect --last
```

Scan for any saved device, then connect the last/default match:

```bash
astroboxctl device connect --saved --retry 20
```

Connect by id or address:

```bash
astroboxctl device connect E8:E6:09:CA:0C:30
```

`--retry` retries after a short scan, which wakes a sleeping wearable.

The default transport is `auto`: try SPP, then BLE. A saved profile can pin `--transport spp` or `--transport ble`.

## Multiple devices

Multiple sessions can be connected at once:

```bash
astroboxctl device connect <id-a>
astroboxctl device connect <id-b>
astroboxctl device list
```

Target a specific device:

```bash
astroboxctl device apps --device <id-a>
astroboxctl device app open <package> --device <id-a>
astroboxctl install app.rpk --device <id-a> --wait
astroboxctl device disconnect <id-a>
```

Disconnect everything:

```bash
astroboxctl device disconnect --all
```

## Device management

```bash
astroboxctl device list
astroboxctl device info <id>
astroboxctl device default <id>
astroboxctl device remove <id>
astroboxctl device forget <id>
```

`device list` shows connection state, auth availability, driver, transport, default marker, and auto-connect marker.

## Install

```bash
astroboxctl install ROADASSIST_COMPANION/dist/com.roadassist.mobile.debug.0.6.0-beta.10.rpk --wait
```

The RPK manifest supplies the package name. The daemon reads the file directly; nothing is uploaded over HTTP.

Watchface:

```bash
astroboxctl install watchface.mwz --type watchface --watchface-id 123456789
```

Jobs persist in SQLite:

```bash
astroboxctl queue list
astroboxctl queue status <job-id>
```

A daemon restart marks unfinished jobs as failed instead of leaving them permanently running.

## Events

The daemon records structured events:

```bash
astroboxctl events
astroboxctl events --follow
astroboxctl --json events --after 0
```

Event kinds include:

```text
device.saved
device.removed
device.connected
device.connect_failed
device.disconnected
install.queued
install.succeeded
install.failed
```

## Settings

```bash
astroboxctl config get
astroboxctl config set auto_connect true
astroboxctl config set auto_connect false
```

`auto_connect` makes the daemon attempt the configured/last device when it starts. It is off by default. A profile can also be marked with `--auto-connect`; that profile is preferred for startup.

To make startup automatic, enable the service as well as the socket:

```bash
systemctl --user enable astroboxd.service
```

## State

Default paths:

```text
$XDG_STATE_HOME/astroboxd/astroboxd.sqlite3
$XDG_STATE_HOME/astroboxd/
```

If `XDG_STATE_HOME` is unset, the directory is `~/.local/state/astroboxd`.

- Directory: `0700`
- Database: `0600`
- Legacy `config.toml` and `secrets.json` are imported once and renamed `.migrated`.

The database contains profiles, auth keys, settings, jobs, and events. Back it up as a secret.

## Security model

- Unix socket at `$XDG_RUNTIME_DIR/astroboxd.sock`, mode `0600`.
- Peer UID checked with `SO_PEERCRED`.
- No TCP listener, bearer token, pairing flow, or local API control toggle.
- Auth keys are only in the SQLite database, never in IPC responses.
- The CLI imports keys from standard input, not command-line arguments.

## Build

Requirements:

- Rust 1.90, pinned by `rust-toolchain.toml`.
- BlueZ and D-Bus.
- A compatible wearable.

```bash
cargo build --release -p astrobox-daemon -p astrobox-cli
```

The toolchain file includes `rust-analyzer`, `rust-src`, and `rustfmt` so VS Code uses the matching language server.

Binaries:

```text
target/release/astroboxd
target/release/astroboxctl
```

## Install

```bash
./scripts/install-user.sh
```

This installs the binaries and user units, reloads systemd, and enables `astroboxd.socket`.

Check:

```bash
systemctl --user status astroboxd.socket
systemctl --user status astroboxd.service
journalctl --user -u astroboxd -f
```

The socket starts the daemon on first use. Enabling `astroboxd.service` separately makes it start at login for auto-connect.

## IPC

Newline-delimited JSON-RPC over the Unix socket:

```json
{"id":1,"method":"device.list","params":{}}
```

Methods:

```text
daemon.info
device.add
device.remove
device.list
device.info
device.default
device.scan
device.connect
device.disconnect
device.apps.list
device.app.open
device.app.remove
install.start
install.status
queue.list
config.get
config.set
events.poll
```

`--json` is available on every CLI command.

## RoadAssist workflow

```bash
systemctl --user start astroboxd.socket
astroboxctl device connect --saved --retry 20
astroboxctl install ROADASSIST_COMPANION/dist/com.roadassist.mobile.debug.0.6.0-beta.10.rpk --wait
astroboxctl device apps
astroboxctl device app open com.roadassist.mobile
astroboxctl device disconnect
```

The last step releases the SPP link so another manager can connect.

## Limitations

- Linux only for transport.
- Xiaomi driver is the only registered driver. The Vivo driver boundary is present but not implemented.
- BLE connection is implemented but has only been exercised by discovery in this environment; the tested watch path is SPP.
- One active install per device.
- A running MASS transfer is not cancellable mid-packet.
- The event journal is append-only and currently has no retention command.
- Community resource browsing, accounts, and firmware update UI are out of scope.

## Upstream and license

This workspace vendors the public AstroBox-NG core modules and follows AGPL-3.0-or-later with the upstream attribution requirement.

See `LICENSE`, `NOTICE`, and `docs/UPSTREAM.md`.
