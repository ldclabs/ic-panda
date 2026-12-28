#!/usr/bin/env bash
# Classify changed files for ci-fast.yml so push/PR runs only execute relevant fast jobs.
set -euo pipefail

web="false"
lint="false"
windows="false"

emit_outputs() {
  echo "Detected fast CI targets: web=$web lint=$lint windows=$windows"
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
      echo "web=$web"
      echo "lint=$lint"
      echo "windows=$windows"
    } >> "$GITHUB_OUTPUT"
  fi
}

run_all() {
  web="true"
  lint="true"
  windows="true"
  emit_outputs
  exit 0
}

classify_path() {
  local path="$1"

  case "$path" in
    .github/workflows/ci-fast.yml|scripts/ci/detect-changes.sh)
      web="true"
      lint="true"
      windows="true"
      return
      ;;
    scripts/dmsg/install.ps1)
      windows="true"
      return
      ;;
  esac

  case "$path" in
    package.json|pnpm-lock.yaml|pnpm-workspace.yaml|tsconfig.json|patches/*|\
    packages/*|\
    src/dmsg_legacy/*|src/dmsg_frontend/*|src/dmsg_connect/*|src/dmsg_desktop/*|\
    scripts/cose-prune.mjs|scripts/cose-prune.test.mjs|\
    scripts/generate-declarations.mjs|scripts/terms-digest.mjs|\
    scripts/signer-heartbeat.test.mjs|scripts/dmsg/*|\
    scripts/ios/associated-apps.json|\
    candid/*.did|src/*/*.did|\
    tests/vectors/*|src/dmsg_types/tests/*.json|\
    src/dmsg_client/src/email/outbox.rs|\
    docs/dmsg_architecture.md|docs/dmsg_encryption.md|docs/dmsg_email.md|\
    docs/protocol/README.md|docs/protocol/account_root.md|docs/protocol/agent.md|\
    docs/protocol/cloud.md|docs/protocol/commerce.md|docs/protocol/connect-v1.md|\
    docs/protocol/integration.md|docs/protocol/nearby_share.md|\
    docs/protocol/pqmail-v1.md|docs/protocol/pqmail-ai-v1.md|\
    docs/protocol/secrets.md|docs/protocol/wallet.md|\
    src/dmsg_agent/README.md|src/dmsg_cli/README.md)
      web="true"
      ;;
  esac

  case "$path" in
    Cargo.toml|Cargo.lock|rust-toolchain.toml|\
    scripts/sync-agent-protocols.py|\
    packages/dmsg-sdk/package.json|src/dmsg_desktop/package.json|\
    tests/vectors/*|\
    tests/dmsg_integration/*|tests/dmsg_test_support/*|tests/dmsg_test_ledger/*|\
    tests/dmsg_test_sns/*|tests/dmsg_test_cmc/*|tests/dmsg_test_legacy/*|\
    examples/dmsg-account-product/*|\
    src/pqmail_core/*|src/dmsg_mail_guard/*|src/dmsg_types/*|src/dmsg_protocol/*|src/dmsg_client/*|\
    src/dmsg_mobile/*|src/dmsg_agent/*|src/dmsg_cli/*|src/dmsg_runtime/*|\
    src/dmsg_auth/*|src/dmsg_handle/*|src/dmsg_user/*|src/dmsg_cose/*|\
    src/dmsg_directory/*|src/membership/*|src/dmsg_commerce/*|\
    src/dmsg_wallet/*|src/dmsg_wallet_hub/*|\
    src/ic_delegation_store/*|src/ic_message_types/*|src/ic_name_identity/*|\
    src/ic_panda_luckypool/*|src/ic_signin_with/*|\
    src/lib_dummy_getrandom/*|src/lib_panda/*)
      lint="true"
      ;;
  esac
}

if [[ "${1:-}" == "--files" ]]; then
  shift
  for path in "$@"; do
    classify_path "$path"
  done
  emit_outputs
  exit 0
fi

event="${GITHUB_EVENT_NAME:-}"
if [[ "$event" == "workflow_dispatch" ]]; then
  run_all
fi

head_sha="${HEAD_SHA:-${GITHUB_SHA:-HEAD}}"
changed_files=""

if [[ "$event" == "pull_request" ]]; then
  base_sha="${PR_BASE_SHA:-}"
  if [[ -z "$base_sha" ]] || ! git cat-file -e "${base_sha}^{commit}" 2>/dev/null || ! git cat-file -e "${head_sha}^{commit}" 2>/dev/null; then
    echo "Base or head commit unavailable for pull_request; running all fast CI jobs."
    run_all
  fi
  changed_files="$(git diff --name-only "${base_sha}...${head_sha}")"
elif [[ "$event" == "push" ]]; then
  before_sha="${PUSH_BEFORE_SHA:-}"
  if [[ -z "$before_sha" || "$before_sha" == "0000000000000000000000000000000000000000" ]] || ! git cat-file -e "${before_sha}^{commit}" 2>/dev/null || ! git cat-file -e "${head_sha}^{commit}" 2>/dev/null; then
    echo "Before or head commit unavailable for push; running all fast CI jobs."
    run_all
  fi
  changed_files="$(git diff --name-only "${before_sha}" "${head_sha}")"
else
  echo "Unhandled event '${event}'; running all fast CI jobs."
  run_all
fi

while IFS= read -r path; do
  [[ -n "$path" ]] || continue
  classify_path "$path"
done <<< "$changed_files"

emit_outputs
