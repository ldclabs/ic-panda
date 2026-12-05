#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=109:nat; evidence=blob "\f9\d8\58\30\35\9a\98\09\ad\49\cb\97\ce\4e\79\2a\b7\9a\3f\4e\98\b7\02\af\6a\3f\0c\9a\c5\41\7d\96"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Publish PQMail/1 guides and on-demand translations on dmsg.net (v3.8.0)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.8.0 on dmsg.net by committing asset batch 109 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

The landing page in all 23 languages and the English and Chinese overview guides explain how email protection depends on the recipient. Native dMsg mail uses ICP-certified keys, compatible external providers can exchange end-to-end encrypted mail with PQMail/1, and ordinary SMTP recipients receive a copy without end-to-end encryption. The site also publishes the PQMail/1 and PQMail-AI/1 draft specifications in its public documentation.

The site loads the 22 non-English translation catalogs on demand, retries failed downloads on request and caches downloaded catalogs for offline use. This reduces the initial offline download by excluding unused languages and social preview images.

Batch evidence (SHA-256): f9d85830359a9809ad49cb97ce4e792ab79a3f4e98b702af6a3f0c9ac5417d96.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
