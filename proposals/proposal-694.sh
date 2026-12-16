#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Generate the signed SNS proposal message locally for review.
payload=$(didc encode --format blob '(record {batch_id=116:nat; evidence=blob "\98\47\ca\a7\f6\79\19\eb\9e\a9\f6\8b\a8\64\2e\44\dc\87\0f\67\50\d5\4c\c3\dc\91\83\17\96\8a\e6\6b"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add Android direct APK link and signer association on dmsg.net (v3.9.4)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.4 on dmsg.net by committing asset batch 116 to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Adds the standalone Direct/F-Droid Android release signing certificate SHA-256 (69:6F:8D:DF:D9:9D:92:9D:5A:09:42:C4:27:B4:A5:29:11:E3:13:FC:83:A5:54:3E:B4:6C:91:FE:B8:2A:5E:D3) to /.well-known/assetlinks.json for net.dmsg.android while retaining the three existing Google Play signing certificates. This authorizes App Links sign-in callbacks and passkey credential sharing for GitHub Release APKs and reproducible F-Droid builds.

Keeps Google Play as the primary Android CTA on the landing page and adds a localized Direct APK (arm64, GitHub) secondary download link across all 23 website translation catalogs. Stripe billing return pages, the encrypted share sandbox, and legacy archive flows are unchanged.

Batch evidence (SHA-256): 9847caa7f67919eb9ea9f68ba8642e44dc870f6750d54cc3dc918317968ae66b.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = $payload;
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
