#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Submit after the production commerce catalog shows the v3 quotas from proposal 659.
payload=$(didc encode --format blob '(record {batch_id=106:nat; evidence=blob "\79\28\89\87\04\e3\10\d3\51\d1\3d\eb\95\d2\2a\a5\d5\4c\76\70\73\c7\02\6b\5a\c2\2d\26\a9\50\55\68"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Update the dmsg.net homepage and workspace guides (v3.5.4)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.5.4 on dmsg.net by committing asset batch 106 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

The homepage and its English and Chinese guides explain how vault sync, file sharing and collection, and local approval of AI agent requests work. The release updates the site's 23 translations and social preview images, introduces the Chinese name dMsg 端密, and adds links for membership code redemption and account deletion.

The file backup demo reads its limits from the same plan data as the membership table. Publish this batch after the catalog v3 quotas from proposal 659 take effect.

Batch evidence (SHA-256): 7928898704e310d351d13deb95d22aa5d54c767073c7026b5ac22d26a9505568.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
