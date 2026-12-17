#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
IOS_DIR="${ROOT_DIR}/clients/ios-ipados"
OUT_DIR="${IOS_DIR}/Frameworks"
HDR_STAGE="${OUT_DIR}/headers-stage"
mkdir -p "${OUT_DIR}/sim-universal" "${HDR_STAGE}"

cp "${ROOT_DIR}/crates/gamewars-ffi/include/gamewars_core.h" "${HDR_STAGE}/gamewars_core.h"
cat > "${HDR_STAGE}/module.modulemap" <<'EOF'
module CGameWarsCore {
    header "gamewars_core.h"
    export *
}
EOF

rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios

cargo build --manifest-path "${ROOT_DIR}/Cargo.toml" -p gamewars-ffi --release --target aarch64-apple-ios
cargo build --manifest-path "${ROOT_DIR}/Cargo.toml" -p gamewars-ffi --release --target aarch64-apple-ios-sim
cargo build --manifest-path "${ROOT_DIR}/Cargo.toml" -p gamewars-ffi --release --target x86_64-apple-ios

lipo -create \
  "${ROOT_DIR}/target/aarch64-apple-ios-sim/release/libgamewars_ffi.a" \
  "${ROOT_DIR}/target/x86_64-apple-ios/release/libgamewars_ffi.a" \
  -output "${OUT_DIR}/sim-universal/libgamewars_ffi.a"

rm -rf "${OUT_DIR}/GameWarsCore.xcframework"
xcodebuild -create-xcframework \
  -library "${ROOT_DIR}/target/aarch64-apple-ios/release/libgamewars_ffi.a" \
  -headers "${HDR_STAGE}" \
  -library "${OUT_DIR}/sim-universal/libgamewars_ffi.a" \
  -headers "${HDR_STAGE}" \
  -output "${OUT_DIR}/GameWarsCore.xcframework"

rm -rf "${HDR_STAGE}" "${OUT_DIR}/sim-universal"
echo "Built ${OUT_DIR}/GameWarsCore.xcframework with CGameWarsCore modulemap."
