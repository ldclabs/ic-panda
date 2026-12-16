#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=115:nat; evidence=blob "\8b\36\3e\e5\ac\fc\12\13\d7\1a\0a\95\91\31\d8\85\73\49\a7\18\90\2a\98\e3\38\0c\77\99\7a\e1\1b\5d"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Remove multisig wallet previews and plan slots on dmsg.net (v3.9.3)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.3 on dmsg.net by committing asset batch 115 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Decouples multisig wallets from the dmsg.net landing page, membership table, and public overview documentation (overview.md, overview.zh.md, and generated public content) in preparation for making multisig wallets an optional plugin. Removes multisig wallet plan slots and activation notes from Membership and removes wallet previews from DesktopTour, DeviceDuo, CipherLanes, and DeveloperBand.

Updates the developer section title and lead descriptions across all 23 website translation catalogs to focus on command-line workflows and web request approvals. Stripe billing return pages, the encrypted share sandbox, and legacy archive flows are unchanged.

Batch evidence (SHA-256): 8b363ee5acfc1213d71a0a959131d8857349a718902a98e3380c77997ae11b5d.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
