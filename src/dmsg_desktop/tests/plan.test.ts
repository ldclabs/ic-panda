import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  acceptLink,
  canIssueGuestPass,
  canonicalName,
  cashTotal,
  covers,
  DAY,
  daysLeft,
  effectiveOffer,
  sameOffer,
  stripeCheckoutAvailable,
  stripeRenewal,
  stripeRenewalTime,
  stripeSwitchPending,
  isTab,
  methodLabels,
  membershipState,
  mergeNameOperations,
  moving,
  namePrice,
  nameProblem,
  nameState,
  neuronUnlockAt,
  orderActions,
  orderState,
  refundOutcome,
  reusableQuote,
  skuOf,
  tokenOf,
  waitLabels
} from '../src/renderer/views/plan/plan.ts'
import en from '../src/renderer/i18n/messages/en.ts'

const now = 1_800_000_000_000
const cash = (stage: string, extra: Record<string, unknown> = {}) => ({ id: 'a1', stage, starts_at_ms: now - DAY, terms: { method: 'Cash', funding_deadline_ms: now + 60_000 }, ...extra })
const panda = (stage: string) => ({ id: 'b2', stage, starts_at_ms: now, terms: { method: 'Panda', application_deadline_ms: now + 60_000 } })

test('unconfirmed Apple rights are neither Free nor an expired service, even with a previous term end', () => {
  const plan = {
    source: 'Unverifiable', eligibility: 'Unverifiable', plan: 'Free', lease_until_ms: now,
    service_terminated_at_ms: now - 60_000,
    current: { plan: 'Plus', method: 'AppStore', store_environment: 'Sandbox', ends_at_ms: now + DAY }
  }
  assert.deepEqual(membershipState(plan, now), { pending: true, active: false, endedAt: null })
  assert.deepEqual(membershipState({ ...plan, source: 'Active', eligibility: 'Eligible', lease_until_ms: now + 1 }, now), {
    pending: false, active: true, endedAt: null
  })
})

test('only a confirmed expired Free plan displays the end notice', () => {
  const plan = { source: 'Expired', plan: 'Free', service_terminated_at_ms: now - DAY, lease_until_ms: now + DAY }
  assert.deepEqual(membershipState(plan, now), { pending: false, active: false, endedAt: now - DAY })
  assert.equal(membershipState({ ...plan, source: 'Active' }, now).endedAt, null)
  assert.equal(membershipState({ ...plan, service_terminated_at_ms: now + DAY }, now).endedAt, null)
  assert.equal(membershipState({ ...plan, source: 'Free' }, now).endedAt, null)
  assert.deepEqual(membershipState(null, now), { pending: false, active: false, endedAt: null })
})

test('cached rights stop looking current at their lease deadline without reclassifying a suspension', () => {
  const plan = { source: 'Active', eligibility: 'Eligible', lease_until_ms: now }
  assert.equal(membershipState(plan, now - 1).active, true)
  assert.equal(membershipState(plan, now).pending, true)
  assert.equal(membershipState({ ...plan, source: 'Suspended', eligibility: 'Ineligible' }, now).pending, false)
})

test('an order reads as the service reports it, or as its journal stands before that', () => {
  assert.deepEqual(orderState(cash('review'), undefined, now), { label: 'orderReview', tone: 'neutral' })
  assert.deepEqual(orderState(cash('accepted'), { status: 'AwaitingFunding' }), { label: 'orderAwaitingFunding', tone: 'warn' })
  assert.deepEqual(orderState(cash('accepted'), { status: 'Applied' }), { label: 'orderApplied', tone: 'ok' })
  assert.deepEqual(orderState(panda('accepted'), { status: 'Active' }), { label: 'orderApplied', tone: 'ok' })
  assert.equal(orderState(cash('accepted'), { status: 'Closing' }).label, 'sourceClosing')
  assert.equal(orderState(cash('accepted'), { status: 'Cancelled' }).label, 'orderCancelled')
  assert.equal(orderState(cash('strange')).label, 'orderUnknown')
})

test('an unfunded checkout closed by the service does not promise a refund', () => {
  const job = cash('accepted', { terms: { method: 'Cash', funding_deadline_ms: now - DAY } })
  // reconcile_checkout closes an unpaid order after its activation deadline.
  // The same terminal status also survives refund claims; it is not a balance.
  for (const receipt of [false, true]) {
    const order = { status: 'RefundCommitted', receipt, service_reserve: '0' }
    assert.deepEqual(orderState(job, order), { label: 'orderEnded', tone: 'neutral' })
    assert.deepEqual(orderActions(job, order, now), [])
    assert.equal(moving(job, order, now), false)
  }
})

test('only what the service still moves is read again', () => {
  assert.equal(moving(cash('accepted'), { status: 'AwaitingFunding' }, now), true)
  assert.equal(moving(cash('accepted'), { status: 'Applied' }, now), false)
  assert.equal(moving(panda('accepted'), { status: 'Checking' }, now), true)
  assert.equal(moving(cash('authorized'), undefined, now), true)
  assert.equal(moving(cash('authorized'), undefined, now + 120_000), false)
  assert.equal(moving(cash('review'), undefined, now), false)
})

test('each order offers what its state allows', () => {
  assert.deepEqual(orderActions(cash('review'), undefined, now), ['pay', 'discard'])
  // An approval that never reached the service is removed after its deadline only.
  assert.deepEqual(orderActions(cash('authorized'), undefined, now), [])
  assert.deepEqual(orderActions(cash('authorized'), undefined, now + 60_000), ['discard'])
  assert.deepEqual(orderActions(cash('unknown'), undefined, now), ['reconcile'])
  assert.deepEqual(orderActions(cash('accepted'), { status: 'AwaitingFunding' }, now), ['cancel'])
  assert.deepEqual(orderActions(cash('accepted'), { status: 'Applying' }, now), ['reconcile'])
  // A started term is final, unless it is the first purchase within its refund window.
  assert.deepEqual(orderActions(cash('accepted'), { status: 'Applied' }, now), [])
  assert.deepEqual(orderActions(cash('accepted'), { status: 'Applied' }, now, 'a1'), ['refund'])
  assert.deepEqual(orderActions(cash('accepted'), { status: 'Applied' }, now, 'other'), [])
  // A renewal that has not started may be cancelled.
  assert.deepEqual(orderActions(cash('accepted', { starts_at_ms: now + DAY }), { status: 'Applied' }, now), ['cancel'])
  // A cash order is checked by the service; a PANDA application can be asked
  // to qualify again when another SNS check caught it in flight.
  assert.deepEqual(orderActions(cash('accepted'), { status: 'Checking' }, now), ['cancel'])
  assert.deepEqual(orderActions(panda('accepted'), { status: 'Checking', eligibility: 'Unverifiable' }, now), ['reconcile', 'cancel'])
  assert.deepEqual(orderActions(panda('accepted'), { status: 'Checking', eligibility: 'Eligible' }, now), ['advance', 'cancel'])
  assert.deepEqual(orderActions(panda('accepted'), { status: 'Active' }, now), [])
})

test('an order names its plan, its upgrade or its storage pack', () => {
  const catalog = { plans: [{ plan_id: 'Pro' }], storage_products: [{ product_id: 'ab'.repeat(32), storage_bytes: 100 }] }
  assert.deepEqual(skuOf('pro', catalog), { kind: 'plan', plan: 'Pro' })
  assert.deepEqual(skuOf('plus'), { kind: 'plan', plan: 'Plus' })
  assert.deepEqual(skuOf('upgrade-pro', catalog), { kind: 'upgrade', plan: 'Pro' })
  assert.deepEqual(skuOf('ab'.repeat(32), catalog), { kind: 'storage', bytes: 100 })
  assert.deepEqual(skuOf('cd'.repeat(32), catalog), { kind: 'storage', bytes: undefined })
})

test('names follow the registry: 1 to 19 letters, digits and underscores, not first', () => {
  assert.equal(nameProblem(''), null)
  assert.equal(nameProblem('@Panda_1'), null)
  assert.equal(nameProblem('a'.repeat(20)), 'nameTooLong')
  assert.equal(nameProblem('_panda'), 'nameUnderscore')
  assert.equal(nameProblem('pan-da'), 'nameCharacters')
  assert.equal(nameProblem('熊猫'), 'nameCharacters')
  assert.equal(canonicalName(' @Panda '), 'panda')
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7, 19].map(namePrice), [1_000_000, 200_000, 50_000, 50_000, 20_000, 20_000, 100, 100])
})

test('a payer covers a registration only with a known balance', () => {
  const payer = { balances: [{ ledger: 'panda', balance: '10000000000' }, { ledger: 'icp', error: 'UNAVAILABLE' }] }
  assert.equal(covers(payer, 'panda', '10000000000'), true)
  assert.equal(covers(payer, 'panda', '10000000001'), false)
  assert.equal(covers(payer, 'icp', '1'), null)
  assert.equal(covers(null, 'panda', '1'), null)
})

test('a cash checkout needs its amount, fee reserve and network fee', () => {
  assert.equal(cashTotal({ amount: '1000', fee_reserve: '200', network_fee: '3' }), 1203n)
})

test('a transfer waits for the target, then for its owner while the acceptance lasts', () => {
  const token = 'abcdefghijklmnop'
  assert.equal(nameState({ phase: 'prepared', token }, now), 'offered')
  assert.equal(nameState({ phase: 'prepared', token, accepted_until_ms: now + 1 }, now), 'committable')
  assert.equal(nameState({ phase: 'prepared', token, accepted_until_ms: now }, now), 'offered')
  assert.equal(nameState({ phase: 'accepted', until_ms: now + 1 }, now), 'waiting')
  assert.equal(nameState({ phase: 'accepted', until_ms: now }, now), 'expired')
  assert.equal(nameState({ phase: 'accepted', expired: true }, now), 'expired')
  assert.equal(nameState({ phase: 'prepared' }, now), 'prepared')
  assert.equal(nameState({ phase: 'done' }, now), 'done')
  assert.equal(tokenOf(` ${acceptLink(token)} `), token)
  assert.equal(tokenOf(token), token)
})

test('a transfer refreshes names once whether the journal or the remote read sees completion first', () => {
  const waiting = { id: 'gift', phase: 'accepted' }
  const done = { ...waiting, phase: 'done' }
  assert.equal(mergeNameOperations(null, [done], 'local').completed, false)
  for (const source of ['local', 'remote'] as const) {
    const first = mergeNameOperations([waiting], [done], source)
    assert.deepEqual(first, { operations: [done], completed: true })
    const late = mergeNameOperations(first.operations, [waiting], 'remote')
    assert.deepEqual(late, { operations: [done], completed: false })
    assert.equal(mergeNameOperations(late.operations, [done], 'remote').completed, false)
  }
})

test('the name journal controls membership while remote reads update acceptance windows', () => {
  const offer = { id: 'offer', phase: 'prepared' }
  const accepted = { ...offer, accepted_until_ms: now + 1 }
  const added = { id: 'added', phase: 'accepted' }
  const removed = { id: 'removed', phase: 'prepared' }
  const local = mergeNameOperations([accepted, removed], [added, offer], 'local')
  assert.deepEqual(local.operations, [added, accepted])
  const remote = mergeNameOperations(local.operations, [offer, removed], 'remote')
  assert.deepEqual(remote.operations, [added, offer])
})

test('time left rounds up to whole days; the page parts are known', () => {
  assert.equal(daysLeft(now + DAY, now), 1)
  assert.equal(daysLeft(now + DAY + 1, now), 2)
  assert.equal(daysLeft(now - 1, now), 0)
  assert.equal(isTab('payments'), true)
  assert.equal(isTab('wallet'), false)
})

test('a fixed dissolve delay moves with the quote time; a dissolving deadline does not', () => {
  const listed = Date.parse('2026-10-21T08:00:00Z')
  const quoted = listed + 2000
  const end = Date.parse('2027-10-21T08:00:02Z')
  const neuron = { dissolve_delay_seconds: 365 * 86400, unlock_at_ms: listed + 365 * DAY }
  assert.ok(neuron.unlock_at_ms < end)
  assert.equal(neuronUnlockAt(neuron, quoted), end)
  assert.ok(neuronUnlockAt({ ...neuron, dissolve_delay_seconds: null }, quoted) < end)
  assert.ok(neuronUnlockAt({ ...neuron, dissolve_delay_seconds: 364 * 86400 }, quoted) < end)
})

test('refund notices distinguish successful, refused and unknown transfers', () => {
  assert.equal(refundOutcome([{ status: 'Succeeded' }]).label, 'refundSent')
  assert.equal(refundOutcome([{ status: 'Rejected' }]).error, 'Rejected')
  assert.equal(refundOutcome([{ error: 'FEE_BLOCKED' }]).error, 'FEE_BLOCKED')
  for (const refunds of [[], [{ status: 'Unknown' }], [{ status: 'EXECUTION_UNKNOWN' }], [{ status: 'Succeeded' }, { status: 'Unknown' }]])
    assert.equal(refundOutcome(refunds).label, 'refundPending')
})


test('quote reuse respects both acceptance and funding deadlines and approval state', () => {
  const quote = { ...cash('review'), accept_by_ms: now + 30_000 }
  assert.equal(reusableQuote(quote, now), true)
  assert.equal(reusableQuote(quote, now + 30_000), false)
  assert.equal(reusableQuote({ ...quote, accept_by_ms: now + 90_000 }, now + 60_000), false)
  assert.equal(reusableQuote({ ...quote, stage: 'accepted' }, now), false)
  assert.equal(reusableQuote(cash('review'), now), false)
})

test('an App Store term is named and waits for Apple without a date', () => {
  assert.equal(en.messages[methodLabels.AppStore], 'App Store')
  assert.equal(en.messages[methodLabels.Stripe], 'Card (Stripe)')
  assert.equal(en.messages[methodLabels.GooglePlay], 'Google Play')
  assert.ok(en.messages[waitLabels.APP_STORE_MANAGED])
  assert.ok(en.messages[waitLabels.STRIPE_MANAGED])
  assert.ok(en.messages[waitLabels.GOOGLE_PLAY_MANAGED])
  assert.doesNotMatch(en.messages[waitLabels.APP_STORE_MANAGED], /\{time\}/)
  assert.doesNotMatch(en.messages[waitLabels.STRIPE_MANAGED], /\{time\}/)
})

test('effectiveOffer prioritizes Stripe when enabled and degrades cleanly when disabled or scheduled', () => {
  const free = { plan: 'Pro', action: 'subscribe', methods: ['Stripe', 'Cash', 'Panda'], stripe_mode: 'immediate' }
  assert.deepEqual(effectiveOffer(free, true, false).methods, ['Stripe', 'Cash', 'Panda'])
  assert.deepEqual(effectiveOffer(free, false, false).methods, ['Cash', 'Panda'])
  const disabled = effectiveOffer(free, true, false, ['Plus'])
  assert.deepEqual(disabled.methods, ['Cash', 'Panda'])
  assert.equal(sameOffer(free, disabled), false)
  assert.equal(sameOffer(free, { ...free, stripe_mode: 'scheduled' }), false)
  assert.equal(sameOffer(free, { ...free }), true)
  assert.equal(effectiveOffer(free, true, true).reason, 'STRIPE_SCHEDULED')
  // A canceled switch still trials until the term ends; Cash and PANDA renewals stay open.
  assert.equal(stripeSwitchPending({ status: 'trialing', cancel_at_period_end: false }), true)
  assert.equal(stripeSwitchPending({ status: 'trialing', cancel_at_period_end: true }), false)
  assert.equal(stripeSwitchPending({ status: 'active', cancel_at_period_end: false }), false)
  assert.equal(stripeSwitchPending(null), false)
  const renew = { plan: 'Plus', action: 'renew', methods: ['Stripe', 'Cash', 'Panda'], stripe_mode: 'scheduled' }
  assert.deepEqual(effectiveOffer(renew, false, false), { ...renew, methods: ['Cash', 'Panda'] })

  const stripeOnly = {
    plan: 'Pro',
    action: 'upgrade',
    methods: ['Stripe'],
    stripe_mode: 'immediate',
    fallback_reason: 'UPGRADE_CASH_ONLY',
    fallback_at_ms: now + DAY
  }
  assert.equal(effectiveOffer(stripeOnly, true, false).action, 'upgrade')
  assert.deepEqual(effectiveOffer(stripeOnly, false, false), {
    plan: 'Pro',
    action: 'unavailable',
    reason: 'UPGRADE_CASH_ONLY',
    available_at_ms: now + DAY
  })

  const liveStripe = {
    source: 'Active',
    eligibility: 'Eligible',
    lease_until_ms: now + DAY,
    current: { method: 'Stripe', terminated_at_ms: null, store_environment: 'Live' }
  }
  assert.equal(canIssueGuestPass(liveStripe, now), true)
  assert.equal(canIssueGuestPass({ ...liveStripe, current: { ...liveStripe.current, store_environment: 'Test' } }, now), false)
})

test('guest passes require an active, eligible, non-sandbox formal contract', () => {
  const base = {
    source: 'Active',
    eligibility: 'Eligible',
    lease_until_ms: now + DAY,
    current: { method: 'Cash', terminated_at_ms: null, store_environment: null }
  }
  assert.equal(canIssueGuestPass(base, now), true)
  assert.equal(canIssueGuestPass({ ...base, current: { ...base.current, method: 'Promo' } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, current: { ...base.current, method: 'Compensation' } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, current: { ...base.current, method: 'AppStore', store_environment: 'Sandbox' } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, current: { ...base.current, method: 'GooglePlay', store_environment: 'Test' } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, source: 'Suspended', eligibility: 'Ineligible', current: { ...base.current, method: 'Panda' } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, current: { ...base.current, terminated_at_ms: now + 1000 } }, now), false)
  assert.equal(canIssueGuestPass({ ...base, lease_until_ms: now }, now), false)
})

test('Stripe billing history never presents canceled or suspended payments as renewals', () => {
  for (const status of ['canceled', 'revoked', 'past_due', 'unpaid', 'paused', 'incomplete']) {
    assert.equal(stripeRenewal({status, cancel_at_period_end: false}), null)
  }
  assert.equal(stripeRenewal({status: 'active', cancel_at_period_end: false}), 'stripeRenewsAt')
  assert.equal(stripeRenewal({status: 'trialing', cancel_at_period_end: true}), 'stripeCancelsAt')
  assert.equal(stripeRenewalTime({status: 'trialing', trial_end_ms: 1000, expires_at_ms: 2000}), 1000)
  assert.equal(stripeRenewalTime({status: 'trialing', trial_end_ms: null, expires_at_ms: 2000}), 2000)
  assert.equal(stripeRenewalTime({status: 'active', trial_end_ms: 1000, expires_at_ms: 2000}), 2000)
  assert.equal(stripeCheckoutAvailable({enabled: true, annual_plans: ['Plus']}), true)
  assert.equal(stripeCheckoutAvailable({enabled: true, annual_plans: []}), false)
  assert.equal(stripeCheckoutAvailable({enabled: true}), true)
  assert.equal(stripeCheckoutAvailable({enabled: false, annual_plans: ['Plus']}), false)
})
