#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-all}"
case "$mode" in
  all|build|pocketic) ;;
  *)
    echo "usage: $0 [all|build|pocketic]" >&2
    exit 2
    ;;
esac

packages=(-p dmsg_protocol -p dmsg_runtime -p dmsg_types -p dmsg_auth -p dmsg_user -p dmsg_handle -p dmsg_cose -p dmsg_directory -p membership -p dmsg_commerce -p dmsg_wallet -p dmsg_wallet_hub -p dmsg_account_product)
wasm_canisters=(dmsg_auth dmsg_cose dmsg_directory dmsg_handle membership dmsg_user dmsg_commerce dmsg_wallet dmsg_wallet_hub dmsg_test_ledger dmsg_test_sns dmsg_test_cmc dmsg_account_product ic_signin_with)
did_canisters=(dmsg_auth dmsg_user dmsg_handle dmsg_cose dmsg_directory membership dmsg_commerce dmsg_wallet dmsg_wallet_hub ic_signin_with)
external_fixture_test="commerce::external_integration::external_authentication_certificate_retry_pause_and_upgrade"

task_tmp=$(mktemp -d)
trap 'rm -rf "$task_tmp"' EXIT

resolve_wasm_dir() {
  if [ -n "${DMSG_WASM_DIR:-}" ]; then
    (cd "$DMSG_WASM_DIR" && pwd)
  else
    local target_dir
    target_dir=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
    (cd "$target_dir/wasm32-unknown-unknown/release" && pwd)
  fi
}

run_build() {
  python3 scripts/sync-agent-protocols.py --check

  cargo test --locked "${packages[@]}"
  cargo test --locked -p dmsg_protocol -p dmsg_runtime --no-default-features
  cargo test --locked -p dmsg_directory -p dmsg_protocol -p dmsg_runtime --no-default-features --features directory
  cargo test --locked -p dmsg_handle -p dmsg_protocol -p dmsg_runtime --no-default-features --features handle
  cargo test --locked -p membership -p dmsg_protocol -p dmsg_runtime --no-default-features --features membership
  cargo clippy --locked "${packages[@]}" -p dmsg_integration -p dmsg_test_ledger -p dmsg_test_sns -p dmsg_test_cmc --all-targets --features dmsg_integration/pocketic-tests -- -D warnings

  for canister in dmsg_auth dmsg_cose dmsg_directory dmsg_handle membership; do
    cargo build --locked --release --target wasm32-unknown-unknown -p "$canister"
  done
  cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_user -p dmsg_commerce -p dmsg_wallet -p dmsg_wallet_hub -p dmsg_test_ledger -p dmsg_test_sns -p dmsg_test_cmc -p dmsg_account_product
  # Built alone so its dependency features don't change the dMsg Wasm above.
  cargo build --locked --release --target wasm32-unknown-unknown -p ic_signin_with

  local wasm_dir
  wasm_dir=$(resolve_wasm_dir)
  for canister in "${did_canisters[@]}"; do
    candid-extractor "$wasm_dir/$canister.wasm" > "$task_tmp/$canister.did"
    diff -u "src/$canister/$canister.did" "$task_tmp/$canister.did"
  done

  cargo run --locked --quiet -p dmsg_types --example protocol_vectors > "$task_tmp/vectors.json"
  diff -u src/dmsg_types/tests/protocol_vectors.json "$task_tmp/vectors.json"
  node scripts/verify-dmsg-vectors.mjs "$task_tmp/vectors.json"
  cargo run --locked --quiet -p dmsg_types --example commerce_vectors > "$task_tmp/commerce.json"
  diff -u src/dmsg_types/tests/commerce_vectors.json "$task_tmp/commerce.json"
  node scripts/verify-commerce-vectors.mjs "$task_tmp/commerce.json"

  # Third-party contracts and independent vectors checked before PocketIC.
  python3 scripts/generate-integration-sdk.py --check
  cargo run --locked --quiet -p dmsg_types --example integration_vectors > "$task_tmp/integration.json"
  diff -u src/dmsg_types/tests/integration_vectors.json "$task_tmp/integration.json"
  cargo run --locked --quiet -p dmsg_protocol --example authentication_vector > "$task_tmp/authentication.json"
  diff -u src/dmsg_types/tests/authentication_vector.json "$task_tmp/authentication.json"
  cargo run --locked --quiet -p dmsg_protocol --example attestation_vector > "$task_tmp/attestation.json"
  diff -u src/dmsg_types/tests/attestation_vector.json "$task_tmp/attestation.json"
}

run_pocketic() {
  local wasm_dir
  wasm_dir=$(resolve_wasm_dir)
  for canister in "${wasm_canisters[@]}"; do
    if [ ! -f "$wasm_dir/$canister.wasm" ]; then
      echo "Missing required Wasm module: $wasm_dir/$canister.wasm" >&2
      exit 1
    fi
  done

  # PocketIC 16.0.0, matching the pinned host crate. Set POCKET_IC_BIN to use an
  # installed server; otherwise the host crate downloads that fixed release.
  export DMSG_WASM_DIR="$wasm_dir"
  export DMSG_EXTERNAL_FIXTURE="$task_tmp/authentication-pocketic.cbor"

  # Each test builds its own PocketIC instance, so the tests run in parallel.
  local pocketic=(cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane --test directory --test signin_with --test passkey --test pqc --)
  local run_sdk_tests=1
  if [ -n "${DMSG_POCKETIC_SHARD:-}" ]; then
    local k="${DMSG_POCKETIC_SHARD%/*}"
    local n="${DMSG_POCKETIC_SHARD#*/}"
    if [[ ! "$k" =~ ^[1-9][0-9]*$ || ! "$n" =~ ^[1-9][0-9]*$ ]] || (( k > n )); then
      echo "Invalid DMSG_POCKETIC_SHARD: $DMSG_POCKETIC_SHARD (expected k/n with 1 <= k <= n)" >&2
      exit 1
    fi
    # CI splits the suite across runners without overlap: shard 1 always runs the
    # test that exports the proof for the SDK checks below; remaining tests are
    # assigned round-robin across shards 1..n.
    local tests
    tests=$("${pocketic[@]}" --list --format terse | sed -n 's/: test$//p' |
      awk -v k="$k" -v n="$n" -v ext="$external_fixture_test" \
        '(k == 1 && $0 == ext) || ($0 != ext && (NR - 1) % n == k - 1)')
    if [ -z "$tests" ]; then
      echo "No PocketIC tests selected for shard $DMSG_POCKETIC_SHARD" >&2
      exit 1
    fi
    # shellcheck disable=SC2086 # one test name per word
    "${pocketic[@]}" --exact $tests
    if (( k != 1 )); then
      run_sdk_tests=0
    fi
  else
    "${pocketic[@]}"
  fi

  if (( run_sdk_tests )); then
    # Independent browser verifier against the real Wasm authentication proof
    # exported by the PocketIC run above.
    if [ ! -s "$DMSG_EXTERNAL_FIXTURE" ]; then
      echo "Expected PocketIC authentication fixture was not exported: $DMSG_EXTERNAL_FIXTURE" >&2
      exit 1
    fi
    node --test packages/dmsg-sdk/tests/*.test.ts
  fi
}

case "$mode" in
  all)
    run_build
    run_pocketic
    ;;
  build)
    run_build
    ;;
  pocketic)
    run_pocketic
    ;;
esac
