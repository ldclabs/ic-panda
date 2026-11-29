#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export IPHONEOS_DEPLOYMENT_TARGET=18.0
profile="${DMSG_IOS_PROFILE:-debug}"
case "$profile" in debug|release) ;; *) echo "DMSG_IOS_PROFILE must be debug or release" >&2; exit 2;; esac
flags=(--locked -p dmsg_mobile)
if [[ "$profile" == release ]]; then flags+=(--release); fi
bridge="$PWD/src/dmsg_ios/CoreBridge"
mkdir -p "$bridge/Generated" "$bridge/Headers" "$bridge/Artifacts"
for attempt in 1 2; do
  build_source_sha256="$(python3 scripts/ios/artifacts.py fingerprint)"
  target_dir="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
  cargo build "${flags[@]}"
  # cargo run also builds the package library; keep it in the selected profile
  # instead of linking an unoptimized host library during release builds.
  python3 scripts/mobile/cargo-bindgen.py run "${flags[@]}" --features bindgen --bin dmsg-mobile-bindgen -- generate \
    --library "$target_dir/$profile/libdmsg_mobile.dylib" --language swift \
    --out-dir "$bridge/Generated"
  cp "$bridge/Generated/DMsgCoreFFI.h" "$bridge/Headers/"
  cp "$bridge/Generated/DMsgCoreFFI.modulemap" "$bridge/Headers/module.modulemap"
  for target in aarch64-apple-ios aarch64-apple-ios-sim; do
    cargo build "${flags[@]}" --target "$target"
  done
  # xcodebuild refuses an existing output. Remove only this generated artifact.
  rm -rf "$bridge/Artifacts/DMsgCoreFFI.xcframework"
  xcodebuild -create-xcframework \
    -library "$target_dir/aarch64-apple-ios/$profile/libdmsg_mobile.a" -headers "$bridge/Headers" \
    -library "$target_dir/aarch64-apple-ios-sim/$profile/libdmsg_mobile.a" -headers "$bridge/Headers" \
    -output "$bridge/Artifacts/DMsgCoreFFI.xcframework"
  if python3 scripts/ios/artifacts.py record --profile "$profile" --source-sha256 "$build_source_sha256"; then
    break
  else
    status=$?
    # artifacts.py returns EX_TEMPFAIL (75) when the source fingerprint changed.
    if [[ "$status" != 75 || "$attempt" == 2 ]]; then exit "$status"; fi
    echo "Rebuilding the native bridge once with the updated inputs." >&2
  fi
done
shasum -a 256 Cargo.lock src/dmsg_ios/CoreBridge/Generated/DMsgCore.swift > "$bridge/Artifacts/build.sha256"
xcodegen generate --spec src/dmsg_ios/project.yml
