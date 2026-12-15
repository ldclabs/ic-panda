#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=114:nat; evidence=blob "\5d\18\64\70\cc\7a\9d\59\0e\96\4f\e6\3c\33\45\02\c5\6d\db\0b\9f\1f\f6\aa\f2\23\8e\1a\2e\ae\3e\d9"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add Stripe billing return handoff pages on dmsg.net (v3.9.2)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.2 on dmsg.net by committing asset batch 114 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Adds prerendered, no-referrer, noindex billing return landing pages at /_/billing/success, /_/billing/cancel, and /_/billing/return for dMsg Desktop Stripe Checkout and Customer Billing Portal flows. Each page immediately strips any provider query parameters or URL fragments on load, displays neutral copy across all 23 locales so unauthenticated links cannot claim payment confirmation, and offers a rel=noreferrer deep-link button (dmsg://billing/{success,cancel,return}) to return to dMsg Desktop and refresh membership status.

Synchronizes all 23 website translation catalogs with the new billing return strings. No landing page, share sandbox, or legacy archive flows are changed.

Batch evidence (SHA-256): 5d186470cc7a9d590e964fe63c334502c56ddb0b9f1ff6aaf2238e1a2eae3ed9.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
