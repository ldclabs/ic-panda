#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source proposals/env.sh

# Write the signed proposal message to proposal-message.json for review and separate submission.
payload=$(didc encode --format blob '(record {batch_id=9:nat; evidence=blob "\52\7d\51\02\78\70\e4\c1\c5\8d\65\40\2d\d1\35\b1\b2\6b\58\bb\b8\2e\d0\a9\e2\d0\eb\6e\f4\10\c9\18"})')
quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Add Android direct APK fallback and signer association on connect.dmsg.net (v0.2.2)\";
      url = \"https://connect.dmsg.net/\";
      summary = \"Publish dmsg_connect v0.2.2 on connect.dmsg.net by committing asset batch 9 to canister acjs3-cyaaa-aaaas-qg7da-cai.

Adds the standalone Direct/F-Droid Android release signing certificate SHA-256 (69:6F:8D:DF:D9:9D:92:9D:5A:09:42:C4:27:B4:A5:29:11:E3:13:FC:83:A5:54:3E:B4:6C:91:FE:B8:2A:5E:D3) to /.well-known/assetlinks.json for net.dmsg.android while retaining the three existing Google Play signing certificates. This authorizes verified App Links for pairing and approval requests on GitHub Release APKs and reproducible F-Droid builds.

The native app fallback pages (/app/pair and /app/request) now include a Direct APK link (GitHub Releases) alongside the App Store and Google Play links. Existing paired connections and Connect v1/v2 clients remain compatible.

Batch evidence (SHA-256): 527d51027870e4c1c58d65402dd135b1b26b58bbb82ed0a9e2d0eb6ef410c918.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 3000 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
