#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
simulator="${1:?Pass an installed iOS simulator UUID}"
if [[ ! "$simulator" =~ ^[A-Fa-f0-9-]{36}$ ]]; then
  echo "Expected a simulator UUID" >&2
  exit 2
fi
python3 -B -m unittest discover -s scripts/ios -p 'test_*.py'
cargo fmt --check -p dmsg_mail_guard -p dmsg_client -p dmsg_protocol -p dmsg_mobile -p dmsg_cli -p dmsg_commerce -p dmsg_types
cargo test --locked -p dmsg_mail_guard -p dmsg_client -p dmsg_protocol -p dmsg_mobile -p dmsg_cli -p dmsg_commerce -p dmsg_types
cargo clippy --locked -p dmsg_mail_guard -p dmsg_client -p dmsg_mobile -p dmsg_cli -p dmsg_commerce -p dmsg_types --all-targets -- -D warnings
python3 scripts/ios/localizations.py
node scripts/ios/sync-notifications.mjs --check
python3 scripts/ios/sync-icons.py --check
bash scripts/ios/build-core.sh
result="src/dmsg_ios/.build/Tests-$(date -u +%Y%m%dT%H%M%SZ).xcresult"
mkdir -p src/dmsg_ios/.build
# Each test class runs on its own simulator clone. A clone takes about 5 GB, and past
# that the machine only swaps: on 16 GB, four workers finished no sooner than three.
cores="$(sysctl -n hw.ncpu)"
memory_gb="$(( $(sysctl -n hw.memsize) / 1073741824 ))"
workers=$(( memory_gb / 5 < cores / 2 ? memory_gb / 5 : cores / 2 ))
workers=$(( workers < 1 ? 1 : workers > 4 ? 4 : workers ))
workers="${DMSG_IOS_TEST_WORKERS:-$workers}"
# Keychain access-group tests need the simulator app's ad-hoc signature.
# No device certificate or provisioning profile is used here.
xcodebuild -project src/dmsg_ios/dMsg.xcodeproj -scheme dMsg \
  -destination "platform=iOS Simulator,id=$simulator" \
  -derivedDataPath src/dmsg_ios/.build/DerivedData -resultBundlePath "$result" \
  -parallel-testing-enabled YES -parallel-testing-worker-count "$workers" \
  CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- test

python3 scripts/ios/localizations.py --derived-data src/dmsg_ios/.build/DerivedData
