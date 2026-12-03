# Upstream

AstroBox Headless is derived from the public AstroBox-NG workspace.

| Component | Upstream | Commit |
| --- | --- | --- |
| AstroBox-NG | `AstralSightStudios/AstroBox-NG` | `3d317c551a6844f005b40e2d203cc62b31b3932d` |
| Protocol core | `AstralSightStudios/AstroBox-NG-Module-Core` | `ccd18fb69b58d5e1e3e4d3def58d0261118fa868` |
| Protobuf bindings | `AstralSightStudios/AstroBox-NG-Module-Pb` | `03a92010056dd41af114f6f46fd612104b27bd7b` |
| Vivo MessagePack | `AstralSightStudios/AstroBox-NG-Module-Vivo-MsgPack` | `baa814b3d90454c127008a85ac307acf92b4914f` |

Vendored crates:

```text
crates/astrobox-core
crates/astrobox-pb
crates/astrobox-vivo-msgpack
```

Local changes to vendored crates:

- `astrobox-core` no longer exports the unused RPC module.
- `astrobox-core` defaults to no Xiaomi network-stack feature.
- crate names and path dependencies are renamed for this workspace.
- generated protobuf sources are produced by the normal Cargo build.

The headless transport (SPP and BLE), types, IPC, SQLite store, driver registry, multi-device daemon, CLI, systemd packaging, and documentation are local code.

License: AGPL-3.0-or-later with the upstream attribution requirement. See `LICENSE` and `NOTICE`.
