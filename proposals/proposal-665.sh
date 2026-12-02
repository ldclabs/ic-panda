#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Write the signed proposal message to proposal-message.json for review and separate submission.
payload=$(didc encode --format blob '(record {batch_id=7:nat; evidence=blob "\89\cf\08\8e\28\91\6e\bc\85\57\2b\26\67\54\82\db\c0\59\0b\78\c6\68\21\8a\17\bf\1f\3c\be\6b\53\71"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add post-quantum Connect v2 support on connect.dmsg.net (v0.2.0)\";
      url = \"https://connect.dmsg.net/\";
      summary = \"Publish dmsg_connect v0.2.0 on connect.dmsg.net by committing asset batch 7 to canister acjs3-cyaaa-aaaas-qg7da-cai.

The bridge now supports bidirectional X-Wing HPKE (ML-KEM-768 + X25519) Connect v2 requests and verifies certified device post-quantum keys from pq/<account> snapshots. It switches to Connect v2 only when every active approving device has a registered X-Wing key, automatically falling back to security_snapshot_batch and Connect v1 on pre-upgrade user homes and mixed-version accounts.

Existing paired connections, /.well-known/assetlinks.json, and v1 clients remain compatible.

Batch evidence (SHA-256): 89cf088e28916ebc85572b26675482dbc0590b78c668218a17bf1f3cbe6b5371.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 3000 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
