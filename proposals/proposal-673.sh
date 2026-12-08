#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=110:nat; evidence=blob "\d8\32\f4\b7\4d\96\c1\e5\55\fa\e4\65\a3\ce\78\2d\06\95\2f\1d\82\10\83\53\81\4b\fa\33\27\c0\c6\95"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add direct file-request uploads, security.txt, and updated docs on dmsg.net (v3.8.1)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.8.1 on dmsg.net by committing asset batch 110 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Encrypted file request links now support direct presigned chunk and manifest PUT uploads to object storage after validating upload-slot hosts, sizes, and SHA-256 checksum headers, with automatic fallback to relay uploads when direct slots are unsupported or unavailable and sanitized error handling so presigned URLs are not exposed.

The site publishes /.well-known/security.txt (served as text/plain; charset=utf-8 via .ic-assets.json) and refreshes the public technical documentation and SDK bounds, including updated PQMail/1 envelope and MIME limits, 3-day PANDA membership leases, 256 user-home scaling limits, and configurable Passkey delegation TTLs.

Batch evidence (SHA-256): d832f4b74d96c1e555fae465a3ce782d06952f1d82108353814bfa3327c0c695.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
