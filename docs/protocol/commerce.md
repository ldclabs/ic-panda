# dMsg commerce 2

English | [简体中文](commerce_zh.md)

This document specifies the `dmsg-commerce/2` and `membership/2` public canister contracts. See [integration](integration.md), [app actions](app-action.md), and [dmsg-connect/1](connect-v1.md) for their independent authentication boundaries.

## Authorities and identities

The product owns its account/project, prices, role checks, subscription contracts
and delivery receipts. dMsg user verifies the exact approving account/device;
commerce owns cash settlement; membership owns neuron qualification, global
occupancy and full-waiver commitments. A Worker or browser is never a payment or
product-delivery authority.

`Beneficiary = (product_id, authority_canister, subject_schema, subject_bytes)`.
A twelve-byte subject is not implicitly a dMsg AccountId. dMsg's own account
adapter interprets `dmsg-account-v1`; TokenList's adapter interprets an eight-byte
big-endian project ID. The independent `sample-account-v1` adapter has its own
owners. Product operator, dMsg approving account and economic wallet are checked
separately and may be different.

An authoritative `BillingOffer` fixes the complete USD-micro amount, `[S,E)`, SKU,
product terms hash, business revision, operation ID, quote authority and adapter.
Only the registered quote authority can establish these terms. A browser's USD
amount or deadline cannot replace them. Quotes do not reserve intervals or
consume successful order/claim capacity. Account approval and product approval
must succeed before admission.

## Versions, encoding and commitments

All hashes are SHA-256 of deterministic CBOR `(1, domain, value)`. Integers use
explicit atomic units, USD micros, milliseconds or nanoseconds; no floats.
Types/CDDL/SDK are generated from `integration*.rs`. Unknown fields and versions
fail closed.

| Value | Domain |
| --- | --- |
| Complete product bill | `dmsg/commerce/offer/v2` |
| Complete cash quote | `dmsg/checkout/quote/v2` |
| Cash order identity | `dmsg/checkout/order/v2`, `(home, app_id, operation_id)` |
| Complete PANDA application | `dmsg/panda/application/v2` |
| PANDA claim identity | `dmsg/panda/claim/v2`, `(home, app_id, operation_id)` |
| Product authorization | `dmsg/product-authorization/v2` |
| App configuration leaf | `dmsg/registration/app/v1` |
| Product configuration leaf | `dmsg/registration/product/v2` |
| PANDA claim leaf | `dmsg/panda/claim-certificate/v2` |

Cash orders, outgoing legs and asset policies have no certified leaves. Their
reads are access-checked queries for display and recovery; money only moves on
ledger evidence and the frozen quote, and `open_checkout` rechecks the exact
quoted asset policy against its published price history.

The original resource catalog/entitlement and execution-usage leaf domains remain
version 1 because they describe dMsg resources, not the removed commerce-1 order
or membership-change interfaces. No v1 commercial fallback is provided.

## Cash checkout

Only ckUSDT `cngnf-vqaaa-aaaar-qag4q-cai` and ckUSDC
`xevnm-gaaaa-aaaar-qafnq-cai` are accepted outside Local. Both require six decimals,
verified ICRC-1/ICRC-3 support and an actual supported transfer block. Asset
identity comes from the fixed ledger, never its symbol. Governance registers the
policy and verifies ledger metadata; the controller or governance publishes the
USD-micro reference observation, and a separately configured price authority may
also publish it. A governance update of a registered asset replaces only its
non-price terms: it keeps the latest published price and takes the next policy
version, so price publications made while a proposal waits cannot make it stale.
New quotes require an enabled asset, a price window of at most one year and
deviation of at most 1% from one USD; governance sets `enabled = false` to pause
new quotes without changing the price, and accepted orders continue. There is no
implicit dollar peg.

`amount_atomic = ceil(amount_usd_micros * 10^decimals / price_usd_micros)` with
arbitrary-width intermediates and one final rounding. `CheckoutQuote` freezes
merchant/product registration, payer, ledger, price, deposit subaccount, maximum
network fee, fee reserve, funding and activation deadlines. Incoming transfer
fees are separate. The client shows the exact price/reserve/fee before payment.
A later price publication does not invalidate an accepted quote: `open_checkout`
keeps the quoted observation while it is still valid, provided the current
observation is also available and every non-price asset term (ledger, kind,
decimals, fees and enablement) is unchanged. The quoted `(ledger, policy_version)`
must exactly match an authority-published snapshot retained in stable memory;
client-supplied price/time/version fields are never treated as evidence. Each
ledger retains at most 256 live snapshots; publication removes expired snapshots
and rejects a full live history instead of evicting still-valid quotes.

1. `quote_checkout` verifies the offer and selected asset. For a read-only preview, `prepare_account_subscription_query` builds an account subscription offer and `quote_checkout_query` quotes it for a ledger and payer. The latter requires this canister to be the product’s `quote_authority`. `open_checkout` rechecks the offer in consensus.
2. The user's device signs a purpose-separated `ApplicationApproval`; the product
   authorizes the same beneficiary/offer/operator.
3. `open_checkout` persists `Reserving`, asks the product to reserve the interval,
   then reaches `AwaitingFunding`. No money is moved by opening.
4. The wallet persists the original ledger, account, memo, amount, nanosecond time
   and fee before its one transfer. Unknown never creates another payment.
5. `check_checkout_funding` reads the ledger and only follows archive callbacks
   authenticated by that ledger. `(ledger, block_index)` is the deduplication key.
6. A qualifying one-shot payment writes balances and an immutable Apply decision
   before any adapter await. The adapter commits its contract and receipt in one
   message. `reconcile_checkout` reads/replays that original decision after a lost
   ACK; a timeout alone cannot authorize a refund.

Only the selected asset, expected payer and timely sufficient deposit can fund
the price. Wrong-ledger, wrong-source, partial, extra, duplicate and late money
remains a refund obligation to its actual source. No synthetic payment reference
is produced for PANDA.

Each order owns separate balances **for each ledger**:

`incoming = refundable + service_reserve + fee_reserve + outgoing`.

Income accrues from `max(actual_delivery, S)`. After service actually ends,
the remaining earned portion automatically goes to the order's frozen merchant.
Another merchant's reserves and another ledger's
assets cannot fund it. `claim_checkout_refund` aggregates caller-selected real
deposits from the same ledger/source; the destination cannot be replaced.
Cash cancellation requires a durable adapter receipt: an unstarted term may be
cancelled, and the dMsg product permits an unused-time refund of the first cash
base membership within seven days. Its rights stop no earlier than already
issued leases; other started cash terms have no arbitrary-refund promise.

Outgoing legs freeze their own source, ledger, recipient, net amount, fee, memo
and timestamp. `Unknown`/`InFlight` is resolved by the same transfer or an exact
trusted ledger block. Only a known rejection may be superseded: the recipient
explicitly reissues it with a fresh ledger timestamp, keeping its fee or adopting
the ledger's expected fee within the **original** maximum fee.

Each order is collected once after service ends, using at most one ledger fee
of its fee reserve.
The collection that completes the earned amount also takes a remainder too small
to be returned on its own; a larger remainder returns to the frozen payer once all
revenue is collected. The timer returns it automatically; anyone may also
trigger the recovery entry point. Settled orders thus
reach zero balances and can be archived. This also recovers
a leg first dispatched after the ledger's 24-hour deduplication window. The gross
obligation stays fixed. An over-cap fee remains blocked; it is not
silently taken from someone else's principal or reserve. A live per-leg guard
excludes concurrent dispatch, reconciliation and replacement, regardless of how
long the first callback takes. Upgrades discard guards but retain `InFlight` and
its frozen arguments; only the ledger result can resolve that uncertainty.

### Checkout cancellation display

`CheckoutView.cancellation` carries the product cancellation receipt separately
from the cash settlement status. For an early refund, `Applied` may remain in the
merchant book so earned revenue can still be collected. Clients use a successful
cancellation receipt’s `cancelled_at_ms` as the service end and show closing
until that instant, then cancelled. `RefundCommitted` means funds may be claimed;
it does not prove a refund was sent. Only a `Succeeded` outgoing transfer
confirms payment; rejected or unknown transfers remain visible for recovery.

## PANDA full-fee commitments

`required_stake_e8s = ceil(amount_usd_micros * R_num * 100_000_000 /
(1_000_000 * R_den))`. The amount is the full accepted interval price. Duration
is not divided into an annual rate or prorated stake. Zero/overflow fails;
PANDA never becomes a discount basis-point value, partial payment, cash balance
or withdrawable rebate. Customer cash principal is zero.

The immutable quote records rate policy/version, quoted time, required stake,
application deadline and original E. The first policy may take effect at
publication; later R publications have at least 15 days' notice. There is no
USD subsidy budget: admission is bounded by the service's concurrent claim
capacity and hourly application limit. New admission reserves the global
`(SNS governance, neuron_id)` occupancy before qualification.

New policy versions strictly increase, including after superseded records are
pruned. Retrying a retained version with identical business fields returns its
original publication timestamp; a retry never starts a new notice interval.

The service verifies the pinned SNS root/governance/ledger and eight decimals.
The governance module is not pinned: the SNS upgrades itself to NNS-approved
versions, and a `get_neuron` reply the service cannot decode is `Unverifiable`.
The economic actor only has to be listed among the neuron's principals, with
any permissions, such as a hotkey; other principals, including the owner, may
hold any permissions, and the global occupancy keeps one neuron from supporting
two benefits. Net principal stake must
meet the quote, and the earliest possible unlock must not precede E, so the
neuron stays locked for the whole paid interval `[start, E)`. This is
qualification, not physical SNS custody. A claim reuses an observation for one
minute before querying SNS again.

A qualified application applies immediately with the approval that requested
it; if that device approval expired while the claim waited, the client signs a
fresh one for the same immutable terms. Activation performs one fresh
`get_neuron` after the last external await and before the local decision; the
one-minute cache cannot reuse the earlier observation for Apply. After that read
returns, membership rechecks admission and the validity deadlines of both
authority replies before preparing Apply; an expired check requires fresh
authorization. At most current and contiguous next-term references can occupy a neuron, and both must name the
same beneficiary. Different products cannot reuse that neuron concurrently. One
service-global occupancy table enforces this.

Before Apply, an unused application may cancel. Once Apply is prepared, Unknown
cannot cancel or release on a timer. After successful Apply, including a future
renewal, `committed_until_ms = original E` is irreversible and no Upgrade,
Replace, Buyout, early Close or governance edit shortens it. A terminated claim
keeps its neuron occupied until the lease issued before the ineligible
observation has expired, then releases it; the original commitment end alone
does not hold the neuron. Expiry releases each remaining reference exactly once;
releasing the current term does not remove an already committed next term.

Qualification leases last at most three days (`PANDA_LEASE_MS`) and never pass E. Known ineligibility
stops new rights and terminates the claim immediately; `Unverifiable` stops new
rights without terminating and never extends an old lease (consecutive `Unverifiable`
checks back off exponentially from 1 to 15 minutes). A terminated term
never revives; after the previously issued lease ends the user may apply again with a
restored, qualified neuron. Terminated product contracts no longer reserve their
old billing intervals; their original terms and receipts remain historical
evidence. A neuron read that returns after its SNS configuration verification expired (after one hour) or failed issues no lease
and clears no commitment. `refresh_panda_claim`/`refresh_panda_claim_lease`/`reconcile_panda_claim` preserve
the original claim/decision; any principal still holding an SNS permission on the neuron
(such as the owner after revoking a hotkey) may trigger `refresh_neuron_claim` without learning account details.

Temporary product reservation failures preserve the accepted application for
reconciliation. Reserve, receipt lookup, Apply and release each consume the
product-call budget only when dispatched: `product_calls_per_minute` globally
and 10 per economic actor. Quotes and applications share
`authorizations_per_minute`; activations have a separate budget of the same
size, so quotes cannot crowd out accepted applications. All three budgets are
governed in `PandaServiceConfig` and are 200 until the service is configured.
One in-flight product call sequence is allowed per claim; an
overlapping retry returns `Pending`. Admission pause does not disable recovery.
Only one SNS configuration verification is dispatched at a time; concurrent
callers receive `Pending` and can reuse its cached result on retry.

Full terminal records are retained for 30 days after the later of the terminal
transition and application deadline. The bounded commitment sweep (and on-demand
internal timer) also compacts up to 32 due terminal records and prunes up to 64
expired pre-`Applying` tombstones, retaining the immutable operation digest. Its
return value counts all three, so maintenance repeats it until zero. Post-`Applying`
tombstones are retained permanently; pre-`Applying` tombstones (`Cancelled` or
pre-Apply `Rejected`) expire after 90 days by default (governable between 30 days
and 10 years). While retained, compacted claims return `ResultExpired` and
same-ID/different-terms retries remain conflicts. Open commitments and unknown
Apply decisions are not compacted (stalled `Applying` claims past contract end `E`
may be retired by governance via `admin_retire_applying`). Admission defaults cap
full records at 5,000,000 and total retained operation identities at 100,000,000
(governable up to 50,000,000 / 500,000,000); these bounds are not production
capacity claims. Operations pagination uses reader indexes and includes a cursor
only when more accessible full records remain. Archived claim certificate leaves
are removed.

## Product adapter and bounded rights

A product registration lists its beneficiary authorities, append-only. A
subject names one of them, and checkout and membership ask that subject's own
authority for `authorize_product_billing`. The dMsg account product lists every
user home, so accounts of an added home can buy. An offer's terms hash is the
product registration's `terms_hash`; a terms change takes effect with that
registration, independent of catalog scheduling.

Both cash and PANDA use `ProductBook`, a business-revision CAS and a single
uncommitted interval reservation. It never prunes an unknown Apply. Products
implement `verify_billing_offer`, `authorize_product_billing`,
`reserve_product_billing`, `release_product_billing`, `apply_product_decision`,
`get_product_decision` and the two cash-cancellation methods. Each callback pins
its settlement caller, complete offer, selected source and original receipt.
Current role/subject and business revision checks run after external awaits.
Lease observations advance a separate lease revision, not the business CAS.

`get_checkout_for_product` and `get_panda_claim_for_product` provide restricted
consensus source reads. They do not recursively refresh/apply the decision that
called the adapter. A receipt is immutable and idempotent, including a definite
rejection. No receipt means Unknown, not nondelivery.

TokenList retains its first-settlement Included period, annual tier/renewal
rules and compliance access. Its external subscription history records dMsg
order/claim and delivery references without increasing the native FeeLedger's
withdrawable balances. A future cash cancellation restores the prior calendar
cursor. A bounded current source lease is required for added paid features;
public records, periodic reports and material-change disclosure stay available.
The Worker asks the registry for a replicated role/lease decision before buying
paid drafting; browser/session claims cannot authorize the charge themselves.

The dMsg account product uses the same services. Its base plan and storage
resources are projections of accepted contracts. Cash-only upgrades retire the
old cash resource view at delivery; they cannot exit a PANDA commitment. An
upgrade keeps the original annual term, and upgrade differences and storage
add-ons are priced for the rest of that full term. Expired add-ons do not count
toward the 64 retained add-ons. Unverifiable periods pause paid execution time; a known-ineligible view
terminates the benefit immediately. Monthly
execution allowance integrates the complete nonoverlapping UTC-month timeline,
clips time before account creation and rounds down once. Both Free and paid quota segments
follow the catalogs actually effective during the month, with no retroactive
replacement of earlier segments. A catalog boundary ends the previous resource
lease and a refreshed projection advances its lease revision.

Existing paid contracts retain their price, term and plan snapshot. Effective
resource limits take the per-field maximum of that snapshot and the current
same-tier catalog; execution allowances are compared only with equal execution
weights. Higher allowances start at the catalog's actual activation time without
resetting charged units. Governance may publish a limits-only increase immediately
through `schedule_policy` with `effective_at_ms = 0`: the canister records its
current time and certifies the catalog in that call. All prices, terms, execution
weights and storage products must stay unchanged, no limit may decrease, and no
future catalog may already be scheduled. Other updates require seven days' notice.

Resource leases follow what can still be withdrawn. During the first cash
purchase refund window, leases last at most one hour. Outside that window,
started cash terms are not refundable and unstarted renewals lie beyond the
next boundary, so cash, expired and Free leases last at most 30 days and end
at the next known limit change. PANDA qualification can be lost, so a
PANDA-backed lease expires within three days and at or before the qualification deadline.
Commerce reuses a lease until 10 minutes remain and then issues a new one, and
membership requalifies an eligible claim within the same window, so a consumer
renewing a few minutes before expiry receives a later lease. A membership
answer of `Pending` or `QuotaExceeded` reads no SNS state: the previous lease
stands and no paid-time pause opens. The user home rechecks the execution
allowance at least hourly, independent of the resource lease.

An account that never bought anything has no commerce record and no certified
entitlement leaf: an absence proof with the certified catalog means Free. Its
execution entitlement is computed from the catalogs and the home's account
creation time at lease revision 0; a stored subject starts at revision 1. Only current-month
and live/future resource intervals stay in the subject's working history; the
last service-end time is retained for the expired resource projection. Qualification refresh,
refund or downgrade does not reset held/charged units. Root recovery/derivation
continues to use protected safety budgets, independent of paid execution units.

## Store and promotional sources

Apple, Google Play and Stripe use their own verifiers, transaction facts and recovery rules; see the [Apple](mobile_zh.md) and [Google Play](google_play_zh.md) contracts and the [commerce README](../../src/dmsg_commerce/README.md#stripe-订阅) for Stripe. They are not represented as cash orders or PANDA claims.

Public grant types are in [promo.rs](../../src/dmsg_types/src/promo.rs). Only verifiers admitted by governed `PromoConfig` may call `apply_promo_grant`. A `PromoGrant` fixes its beneficiary, Plus/Pro/Max tier, 30- or 365-day interval and unique `grant_id`. Identical retries return the receipt; different terms conflict. Receipts distinguish `Applied`, `Rejected` and `Revoked`; a code preview cannot grant membership.

Current clients read `get_membership_terms_v3`, with open `source_kind` identifiers and explicit sandbox fields. It is display-only; resource admission still uses certified entitlement leases. Frozen v1/v2 queries return `UnsupportedProtocol` for sources they cannot represent instead of silently omitting contracts. Redemption rules belong to the service; this document covers the public client and canister boundary.

## Operation recovery and deployment

Private paginated `checkout_operations`, `checkout_transfers` and
`panda_operations` reuse existing reader/owner/merchant/recipient/adapter or
governance permissions, including the merchant frozen in the order. Stable
reader indexes yield only accessible records and return a cursor only when more
accessible records remain. `checkout_deposits(order_id, after, take)` returns up
to 128 deposits with an opaque hash cursor. These pages show per-ledger obligations,
Unknown decisions, fee blockage, expired leases and retained commitments. These
observations are not delivery receipts. A client must never offer to clear
Unknown records or end an applied PANDA commitment. The merchant's
`collectable_checkouts(after, take)` pages its applied orders with uncollected
revenue by term end for monitoring. A canister timer processes bounded batches
each minute: once service actually ends it allocates earned revenue to the
frozen merchant, returns unused fee reserves, and dispatches fixed outgoing
legs. `collect_checkout_revenue` has been removed; routine settlement needs no
merchant approval. Unknown replies retry only with their original parameters
within the ledger window; definite fee rejections and expired unknowns retain
the existing recovery methods. `commerce_stats` reports live record counts,
stable size and cycles against `get_commerce_limits`.

Funding/product/outgoing work has a governed global allowance per UTC minute
(initially 400) and a governed share per caller (`calls_per_caller`, initially
40); ledger reads include their bounded archive traversal. Authorization is separately limited (initially 200 global) and 10 per
caller. Qualification refreshes have a governed global limit (initially 200) and
20 per public caller; registered user homes may use the global limit when serving
their accounts. Each actual product call consumes an allowance,
including both receipt lookup and a needed Apply. Local refund allocation,
unchanged terminal reads and blocked concurrent retries do not consume this RPC
budget. At most 128 guarded operations may be in flight.

`sweep_checkout_history` archives up to 32 orders and 32 outgoing legs per call.
An order must have no remaining reserve/refund obligation or unfinished transfer,
and a definite product outcome/released reservation. Retention lasts 30 days
after the later of its last money transition and service/activation endpoint.
Succeeded or superseded transfer legs retain their full arguments for at least
30 days after their last transition. Unknown/Rejected/Pending transfers remain
live. Orders in cold storage discard redundant authorization/decision payloads,
but retain the original input digest, quote, ledger balances, final receipt and
funding reference. Ledger/block deduplication and reader indexes are never removed.
Direct reads and indexed history remain available. A newly verified late deposit
restores the original order to the hot table and its original-source refund route
without reapplying service. Governance sets the admission limits for subjects,
hot orders, total order identities, daily orders and per-minute calls within fixed
upper bounds; the capacity profile measures the costs behind them.

A deployment may run several commerce canisters. Each lists disjoint user homes,
holds its own registrations, assets, catalog and orders, and is the
`commerce_canister` of its homes' `dmsg_user` canisters. The shared membership
maps each user home to its commerce in `PandaServiceConfig.commerce_homes`
(append-only) and bounds SNS reads with `qualifications_per_minute`; the private
cloud verifies catalog and entitlement evidence against the commerce of the
account's home.

Pausing admission preserves original-order reconciliation, original-source
refunds, known transfer recovery, existing qualification refresh and expiry
release. Never reinstall accepted financial/commitment state to resolve an error.
Development schemas initialize fresh; there is no old commercial API migration
layer. Keep original records when coordinating a release of already accepted
operations.

`make test-dmsg` exercises native rules, actual Wasm, codec vectors and the SDK.
The independent [account product](../../examples/dmsg-account-product/README.md)
exercises a second subject type without core changes. External products own
their callback, authority and release acceptance. The [integration guide](../../tests/dmsg_integration/README.md)
describes local checks; real browser probes use disposable profiles;
production wallet origins, neuron control, approved R policies and bounded real
fund transfers require their own deployment evidence.

The separate message-delivery service retains delivery profile 2 and its
`dmsg/quote/v2` / `dmsg/admission-receipt/v2` contracts. It is not a subscription
fallback or a path for early PANDA exit.
