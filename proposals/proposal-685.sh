#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=112:nat; evidence=blob "\5f\ec\9f\ba\54\aa\69\4a\16\9b\dc\6e\80\69\0a\27\b8\24\73\62\f1\23\75\71\2a\8a\77\a8\b3\8a\85\fd"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Redesign landing page and add in-browser share sandbox on dmsg.net (v3.9.0)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.0 on dmsg.net by committing asset batch 112 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Redesigns the landing page around everyday tasks in all 23 locales. The hero adds an interactive preview of three scenes (password and 2FA autofill, sharing without sign-up, and local approval of AI requests), a download button that matches the visitor's platform, and a strip linking the four main sections. The workspace section adds a phone and desktop tour switcher with a three-step quick start, the email section adds a sample inbox that shows each message's protection level, developer, CLI and team multisig walkthroughs move into one band of collapsible demos, and the download section lists each platform beside its direct download, next to the command-line installer.

Adds a share sandbox that runs entirely in the visitor's browser. It seals a sample Markdown document, a Wi-Fi vault snapshot or a short custom note in the production share formats (COSE_Encrypt0, AES-256-GCM), opens it again with the same AEAD and SHA-256 checks as the share page, shows what the relay stores without the #key fragment, and shows a wrong key being rejected. Nothing is uploaded.

Labels vault one-time code fields as TOTP / 2FA on shared vault snapshot pages in every locale. Also raises the smallest landing text to 12 px, fixes right-to-left arrows that were flipped twice, aligns the membership plan rows, improves heading order and color contrast, and removes 23 unused translation keys and the CSS of the previous layout.

Batch evidence (SHA-256): 5fec9fba54aa694a169bdc6e80690a27b8247362f12375712a8a77a8b38a85fd.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
