#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

# 1. Build frontend assets:
#    cd src/ic_panda_frontend && pnpm build
# 2. Upload proposed asset batch and record batch_id + evidence:
#    dfx deploy ic_panda_frontend --ic --by-proposal
# 3. Generate proposal-message.json:
#    BATCH_ID=<nat> EVIDENCE_HEX=<64-hex-sha256> ./proposals/proposal-700.sh

BATCH_ID="${BATCH_ID:-}"
EVIDENCE_HEX="${EVIDENCE_HEX:-}"

if [[ -z "$BATCH_ID" || -z "$EVIDENCE_HEX" ]]; then
  echo "Usage: BATCH_ID=<nat> EVIDENCE_HEX=<64-hex-sha256> $0" >&2
  echo "Run 'dfx deploy ic_panda_frontend --ic --by-proposal' first to obtain batch_id and evidence." >&2
  exit 1
fi

if [[ ! "$BATCH_ID" =~ ^[0-9]+$ || ! "$EVIDENCE_HEX" =~ ^[0-9a-fA-F]{64}$ ]]; then
  echo "Invalid BATCH_ID or EVIDENCE_HEX." >&2
  exit 1
fi

EVIDENCE_LOWER="$(printf '%s' "$EVIDENCE_HEX" | tr '[:upper:]' '[:lower:]')"
EVIDENCE_CANDID="$(printf '%s' "$EVIDENCE_LOWER" | sed 's/../\\&/g')"

export BLOB="$(didc encode --format blob "(record {batch_id=${BATCH_ID}:nat; evidence=blob \"${EVIDENCE_CANDID}\"})")"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
        title = \"Enable pandadao.org and start panda.fans sunset on ic_panda_frontend (v3.4.0)\";
        url = \"https://pandadao.org/\";
        summary = \"Publish ic_panda_frontend v3.4.0 by committing asset batch ${BATCH_ID} to canister c63a7-6yaaa-aaaap-ab3gq-cai to begin migrating the ICPanda DAO website from panda.fans to pandadao.org.

Changes:
- Add pandadao.org alongside panda.fans in /.well-known/ic-domains so both root domains are served by c63a7-6yaaa-aaaap-ab3gq-cai during the transition period.
- Keep https://panda.fans and https://dmsg.net in /.well-known/ii-alternative-origins (and add https://pandadao.org) so legacy panda.fans Internet Identity sessions, dMsg login/legacy-handle claims, and /_/airdrop account sweeps remain uninterrupted until cutoff.
- Update canonical, Open Graph metadata, CSP connect-src, and /token.json (website, logo URL, and hi@pandadao.org contact) to pandadao.org.
- Display a 6-language migration notice banner exclusively when accessed via panda.fans, notifying visitors of the February 17, 2027 domain retirement and listing required migration steps to complete by February 10, 2027.
- Refine the dMsg product narrative, data-location figure, section entrances, scroll-aware navigation, focus rings, reduced-motion handling, and narrow-viewport typography across all 6 locales, and switch the footer DAO contact link from al.ink/ICPanda to dmsg.net/ICPandaDAO.

Batch evidence (SHA-256): ${EVIDENCE_LOWER}.\";
        action = opt variant {
            ExecuteGenericNervousSystemFunction = record {
                function_id = 1000 : nat64;
                payload = ${BLOB};
            }
        };
    }
)" > proposal-message.json

# quill send proposal-message.json
