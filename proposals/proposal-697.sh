#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Write the signed proposal message to proposal-message.json for review and separate submission.
payload=$(didc encode --format blob '(record {batch_id=10:nat; evidence=blob "\2a\d0\87\64\5e\74\b7\57\f7\b1\98\f0\6e\88\f4\98\fa\6b\17\0e\81\07\7d\04\82\80\fd\93\2a\c5\25\70"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Retry transient account certificate reads on connect.dmsg.net (v0.2.3)\";
      url = \"https://connect.dmsg.net/\";
      summary = \"Publish dmsg_connect v0.2.3 on connect.dmsg.net by committing asset batch 10 to canister acjs3-cyaaa-aaaas-qg7da-cai.

Retries certified account reads with bounded convergence backoff (0, 250, 500, and 1,000 ms) when the device map or PQ commitment set changes between separate queries (such as right after a device is added or enrolls its post-quantum keys), preventing transient INTEGRITY_FAILED errors while keeping POLICY_STALE scoped strictly to application configuration.

Updates bridge dependencies (dmsg-sdk 0.5.0, @icp-sdk/core, @hpke/core, @noble/curves, @noble/hashes, cborg 7, and Vite 8.4.6). Existing paired connections, App Links (/.well-known/assetlinks.json), CSP headers, and Connect v1/v2 clients remain compatible.

Batch evidence (SHA-256): 2ad087645e74b757f7b198f06e88f498fa6b170e81077d048280fd932ac52570.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 3000 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
