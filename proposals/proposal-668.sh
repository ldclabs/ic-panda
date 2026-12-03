#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=108:nat; evidence=blob "\80\9a\64\4c\ec\ee\a1\eb\b6\03\75\2b\5b\cd\a9\2f\61\cd\ba\15\db\c5\49\85\5c\09\ec\a9\26\f1\65\9a"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Publish the dMsg 2.0 website and Terms of Service v2 on dmsg.net (v3.7.0)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.7.0 on dmsg.net by committing asset batch 108 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Redesigns the dmsg.net landing page and all 23 localizations for dMsg 2.0, presenting hybrid post-quantum encryption (X-Wing + AES-256-GCM) and signing (Ed25519 + ML-DSA-65), post-quantum end-to-end encrypted email with ICP-certified recipient public keys, encrypted contacts, Nearby Share, offline PQ Recovery Kits, and clear Native PQ vs. External SMTP security boundaries. Updates the interactive desktop tour, membership plan comparison (including email, privacy aliases, custom domains, and Screener limits), FAQ, English and Chinese overview guides, and Google Play preview status for Android (net.dmsg.android).

Publishes Terms of Service v2 (/_/terms/v2.txt, SHA-256 1f32bfb4e7b0357c153f3fedf19cc5fd807be2d17a1e97b46b75b5a69f7dff71) and its 22 translations while keeping v1.txt immutable, and updates the Privacy Policy (23 locales), Support (23 locales), and Account Deletion guides for dMsg 2.0. Also fixes hybrid signature scheme labeling on /_/verify and updates @ldclabs/cose-ts to 1.8.0 and @ldclabs/agent-protocols to 0.14.0.

Batch evidence (SHA-256): 809a644ceceea1ebb603752b5bcda92f61cdba15dbc549855c09eca926f1659a.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
