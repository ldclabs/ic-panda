#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
force=0
for arg in "$@"; do
  case "$arg" in
    --force) force=1 ;;
    *) echo "Unknown argument: $arg (expected optional --force)" >&2; exit 2 ;;
  esac
done

profile="${DMSG_IOS_PROFILE:-debug}"
case "$profile" in debug|release) ;; *) echo "DMSG_IOS_PROFILE must be debug or release" >&2; exit 2;; esac
targets_csv="${DMSG_IOS_TARGETS:-aarch64-apple-ios,aarch64-apple-ios-sim}"
IFS=',' read -r -a targets <<< "$targets_csv"
if [[ ${#targets[@]} -eq 0 ]]; then
  echo "DMSG_IOS_TARGETS must not be empty" >&2
  exit 2
fi
for target in "${targets[@]}"; do
  case "$target" in
    aarch64-apple-ios|aarch64-apple-ios-sim) ;;
    *) echo "Unsupported iOS target: $target" >&2; exit 2 ;;
  esac
done

release_lto="${DMSG_IOS_RELEASE_LTO:-thin}"
if [[ "$profile" == release ]]; then
  case "$release_lto" in
    thin|fat|true|false|off) ;;
    *) echo "DMSG_IOS_RELEASE_LTO must be thin, fat, true, false, or off" >&2; exit 2 ;;
  esac
fi

bridge="$PWD/src/dmsg_ios/CoreBridge"
mkdir -p "$bridge/Generated" "$bridge/Headers" "$bridge/Artifacts"

if [[ "$force" != 1 ]] && python3 scripts/ios/artifacts.py verify --profile "$profile" --targets "$targets_csv" --release-lto "$release_lto" >/dev/null 2>&1; then
  echo "Reusing verified $profile dMsg core ($targets_csv)"
  shasum -a 256 Cargo.lock src/dmsg_ios/CoreBridge/Generated/DMsgCore.swift > "$bridge/Artifacts/build.sha256"
  xcodegen generate --spec src/dmsg_ios/project.yml
  exit 0
fi

flags=(--locked -p dmsg_mobile)
if [[ "$profile" == release ]]; then flags+=(--release); fi

for attempt in 1 2; do
  build_source_sha256="$(python3 scripts/ios/artifacts.py fingerprint --profile "$profile" --release-lto "$release_lto")"
  target_dir="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
  # UniFFI metadata is independent of optimization level; always build the host
  # bindgen CLI and dylib in debug (with debug=0 by default) so release builds
  # avoid two extra host LTO links and share the host cache with Android.
  env -u DMSG_MOBILE_BUILD_ID CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}" \
    python3 scripts/mobile/cargo-bindgen.py build --locked -p dmsg_mobile --features bindgen --bin dmsg-mobile-bindgen
  env -u DMSG_MOBILE_BUILD_ID CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}" \
    python3 scripts/mobile/cargo-bindgen.py rustc --locked -p dmsg_mobile --lib --crate-type cdylib --features bindgen
  "$target_dir/debug/dmsg-mobile-bindgen" generate \
    --library "$target_dir/debug/libdmsg_mobile.dylib" --language swift \
    --out-dir "$bridge/Generated"
  mv -f "$bridge/Generated/DMsgCoreFFI.h" "$bridge/Headers/"
  mv -f "$bridge/Generated/DMsgCoreFFI.modulemap" "$bridge/Headers/module.modulemap"
  xcframework_args=()
  for target in "${targets[@]}"; do
    if [[ "$profile" == release ]]; then
      IPHONEOS_DEPLOYMENT_TARGET=18.0 CARGO_PROFILE_RELEASE_LTO="$release_lto" \
        cargo rustc "${flags[@]}" --lib --crate-type staticlib --target "$target"
    else
      IPHONEOS_DEPLOYMENT_TARGET=18.0 \
        cargo rustc "${flags[@]}" --lib --crate-type staticlib --target "$target"
    fi
    xcframework_args+=(-library "$target_dir/$target/$profile/libdmsg_mobile.a" -headers "$bridge/Headers")
  done
  # xcodebuild refuses an existing output. Remove only this generated artifact.
  rm -rf "$bridge/Artifacts/DMsgCoreFFI.xcframework"
  xcodebuild -create-xcframework "${xcframework_args[@]}" \
    -output "$bridge/Artifacts/DMsgCoreFFI.xcframework"
  if python3 scripts/ios/artifacts.py record --profile "$profile" --targets "$targets_csv" --release-lto "$release_lto" --source-sha256 "$build_source_sha256"; then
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
