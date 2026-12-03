#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$HOME/.local/bin"
UNIT="$HOME/.config/systemd/user"

install -Dm755 "$ROOT/target/release/astroboxd" "$BIN/astroboxd"
install -Dm755 "$ROOT/target/release/astroboxctl" "$BIN/astroboxctl"
install -Dm644 "$ROOT/packaging/systemd/astroboxd.service" "$UNIT/astroboxd.service"
install -Dm644 "$ROOT/packaging/systemd/astroboxd.socket" "$UNIT/astroboxd.socket"

systemctl --user daemon-reload
systemctl --user enable --now astroboxd.socket

echo "Installed astroboxd and astroboxctl."
echo "Socket: $XDG_RUNTIME_DIR/astroboxd.sock"
