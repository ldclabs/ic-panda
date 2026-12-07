#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
archive_path="src/dmsg_ios/.build/dMsg.xcarchive"
if [[ "${1:-}" == --archive-path ]]; then
  archive_path="${2:?Pass an archive output path}"
  shift 2
fi
python3 scripts/ios/localizations.py
# Never archive Swift Release against a development Rust XCFramework.
# Archiving targets generic/platform=iOS, so default to the device slice only.
targets="${DMSG_IOS_TARGETS:-aarch64-apple-ios}"
DMSG_IOS_PROFILE=release DMSG_IOS_TARGETS="$targets" bash scripts/ios/build-core.sh
python3 scripts/ios/artifacts.py verify --profile release --targets "$targets"
derived_data_args=()
if [[ -n "${DMSG_IOS_DERIVED_DATA:-}" ]]; then
  derived_data_args=(-derivedDataPath "$DMSG_IOS_DERIVED_DATA")
fi
xcodebuild -project src/dmsg_ios/dMsg.xcodeproj -scheme dMsg -configuration Release \
  -destination 'generic/platform=iOS' "${derived_data_args[@]}" -archivePath "$archive_path" archive "$@"
