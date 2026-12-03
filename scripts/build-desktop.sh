#!/usr/bin/env bash
# Build the standalone desktop client with the local backend bundled as a sidecar.
#
#   ./scripts/build-desktop.sh
#
# Output: the platform installer under crates/vue/src-tauri/target/release/bundle/
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TRIPLE="$(rustc -vV | sed -n 's/host: //p')"

echo "==> building aiapp-server (release)"
cargo build --release -p aiapp-server --manifest-path "$ROOT/Cargo.toml"

echo "==> staging sidecar: aiapp-server-$TRIPLE"
mkdir -p "$ROOT/crates/vue/src-tauri/binaries"
cp "$ROOT/target/release/aiapp-server" "$ROOT/crates/vue/src-tauri/binaries/aiapp-server-$TRIPLE"

echo "==> building desktop app"
cd "$ROOT/crates/vue"
npm ci
npm run tauri build
