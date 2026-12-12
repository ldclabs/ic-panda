#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=113:nat; evidence=blob "\06\66\cf\d7\e3\f2\52\e1\93\f7\71\2f\83\31\dd\14\67\0d\35\26\df\9e\b4\73\45\3b\80\94\95\48\66\99"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Simplify dmsg.net landing page and make in-browser sharing explicit (v3.9.1)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.1 on dmsg.net by committing asset batch 113 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Simplifies the landing page around password sync and encrypted file sharing across all 23 locales. Keeps the first screen static and immediate, expands the hero task preview to four user-selected scenes (Share, Vault, Email and AI access) without auto-rotation, moves advanced walkthroughs and technical comparisons behind disclosures (preserving heading semantics for the developer band with deep-link expansion), and shows installer architectures (Apple Silicon, Windows x64) before direct downloads.

Makes the browser-local share sandbox explicit and verifiable: runs local COSE_Encrypt0 / AES-256-GCM encryption only on user click, displays pure ciphertext bytes alongside the opened sample and wrong-key AEAD rejection for the current run only, clears stale output on edits or language switches, alternates editor and result panes on narrow screens with predictable focus management, and never uploads data or creates a share link.

Adds separate plan comparison rows for file requests and outbound external email on the landing page and bilingual public reading guides, preserves reading position across language switches, and synchronizes all 23 translation catalogs with consistent copy, honest trust boundaries and layout fixes.

Batch evidence (SHA-256): 0666cfd7e3f252e193f7712f8331dd14670d3526df9eb473453b809495486699.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
