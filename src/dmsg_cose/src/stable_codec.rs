use crate::{
    model,
    store::{CachedConfig, Config},
};
use candid::Principal;
use cbor2::Cbor;
use dmsg_runtime::{Budget, storage::StableCodec};
use dmsg_types::{cose::*, *};
use serde_bytes::ByteBuf;
use std::collections::BTreeMap;

fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_default_budget(b: &BudgetRepr) -> bool {
    b.day == 0 && b.executions == 0 && b.cycles == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Cbor)]
pub struct BudgetRepr {
    #[cbor(key = 1)]
    pub day: u64,
    #[cbor(key = 2)]
    pub executions: u32,
    #[cbor(key = 3)]
    pub cycles: u128,
}

impl From<&Budget> for BudgetRepr {
    fn from(b: &Budget) -> Self {
        Self {
            day: b.day,
            executions: b.executions,
            cycles: b.cycles,
        }
    }
}

impl From<BudgetRepr> for Budget {
    fn from(r: BudgetRepr) -> Self {
        Self {
            day: r.day,
            executions: r.executions,
            cycles: r.cycles,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct MasterKeyRepr {
    #[cbor(key = 2)]
    pub key_name: String,
    #[cbor(key = 3)]
    pub expected_fingerprint: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CoseInitRepr {
    #[cbor(key = 1)]
    pub issuer_namespace: String,
    #[cbor(key = 2)]
    pub environment: Environment,
    #[cbor(key = 3)]
    pub executing_canister: Principal,
    #[cbor(key = 9)]
    pub user_homes: Vec<Principal>,
    #[cbor(key = 5)]
    pub derivation_version: u16,
    #[cbor(key = 11)]
    pub master: MasterKeyRepr,
    #[cbor(key = 7)]
    pub daily_executions: u32,
    #[cbor(key = 8)]
    pub daily_cycles: u128,
    #[cbor(key = 10)]
    pub governance: Principal,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct KeyStateRepr {
    #[cbor(key = 1)]
    pub config: CoseInitRepr,
    #[cbor(key = 2)]
    pub initialization: Initialization,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Hash>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CoseAccountLimitsRepr {
    #[cbor(key = 1)]
    pub daily_executions: u32,
    #[cbor(key = 2)]
    pub daily_cycles: u128,
    #[cbor(key = 3)]
    pub daily_failures: u32,
    #[cbor(key = 4)]
    pub max_active_accounts: u64,
    #[cbor(key = 5)]
    pub result_retention_ms: u64,
    #[cbor(key = 6)]
    pub unknown_retention_ms: u64,
    #[cbor(key = 7)]
    pub clock_skew_ms: u64,
}

impl From<&CoseAccountLimits> for CoseAccountLimitsRepr {
    fn from(l: &CoseAccountLimits) -> Self {
        Self {
            daily_executions: l.daily_executions,
            daily_cycles: l.daily_cycles,
            daily_failures: l.daily_failures,
            max_active_accounts: l.max_active_accounts,
            result_retention_ms: l.result_retention_ms,
            unknown_retention_ms: l.unknown_retention_ms,
            clock_skew_ms: l.clock_skew_ms,
        }
    }
}

impl From<CoseAccountLimitsRepr> for CoseAccountLimits {
    fn from(r: CoseAccountLimitsRepr) -> Self {
        Self {
            daily_executions: r.daily_executions,
            daily_cycles: r.daily_cycles,
            daily_failures: r.daily_failures,
            max_active_accounts: r.max_active_accounts,
            result_retention_ms: r.result_retention_ms,
            unknown_retention_ms: r.unknown_retention_ms,
            clock_skew_ms: r.clock_skew_ms,
        }
    }
}

/// Wire-compatible with schema 10 (`keys 1, 2, 4`); keys `5..=7` are optional defaults.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ConfigRepr {
    #[cbor(key = 1)]
    pub schema: u16,
    #[cbor(key = 2)]
    pub state: KeyStateRepr,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    pub public_key: Option<Vec<u8>>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_limits: Option<CoseAccountLimitsRepr>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paused_homes: Vec<Principal>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_migration_cursor: Option<AccountId>,
}

impl StableCodec for Config {
    type Repr = ConfigRepr;

    fn to_repr(&self) -> Self::Repr {
        let default_limits = CoseAccountLimits::default();
        ConfigRepr {
            schema: self.schema,
            state: KeyStateRepr {
                config: CoseInitRepr {
                    issuer_namespace: self.state.config.issuer_namespace.clone(),
                    environment: self.state.config.environment.clone(),
                    executing_canister: self.state.config.executing_canister,
                    user_homes: self.state.config.user_homes.clone(),
                    derivation_version: self.state.config.derivation_version,
                    master: MasterKeyRepr {
                        key_name: self.state.config.master.key_name.clone(),
                        expected_fingerprint: self.state.config.master.expected_fingerprint,
                    },
                    daily_executions: self.state.config.daily_executions,
                    daily_cycles: self.state.config.daily_cycles,
                    governance: self.state.config.governance,
                },
                initialization: self.state.initialization.clone(),
                fingerprint: self.state.fingerprint,
                error: self.state.error.clone(),
            },
            public_key: self.public_key.clone(),
            account_limits: (self.account_limits != default_limits)
                .then(|| CoseAccountLimitsRepr::from(&self.account_limits)),
            paused_homes: self.paused_homes.clone(),
            legacy_migration_cursor: self.legacy_migration_cursor,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            schema: repr.schema,
            state: KeyState {
                config: CoseInit {
                    issuer_namespace: repr.state.config.issuer_namespace,
                    environment: repr.state.config.environment,
                    executing_canister: repr.state.config.executing_canister,
                    user_homes: repr.state.config.user_homes,
                    derivation_version: repr.state.config.derivation_version,
                    master: MasterKey {
                        key_name: repr.state.config.master.key_name,
                        expected_fingerprint: repr.state.config.master.expected_fingerprint,
                    },
                    daily_executions: repr.state.config.daily_executions,
                    daily_cycles: repr.state.config.daily_cycles,
                    governance: repr.state.config.governance,
                },
                initialization: repr.state.initialization,
                fingerprint: repr.state.fingerprint,
                error: repr.state.error,
            },
            public_key: repr.public_key,
            account_limits: repr
                .account_limits
                .map(CoseAccountLimits::from)
                .unwrap_or_default(),
            paused_homes: repr.paused_homes,
            legacy_migration_cursor: repr.legacy_migration_cursor,
        }
    }
}

/// Wire-compatible with schema 10 (`keys 1, 3`); keys `4..=7` default to zero.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct GlobalRepr {
    #[cbor(key = 1)]
    budget: BudgetRepr,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero")]
    unknown: u64,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero")]
    active_unknown: u64,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero")]
    failed_day: u64,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_zero")]
    failed_today: u32,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "is_zero")]
    pruned_total: u64,
}

impl StableCodec for model::Global {
    type Repr = GlobalRepr;

    fn to_repr(&self) -> Self::Repr {
        GlobalRepr {
            budget: BudgetRepr::from(&self.budget),
            unknown: self.unknown,
            active_unknown: self.active_unknown,
            failed_day: self.failed_day,
            failed_today: self.failed_today,
            pruned_total: self.pruned_total,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            budget: repr.budget.into(),
            unknown: repr.unknown,
            active_unknown: repr.active_unknown,
            failed_day: repr.failed_day,
            failed_today: repr.failed_today,
            pruned_total: repr.pruned_total,
        }
    }
}

/// Owned decoder for [`model::Home`]; accepts both schema 10 (ignoring key `2`
/// `closed_sequence` and text `ExecutionState`) and compact schema 11 records.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
struct HomeDecodeRepr {
    #[cbor(key = 5)]
    #[serde(default)]
    budget: BudgetRepr,
    #[cbor(key = 4)]
    #[serde(default)]
    executions: BTreeMap<u64, model::Execution>,
    #[cbor(key = 6)]
    #[serde(default)]
    failed_day: u64,
    #[cbor(key = 7)]
    #[serde(default)]
    failed_today: u32,
}

struct HomeEncodeRef<'a>(&'a model::Home);

impl serde::Serialize for HomeEncodeRef<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let home = self.0;
        let budget = BudgetRepr::from(&home.budget);
        let has_budget = !is_default_budget(&budget);
        let has_execs = !home.executions.is_empty();
        let has_failed_day = home.failed_day != 0;
        let has_failed_today = home.failed_today != 0;
        let count = usize::from(has_budget)
            + usize::from(has_execs)
            + usize::from(has_failed_day)
            + usize::from(has_failed_today);
        let mut map = serializer.serialize_map(Some(count))?;
        if has_execs {
            map.serialize_entry(&4u8, &home.executions)?;
        }
        if has_budget {
            map.serialize_entry(&5u8, &budget)?;
        }
        if has_failed_day {
            map.serialize_entry(&6u8, &home.failed_day)?;
        }
        if has_failed_today {
            map.serialize_entry(&7u8, &home.failed_today)?;
        }
        map.end()
    }
}

/// Encode [`model::Home`] with integer CBOR map keys without cloning `executions`.
pub(crate) fn encode_home(home: &model::Home) -> Vec<u8> {
    cbor2::to_vec(&HomeEncodeRef(home)).expect("home encoding")
}

/// Decode a schema 10 or schema 11 [`model::Home`] record.
pub(crate) fn decode_home(bytes: &[u8]) -> model::Home {
    let repr: HomeDecodeRepr = cbor2::from_slice(bytes).expect("home record schema");
    model::Home {
        executions: repr.executions,
        budget: repr.budget.into(),
        failed_day: repr.failed_day,
        failed_today: repr.failed_today,
    }
}

const KIND_EXECUTING: u8 = 0;
const KIND_COMPLETED: u8 = 1;
const KIND_FAILED: u8 = 2;
const KIND_UNKNOWN: u8 = 3;
const KIND_RESULT_EXPIRED: u8 = 4;
const KIND_AUTHORIZED: u8 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
struct LegacyKeyDescriptorRepr {
    #[cbor(key = 2)]
    account_id: AccountId,
    #[cbor(key = 5)]
    home_cose: Principal,
    #[cbor(key = 6)]
    master_key_name: String,
    #[cbor(key = 7)]
    environment: Environment,
    #[cbor(key = 8)]
    derivation_version: u16,
    #[cbor(key = 9)]
    key_generation: u64,
    #[cbor(key = 10)]
    public_key: ByteBuf,
    #[cbor(key = 11)]
    public_key_fingerprint: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
struct LegacyEncryptedRootKeyRepr {
    #[cbor(key = 3)]
    encrypted_key: ByteBuf,
    #[cbor(key = 2)]
    key: LegacyKeyDescriptorRepr,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
enum LegacyOutcomeRepr {
    Authorized,
    Executing,
    Completed(LegacyEncryptedRootKeyRepr),
    Failed(Error),
    Unknown(Error),
    ResultExpired,
}

/// Unified decoder for compact schema 11 (`key 10`) and legacy schema 10 (`key 2`) results.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
struct StoredResultRepr {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_request_id: Option<OpId>,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_outcome: Option<LegacyOutcomeRepr>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero")]
    cycles_cost_upper_bound: u128,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero")]
    cycles_charged: u128,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<u8>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encrypted_key: Option<ByteBuf>,
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<Error>,
}

/// Encode an [`ExecutionResult`] without repeating immutable `KeyDescriptor`
/// constants or keys (`request_id`, `account_id`, `home_cose`, `public_key`,
/// `public_key_fingerprint`, `master_key_name`, `environment`, `derivation_version`).
pub(crate) fn encode_result(result: &ExecutionResult) -> Vec<u8> {
    let mut repr = StoredResultRepr {
        legacy_request_id: None,
        legacy_outcome: None,
        cycles_cost_upper_bound: result.cycles_cost_upper_bound,
        cycles_charged: result.cycles_charged,
        kind: None,
        generation: None,
        encrypted_key: None,
        error: None,
    };
    match &result.outcome {
        ExecutionOutcome::Executing => repr.kind = Some(KIND_EXECUTING),
        ExecutionOutcome::Completed(enc) => {
            repr.kind = Some(KIND_COMPLETED);
            repr.generation = Some(enc.key.key_generation);
            repr.encrypted_key = Some(enc.encrypted_key.clone());
        }
        ExecutionOutcome::Failed(err) => {
            repr.kind = Some(KIND_FAILED);
            repr.error = Some(err.clone());
        }
        ExecutionOutcome::Unknown(err) => {
            repr.kind = Some(KIND_UNKNOWN);
            repr.error = Some(err.clone());
        }
        ExecutionOutcome::ResultExpired => repr.kind = Some(KIND_RESULT_EXPIRED),
        ExecutionOutcome::Authorized => repr.kind = Some(KIND_AUTHORIZED),
    }
    cbor2::to_vec(&repr).expect("compact execution result encoding")
}

/// Encode an abandoned `InFlight` record rewritten to `Unknown(ExecutionUnknown)`,
/// preserving only its prior `cycles_cost_upper_bound`.
pub(crate) fn rewrite_abandoned_result(bytes: &[u8]) -> Vec<u8> {
    let existing: StoredResultRepr =
        cbor2::from_slice(bytes).expect("execution result record schema");
    let repr = StoredResultRepr {
        legacy_request_id: None,
        legacy_outcome: None,
        cycles_cost_upper_bound: existing.cycles_cost_upper_bound,
        cycles_charged: 0,
        kind: Some(KIND_UNKNOWN),
        generation: None,
        encrypted_key: None,
        error: Some(Error::ExecutionUnknown),
    };
    cbor2::to_vec(&repr).expect("compact unknown result encoding")
}

/// Decode a compact schema 11 or legacy schema 10 [`ExecutionResult`],
/// reconstructing constant `KeyDescriptor` fields from cached canister config.
pub(crate) fn decode_result(
    bytes: &[u8],
    account_id: &AccountId,
    request_id: Hash,
    cached: &CachedConfig,
) -> ExecutionResult {
    let repr: StoredResultRepr = cbor2::from_slice(bytes).expect("execution result record schema");
    if let Some(kind) = repr.kind {
        let outcome = match kind {
            KIND_EXECUTING => ExecutionOutcome::Executing,
            KIND_COMPLETED => {
                let generation = repr.generation.expect("completed generation");
                let encrypted_key = repr.encrypted_key.expect("completed encrypted_key");
                let config = &cached.config.state.config;
                let public_key = cached
                    .config
                    .public_key
                    .clone()
                    .expect("initialized public_key");
                let public_key_fingerprint = cached.fingerprint.expect("initialized fingerprint");
                ExecutionOutcome::Completed(EncryptedRootKey {
                    encrypted_key,
                    key: KeyDescriptor {
                        account_id: *account_id,
                        home_cose: config.executing_canister,
                        master_key_name: config.master.key_name.clone(),
                        environment: config.environment.clone(),
                        derivation_version: config.derivation_version,
                        key_generation: generation,
                        public_key: public_key.into(),
                        public_key_fingerprint,
                    },
                })
            }
            KIND_FAILED => ExecutionOutcome::Failed(repr.error.expect("failed error")),
            KIND_UNKNOWN => ExecutionOutcome::Unknown(repr.error.expect("unknown error")),
            KIND_RESULT_EXPIRED => ExecutionOutcome::ResultExpired,
            KIND_AUTHORIZED => ExecutionOutcome::Authorized,
            other => panic!("unknown compact result kind {other}"),
        };
        return ExecutionResult {
            request_id,
            outcome,
            cycles_cost_upper_bound: repr.cycles_cost_upper_bound,
            cycles_charged: repr.cycles_charged,
        };
    }
    let outcome = match repr.legacy_outcome.expect("legacy result outcome") {
        LegacyOutcomeRepr::Authorized => ExecutionOutcome::Authorized,
        LegacyOutcomeRepr::Executing => ExecutionOutcome::Executing,
        LegacyOutcomeRepr::Completed(enc) => ExecutionOutcome::Completed(EncryptedRootKey {
            encrypted_key: enc.encrypted_key,
            key: KeyDescriptor {
                account_id: enc.key.account_id,
                home_cose: enc.key.home_cose,
                master_key_name: enc.key.master_key_name,
                environment: enc.key.environment,
                derivation_version: enc.key.derivation_version,
                key_generation: enc.key.key_generation,
                public_key: enc.key.public_key,
                public_key_fingerprint: enc.key.public_key_fingerprint,
            },
        }),
        LegacyOutcomeRepr::Failed(err) => ExecutionOutcome::Failed(err),
        LegacyOutcomeRepr::Unknown(err) => ExecutionOutcome::Unknown(err),
        LegacyOutcomeRepr::ResultExpired => ExecutionOutcome::ResultExpired,
    };
    ExecutionResult {
        request_id: repr.legacy_request_id.unwrap_or(request_id),
        outcome,
        cycles_cost_upper_bound: repr.cycles_cost_upper_bound,
        cycles_charged: repr.cycles_charged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_protocol::sha256;
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};

    fn p(n: u8) -> Principal {
        Principal::from_slice(&[n, 1])
    }

    fn assert_integer_top_keys(bytes: &[u8], count: usize) {
        let cbor2::Value::Map(entries) = cbor2::from_slice(bytes).unwrap() else {
            panic!("stable record must be a map")
        };
        assert_eq!(entries.len(), count);
        assert!(
            entries
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Integer(_)))
        );
    }

    fn sample_cached_config() -> CachedConfig {
        let public_key = vec![9; 96];
        let fp = sha256(&public_key);
        let init = CoseInit {
            issuer_namespace: "https://dmsg.example/u/".into(),
            environment: Environment::Production,
            executing_canister: p(4),
            user_homes: vec![p(3), p(5)],
            derivation_version: 2,
            master: MasterKey {
                key_name: "key_1".into(),
                expected_fingerprint: fp,
            },
            daily_executions: 100,
            daily_cycles: 1_000_000_000_000,
            governance: p(6),
        };
        CachedConfig::from_config(Config {
            schema: crate::store::STABLE_SCHEMA,
            state: KeyState {
                config: init,
                initialization: Initialization::Ready,
                fingerprint: Some(fp),
                error: None,
            },
            public_key: Some(public_key),
            account_limits: CoseAccountLimits::default(),
            paused_homes: vec![],
            legacy_migration_cursor: None,
        })
    }

    #[test]
    fn compact_home_and_result_round_trip_and_shrink_payloads() {
        let mut home = model::Home::default();
        for sequence in 1..=64 {
            home.executions.insert(
                sequence,
                model::Execution {
                    request_id: Hash::new([sequence as u8; 32]),
                    digest: Hash::new([7; 32]),
                    expires_at: 1_700_000_300_000,
                    retire_at: if sequence % 3 == 0 {
                        0
                    } else {
                        1_700_086_700_000
                    },
                    state: match sequence % 3 {
                        0 => model::ExecutionState::InFlight,
                        1 => model::ExecutionState::Unknown,
                        _ => model::ExecutionState::Terminal,
                    },
                },
            );
        }
        home.budget.reserve(2 * DAY, 20, 10, 100).unwrap();
        let home_bytes = encode_home(&home);
        assert!(home_bytes.len() < 6 * 1024);
        assert_integer_top_keys(&home_bytes, 2);
        assert_eq!(decode_home(&home_bytes), home);

        // Empty default home encodes to a 1-byte empty CBOR map.
        assert_eq!(encode_home(&model::Home::default()), vec![0xa0]);

        let cached = sample_cached_config();
        let account_id = AccountId([1; 12]);
        let request_id = Hash::new([2; 32]);
        let completed = ExecutionResult {
            request_id,
            outcome: ExecutionOutcome::Completed(EncryptedRootKey {
                encrypted_key: vec![12; 192].into(),
                key: KeyDescriptor {
                    account_id,
                    home_cose: p(4),
                    master_key_name: "key_1".into(),
                    environment: Environment::Production,
                    derivation_version: 2,
                    key_generation: 3,
                    public_key: vec![9; 96].into(),
                    public_key_fingerprint: cached.fingerprint.unwrap(),
                },
            }),
            cycles_cost_upper_bound: 70_000_000_000,
            cycles_charged: 26_153_846_153,
        };
        let encoded = encode_result(&completed);
        // 192B encrypted_key + ~28B headers/cycles vs ~440B schema 10 full KeyDescriptor.
        assert!(
            encoded.len() <= 230,
            "expected <= 230 bytes, got {}",
            encoded.len()
        );
        assert_eq!(
            decode_result(&encoded, &account_id, request_id, &cached),
            completed
        );

        for outcome in [
            ExecutionOutcome::Authorized,
            ExecutionOutcome::Executing,
            ExecutionOutcome::Failed(Error::IntegrityFailed),
            ExecutionOutcome::Unknown(Error::ExecutionUnknown),
            ExecutionOutcome::ResultExpired,
        ] {
            let execution = ExecutionResult {
                request_id,
                outcome,
                cycles_cost_upper_bound: 1,
                cycles_charged: 0,
            };
            let bytes = encode_result(&execution);
            assert_eq!(
                decode_result(&bytes, &account_id, request_id, &cached),
                execution
            );
        }
    }

    #[test]
    fn legacy_schema_10_home_config_and_result_decode_losslessly() {
        // Legacy schema 10 Home: key 2 = closed_sequence, key 4 = executions with text states.
        let legacy_exec = cbor2::Value::Map(vec![
            (1u8.into(), cbor2::Value::Bytes(vec![5; 32])),
            (2u8.into(), cbor2::Value::Bytes(vec![6; 32])),
            (3u8.into(), 1_700_000_300_000u64.into()),
            (4u8.into(), cbor2::Value::Text("Unknown".into())),
        ]);
        let legacy_budget = cbor2::Value::Map(vec![
            (1u8.into(), 19_675u64.into()),
            (2u8.into(), 2u64.into()),
            (3u8.into(), 52_000_000_000u64.into()),
        ]);
        let legacy_home = cbor2::Value::Map(vec![
            (2u8.into(), 7u64.into()),
            (5u8.into(), legacy_budget),
            (
                4u8.into(),
                cbor2::Value::Map(vec![(7u8.into(), legacy_exec)]),
            ),
        ]);
        let decoded = decode_home(&cbor2::to_vec(&legacy_home).unwrap());
        assert_eq!(decoded.budget.day, 19_675);
        assert_eq!(decoded.budget.executions, 2);
        assert_eq!(decoded.executions[&7].state, model::ExecutionState::Unknown);
        assert_eq!(decoded.executions[&7].retire_at, 0);

        // Legacy schema 10 ExecutionResult with key 1 & key 2.
        let cached = sample_cached_config();
        let account_id = AccountId([1; 12]);
        let request_id = Hash::new([2; 32]);
        let legacy_result = StoredResultRepr {
            legacy_request_id: Some(request_id),
            legacy_outcome: Some(LegacyOutcomeRepr::Completed(LegacyEncryptedRootKeyRepr {
                encrypted_key: vec![3; 192].into(),
                key: LegacyKeyDescriptorRepr {
                    account_id,
                    home_cose: p(4),
                    master_key_name: "key_1".into(),
                    environment: Environment::Production,
                    derivation_version: 2,
                    key_generation: 4,
                    public_key: vec![9; 96].into(),
                    public_key_fingerprint: cached.fingerprint.unwrap(),
                },
            })),
            cycles_cost_upper_bound: 68_000_000_000,
            cycles_charged: 26_153_846_153,
            kind: None,
            generation: None,
            encrypted_key: None,
            error: None,
        };
        let legacy_bytes = cbor2::to_vec(&legacy_result).unwrap();
        let out = decode_result(&legacy_bytes, &account_id, request_id, &cached);
        assert_eq!(out.request_id, request_id);
        assert_eq!(out.cycles_charged, 26_153_846_153);
        assert!(matches!(out.outcome, ExecutionOutcome::Completed(k) if k.key.key_generation == 4));
    }

    #[test]
    fn config_and_global_round_trip_and_fit_page() {
        let mut cached = sample_cached_config();
        cached.config.account_limits.daily_executions = 8;
        cached.config.paused_homes = vec![p(5)];
        cached.config.legacy_migration_cursor = Some(AccountId([9; 12]));
        let decoded = compact_from_bytes::<Config>(&compact_bytes(&cached.config));
        assert_eq!(decoded.schema, cached.config.schema);
        assert_eq!(decoded.state, cached.config.state);
        assert_eq!(decoded.public_key, cached.config.public_key);
        assert_eq!(decoded.account_limits, cached.config.account_limits);
        assert_eq!(decoded.paused_homes, cached.config.paused_homes);
        assert_eq!(
            decoded.legacy_migration_cursor,
            cached.config.legacy_migration_cursor
        );

        let mut budget = Budget::default();
        budget.reserve(2 * DAY, 20, 10, 100).unwrap();
        let global = model::Global {
            budget,
            unknown: u64::MAX,
            active_unknown: 42,
            failed_day: 20_794,
            failed_today: 99,
            pruned_total: u64::MAX,
        };
        let encoded = compact_bytes(&global);
        assert!(encoded.len() < 128);
        assert_eq!(compact_from_bytes::<model::Global>(&encoded), global);
    }
}
