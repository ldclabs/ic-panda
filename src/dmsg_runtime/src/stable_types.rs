//! Compact representations for public domain types stored by dMsg canisters.
//!
//! These representations are deliberately separate from `dmsg_types`: the
//! latter defines protocol CBOR and digest inputs, while this module defines
//! only stable-memory bytes.
//! Integer assignments are stable schema: key 0 is reserved, existing keys
//! must never be reused, and new fields receive new positive keys.

#[cfg(any(feature = "full", feature = "cose"))]
use crate::Budget;
use crate::storage::StableCodec;
use candid::Principal;
use cbor2::Cbor;
use dmsg_types::{
    agent::*, billing::CommercialReservation, cose::*, handle::*, membership::*, user::*, *,
};
use icrc_ledger_types::icrc1::account::Account;
use serde_bytes::{ByteArray, ByteBuf};
use std::collections::BTreeMap;

/// Declare a compact representation. Fields marked `as codec` convert through
/// their own [`StableCodec`]; all other fields are cloned unchanged.
macro_rules! stable_struct {
    (@to $value:expr) => {
        $value.clone()
    };
    (@to $value:expr, codec) => {
        StableCodec::to_repr(&$value)
    };
    (@from $value:expr) => {
        $value
    };
    (@from $value:expr, codec) => {
        StableCodec::from_repr($value)
    };
    ($repr:ident => $domain:ident { $($(#[$meta:meta])* $key:literal => $field:ident: $ty:ty $(as $codec:ident)?),+ $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Cbor)]
        pub struct $repr {
            $(
                #[cbor(key = $key)]
                $(#[$meta])*
                pub $field: $ty,
            )+
        }

        impl StableCodec for $domain {
            type Repr = $repr;

            fn to_repr(&self) -> Self::Repr {
                $repr {
                    $($field: stable_struct!(@to self.$field $(, $codec)?),)+
                }
            }

            fn from_repr(repr: Self::Repr) -> Self {
                Self {
                    $($field: stable_struct!(@from repr.$field $(, $codec)?),)+
                }
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AccountRepr {
    #[cbor(key = 1)]
    pub owner: Principal,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subaccount: Option<Hash>,
}

impl StableCodec for Account {
    type Repr = AccountRepr;

    fn to_repr(&self) -> Self::Repr {
        AccountRepr {
            owner: self.owner,
            subaccount: self.subaccount.map(Hash::new),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            owner: repr.owner,
            subaccount: repr.subaccount.map(Hash::into_array),
        }
    }
}

#[cfg(any(feature = "full", feature = "cose"))]
stable_struct!(BudgetRepr => Budget {
    1 => day: u64,
    2 => executions: u32,
    3 => cycles: u128,
});

stable_struct!(DeviceInputRepr => DeviceInput {
    1 => device_id: Hash,
    2 => signing_pub: Hash,
    3 => hpke_pub: Hash,
    4 => role: ControllerRole,
    5 => capabilities: Vec<Capability>,
});

stable_struct!(DeviceRepr => Device {
    1 => input: DeviceInputRepr as codec,
    2 => added_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    3 => added_by: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => revoked_at: Option<u64>,
    5 => next_sequence: u64,
});

stable_struct!(ContentRootRefRepr => ContentRootRef {
    1 => generation: u64,
    2 => suite: String,
    6 => bundle_digest: Hash,
    8 => recipients_digest: Hash,
    9 => body_digest: Hash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    10 => recovery_enabled: Option<bool>,
});

stable_struct!(RootReservationRepr => RootReservation {
    1 => op_id: OpId,
    2 => expected_generation: u64,
    3 => generation: u64,
    4 => security_epoch: u64,
    5 => expires_at: u64,
});

stable_struct!(SensitivePolicyRepr => SensitivePolicy {
    1 => frozen: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    2 => allowed_purposes: Vec<KeyPurpose>,
    3 => daily_executions: u32,
});

stable_struct!(OperationReceiptRepr => OperationReceipt {
    1 => id: OpId,
    2 => digest: Hash,
    3 => account_version: u64,
});

stable_struct!(RecoveryRequestRepr => RecoveryRequest {
    1 => op_id: OpId,
    2 => new_auth: Principal,
    3 => device: DeviceInputRepr as codec,
    5 => expires_at: u64,
});

stable_struct!(PendingRecoveryRepr => PendingRecovery {
    1 => request: RecoveryRequestRepr as codec,
    2 => execute_after: u64,
});

stable_struct!(HandleIntentRepr => HandleIntent {
    1 => handle_canister: Principal,
    2 => action: HandleAction,
    3 => account_id: AccountId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => target_account: Option<AccountId>,
    5 => handle: String,
    6 => expected_version: u64,
    7 => op_id: OpId,
    8 => terms_digest: Hash,
});

stable_struct!(HandleInitRepr => HandleInit {
    2 => ledger: Principal,
    3 => ledger_fee: u128,
    4 => max_pending: u32,
    5 => governance: Principal,
    6 => environment: Environment,
    7 => issuer_namespace: String,
    8 => user_homes: Vec<Principal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    9 => registration_homes: Vec<Principal>,
    10 => revenue: AccountRepr as codec,
});

stable_struct!(LegacySnapshotRepr => LegacySnapshot {
    1 => source_canister: Principal,
    2 => snapshot_id: Hash,
    3 => freeze_version: u64,
    4 => event_tip: Hash,
    5 => count: u64,
    6 => entries_digest: Hash,
});

stable_struct!(LegacyReservationRepr => LegacyReservation {
    1 => handle: String,
    2 => legacy_owner: Principal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    3 => legacy_name_principal: Option<Principal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    4 => frozen_admins: Vec<Principal>,
    5 => quarantined: bool,
});

stable_struct!(HandleRecordRepr => HandleRecord {
    1 => handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    5 => display_handle: Option<String>,
    2 => owner_account: AccountId,
    3 => version: u64,
    4 => event_tip: Hash,
});

stable_struct!(HandleEventRepr => HandleEvent {
    1 => sequence: u64,
    2 => previous: Hash,
    3 => handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => from: Option<AccountId>,
    5 => to: AccountId,
    6 => version: u64,
    7 => at: u64,
    8 => legacy_snapshot: Hash,
});

stable_struct!(SnapshotProgressRepr => SnapshotProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    1 => snapshot: Option<LegacySnapshotRepr> as codec,
    2 => imported: u64,
    3 => rolling_digest: Hash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => last_handle: Option<String>,
    5 => sealed: bool,
});

stable_struct!(RegistrationRepr => Registration {
    1 => intent: HandleIntentRepr as codec,
    2 => payer: AccountRepr as codec,
    3 => fee: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => display_handle: Option<String>,
});

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct HandleOperationRepr {
    #[cbor(key = 1)]
    pub registration: RegistrationRepr,
    #[cbor(key = 2)]
    pub digest: Hash,
    #[cbor(key = 3)]
    pub phase: HandlePhase,
    #[cbor(key = 4)]
    pub amount: u128,
    #[cbor(key = 5)]
    pub created_at: u64,
    #[cbor(key = 7)]
    pub memo: Hash,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_block: Option<u64>,
    #[cbor(key = 9)]
    pub payee: AccountRepr,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire_at: Option<u64>,
}

impl StableCodec for HandleOperation {
    type Repr = HandleOperationRepr;

    fn to_repr(&self) -> Self::Repr {
        HandleOperationRepr {
            registration: self.registration.to_repr(),
            digest: self.digest,
            phase: self.phase.clone(),
            amount: self.amount,
            created_at: self.created_at,
            memo: self.memo,
            ledger_block: self.ledger_block,
            payee: self.payee.to_repr(),
            retire_at: None,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            registration: Registration::from_repr(repr.registration),
            digest: repr.digest,
            phase: repr.phase,
            amount: repr.amount,
            created_at: repr.created_at,
            memo: repr.memo,
            ledger_block: repr.ledger_block,
            payee: Account::from_repr(repr.payee),
        }
    }
}

stable_struct!(CommercialReservationRepr => CommercialReservation {
    1 => reservation_id: Hash,
    2 => month_utc: u32,
    3 => units: u64,
    4 => weight_policy_version: u64,
    5 => business_revision: u64,
    6 => lease_revision: u64,
    7 => valid_until_ms: u64,
});

stable_struct!(ExecutionGrantRepr => ExecutionGrant {
    1 => account_id: AccountId,
    2 => home_user: Principal,
    3 => home_cose: Principal,
    4 => request_id: OpId,
    5 => execution_sequence: u64,
    6 => security_epoch: u64,
    7 => device_id: Hash,
    8 => device_sequence: u64,
    9 => approved_at: u64,
    10 => expires_at: u64,
    14 => generation: u64,
    15 => transport_key: ByteArray<48>,
    12 => max_cycles: u128,
});

stable_struct!(SignedArtifactRepr => SignedArtifact {
    1 => cose_sign1: ByteBuf,
    2 => cose_key: ByteBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    3 => pq_cose_key: Option<ByteBuf>,
});

stable_struct!(KeyDescriptorRepr => KeyDescriptor {
    2 => account_id: AccountId,
    5 => home_cose: Principal,
    6 => master_key_name: String,
    7 => environment: Environment,
    8 => derivation_version: u16,
    9 => key_generation: u64,
    10 => public_key: ByteBuf,
    11 => public_key_fingerprint: Hash,
});

stable_struct!(EncryptedRootKeyRepr => EncryptedRootKey {
    3 => encrypted_key: ByteBuf,
    2 => key: KeyDescriptorRepr as codec,
});

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub enum ExecutionOutcomeRepr {
    Authorized,
    Executing,
    Completed(EncryptedRootKeyRepr),
    Failed(Error),
    Unknown(Error),
    ResultExpired,
}

impl StableCodec for ExecutionOutcome {
    type Repr = ExecutionOutcomeRepr;

    fn to_repr(&self) -> Self::Repr {
        match self {
            Self::Authorized => ExecutionOutcomeRepr::Authorized,
            Self::Executing => ExecutionOutcomeRepr::Executing,
            Self::Completed(output) => ExecutionOutcomeRepr::Completed(output.to_repr()),
            Self::Failed(error) => ExecutionOutcomeRepr::Failed(error.clone()),
            Self::Unknown(error) => ExecutionOutcomeRepr::Unknown(error.clone()),
            Self::ResultExpired => ExecutionOutcomeRepr::ResultExpired,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            ExecutionOutcomeRepr::Authorized => Self::Authorized,
            ExecutionOutcomeRepr::Executing => Self::Executing,
            ExecutionOutcomeRepr::Completed(output) => {
                Self::Completed(EncryptedRootKey::from_repr(output))
            }
            ExecutionOutcomeRepr::Failed(error) => Self::Failed(error),
            ExecutionOutcomeRepr::Unknown(error) => Self::Unknown(error),
            ExecutionOutcomeRepr::ResultExpired => Self::ResultExpired,
        }
    }
}

stable_struct!(ExecutionResultRepr => ExecutionResult {
    1 => request_id: OpId,
    2 => outcome: ExecutionOutcomeRepr as codec,
    3 => cycles_cost_upper_bound: u128,
    #[serde(default, skip_serializing_if = "is_zero")]
    4 => cycles_charged: u128,
});

/// `skip_serializing_if` predicate of a defaulted integer key: zero is omitted.
pub fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

stable_struct!(MasterKeyRepr => MasterKey {
    2 => key_name: String,
    3 => expected_fingerprint: Hash,
});

stable_struct!(CoseInitRepr => CoseInit {
    1 => issuer_namespace: String,
    2 => environment: Environment,
    3 => executing_canister: Principal,
    9 => user_homes: Vec<Principal>,
    5 => derivation_version: u16,
    11 => master: MasterKeyRepr as codec,
    7 => daily_executions: u32,
    8 => daily_cycles: u128,
    10 => governance: Principal,
});

stable_struct!(KeyStateRepr => KeyState {
    1 => config: CoseInitRepr as codec,
    2 => initialization: Initialization,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    5 => fingerprint: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    4 => error: Option<String>,
});

// Keep key 5 (`payment_canister`) in UserInitRepr so existing mainnet `dmsg_user`
// stable Config records continue to decode losslessly.
#[allow(deprecated)]
mod user_init_codec {
    use super::*;
    stable_struct!(UserInitRepr => UserInit {
        8 => commerce_canister: Principal,
        9 => membership_canister: Principal,
        1 => environment: Environment,
        2 => issuer_namespace: String,
        3 => home_cose: Principal,
        4 => handle_canister: Principal,
        5 => payment_canister: Principal,
        6 => max_accounts: u64,
        7 => daily_new_accounts: u32,
        10 => principal_origin: String,
        11 => directory_canister: Principal,
        12 => governance: Principal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        13 => admission_key: Option<Hash>,
    });
}
pub use user_init_codec::UserInitRepr;

stable_struct!(HostedControllerRepr => HostedController {
    1 => generation: u32,
    2 => public_key: Hash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    3 => name: Option<String>,
    4 => valid_from: u64,
    5 => delegation: DelegationAuthority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    7 => retired_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    8 => invalid_from: Option<u64>,
});

stable_struct!(PrincipalStateRepr => PrincipalState {
    // User schema 14 predates display metadata. Decode it lazily without
    // rewriting accounts, controller records or publication versions.
    #[serde(default = "empty_principal_metadata")]
    5 => metadata: serde_bytes::ByteBuf,
    1 => principal_type: PrincipalType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    2 => controllers: Vec<HostedControllerRepr> as codec,
    3 => version: u64,
    4 => updated_at: u64,
});

fn empty_principal_metadata() -> ByteBuf {
    b"{}".to_vec().into()
}

stable_struct!(BeneficiaryRepr => Beneficiary {
    1 => product_id: String,
    2 => authority_canister: Principal,
    3 => subject_schema: String,
    4 => subject_bytes: ByteBuf,
});

pub fn map_to_repr<K, V>(values: &BTreeMap<K, V>) -> BTreeMap<K, V::Repr>
where
    K: Clone + Ord,
    V: StableCodec,
{
    values
        .iter()
        .map(|(key, value)| (key.clone(), value.to_repr()))
        .collect()
}

pub fn map_from_repr<K, V>(values: BTreeMap<K, V::Repr>) -> BTreeMap<K, V>
where
    K: Ord,
    V: StableCodec,
{
    values
        .into_iter()
        .map(|(key, value)| (key, V::from_repr(value)))
        .collect()
}

pub mod wallet;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{compact_bytes, compact_from_bytes};

    #[test]
    fn schema_14_principal_defaults_only_the_new_metadata() {
        let state = PrincipalState {
            principal_type: PrincipalType::Organization,
            metadata: b"{}".to_vec().into(),
            controllers: vec![HostedController {
                generation: 3,
                public_key: Hash::new([9; 32]),
                name: Some("Existing controller".into()),
                valid_from: 100,
                delegation: DelegationAuthority::Unrestricted,
                retired_at: Some(200),
                invalid_from: Some(150),
            }],
            version: 9,
            updated_at: 300,
        };
        let cbor2::Value::Map(mut fields) = cbor2::from_slice(&compact_bytes(&state)).unwrap()
        else {
            panic!("principal record")
        };
        fields.retain(|(key, _)| key != &5u64.into());
        let old = cbor2::to_vec(&cbor2::Value::Map(fields)).unwrap();
        let decoded: PrincipalState = compact_from_bytes(&old);
        assert_eq!(decoded, state);
        assert_eq!(
            compact_from_bytes::<PrincipalState>(&compact_bytes(&decoded)),
            state
        );
    }

    fn integer_fields(value: &cbor2::Value) {
        let cbor2::Value::Map(fields) = value else {
            panic!("expected a compact record")
        };
        assert!(
            fields
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Integer(_)))
        );
    }

    fn field(value: &cbor2::Value, key: u64) -> Option<&cbor2::Value> {
        let cbor2::Value::Map(fields) = value else {
            panic!("expected a compact record")
        };
        fields
            .iter()
            .find(|(k, _)| *k == key.into())
            .map(|(_, v)| v)
    }

    #[test]
    fn commercial_reservation_and_grant_are_compact() {
        let reservation = CommercialReservation {
            reservation_id: Hash::new([1; 32]),
            month_utc: 202609,
            units: 1,
            weight_policy_version: 1,
            business_revision: 1,
            lease_revision: 2,
            valid_until_ms: 1_800_000_060_000,
        };
        assert_eq!(compact_bytes(&reservation).len(), 60);
        assert_eq!(
            compact_from_bytes::<CommercialReservation>(&compact_bytes(&reservation)),
            reservation
        );
        let grant = ExecutionGrant {
            account_id: AccountId([1; 12]),
            home_user: Principal::from_slice(&[1]),
            home_cose: Principal::from_slice(&[2]),
            request_id: Hash::new([2; 32]),
            execution_sequence: 1,
            security_epoch: 1,
            device_id: Hash::new([3; 32]),
            device_sequence: 1,
            approved_at: 1,
            expires_at: 2,
            max_cycles: 100,
            generation: 1,
            transport_key: ByteArray::new([1; 48]),
        };
        let value: cbor2::Value = cbor2::from_slice(&compact_bytes(&grant)).unwrap();
        integer_fields(&value);
        assert!(field(&value, 15).is_some());
        assert_eq!(
            compact_from_bytes::<ExecutionGrant>(&compact_bytes(&grant)),
            grant
        );
    }
}
