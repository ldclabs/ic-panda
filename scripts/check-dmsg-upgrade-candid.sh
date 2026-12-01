#!/usr/bin/env bash
set -euo pipefail

# Compare against the archived interface. Only the retired escrow canister
# called verify_payment_offer; every other historical method must still match.
if [[ "$1" == dmsg_user ]]; then
  didc check "$2" <(sed '/^  verify_payment_offer : /d' "$3")
else
  didc check "$2" "$3"
fi
