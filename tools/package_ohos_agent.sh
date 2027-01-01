#!/usr/bin/env bash
# Build on HarmonyOS PC in a terminal with Harmonybrew.
set -euo pipefail
cd "$(dirname "$0")/.."
export TMPDIR="${TMPDIR_AGENT:-/data/storage/el2/base/cache}"
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/ohos-agent}"
dest="$PWD/dist/ohos"
mkdir -p "$dest"
staging=$(mktemp -d "$dest/package.XXXXXXXX")
trap 'rm -rf "$staging"' EXIT
pkg="$staging/StarBridge"
mkdir -p "$pkg/bin"
cargo build --locked --no-default-features -p starbridge-client --bins
for tool in starbridge-client starbridge-mcp; do
  cp "$CARGO_TARGET_DIR/debug/$tool" "$pkg/bin/"
  "$pkg/bin/$tool" --version
done
python3 tools/fetch_runtime.py --manifest vendor/manifest.ohos-arm64.toml --output "$pkg/bin/runtime"
cp tools/ohos_agent.py "$pkg/"
cp docs/harmonyos.md "$pkg/README.md"
tar -czf "$dest/StarBridge-agent-ohos-arm64.tar.gz" -C "$staging" StarBridge
