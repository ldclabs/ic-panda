#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

# 1. Build frontend assets:
#    cd src/dmsg_frontend && pnpm build
# 2. Upload proposed asset batch and record batch_id + evidence:
#    dfx deploy dmsg_frontend --ic --by-proposal
# 3. Generate proposal-message.json:
#    BATCH_ID=<nat> EVIDENCE_HEX=<64-hex-sha256> ./proposals/proposal-701.sh

BATCH_ID="${BATCH_ID:-}"
EVIDENCE_HEX="${EVIDENCE_HEX:-}"

if [[ -z "$BATCH_ID" || -z "$EVIDENCE_HEX" ]]; then
  echo "Usage: BATCH_ID=<nat> EVIDENCE_HEX=<64-hex-sha256> $0" >&2
  echo "Run 'dfx deploy dmsg_frontend --ic --by-proposal' first to obtain batch_id and evidence." >&2
  exit 1
fi

if [[ ! "$BATCH_ID" =~ ^[0-9]+$ || ! "$EVIDENCE_HEX" =~ ^[0-9a-fA-F]{64}$ ]]; then
  echo "Invalid BATCH_ID or EVIDENCE_HEX." >&2
  exit 1
fi

EVIDENCE_LOWER="$(printf '%s' "$EVIDENCE_HEX" | tr '[:upper:]' '[:lower:]')"
EVIDENCE_CANDID="$(printf '%s' "$EVIDENCE_LOWER" | sed 's/../\\&/g')"

payload="$(didc encode --format blob "(record {batch_id=${BATCH_ID}:nat; evidence=blob \"${EVIDENCE_CANDID}\"})")"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
  --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
      title = \"Refine dmsg.net landing copy, micro-motion, and pandadao.org/dMsg contact links (v3.9.5)\";
      url = \"https://dmsg.net/\";
      summary = \"Publish dmsg_frontend v3.9.5 on dmsg.net by committing asset batch ${BATCH_ID} to canister 2fvu6-tqaaa-aaaap-akksa-cai.

Refines landing copy across all 23 locales—clarifying the closing headline, trust notes, and encrypted-email FAQ, listing annual Stripe card subscriptions in the payment FAQ and English/Chinese overview guides, and standardizing German landing copy on formal 'Sie'. Adds subtle CSS state transitions for section rules, tabs, inbox rows, disclosures, copy feedback, and directional arrows with full prefers-reduced-motion coverage (including pseudo-elements), and cleans up adjacent rules in the trust section.

Points ICPanda DAO footer links and JSON-LD Organization metadata to https://pandadao.org, and updates DAO and security contact links across all 23 Support pages (/_/support) from al.ink/ICPanda to dmsg.net/ICPandaDAO. Authentication, Stripe billing return pages, encrypted share/request pages, and legacy archive flows are unchanged.

Batch evidence (SHA-256): ${EVIDENCE_LOWER}.\";
      action = opt variant {
        ExecuteGenericNervousSystemFunction = record {
          function_id = 1100 : nat64;
          payload = ${payload};
        }
      };
    }
  )" > proposal-message.json

# quill send proposal-message.json
