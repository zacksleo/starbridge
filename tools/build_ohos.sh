#!/usr/bin/env bash
# Build on a HarmonyOS arm64 PC with Harmonybrew and Command Line Tools.
set -euo pipefail
cd "$(dirname "$0")/../ohos"
export OHOS_NDK_HOME="${OHOS_NDK_HOME:-$HOME/command-line-tools/sdk/default/openharmony/native}"
export PATH="${OHOS_NDK_HOME%/native}/toolchains/lib:$PATH"
(cd frontend && npm ci --ignore-scripts --no-audit --no-fund --prefer-offline && node prepare.cjs)
export GOROOT="${OHOS_GO_ROOT:?Set OHOS_GO_ROOT to the OpenHarmony Go 1.26.7 toolchain directory}"
export PATH="$GOROOT/bin:$PATH"
export GOTOOLCHAIN=local
export GOTMPDIR="${GOTMPDIR:-/data/storage/el2/base/cache/starbridge-go}"
mkdir -p "$GOTMPDIR" hap/entry/libs/arm64-v8a
out=$(mktemp -d "$GOTMPDIR/starbridge.XXXXXXXX")
trap 'rm -rf "$out"' EXIT
libs="$PWD/hap/entry/libs/arm64-v8a"
(
  cd network
  export CC="$OHOS_NDK_HOME/llvm/bin/aarch64-unknown-linux-ohos-clang"
  export CGO_ENABLED=1 GOOS=linux GOARCH=arm64
  version=$(go list -mod=readonly -m -f '{{.Version}}' tailscale.com)
  go build -mod=readonly -trimpath -buildmode=c-archive -tags=ts_omit_logtail,netcgo \
    -ldflags="-s -w -X tailscale.com/version.longStamp=${version#v} -X tailscale.com/version.shortStamp=${version#v}" \
    -o "$out/libsbnet.a" .
  "$CC" -shared -Wl,-soname,libsbnet.so -o "$out/libsbnet.so" \
    -Wl,--whole-archive "$out/libsbnet.a" -Wl,--no-whole-archive
  cp "$out/libsbnet.so" "$libs/"
  mkdir -p ../hap/entry/src/main/resources/rawfile
  cp "$(go list -mod=readonly -m -f '{{.Dir}}' tailscale.com)/LICENSE" \
    ../hap/entry/src/main/resources/rawfile/tailscale-LICENSE.txt
)
cargo build --locked
cp "${CARGO_TARGET_DIR:-target}/debug/libstarbridge_ohos.so" "$libs/"
cd hap
if [[ ! -f build-profile.json5 ]]; then
  cp build-profile.template.json5 build-profile.json5
fi
ohpm install
if [[ "${1:-}" == "--sign" ]]; then
  devecocli signature generate
fi
devecocli build --modules entry
