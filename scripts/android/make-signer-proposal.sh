#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
source proposals/env.sh

# Build the SNS proposal payload to admit the direct/F-Droid release signer
# alongside the existing three Google Play app signing certificates.
# Writes proposal-message.json for review; submit separately with `quill send`.
candid_vec=$(python3 - <<'PY'
import json
from pathlib import Path

data = json.loads(Path("scripts/android/direct-signing.json").read_text())
signers = data["productionSigners"]
assert data["sha256Colon"] in signers
blobs = []
for fp in signers:
    raw = bytes.fromhex(fp.replace(":", ""))
    assert len(raw) == 32
    blobs.append('blob "' + "".join(f"\\{b:02x}" for b in raw) + '"')
print("(vec {" + "; ".join(blobs) + "})")
PY
)

direct_fp=$(python3 -c 'import json; print(json.load(open("scripts/android/direct-signing.json"))["sha256Colon"])')
payload=$(didc encode --format blob "$candid_vec")

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Admit the dMsg Direct/F-Droid release signer for Android passkeys\";
      url = \"https://dmsg.net/\";
      summary = \"Update the dmsg_auth Android WebAuthn signer allowlist for net.dmsg.android. Retain the three Google Play signing certificates (05:BD:CE:89:DC:ED:B9:0A:98:D8:83:84:45:8D:16:2C:25:7A:2F:80:06:A7:5C:6F:BD:41:FE:D9:78:22:59:D6, 76:88:CA:69:25:2C:B9:99:75:23:A2:9E:17:4F:44:8D:DC:5B:FB:81:09:22:61:29:6D:CE:B4:F9:18:F4:0C:EA, B3:EE:F5:48:77:CA:0D:36:CC:A3:7A:E0:71:89:4D:A0:57:5C:00:55:8B:FF:21:8F:C5:06:FE:3B:16:02:2C:5F) and add the standalone Direct/F-Droid release certificate ${direct_fp}. This authorizes Android passkeys and verified origins for GitHub Release APKs and reproducible F-Droid builds.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 3045 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
