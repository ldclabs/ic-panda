#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=111:nat; evidence=blob "\0d\7e\a3\a5\3e\46\8f\6d\45\7b\db\43\c7\07\c8\62\d5\bc\6f\f5\1e\0f\c7\59\01\a0\3e\a8\98\75\6f\ca"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Publish Google Play link and refresh landing copy on dmsg.net (v3.8.2)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.8.2 on dmsg.net by committing asset batch 111 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Publishes the official Google Play release link (net.dmsg.android, Android 12 or later) with Android user-agent detection, a Google Play vector icon, a platform-aware single primary download button, updated Schema.org SoftwareApplication metadata and store names, llms.txt, and static content checks.

Refreshes the landing page copy and bilingual overview guides across all 23 locales around authorized-device encryption and independent sealed copies, while keeping post-quantum end-to-end encryption prominent and scoping sealed email copies to native dMsg and PQMail/1 (with plain SMTP labeled honestly). Tightens social-card width bounds (490 px), improves Japanese and Vietnamese line wrapping, regenerates all 23 localized Open Graph images, and removes the unused .home .up CSS rotation rule that tilted uploading status labels sideways in the Desktop Tour and File Library demos.

Batch evidence (SHA-256): 0d7ea3a53e468f6d457bdb43c707c862d5bc6ff51e0fc75901a03ea898756fca.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
