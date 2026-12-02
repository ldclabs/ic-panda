#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=107:nat; evidence=blob "\51\c5\9a\fe\74\2a\e3\88\e2\0a\6c\d3\71\c7\e6\cc\b5\b6\80\e5\0d\db\65\4c\b8\3a\0b\bc\3f\a9\72\fb"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add post-quantum file requests and attestation verification on dmsg.net (v3.6.0)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.6.0 on dmsg.net by committing asset batch 107 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

File request links (/r/<account>/<id>) now support post-quantum dmsg-request/2 descriptors and seal submitted file manifests with X-Wing HPKE (ML-KEM-768 + X25519) while retaining full compatibility with existing dmsg-request/1 links. The verification page (/_/verify) now supports hybrid Ed25519 + ML-DSA-65 dmsg-attestation/2 bundles alongside dmsg-attestation/1.

The release also removes retired paid-letter references from the homepage, interactive tour, guides and all 23 translations so site copy matches client inbox rules (everyone, contacts only, or nobody).

Batch evidence (SHA-256): 51c59afe742ae388e20a6cd371c7e6ccb5b680e50ddb654cb83a0bbc3fa972fb.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
