# Operations

## Install the user service

```bash
./scripts/install-user.sh
```

The script installs:

```text
~/.local/bin/astroboxd
~/.local/bin/astroboxctl
~/.config/systemd/user/astroboxd.service
~/.config/systemd/user/astroboxd.socket
```

It reloads systemd and enables `astroboxd.socket`. The service starts on first use.

## Start and stop

```bash
systemctl --user start astroboxd.socket
systemctl --user stop astroboxd.service
systemctl --user restart astroboxd.service
```

For startup auto-connect, also enable the service:

```bash
systemctl --user enable astroboxd.service
```

Without that, the daemon starts only when a client opens the socket.

## Logs

```bash
journalctl --user -u astroboxd -f
journalctl --user -u astroboxd --since "10 minutes ago"
```

Manual debug run:

```bash
RUST_LOG=debug ~/.local/bin/astroboxd
```

## Health checks

```bash
astroboxctl daemon info
astroboxctl device list
systemctl --user status astroboxd.socket
stat -c '%a %n' "$XDG_RUNTIME_DIR/astroboxd.sock"
```

The socket must be `0600`.

## First device

```bash
astroboxctl device scan --seconds 10 --transport auto
read -rsp 'authkey: ' AUTHKEY
printf '%s\n' "$AUTHKEY" | astroboxctl device add \
  --address <ADDRESS> \
  --name '<NAME>' \
  --driver xiaomi \
  --transport auto \
  --authkey-stdin
unset AUTHKEY
astroboxctl device connect --retry 20
```

The auth key is not echoed and is not returned by later commands.

## Saved devices

```bash
astroboxctl device list
astroboxctl device default <id>
astroboxctl device connect --last
astroboxctl device connect --saved --retry 20
```

`--saved` scans for saved profiles and prefers the last-used or default match.

## Multiple devices

```bash
astroboxctl device connect <id-a>
astroboxctl device connect <id-b>
astroboxctl device apps --device <id-a>
astroboxctl device disconnect <id-a>
astroboxctl device disconnect --all
```

## Auto-connect

```bash
astroboxctl config set auto_connect true
systemctl --user enable astroboxd.service
systemctl --user restart astroboxd.service
```

A profile with `--auto-connect` is preferred over the last-used profile. Auto-connect uses a wake scan and a bounded retry; it does not scan forever.

## Bluetooth troubleshooting

```bash
bluetoothctl show
bluetoothctl info <ADDRESS>
```

The watch must be paired or trusted by the Linux host. If another manager holds the SPP link, disconnect it first.

Transport selection:

```bash
astroboxctl device add ... --transport auto
astroboxctl device add ... --transport spp
astroboxctl device add ... --transport ble
```

`auto` tries SPP then BLE. The tested REDMI Watch 6 path is SPP.

If SPP fails, the fallback RFCOMM channels are configurable:

```bash
astroboxctl device add ... --channels 5,1
```

## Install troubleshooting

```bash
astroboxctl queue list
astroboxctl queue status <job-id>
astroboxctl events --follow
```

Common errors:

- `no device connected`: connect and select the right device.
- `no authkey stored`: re-import with `device add --authkey-stdin`.
- `driver not implemented`: the profile uses `vivo`; only `xiaomi` is registered.
- `install prepare failed with status`: the watch rejected the package.
- `an install is already running`: wait for the device’s current job.
- `device is not connected`: use `--device <id>` when several profiles exist.

A daemon restart marks unfinished jobs failed. Reconnect before retrying.

## State

```bash
ls -l ~/.local/state/astroboxd
sqlite3 ~/.local/state/astroboxd/astroboxd.sqlite3 '.tables'
```

The database contains the pairing key. Back it up as a secret.

## Upgrade

```bash
git pull
cargo build --release -p astrobox-daemon -p astrobox-cli
./scripts/install-user.sh
systemctl --user restart astroboxd.service
```

The SQLite schema is created in place. Legacy TOML state is only migrated when the database has no profiles.

## Uninstall

```bash
systemctl --user disable --now astroboxd.socket astroboxd.service
rm -f ~/.local/bin/astroboxd ~/.local/bin/astroboxctl
rm -f ~/.config/systemd/user/astroboxd.socket ~/.config/systemd/user/astroboxd.service
rm -rf ~/.local/state/astroboxd
systemctl --user daemon-reload
```
