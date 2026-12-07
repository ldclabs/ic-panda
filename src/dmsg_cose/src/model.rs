use cbor2::Cbor;
use dmsg_protocol::*;
use dmsg_runtime::*;
use dmsg_types::{cose::*, *};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::collections::BTreeMap;
use std::fmt;

/// Maximum per-account daily vetKD derivations governance may configure.
pub const MAX_ACCOUNT_DAILY_EXECUTIONS: u32 = 100;
/// Maximum per-account daily zero-budget failed writes governance may configure.
pub const MAX_ACCOUNT_DAILY_FAILURES: u32 = WINDOW as u32;
/// Maximum simultaneously active accounts governance may configure.
pub const MAX_ACTIVE_ACCOUNTS: u64 = 500_000_000;
/// One hour in milliseconds.
pub const HOUR: u64 = 60 * MINUTE;
/// Minimum retention window for terminal and unknown execution results (1 hour).
pub const MIN_RETENTION_MS: u64 = HOUR;
/// Maximum retention window for terminal execution results (7 days).
pub const MAX_RESULT_RETENTION_MS: u64 = 7 * DAY;
/// Maximum retention window for `Unknown` execution results (30 days).
pub const MAX_UNKNOWN_RETENTION_MS: u64 = 30 * DAY;
/// Maximum tolerated future `approved_at` clock skew across subnets (2 minutes).
pub const MAX_CLOCK_SKEW_MS: u64 = 2 * MINUTE;
/// Maximum UTF-8 byte length persisted for diagnostic error strings.
pub const MAX_ERROR_BYTES: usize = 256;

/// Validate governance-configurable per-account limits and retention windows.
pub fn validate_account_limits(limits: &CoseAccountLimits) -> Result<()> {
    ensure_valid(
        limits.daily_executions <= MAX_ACCOUNT_DAILY_EXECUTIONS,
        "daily_executions",
    )?;
    ensure_valid(
        limits.daily_failures <= MAX_ACCOUNT_DAILY_FAILURES,
        "daily_failures",
    )?;
    ensure_valid(
        limits.max_active_accounts <= MAX_ACTIVE_ACCOUNTS,
        "max_active_accounts",
    )?;
    ensure_valid(
        (MIN_RETENTION_MS..=MAX_RESULT_RETENTION_MS).contains(&limits.result_retention_ms),
        "result_retention_ms",
    )?;
    ensure_valid(
        (MIN_RETENTION_MS..=MAX_UNKNOWN_RETENTION_MS).contains(&limits.unknown_retention_ms),
        "unknown_retention_ms",
    )?;
    ensure_valid(limits.clock_skew_ms <= MAX_CLOCK_SKEW_MS, "clock_skew_ms")
}

/// Truncate a diagnostic string to at most `max_bytes` on a UTF-8 char boundary.
pub fn truncate_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    if max_bytes < 3 {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        return text;
    }
    let mut end = max_bytes - 3;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("...");
    text
}

/// Global budget and operational counters persisted in page 127 of memory 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Global {
    pub budget: Budget,
    pub unknown: u64,
    pub active_unknown: u64,
    pub failed_day: u64,
    pub failed_today: u32,
    pub pruned_total: u64,
}

impl Global {
    /// Count one zero-budget rejected or expired execution recorded at `now`.
    pub fn record_failure(&mut self, now: u64) {
        let day = now / DAY;
        if day > self.failed_day {
            self.failed_day = day;
            self.failed_today = 1;
        } else {
            self.failed_today = self.failed_today.saturating_add(1);
        }
    }

    /// Zero-budget failed executions counted on UTC `day`.
    pub fn failures_today(&self, day: u64) -> u32 {
        if self.failed_day == day {
            self.failed_today
        } else {
            0
        }
    }
}

/// Lifecycle state of a retained execution.
///
/// Schema 11 encodes this as a 1-byte CBOR unsigned integer (`0`/`1`/`2`) while
/// still decoding legacy schema 10 text variants during in-place upgrades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionState {
    InFlight,
    Unknown,
    Terminal,
}

impl Serialize for ExecutionState {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let code: u8 = match self {
            Self::InFlight => 0,
            Self::Unknown => 1,
            Self::Terminal => 2,
        };
        serializer.serialize_u8(code)
    }
}

impl<'de> Deserialize<'de> for ExecutionState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct StateVisitor;

        impl de::Visitor<'_> for StateVisitor {
            type Value = ExecutionState;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("execution state integer (0..=2) or legacy variant name")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Self::Value, E> {
                match value {
                    0 => Ok(ExecutionState::InFlight),
                    1 => Ok(ExecutionState::Unknown),
                    2 => Ok(ExecutionState::Terminal),
                    other => Err(E::custom(format!("unknown execution state code {other}"))),
                }
            }

            fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Self::Value, E> {
                match value {
                    "InFlight" => Ok(ExecutionState::InFlight),
                    "Unknown" => Ok(ExecutionState::Unknown),
                    "Terminal" => Ok(ExecutionState::Terminal),
                    other => Err(E::custom(format!("unknown execution state {other}"))),
                }
            }
        }

        deserializer.deserialize_any(StateVisitor)
    }
}

/// Metadata removed when an expired execution is pruned from [`Home`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrunedEntry {
    pub sequence: u64,
    pub retire_at: u64,
    pub was_unknown: bool,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Private retained-execution metadata; this CBOR form is its stable representation.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct Execution {
    #[cbor(key = 1)]
    pub request_id: Hash,
    #[cbor(key = 2)]
    pub digest: Hash,
    #[cbor(key = 3)]
    pub expires_at: u64,
    #[cbor(key = 4)]
    pub state: ExecutionState,
    /// Exact expiry-index timestamp (`0` while `InFlight`, `>= 1` once finished).
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub retire_at: u64,
}

impl Execution {
    /// Compute the effective expiry-index timestamp, filling in legacy schema 10
    /// entries whose `retire_at` was omitted (`0`).
    pub fn effective_retire_at(&self, limits: &CoseAccountLimits) -> u64 {
        match self.state {
            ExecutionState::InFlight => 0,
            ExecutionState::Unknown => {
                if self.retire_at > 0 {
                    self.retire_at
                } else {
                    self.expires_at
                        .saturating_add(limits.unknown_retention_ms)
                        .max(1)
                }
            }
            ExecutionState::Terminal => {
                if self.retire_at > 0 {
                    self.retire_at
                } else {
                    self.expires_at
                        .saturating_add(limits.result_retention_ms)
                        .max(1)
                }
            }
        }
    }

    /// Whether this entry still occupies a slot in the per-account window at `now`.
    pub fn retained(&self, now: u64, limits: &CoseAccountLimits) -> bool {
        self.state == ExecutionState::InFlight || self.effective_retire_at(limits) > now
    }
}

/// Active-only per-account deduplication window and daily budget (Option C).
///
/// Rows are deleted once all executions retire and daily counters roll past the
/// current UTC day, keeping steady-state storage `O(active derivations)` instead
/// of `O(total accounts ever recovered)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Home {
    pub executions: BTreeMap<u64, Execution>,
    pub budget: Budget,
    pub failed_day: u64,
    pub failed_today: u32,
}

/// Domain-separated commitment over the full grant for idempotency conflict checks.
pub fn grant_digest(grant: &ExecutionGrant) -> Hash {
    digest("dmsg/cose-execution/v4", grant)
}

impl Home {
    /// Check replay, time-window, and capacity bounds after authenticating the
    /// configured user home, before deriving keys or writing state.
    pub fn check(
        &self,
        grant: &ExecutionGrant,
        now: u64,
        limits: &CoseAccountLimits,
    ) -> Result<Option<u64>> {
        if let Some(sequence) = self.sequence(&grant.request_id) {
            ensure(
                self.executions[&sequence].digest == grant_digest(grant),
                Error::IdempotencyConflict,
            )?;
            return Ok(Some(sequence));
        }
        let sequence = grant.execution_sequence;
        if sequence == 0 {
            return Err(Error::ResultExpired);
        }
        if self.executions.contains_key(&sequence) {
            return Err(Error::IdempotencyConflict);
        }
        ensure(
            grant.approved_at <= now.saturating_add(limits.clock_skew_ms)
                && grant.expires_at > grant.approved_at
                && grant.expires_at - grant.approved_at <= 5 * MINUTE,
            Error::Expired,
        )?;
        // Past the retention window, a pruned or unsubmitted grant cannot execute
        // and must not allocate stable state.
        if now >= grant.expires_at.saturating_add(limits.result_retention_ms) {
            return Err(Error::ResultExpired);
        }
        let retained = self
            .executions
            .values()
            .filter(|e| e.retained(now, limits))
            .count();
        ensure(retained < WINDOW, Error::QuotaExceeded)?;
        ensure(
            grant.request_id
                == execution_request_id(
                    &grant.account_id,
                    grant.security_epoch,
                    grant.device_id,
                    grant.device_sequence,
                ),
            Error::IdempotencyConflict,
        )?;
        Ok(None)
    }

    /// Find the sequence number retaining `request_id`, if present.
    pub fn sequence(&self, request_id: &Hash) -> Option<u64> {
        self.executions
            .iter()
            .find_map(|(seq, e)| (e.request_id == *request_id).then_some(*seq))
    }

    /// Reserve one zero-budget rejected/expired execution against `limit`.
    fn reserve_failure(&mut self, now: u64, limit: u32) -> Result<()> {
        let day = now / DAY;
        let next = if day > self.failed_day {
            1
        } else {
            self.failed_today
                .checked_add(1)
                .ok_or(Error::QuotaExceeded)?
        };
        ensure(next <= limit, Error::QuotaExceeded)?;
        self.failed_day = day;
        self.failed_today = next;
        Ok(())
    }

    /// Called after [`Self::check`], without an intervening await.
    ///
    /// A management call (`Some(cost)`) consumes the derivation budget; a
    /// rejected or expired request (`None`) consumes the failure budget so
    /// zero-cost failures cannot spam storage without bound.
    pub fn prepare(
        &mut self,
        grant: &ExecutionGrant,
        now: u64,
        cost: Option<u128>,
        limits: &CoseAccountLimits,
    ) -> Result<Vec<PrunedEntry>> {
        match cost {
            Some(cost) => {
                self.budget
                    .reserve(now, cost, limits.daily_executions, limits.daily_cycles)?;
            }
            None => {
                self.reserve_failure(now, limits.daily_failures)?;
            }
        }
        let removed = self.prune(now, limits);
        self.executions.insert(
            grant.execution_sequence,
            Execution {
                request_id: grant.request_id,
                digest: grant_digest(grant),
                expires_at: grant.expires_at,
                state: ExecutionState::InFlight,
                retire_at: 0,
            },
        );
        Ok(removed)
    }

    /// Remove all executions whose retention period has elapsed at `now`.
    pub fn prune(&mut self, now: u64, limits: &CoseAccountLimits) -> Vec<PrunedEntry> {
        let mut removed = Vec::new();
        self.executions.retain(|seq, e| {
            let keep = e.retained(now, limits);
            if !keep {
                removed.push(PrunedEntry {
                    sequence: *seq,
                    retire_at: e.retire_at,
                    was_unknown: e.state == ExecutionState::Unknown,
                });
            }
            keep
        });
        removed
    }

    /// Transition an in-flight execution to `Unknown` or `Terminal` and return
    /// its expiry-index timestamp (`>= 1`).
    pub fn finish(
        &mut self,
        sequence: u64,
        result: &ExecutionResult,
        limits: &CoseAccountLimits,
    ) -> u64 {
        let execution = self
            .executions
            .get_mut(&sequence)
            .expect("prepared execution");
        assert_eq!(execution.request_id, result.request_id);
        let (state, retention) = match &result.outcome {
            ExecutionOutcome::Unknown(_) => (ExecutionState::Unknown, limits.unknown_retention_ms),
            ExecutionOutcome::Completed(_)
            | ExecutionOutcome::Failed(_)
            | ExecutionOutcome::ResultExpired => {
                (ExecutionState::Terminal, limits.result_retention_ms)
            }
            _ => panic!("execution has not returned"),
        };
        let retire_at = execution.expires_at.saturating_add(retention).max(1);
        execution.state = state;
        execution.retire_at = retire_at;
        retire_at
    }

    /// Mark as `Unknown` every `InFlight` execution this module instance is not
    /// awaiting (e.g., an unstopped upgrade dropped its callback). Returns
    /// `(sequence, retire_at)` pairs.
    pub fn abandon(
        &mut self,
        awaiting: impl Fn(u64) -> bool,
        unknown_retention_ms: u64,
    ) -> Vec<(u64, u64)> {
        let mut abandoned = Vec::new();
        for (sequence, e) in &mut self.executions {
            if e.state == ExecutionState::InFlight && !awaiting(*sequence) {
                let retire_at = e.expires_at.saturating_add(unknown_retention_ms).max(1);
                e.state = ExecutionState::Unknown;
                e.retire_at = retire_at;
                abandoned.push((*sequence, retire_at));
            }
        }
        abandoned
    }

    /// Remove an explicit `Unknown` entry requested by governance before its TTL,
    /// once its grant deadline (`expires_at`) has passed so it cannot re-dispatch.
    pub fn retire_unknown(&mut self, request_id: &Hash, now: u64) -> Result<(u64, u64)> {
        let sequence = self.sequence(request_id).ok_or(Error::NotFound)?;
        let entry = &self.executions[&sequence];
        ensure_valid(
            entry.state == ExecutionState::Unknown,
            "execution is not unknown",
        )?;
        ensure(now >= entry.expires_at, Error::Pending)?;
        let retire_at = entry.retire_at;
        self.executions.remove(&sequence);
        Ok((sequence, retire_at))
    }

    /// Clear expired daily counters before encoding so idle fields are omitted.
    pub fn compact_budgets(&mut self, now: u64) {
        let day = now / DAY;
        if self.budget.day < day || (self.budget.executions == 0 && self.budget.cycles == 0) {
            self.budget = Budget::default();
        }
        if self.failed_day < day || self.failed_today == 0 {
            self.failed_day = 0;
            self.failed_today = 0;
        }
    }

    /// Whether this account holds neither retained executions nor active today's counters.
    pub fn is_idle(&self, now: u64) -> bool {
        let day = now / DAY;
        self.executions.is_empty()
            && (self.budget.day < day || (self.budget.executions == 0 && self.budget.cycles == 0))
            && (self.failed_day < day || self.failed_today == 0)
    }

    /// When `executions` is empty but today's counters must persist until UTC
    /// midnight, returns the exact next-day timestamp (`>= 1`) for eviction.
    pub fn next_budget_reset_ms(&self, now: u64) -> Option<u64> {
        if !self.executions.is_empty() || self.is_idle(now) {
            return None;
        }
        let day = now / DAY;
        let active_budget_day =
            if self.budget.day >= day && (self.budget.executions > 0 || self.budget.cycles > 0) {
                self.budget.day
            } else {
                0
            };
        let active_failed_day = if self.failed_day >= day && self.failed_today > 0 {
            self.failed_day
        } else {
            0
        };
        Some(
            active_budget_day
                .max(active_failed_day)
                .saturating_add(1)
                .saturating_mul(DAY)
                .max(1),
        )
    }
}

/// Build the immutable vetKD derivation context for `config`.
pub fn context(config: &CoseInit) -> Vec<u8> {
    content_root_context(&config.environment, config.derivation_version)
}

/// Build the IBE identity input `canonical((account_id, generation))`.
pub fn root_input(account_id: &AccountId, generation: u64) -> Vec<u8> {
    canonical(&(account_id, generation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;

    fn wide_limits() -> CoseAccountLimits {
        CoseAccountLimits {
            daily_executions: 100,
            daily_cycles: 1_100_000_000_000,
            daily_failures: 64,
            ..Default::default()
        }
    }

    fn prepare(
        h: &mut Home,
        grant: &ExecutionGrant,
        now: u64,
        cost: Option<u128>,
        limits: &CoseAccountLimits,
    ) -> Result<Option<u64>> {
        if let Some(sequence) = h.check(grant, now, limits)? {
            return Ok(Some(sequence));
        }
        h.prepare(grant, now, cost, limits)?;
        Ok(None)
    }

    fn g(seq: u64) -> ExecutionGrant {
        ExecutionGrant {
            account_id: AccountId([1; 12]),
            home_user: Principal::from_slice(&[1]),
            home_cose: Principal::from_slice(&[2]),
            request_id: execution_request_id(&AccountId([1; 12]), 0, Hash::new([2; 32]), seq),
            execution_sequence: seq,
            security_epoch: 0,
            device_id: Hash::new([2; 32]),
            device_sequence: seq,
            approved_at: 1,
            expires_at: MINUTE,
            generation: 1,
            transport_key: [1; 48].into(),
            max_cycles: 100,
        }
    }

    fn done(seq: u64) -> ExecutionResult {
        ExecutionResult {
            request_id: g(seq).request_id,
            outcome: ExecutionOutcome::ResultExpired,
            cycles_cost_upper_bound: 1,
            cycles_charged: 0,
        }
    }

    #[test]
    fn full_window_refuses_new_request_until_retention_elapses() {
        let limits = wide_limits();
        let mut h = Home::default();
        for sequence in 1..=64 {
            prepare(&mut h, &g(sequence), 2, Some(1), &limits).unwrap();
            h.finish(sequence, &done(sequence), &limits);
        }
        assert_eq!(h.check(&g(65), 2, &limits), Err(Error::QuotaExceeded));
        assert_eq!(h.check(&g(1), 2, &limits), Ok(Some(1)));
        let mut next = g(65);
        next.approved_at = 2 * DAY;
        next.expires_at = next.approved_at + MINUTE;
        prepare(&mut h, &next, next.approved_at, Some(1), &limits).unwrap();
        assert_eq!(h.executions.len(), 1);
    }

    #[test]
    fn past_retention_grants_return_result_expired_without_home_state() {
        let limits = CoseAccountLimits::default();
        let empty = Home::default();
        assert_eq!(
            empty.check(&g(1), MINUTE + DAY, &limits),
            Err(Error::ResultExpired)
        );
        // High sequence numbers work immediately after an idle home was evicted.
        let mut later = g(500);
        later.approved_at = 30 * DAY;
        later.expires_at = later.approved_at + MINUTE;
        assert_eq!(empty.check(&later, later.approved_at, &limits), Ok(None));
        assert_eq!(empty.check(&g(0), 2, &limits), Err(Error::ResultExpired));
    }

    #[test]
    fn future_approved_at_tolerates_configured_clock_skew() {
        let limits = CoseAccountLimits::default();
        let h = Home::default();
        let mut grant = g(1);
        grant.approved_at = 100_000;
        grant.expires_at = 100_000 + MINUTE;
        // 30s ahead passes; 30s + 1ms ahead fails.
        assert_eq!(h.check(&grant, 70_000, &limits), Ok(None));
        assert_eq!(h.check(&grant, 69_999, &limits), Err(Error::Expired));
    }

    #[test]
    fn default_per_account_budgets_cap_derivations_and_failures() {
        let limits = CoseAccountLimits::default();
        let mut h = Home::default();
        for seq in 1..=5 {
            prepare(&mut h, &g(seq), 2, Some(26_000_000_000), &limits).unwrap();
            h.finish(seq, &done(seq), &limits);
        }
        assert_eq!(
            prepare(&mut h, &g(6), 2, Some(26_000_000_000), &limits),
            Err(Error::QuotaExceeded)
        );
        for seq in 10..26 {
            prepare(&mut h, &g(seq), 2, None, &limits).unwrap();
            h.finish(seq, &done(seq), &limits);
        }
        assert_eq!(
            prepare(&mut h, &g(26), 2, None, &limits),
            Err(Error::QuotaExceeded)
        );
        // Zero-budget failures roll over cleanly on the next UTC day.
        let mut next_day = g(26);
        next_day.approved_at = 2 * DAY;
        next_day.expires_at = 2 * DAY + MINUTE;
        prepare(&mut h, &next_day, 2 * DAY, None, &limits).unwrap();
    }

    #[test]
    fn unknown_entries_expire_after_unknown_retention_and_can_be_retired() {
        let limits = CoseAccountLimits::default();
        let mut h = Home::default();
        prepare(&mut h, &g(1), 2, Some(1), &limits).unwrap();
        let mut unknown = done(1);
        unknown.outcome = ExecutionOutcome::Unknown(Error::ExecutionUnknown);
        let retire_at = h.finish(1, &unknown, &limits);
        assert_eq!(retire_at, MINUTE + 7 * DAY);
        // Still retained after 2 days (normal terminal retention is 1 day).
        assert!(h.prune(2 * DAY, &limits).is_empty());
        assert_eq!(h.check(&g(1), 2 * DAY, &limits), Ok(Some(1)));
        // Governance cannot retire before expires_at, preventing re-dispatch.
        assert_eq!(
            h.retire_unknown(&g(1).request_id, MINUTE - 1),
            Err(Error::Pending)
        );
        // Once past expires_at, governance can retire early.
        let (seq, key_at) = h.retire_unknown(&g(1).request_id, 2 * DAY).unwrap();
        assert_eq!((seq, key_at), (1, retire_at));
        assert!(h.is_idle(2 * DAY));

        // Or let unknown retention expire naturally.
        prepare(&mut h, &g(2), 2, Some(1), &limits).unwrap();
        let mut unknown2 = done(2);
        unknown2.outcome = ExecutionOutcome::Unknown(Error::ExecutionUnknown);
        h.finish(2, &unknown2, &limits);
        let removed = h.prune(MINUTE + 7 * DAY, &limits);
        assert_eq!(removed.len(), 1);
        assert!(removed[0].was_unknown);
        assert!(h.is_idle(MINUTE + 7 * DAY));
    }

    #[test]
    fn short_retention_tracks_midnight_budget_reset() {
        let limits = CoseAccountLimits {
            result_retention_ms: HOUR,
            ..Default::default()
        };
        let mut h = Home::default();
        let mut grant = g(1);
        grant.approved_at = DAY + MINUTE;
        grant.expires_at = DAY + 2 * MINUTE;
        prepare(&mut h, &grant, DAY + MINUTE, Some(10), &limits).unwrap();
        h.finish(1, &done(1), &limits);
        let after_hour = DAY + 2 * MINUTE + HOUR;
        assert_eq!(h.prune(after_hour, &limits).len(), 1);
        assert!(!h.is_idle(after_hour));
        assert_eq!(h.next_budget_reset_ms(after_hour), Some(2 * DAY));
        assert!(h.is_idle(2 * DAY));
        assert_eq!(h.next_budget_reset_ms(2 * DAY), None);
    }

    #[test]
    fn truncate_utf8_respects_multibyte_boundaries() {
        assert_eq!(truncate_utf8("ok".into(), 10), "ok");
        assert_eq!(truncate_utf8("abcdef".into(), 5), "ab...");
        let zh = "错误详情信息".to_string();
        let out = truncate_utf8(zh, 10);
        assert!(out.len() <= 10);
        assert!(out.ends_with("..."));
    }

    #[test]
    fn validate_account_limits_bounds() {
        assert_eq!(
            validate_account_limits(&CoseAccountLimits::default()),
            Ok(())
        );
        let paused = CoseAccountLimits {
            daily_executions: 0,
            daily_cycles: 0,
            daily_failures: 0,
            max_active_accounts: 0,
            ..Default::default()
        };
        assert_eq!(validate_account_limits(&paused), Ok(()));
        for mutate in [
            (|l: &mut CoseAccountLimits| l.daily_executions = 101) as fn(&mut CoseAccountLimits),
            |l| l.daily_failures = 65,
            |l| l.max_active_accounts = MAX_ACTIVE_ACCOUNTS + 1,
            |l| l.result_retention_ms = HOUR - 1,
            |l| l.result_retention_ms = 7 * DAY + 1,
            |l| l.unknown_retention_ms = HOUR - 1,
            |l| l.unknown_retention_ms = 30 * DAY + 1,
            |l| l.clock_skew_ms = 2 * MINUTE + 1,
        ] {
            let mut bad = CoseAccountLimits::default();
            mutate(&mut bad);
            assert!(validate_account_limits(&bad).is_err());
        }
    }

    #[test]
    fn abandoned_calls_become_unknown_and_leave_awaited_entries_intact() {
        let limits = CoseAccountLimits::default();
        let mut h = Home::default();
        for sequence in 1..=3 {
            prepare(&mut h, &g(sequence), 2, Some(1), &limits).unwrap();
        }
        h.finish(2, &done(2), &limits);
        let abandoned = h.abandon(|sequence| sequence == 3, limits.unknown_retention_ms);
        assert_eq!(abandoned, vec![(1, MINUTE + 7 * DAY)]);
        assert_eq!(h.executions[&1].state, ExecutionState::Unknown);
        assert_eq!(h.executions[&3].state, ExecutionState::InFlight);
        assert!(
            h.abandon(|sequence| sequence == 3, limits.unknown_retention_ms)
                .is_empty()
        );
    }

    #[test]
    fn cleaned_request_cannot_reuse_id_with_new_device_sequence() {
        let limits = CoseAccountLimits::default();
        let mut h = Home::default();
        prepare(&mut h, &g(1), 2, Some(1), &limits).unwrap();
        h.finish(1, &done(1), &limits);
        let mut second = g(2);
        second.approved_at = 2 * DAY;
        second.expires_at = 2 * DAY + MINUTE;
        prepare(&mut h, &second, 2 * DAY, Some(1), &limits).unwrap();
        h.finish(2, &done(2), &limits);
        assert!(!h.executions.contains_key(&1));
        let mut replay = g(3);
        replay.approved_at = 2 * DAY;
        replay.expires_at = 2 * DAY + MINUTE;
        replay.request_id = g(1).request_id;
        assert_eq!(
            prepare(&mut h, &replay, 2 * DAY, Some(1), &limits),
            Err(Error::IdempotencyConflict)
        );
        assert_eq!(
            prepare(&mut h, &g(1), 2 * DAY, Some(1), &limits),
            Err(Error::ResultExpired)
        );
    }

    #[test]
    fn failed_budget_reservation_does_not_prune_or_insert() {
        let limits = CoseAccountLimits::default();
        let mut h = Home::default();
        prepare(&mut h, &g(1), 2, Some(1), &limits).unwrap();
        h.finish(1, &done(1), &limits);
        h.budget.day = 2;
        h.budget.executions = limits.daily_executions;
        let before = h.clone();
        let mut next = g(2);
        next.approved_at = 2 * DAY;
        next.expires_at = 2 * DAY + MINUTE;
        assert_eq!(
            prepare(&mut h, &next, next.approved_at, Some(1), &limits),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(h, before);
    }
}
