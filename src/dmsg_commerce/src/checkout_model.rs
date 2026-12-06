//! Ledger-isolated merchant book. All methods mutate candidates; storage commits occur in the API.
use candid::Principal;
use dmsg_protocol::{commerce_v2::*, integration::*, *};
use dmsg_types::{integration::*, integration_billing::*, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Bounded tolerance for independent ICP subnet clocks (e.g. fiduciary ckUSDC/ckUSDT vs app subnet).
pub const CLOCK_SKEW_MS: u64 = 30_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Balance {
    pub incoming: u128,
    pub refundable: u128,
    pub service: u128,
    pub fees: u128,
    pub outgoing: u128,
}

impl Balance {
    pub fn conserved(&self) -> bool {
        self.refundable
            .checked_add(self.service)
            .and_then(|v| v.checked_add(self.fees))
            .and_then(|v| v.checked_add(self.outgoing))
            == Some(self.incoming)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub id: Hash,
    pub quote: CheckoutQuote,
    pub authorization: Option<ProductAuthorizationRequest>,
    pub input_hash: Hash,
    pub status: CheckoutStatus,
    pub balances: BTreeMap<Principal, Balance>,
    pub funding: Option<CashBlock>,
    pub decision: Option<ProductDecision>,
    pub receipt: Option<ProductReceipt>,
    pub cancellation: Option<CashCancellationReceipt>,
    pub cancellation_pending: bool,
    pub reservation_released: bool,
    pub next_transfer: u64,
    pub earned_allocated: u128,
    pub pending_transfers: u32,
    pub updated_at_ms: u64,
}

impl Order {
    pub fn new(home: Principal, input: OpenCheckout) -> Self {
        Self {
            id: checkout_id(home, &input.quote.offer),
            updated_at_ms: input.quote.quoted_at_ms,
            input_hash: digest("dmsg/checkout/input/v2", &input),
            quote: input.quote,
            authorization: Some(input.authorization),
            status: CheckoutStatus::Reserving,
            balances: BTreeMap::new(),
            funding: None,
            decision: None,
            receipt: None,
            cancellation: None,
            cancellation_pending: false,
            reservation_released: false,
            next_transfer: 0,
            earned_allocated: 0,
            pending_transfers: 0,
        }
    }

    pub fn matches_input(&self, input: &OpenCheckout) -> bool {
        self.input_hash == digest("dmsg/checkout/input/v2", input)
    }

    /// Whether any ledger still holds claimable funds or an unsettled workflow
    /// requiring the order to live in the hot `ORDERS` table. Dust `refundable <= fee`
    /// remains preserved on the record so a later deposit from the same sender can
    /// still consolidate and refund it, without letting 1-atomic-unit transfers pin
    /// archived orders back into the hot table forever.
    pub fn has_claimable_obligation(&self, fee_of: impl Fn(&Principal) -> Option<u128>) -> bool {
        self.pending_transfers != 0
            || self.cancellation_pending
            || self.balances.iter().any(|(ledger, b)| {
                b.service != 0
                    || b.fees != 0
                    || (b.refundable != 0 && fee_of(ledger).is_none_or(|fee| b.refundable > fee))
            })
    }

    /// Archive only settled money (or unclaimable dust `<= fee`) and a definite
    /// product outcome (or an abandoned `AwaitingFunding` order well past its
    /// activation deadline). Late claimable deposits restore the record; the
    /// original input hash permanently prevents replay.
    pub fn archive_after_for(&self, fee_of: impl Fn(&Principal) -> Option<u128>) -> Option<u64> {
        if self.has_claimable_obligation(fee_of) {
            return None;
        }
        let end = match self.status {
            CheckoutStatus::Applied => self.service_end(),
            CheckoutStatus::RefundCommitted | CheckoutStatus::Rejected
                if self.receipt.is_some() || self.reservation_released =>
            {
                self.quote.cash.activation_deadline_ms
            }
            CheckoutStatus::AwaitingFunding => self.quote.cash.activation_deadline_ms,
            _ => return None,
        };
        Some(self.updated_at_ms.max(end).saturating_add(30 * DAY))
    }

    #[cfg(test)]
    pub fn archive_after(&self) -> Option<u64> {
        self.archive_after_for(|_| None)
    }

    pub fn progress(&self) -> CheckoutProgress {
        CheckoutProgress {
            order_id: self.id,
            status: self.status.clone(),
            decision_id: self
                .decision
                .as_ref()
                .map(|d| d.decision_id)
                .or_else(|| self.receipt.as_ref().map(|r| r.decision_id)),
        }
    }

    pub fn view(&self) -> CheckoutView {
        let balance = self
            .balances
            .get(&self.quote.cash.ledger)
            .cloned()
            .unwrap_or_default();
        CheckoutView {
            progress: self.progress(),
            quote: self.quote.clone(),
            receipt: self.receipt.clone(),
            cancellation: self.cancellation.clone(),
            outgoing_atomic: balance.outgoing,
            service_reserve_atomic: balance.service,
            fee_reserve_atomic: balance.fees,
        }
    }

    pub fn conserved(&self) -> bool {
        self.balances.values().all(Balance::conserved)
    }

    /// Record actual money first. A valid one-shot payment freezes the decision before any await.
    pub fn deposit(
        &mut self,
        ledger: Principal,
        tx: &dmsg_runtime::ledger::VerifiedTransfer,
        at: u64,
    ) -> Result<CheckoutDeposit> {
        let quote = &self.quote;
        ensure(
            tx.to == quote.cash.deposit && tx.committed_at <= at.saturating_add(CLOCK_SKEW_MS),
            Error::IntegrityFailed,
        )?;
        let mut balance = self.balances.get(&ledger).cloned().unwrap_or_default();
        balance.incoming = balance
            .incoming
            .checked_add(tx.amount)
            .ok_or(Error::QuotaExceeded)?;
        let mut deposit = CheckoutDeposit {
            order_id: self.id,
            block: CashBlock {
                ledger,
                block_index: u128::from(tx.block),
            },
            from: tx.from,
            amount_atomic: tx.amount,
            refundable_atomic: tx.amount,
        };
        let total = quote
            .cash
            .amount_atomic
            .checked_add(quote.cash.fee_reserve_atomic)
            .ok_or(Error::QuotaExceeded)?;
        let apply = self.status == CheckoutStatus::AwaitingFunding
            && ledger == quote.cash.ledger
            && tx.from == quote.cash.payer
            && tx.amount >= total
            && tx.committed_at.saturating_add(CLOCK_SKEW_MS) >= quote.quoted_at_ms
            && tx.committed_at < quote.cash.funding_deadline_ms
            && at < quote.cash.activation_deadline_ms;
        if apply {
            balance.service = quote.cash.amount_atomic;
            balance.fees = quote.cash.fee_reserve_atomic;
            deposit.refundable_atomic -= total;
        }
        balance.refundable = balance
            .refundable
            .checked_add(deposit.refundable_atomic)
            .ok_or(Error::QuotaExceeded)?;
        ensure(balance.conserved(), Error::IntegrityFailed)?;
        if apply {
            self.funding = Some(deposit.block.clone());
            self.decision = Some(ProductDecision {
                version: 2,
                offer: quote.offer.clone(),
                decision_id: digest("dmsg/checkout/apply/v2", &self.id),
                source: SettlementSource::Cash {
                    order_id: self.id,
                    ledger,
                    block_index: u128::from(tx.block),
                    amount_atomic: quote.cash.amount_atomic,
                },
                decided_at_ms: at,
                apply_by_ms: quote.cash.activation_deadline_ms,
            });
            self.status = CheckoutStatus::Applying;
        } else if self.status == CheckoutStatus::AwaitingFunding
            && at >= quote.cash.activation_deadline_ms
        {
            self.status = CheckoutStatus::RefundCommitted;
        }
        self.balances.insert(ledger, balance);
        Ok(deposit)
    }

    pub fn accept(&mut self, receipt: ProductReceipt) -> Result<()> {
        if let Some(old) = &self.receipt {
            return ensure(*old == receipt, Error::IdempotencyConflict);
        }
        let decision = self.decision.as_ref().ok_or(Error::IntegrityFailed)?;
        match_product_receipt(&receipt, decision)?;
        ensure(
            self.status == CheckoutStatus::Applying,
            Error::VersionConflict,
        )?;
        self.status = if matches!(receipt.outcome, ProductOutcome::Applied { .. }) {
            CheckoutStatus::Applied
        } else {
            CheckoutStatus::RefundCommitted
        };
        self.receipt = Some(receipt);
        Ok(())
    }

    /// Returns the amount added back to the original funding deposit's refundable obligation.
    pub fn refund_price(&mut self) -> Result<u128> {
        ensure(
            self.status == CheckoutStatus::RefundCommitted,
            Error::VersionConflict,
        )?;
        let Some(balance) = self.balances.get_mut(&self.quote.cash.ledger) else {
            return Ok(0);
        };
        let total = balance
            .service
            .checked_add(balance.fees)
            .ok_or(Error::QuotaExceeded)?;
        let refundable = balance
            .refundable
            .checked_add(total)
            .ok_or(Error::QuotaExceeded)?;
        balance.service = 0;
        balance.fees = 0;
        balance.refundable = refundable;
        Ok(total)
    }

    /// A payer may ask to cancel a delivered term before it starts, or within
    /// the refund window after it starts; the product decides whether it
    /// allows an early refund. An existing adapter answer is final, so a
    /// repeated request never re-arms the pending marker.
    pub fn begin_cancellation(&mut self, at: u64) -> Result<bool> {
        if self.cancellation.is_some() {
            return Ok(false);
        }
        let start = self
            .receipt
            .as_ref()
            .map_or(0, |r| r.applied_at_ms)
            .max(self.quote.offer.starts_at_ms);
        ensure(
            at < start.saturating_add(CASH_REFUND_WINDOW_MS),
            Error::Forbidden,
        )?;
        self.cancellation_pending = true;
        Ok(true)
    }

    /// When the term's rights stop: its end, or the cancellation that ended it.
    pub fn service_end(&self) -> u64 {
        match &self.cancellation {
            Some(c) if c.cancelled => c.cancelled_at_ms.min(self.quote.offer.expires_at_ms),
            _ => self.quote.offer.expires_at_ms,
        }
    }

    /// What the merchant earns in all: the price, or after an early refund
    /// the part earned before the term stopped.
    pub fn service_total(&self) -> Result<u128> {
        match &self.cancellation {
            Some(c) if c.cancelled => self.earned_by(c.cancelled_at_ms),
            _ => Ok(self.quote.cash.amount_atomic),
        }
    }

    fn earned_by(&self, at: u64) -> Result<u128> {
        let receipt = self.receipt.as_ref().ok_or(Error::IntegrityFailed)?;
        earned_atomic(
            self.quote.cash.amount_atomic,
            &self.quote.offer,
            receipt.applied_at_ms,
            at.min(self.service_end()),
        )
    }

    /// Return the unearned part of a term refunded early, `refund`, to the
    /// funding deposit's refundable balance; the earned part stays to collect.
    pub fn refund_unearned(&mut self, refund: u128) -> Result<()> {
        let balance = self
            .balances
            .get_mut(&self.quote.cash.ledger)
            .ok_or(Error::IntegrityFailed)?;
        balance.service = balance
            .service
            .checked_sub(refund)
            .ok_or(Error::IntegrityFailed)?;
        balance.refundable = balance
            .refundable
            .checked_add(refund)
            .ok_or(Error::QuotaExceeded)?;
        Ok(())
    }

    /// Allocate the next sequential outgoing-leg identity.
    pub fn next_transfer_id(&mut self) -> Result<Hash> {
        let id = digest("dmsg/checkout/transfer/v2", &(self.id, self.next_transfer));
        self.next_transfer = self
            .next_transfer
            .checked_add(1)
            .ok_or(Error::QuotaExceeded)?;
        Ok(id)
    }

    pub fn earned(&self, at: u64) -> Result<u128> {
        ensure(
            self.status == CheckoutStatus::Applied && !self.cancellation_pending,
            Error::Pending,
        )?;
        self.earned_by(at)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub view: CashTransfer,
    pub updated_at_ms: u64,
}

/// Freeze one outgoing obligation. Revisions replace an unexecuted leg, never allocate twice.
pub fn transfer(
    order: &mut Order,
    ledger: Principal,
    to: icrc_ledger_types::icrc1::account::Account,
    debit: u128,
    fee: u128,
    max_fee: u128,
    at: u64,
) -> Result<Transfer> {
    transfer_with_id(order, None, ledger, to, debit, fee, max_fee, at)
}

/// Freeze one outgoing obligation using an explicit deterministic ID (e.g. refund operation ID)
/// without consuming a sequential `next_transfer` slot.
#[allow(clippy::too_many_arguments)]
pub fn transfer_with_id(
    order: &mut Order,
    explicit_id: Option<Hash>,
    ledger: Principal,
    to: icrc_ledger_types::icrc1::account::Account,
    debit: u128,
    fee: u128,
    max_fee: u128,
    at: u64,
) -> Result<Transfer> {
    ensure(fee > 0 && fee <= max_fee && debit > fee, Error::FeeBlocked)?;
    let pending = order
        .pending_transfers
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    let source_subaccount = Hash::new(
        order
            .quote
            .cash
            .deposit
            .subaccount
            .ok_or(Error::IntegrityFailed)?,
    );
    let balance = order.balances.get(&ledger).ok_or(Error::NotFound)?;
    let outgoing = balance
        .outgoing
        .checked_add(debit)
        .ok_or(Error::QuotaExceeded)?;
    let created_at_time_ns = millis_to_nanos(at)?;
    let id = match explicit_id {
        Some(id) => id,
        None => order.next_transfer_id()?,
    };
    order.balances.get_mut(&ledger).expect("checked").outgoing = outgoing;
    order.pending_transfers = pending;
    Ok(Transfer {
        view: CashTransfer {
            transfer_id: id,
            order_id: order.id,
            ledger,
            source_subaccount,
            to,
            amount_atomic: debit - fee,
            fee_atomic: fee,
            max_fee_atomic: max_fee,
            memo: id,
            created_at_time_ns,
            status: CashTransferStatus::Pending,
            block_index: None,
            expected_fee_atomic: None,
            error_code: None,
            replaces: None,
            replaced_by: None,
        },
        updated_at_ms: at,
    })
}

/// Classify one ledger reply; a clean rejection cannot resolve an earlier
/// unknown attempt. A live call guard prevents concurrent callbacks for this leg.
pub fn transfer_result(
    t: &mut Transfer,
    was_unknown: bool,
    response: std::result::Result<
        std::result::Result<candid::Nat, icrc_ledger_types::icrc1::transfer::TransferError>,
        dmsg_runtime::CallFailure,
    >,
) -> Result<Option<u128>> {
    use dmsg_runtime::{
        CallFailure,
        ledger::{block_index, token_amount},
    };
    use icrc_ledger_types::icrc1::transfer::TransferError;
    let (code, expected_fee, transport) = match response {
        Ok(Ok(block))
        | Ok(Err(TransferError::Duplicate {
            duplicate_of: block,
        })) => match block_index(block) {
            Ok(block) => return Ok(Some(u128::from(block))),
            Err(_) => ("InvalidResponse", None, Some(CallFailure::Unknown)),
        },
        Ok(Err(error)) => match error {
            TransferError::BadFee { expected_fee } => (
                "BadFee",
                token_amount(expected_fee).ok().filter(|f| *f > 0),
                None,
            ),
            TransferError::TooOld => ("TooOld", None, None),
            TransferError::TemporarilyUnavailable => ("TemporarilyUnavailable", None, None),
            TransferError::InsufficientFunds { .. } => ("InsufficientFunds", None, None),
            _ => ("LedgerRejected", None, None),
        },
        Err(failure) => (
            if failure.preserves_unknown(was_unknown) {
                "ExecutionUnknown"
            } else {
                "NotExecuted"
            },
            None,
            Some(failure),
        ),
    };
    let unknown = was_unknown || transport == Some(CallFailure::Unknown);
    t.view.status = if unknown {
        CashTransferStatus::Unknown
    } else {
        CashTransferStatus::Rejected
    };
    t.view.expected_fee_atomic = if unknown { None } else { expected_fee };
    t.view.error_code = Some(code.into());
    match transport {
        Some(failure) => Err(if unknown {
            Error::ExecutionUnknown
        } else {
            failure.into()
        }),
        None => Ok(None),
    }
}

#[cfg(test)]
pub(crate) use dmsg_test_support as fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use fixture::base::*;
    fn tx(
        order: &Order,
        from: u8,
        amount: u128,
        at: u64,
    ) -> dmsg_runtime::ledger::VerifiedTransfer {
        dmsg_runtime::ledger::VerifiedTransfer {
            block: 7,
            from: principal(from).into(),
            to: order.quote.cash.deposit,
            amount,
            fee: Some(10),
            committed_at: at,
            memo: None,
            created_at_time: Some(at * 1_000_000),
            spender: None,
        }
    }

    fn order() -> Order {
        let mut o = Order::new(principal(8), fixture::open());
        o.status = CheckoutStatus::AwaitingFunding;
        o
    }

    #[test]
    fn wrong_ledger_source_partial_and_excess_remain_isolated_refund_obligations() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        for (ledger, from, amount) in [(7, 9, total), (6, 55, total), (6, 9, 100)] {
            let d = o
                .deposit(principal(ledger), &tx(&o, from, amount, NOW), NOW)
                .unwrap();
            assert_eq!(d.refundable_atomic, amount);
            assert_eq!(d.from, principal(from).into());
            assert_eq!(o.status, CheckoutStatus::AwaitingFunding);
            assert!(o.conserved());
        }
        let d = o
            .deposit(principal(6), &tx(&o, 9, total + 20, NOW), NOW)
            .unwrap();
        assert_eq!(d.refundable_atomic, 20);
        assert_eq!(o.status, CheckoutStatus::Applying);
        assert!(o.conserved());
        assert_eq!(o.balances[&principal(7)].service, 0);
        let d = o
            .deposit(principal(6), &tx(&o, 9, total, NOW), NOW)
            .unwrap();
        assert_eq!(d.refundable_atomic, total);
        assert!(o.conserved());
    }

    #[test]
    fn late_funding_and_definite_nondelivery_refund_without_allocating_revenue() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        let d = o
            .deposit(principal(6), &tx(&o, 9, total, NOW + DAY), NOW + DAY)
            .unwrap();
        assert_eq!(d.refundable_atomic, total);
        assert_eq!(o.status, CheckoutStatus::RefundCommitted);
        assert!(o.earned(NOW + 2 * DAY).is_err());
        let mut o = order();
        o.deposit(principal(6), &tx(&o, 9, total, NOW), NOW)
            .unwrap();
        let d = o.decision.clone().unwrap();
        let r = dmsg_protocol::product_book::rejected(&d, ProductRejection::Unauthorized, NOW);
        o.accept(r).unwrap();
        assert_eq!(o.refund_price().unwrap(), total);
        assert_eq!(o.refund_price().unwrap(), 0);
        assert!(o.conserved());
    }

    #[test]
    fn applied_receipt_is_idempotent_and_revenue_starts_only_at_delivery_and_term_start() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        o.deposit(principal(6), &tx(&o, 9, total, NOW), NOW)
            .unwrap();
        let d = o.decision.as_ref().unwrap();
        let r = ProductReceipt {
            version: 2,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 10,
                contract_id: Hash::new([88; 32]),
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: NOW,
        };
        o.accept(r.clone()).unwrap();
        o.accept(r).unwrap();
        assert_eq!(o.earned(NOW).unwrap(), 0);
        assert_eq!(
            o.earned(o.quote.offer.expires_at_ms).unwrap(),
            o.quote.cash.amount_atomic
        );
        assert!(o.refund_price().is_err());
    }

    #[test]
    fn a_final_non_cancellation_never_blocks_revenue_again() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        o.deposit(principal(6), &tx(&o, 9, total, NOW), NOW)
            .unwrap();
        let d = o.decision.clone().unwrap();
        let contract_id = Hash::new([88; 32]);
        o.accept(ProductReceipt {
            version: 2,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(&d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 10,
                contract_id,
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: NOW,
        })
        .unwrap();
        let start = o.quote.offer.starts_at_ms;
        assert_eq!(
            o.begin_cancellation(start + CASH_REFUND_WINDOW_MS),
            Err(Error::Forbidden)
        );
        assert!(o.begin_cancellation(start - 1).unwrap());
        assert_eq!(o.earned(start), Err(Error::Pending));
        o.cancellation_pending = false;
        o.cancellation = Some(CashCancellationReceipt {
            order_id: o.id,
            contract_id,
            decision_hash: product_decision_hash(&d),
            cancelled_at_ms: start - 1,
            cancelled: false,
            business_revision: 10,
        });
        assert!(!o.begin_cancellation(start - 1).unwrap());
        assert!(!o.cancellation_pending);
        assert_eq!(o.earned(start).unwrap(), 0);
    }

    #[test]
    fn an_early_refund_keeps_only_what_the_term_earned() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        o.deposit(principal(6), &tx(&o, 9, total, NOW), NOW)
            .unwrap();
        let d = o.decision.clone().unwrap();
        let contract_id = Hash::new([88; 32]);
        let start = o.quote.offer.starts_at_ms;
        o.accept(ProductReceipt {
            version: 2,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(&d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 10,
                contract_id,
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: start,
        })
        .unwrap();
        let stop = start + 3 * DAY;
        assert!(o.begin_cancellation(stop - DAY).unwrap());
        o.cancellation_pending = false;
        o.cancellation = Some(CashCancellationReceipt {
            order_id: o.id,
            contract_id,
            decision_hash: product_decision_hash(&d),
            cancelled_at_ms: stop,
            cancelled: true,
            business_revision: 11,
        });
        let kept = o.service_total().unwrap();
        assert_eq!(
            kept,
            earned_atomic(o.quote.cash.amount_atomic, &o.quote.offer, start, stop).unwrap()
        );
        assert!(kept > 0 && kept < o.quote.cash.amount_atomic);
        o.refund_unearned(o.quote.cash.amount_atomic - kept)
            .unwrap();
        assert!(o.conserved());
        let balance = &o.balances[&principal(6)];
        assert_eq!(balance.service, kept);
        assert_eq!(balance.refundable, o.quote.cash.amount_atomic - kept);
        // Revenue stops at the refund and the order archives after it.
        assert_eq!(o.earned(o.quote.offer.expires_at_ms).unwrap(), kept);
        assert_eq!(o.service_end(), stop);
        assert!(o.refund_unearned(kept + 1).is_err());
    }

    #[test]
    fn sequential_transfer_ids_never_repeat() {
        let mut o = order();
        let a = o.next_transfer_id().unwrap();
        let b = o.next_transfer_id().unwrap();
        assert_ne!(a, b);
        assert_eq!(o.next_transfer, 2);
    }

    #[test]
    fn ambiguous_ledger_replies_keep_the_original_transfer_unreplaceable() {
        use dmsg_runtime::CallFailure;
        use icrc_ledger_types::icrc1::transfer::TransferError;
        let mut o = order();
        o.balances.insert(principal(6), Balance::default());
        let mut t = transfer(&mut o, principal(6), principal(9).into(), 1000, 10, 20, NOW).unwrap();
        assert_eq!(
            transfer_result(&mut t, false, Err(CallFailure::NotExecuted)),
            Err(Error::Unavailable(
                "cross-canister call not executed".into()
            ))
        );
        assert_eq!(t.view.status, CashTransferStatus::Rejected);
        assert_eq!(
            transfer_result(
                &mut t,
                true,
                Ok(Err(TransferError::BadFee {
                    expected_fee: 15u64.into()
                }))
            ),
            Ok(None)
        );
        assert_eq!(t.view.status, CashTransferStatus::Unknown);
        assert_eq!(t.view.expected_fee_atomic, None);
        assert_eq!(
            transfer_result(&mut t, true, Err(CallFailure::NotExecuted)),
            Err(Error::ExecutionUnknown)
        );
        assert_eq!(t.view.status, CashTransferStatus::Unknown);
        assert_eq!(
            transfer_result(&mut t, false, Ok(Ok(candid::Nat::from(u128::MAX)))),
            Err(Error::ExecutionUnknown)
        );
        assert_eq!(t.view.status, CashTransferStatus::Unknown);
        assert_eq!(
            transfer_result(
                &mut t,
                true,
                Ok(Err(TransferError::Duplicate {
                    duplicate_of: 7u64.into()
                }))
            ),
            Ok(Some(7))
        );
    }

    #[test]
    fn cross_subnet_clock_skew_within_tolerance_accepts_funding() {
        let mut o = order();
        let total = o.quote.cash.amount_atomic + o.quote.cash.fee_reserve_atomic;
        // Ledger slightly behind commerce quote time (within CLOCK_SKEW_MS).
        let d = o
            .deposit(principal(6), &tx(&o, 9, total, NOW - 5_000), NOW)
            .unwrap();
        assert_eq!(d.refundable_atomic, 0);
        assert_eq!(o.status, CheckoutStatus::Applying);
        // Ledger slightly ahead of commerce current time (within CLOCK_SKEW_MS).
        let mut ahead = order();
        let d2 = ahead
            .deposit(principal(6), &tx(&ahead, 9, total, NOW + 5_000), NOW)
            .unwrap();
        assert_eq!(d2.refundable_atomic, 0);
        assert_eq!(ahead.status, CheckoutStatus::Applying);
        // Beyond tolerance is still rejected.
        let mut way_ahead = order();
        assert_eq!(
            way_ahead.deposit(
                principal(6),
                &tx(&way_ahead, 9, total, NOW + CLOCK_SKEW_MS + 1),
                NOW
            ),
            Err(Error::IntegrityFailed)
        );
    }
}
