# Validation

Date: 2026-12-01

Host: Arch Linux, BlueZ, Rust 1.90.0.

Watch: REDMI Watch 6, `E8:E6:09:CA:0C:30`.

## Build and state

| Check | Result |
| --- | --- |
| `cargo check --workspace` | passed |
| Release build | passed |
| TOML + secrets migration to SQLite | passed |
| State directory mode | `0700` |
| Database mode | `0600` |
| UDS socket mode | `0600` |
| Auth key hidden from `device list` | passed |
| Events journal | passed |
| systemd socket activation | passed |
| systemd sandbox Bluetooth access | passed |
| Production systemd install | passed |

## Generic device layer

| Check | Result |
| --- | --- |
| Generic profiles with driver/transport/model | passed |
| Saved-device scan | passed |
| BR/EDR + BLE auto scan | passed |
| `device connect --retry` | passed |
| `device default` | passed |
| Multiple saved profiles | passed |
| Multiple connected sessions | code path in place, one watch exercised |
| SQLite job history | passed |

## Transport and driver

| Check | Result |
| --- | --- |
| SPP scan | passed |
| BLE scan | passed |
| SPP connect | passed |
| Xiaomi authentication | passed |
| Driver registry dispatch | passed |
| Quick-app list | passed |
| Quick-app install | passed |
| Quick-app launch | passed |
| Disconnect and release SPP | passed |
| BLE connect to a real BLE-only watch | not available in this environment |
| Auto-connect on daemon start | passed |

The tested watch exposes SPP and does not advertise a Xiaomi BLE GATT service. BLE discovery was validated; BLE connection remains to be tested with a BLE-only device.

## Install result

The watch already had `RoadAssist v38`.

```text
astroboxctl install ROADASSIST_COMPANION/dist/com.roadassist.mobile.debug.0.6.0-beta.10.rpk --wait
```

Observed:

```text
0% running
100% succeeded
```

Queue:

```text
<job-id> 100% succeeded
```

This reinstall exercised the generic driver session, SQLite job insert/update, MASS transfer, progress callback, and event recording.

## Notes

- A scan immediately before connect wakes a sleeping watch. Direct connect can return `Host is down` while the watch is asleep.
- The old AstroBox process was stopped before testing so it could not hold the SPP link.
- The systemd sandbox uses `StateDirectory=astroboxd`; a plain `ReadWritePaths` entry does not create the directory under `ProtectHome=read-only`.
- `rust-toolchain.toml` includes `rust-analyzer`, `rust-src`, and `rustfmt` for VS Code and CI consistency.
