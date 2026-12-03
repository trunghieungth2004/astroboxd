# Migrating from AstroBox

## What changes

| Old AstroBox | AstroBox Headless |
| --- | --- |
| Desktop UI must be running | `astroboxd` runs as a user service |
| HTTP on `127.0.0.1:10721` | Unix socket at `$XDG_RUNTIME_DIR/astroboxd.sock` |
| Ed25519 pairing and bearer tokens | peer UID check on the socket |
| Frontend device handlers | Rust daemon methods and drivers |
| HTTP upload plus file picker | local path read by the daemon |
| UI install queue | persistent SQLite jobs |
| Auth key returned by `/v2/devices` | auth key never returned |
| TOML device list | SQLite profiles and settings |

The Xiaomi protocol code is unchanged. The daemon owns it now.

## Automatic state migration

On first start, the new daemon checks for:

```text
$XDG_STATE_HOME/astroboxd/config.toml
$XDG_STATE_HOME/astroboxd/secrets.json
```

If the database has no profiles, it imports them and renames the old files:

```text
config.toml.migrated
secrets.json.migrated
```

The imported profiles use:

```text
driver = xiaomi
transport = spp
options from sar_version and channels
```

Existing device IDs, names, addresses, defaults, and auth keys are preserved.

## Command mapping

| Old CLI | New CLI |
| --- | --- |
| `astrobox-cli device list` | `astroboxctl device list` |
| `astrobox-cli device connect ...` | `astroboxctl device connect [id]` |
| `astrobox-cli install file.rpk --wait` | `astroboxctl install file.rpk --wait` |
| `astrobox-cli device app list` | `astroboxctl device apps` |
| `astrobox-cli device app open ...` | `astroboxctl device app open ...` |
| `astrobox-cli queue status` | `astroboxctl queue list` |
| `astrobox-cli provider ...` | not present |

## RoadAssist cutover

Stop the old AstroBox process so it releases the watch:

```bash
pkill -x AstroBox-ng
```

Build and install:

```bash
cd ~/ASTROBOX_HEADLESS
cargo build --release -p astrobox-daemon -p astrobox-cli
./scripts/install-user.sh
```

Import a key only if the automatic migration did not find one:

```bash
read -rsp 'authkey: ' AUTHKEY
printf '%s\n' "$AUTHKEY" | astroboxctl device add \
  --address E8:E6:09:CA:0C:30 \
  --name 'REDMI Watch 6 0C30' \
  --driver xiaomi \
  --transport spp \
  --authkey-stdin
unset AUTHKEY
```

Connect and install:

```bash
astroboxctl device connect --retry 20
astroboxctl install \
  ~/ROADASSIST_COMPANION/dist/com.roadassist.mobile.debug.0.6.0-beta.10.rpk \
  --wait
astroboxctl device apps
astroboxctl device app open com.roadassist.mobile
astroboxctl device disconnect
```

## Finding the auth key

The key is the `encryptKey` or SPP `token` from the watch record in Mi Fitness, also present in the Mi Fitness device log:

```text
deviceInfo.device.detail.encryptKey
```

Import through standard input. Do not pass it on the command line.

## Removing the old API

After cutover:

```bash
pkill -x AstroBox-ng
ss -ltn | grep 10721
```

No process should listen on `10721`.

## Rollback

The old AstroBox installation remains untouched. To roll back:

```bash
astroboxctl device disconnect --all
AstroBox-ng
```

The headless SQLite state is separate from AstroBox’s configuration.
