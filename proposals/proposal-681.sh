#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Write the signed proposal message to proposal-message.json for review and separate submission.
payload=$(didc encode --format blob '(record {batch_id=8:nat; evidence=blob "\f8\06\43\35\67\c9\ae\a3\e8\c2\5a\9d\4e\46\f8\7a\62\97\9f\fe\62\34\de\87\de\ff\d2\01\fe\c5\da\25"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Support off-chain device PQ keys and add Google Play link on connect.dmsg.net (v0.2.1)\";
      url = \"https://connect.dmsg.net/\";
      summary = \"Publish dmsg_connect v0.2.1 on connect.dmsg.net by committing asset batch 8 to canister acjs3-cyaaa-aaaas-qg7da-cai.

To stay compatible with off-chain device post-quantum key offload in dmsg_user, the bridge now resolves only the required approving device keys via get_device_pq_commitments and verified relay KEM fetches, with per-device fallback to get_device_pq_keys. It checks that expected.kem_suite matches X-Wing before fetching from the relay and maps invalid public key validation failures to ConnectError(INTEGRITY_FAILED).

The native app fallback pages (/app/pair and /app/request) now also include the official Google Play download link (net.dmsg.android) alongside the App Store link. Existing paired connections, /.well-known/assetlinks.json, and Connect v1/v2 clients remain compatible.

Batch evidence (SHA-256): f806433567c9aea3e8c25a9d4e46f87a62979ffe6234de87deffd201fec5da25.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 3000 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
