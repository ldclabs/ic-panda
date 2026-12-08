use crate::http::CertMigration;
use crate::store::{Config, Record};
use candid::Principal;
use cbor2::Cbor;
use dmsg_runtime::storage::StableCodec;
use dmsg_types::{agent::*, *};
use serde_bytes::ByteBuf;

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct DirectoryInitRepr {
    #[cbor(key = 1)]
    pub environment: Environment,
    #[cbor(key = 2)]
    pub issuer_namespace: String,
    #[cbor(key = 3)]
    pub user_homes: Vec<Principal>,
    #[cbor(key = 4)]
    pub principal_origin: String,
    #[cbor(key = 5)]
    pub controller_source: String,
    #[cbor(key = 10)]
    pub delegation_service: String,
    #[cbor(key = 7)]
    pub profile_url_prefix: String,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_domains: Vec<String>,
    #[cbor(key = 9)]
    pub governance: Principal,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct DirectoryLimitsRepr {
    #[cbor(key = 1)]
    pub max_publications: u64,
    #[cbor(key = 2)]
    pub min_liquid_cycles: u128,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Cbor)]
pub struct CertMigrationRepr {
    /// `0 = Legacy`, `1 = Migrating`, `2 = Ready`.
    #[cbor(key = 1)]
    pub state: u8,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<ByteBuf>,
}

impl CertMigrationRepr {
    fn from_domain(mode: &CertMigration) -> Self {
        match mode {
            CertMigration::Legacy => Self {
                state: 0,
                cursor: None,
            },
            CertMigration::Migrating { cursor } => Self {
                state: 1,
                cursor: cursor.as_ref().map(|c| ByteBuf::from(c.clone())),
            },
            CertMigration::Ready => Self {
                state: 2,
                cursor: None,
            },
        }
    }

    fn into_domain(self) -> CertMigration {
        match self.state {
            0 => CertMigration::Legacy,
            1 => CertMigration::Migrating {
                cursor: self.cursor.map(ByteBuf::into_vec),
            },
            2 => CertMigration::Ready,
            state => panic!("invalid cert migration state {state}"),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_legacy(value: &CertMigrationRepr) -> bool {
    value.state == 0 && value.cursor.is_none()
}

fn account_cursor_to_bytes(cursor: Option<[u8; 12]>) -> Option<ByteBuf> {
    cursor.map(|c| ByteBuf::from(c.to_vec()))
}

fn account_cursor_from_bytes(cursor: Option<ByteBuf>) -> Option<[u8; 12]> {
    cursor.map(|c| {
        c.into_vec()
            .try_into()
            .expect("12-byte account migration cursor")
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ConfigRepr {
    #[cbor(key = 1)]
    pub schema: u16,
    #[cbor(key = 2)]
    pub init: DirectoryInitRepr,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<DirectoryLimitsRepr>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paused_homes: Vec<Principal>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub records_migrated: bool,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_legacy")]
    pub http_cert_migration: CertMigrationRepr,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "is_legacy")]
    pub doc_cert_migration: CertMigrationRepr,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub doc_backfill_active: bool,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_backfill_cursor: Option<ByteBuf>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub http_recertify_active: bool,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_recertify_cursor: Option<ByteBuf>,
}

impl StableCodec for Config {
    type Repr = ConfigRepr;

    fn to_repr(&self) -> Self::Repr {
        let init = &self.init;
        ConfigRepr {
            schema: self.schema,
            init: DirectoryInitRepr {
                environment: init.environment.clone(),
                issuer_namespace: init.issuer_namespace.clone(),
                user_homes: init.user_homes.clone(),
                principal_origin: init.principal_origin.clone(),
                controller_source: init.controller_source.clone(),
                delegation_service: init.delegation_service.clone(),
                profile_url_prefix: init.profile_url_prefix.clone(),
                custom_domains: init.custom_domains.clone(),
                governance: init.governance,
            },
            limits: Some(DirectoryLimitsRepr {
                max_publications: self.limits.max_publications,
                min_liquid_cycles: self.limits.min_liquid_cycles,
            }),
            paused_homes: self.paused_homes.clone(),
            records_migrated: self.records_migrated,
            http_cert_migration: CertMigrationRepr::from_domain(&self.http_cert_migration),
            doc_cert_migration: CertMigrationRepr::from_domain(&self.doc_cert_migration),
            doc_backfill_active: self.doc_backfill_active,
            doc_backfill_cursor: account_cursor_to_bytes(self.doc_backfill_cursor),
            http_recertify_active: self.http_recertify_active,
            http_recertify_cursor: account_cursor_to_bytes(self.http_recertify_cursor),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        let init = repr.init;
        Self {
            schema: repr.schema,
            init: DirectoryInit {
                environment: init.environment,
                issuer_namespace: init.issuer_namespace,
                user_homes: init.user_homes,
                principal_origin: init.principal_origin,
                controller_source: init.controller_source,
                delegation_service: init.delegation_service,
                profile_url_prefix: init.profile_url_prefix,
                custom_domains: init.custom_domains,
                governance: init.governance,
            },
            limits: repr
                .limits
                .map_or_else(DirectoryLimits::default, |l| DirectoryLimits {
                    max_publications: l.max_publications,
                    min_liquid_cycles: l.min_liquid_cycles,
                }),
            paused_homes: repr.paused_homes,
            records_migrated: repr.records_migrated,
            http_cert_migration: repr.http_cert_migration.into_domain(),
            doc_cert_migration: repr.doc_cert_migration.into_domain(),
            doc_backfill_active: repr.doc_backfill_active,
            doc_backfill_cursor: account_cursor_from_bytes(repr.doc_backfill_cursor),
            http_recertify_active: repr.http_recertify_active,
            http_recertify_cursor: account_cursor_from_bytes(repr.http_recertify_cursor),
        }
    }
}

/// Legacy schema 6/7 record CBOR layout in `memory(1)`.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct RecordRepr {
    #[cbor(key = 1)]
    pub home_user: Principal,
    #[cbor(key = 2)]
    pub version: u64,
    #[cbor(key = 3)]
    pub updated_at: u64,
    #[cbor(key = 4)]
    pub state_digest: Hash,
    #[cbor(key = 5)]
    pub document: ByteBuf,
    #[cbor(key = 6)]
    pub document_digest: Hash,
}

impl StableCodec for Record {
    type Repr = RecordRepr;

    fn to_repr(&self) -> Self::Repr {
        RecordRepr {
            home_user: self.home_user,
            version: self.version,
            updated_at: self.updated_at,
            state_digest: self.state_digest,
            document_digest: self.document_digest,
            document: self.document.clone(),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            home_user: repr.home_user,
            version: repr.version,
            updated_at: repr.updated_at,
            state_digest: repr.state_digest,
            document_digest: repr.document_digest,
            document: repr.document,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};

    #[derive(Cbor)]
    struct LegacyConfigRepr {
        #[cbor(key = 1)]
        schema: u16,
        #[cbor(key = 2)]
        init: DirectoryInitRepr,
    }

    fn sample_init() -> DirectoryInit {
        DirectoryInit {
            environment: Environment::Staging,
            issuer_namespace: "https://dmsg.test/u/".into(),
            user_homes: vec![Principal::from_slice(&[1]), Principal::from_slice(&[2])],
            principal_origin: "https://id.dmsg.test".into(),
            controller_source: "https://dmsg.test".into(),
            delegation_service: "https://api.dmsg.test".into(),
            profile_url_prefix: "https://dmsg.test/".into(),
            custom_domains: vec![],
            governance: Principal::from_slice(&[3]),
        }
    }

    #[test]
    fn config_roundtrip_preserves_all_fields_and_empty_domains() {
        let mut config = Config::fresh(sample_init());
        config.limits = DirectoryLimits {
            max_publications: 123_456,
            min_liquid_cycles: 999,
        };
        config.paused_homes = vec![Principal::from_slice(&[2])];
        config.http_cert_migration = CertMigration::Migrating {
            cursor: Some(b"abc".to_vec()),
        };
        config.http_recertify_active = true;
        config.http_recertify_cursor = Some([4; 12]);
        for domains in [vec![], vec!["id.dmsg.test".into(), "id2.dmsg.test".into()]] {
            config.init.custom_domains = domains;
            let bytes = compact_bytes(&config);
            let decoded: Config = compact_from_bytes(&bytes);
            assert_eq!(decoded, config);
            assert_eq!(compact_bytes(&decoded), bytes);
        }
    }

    #[test]
    fn legacy_schema7_config_decodes_with_defaults() {
        let init = sample_init();
        let legacy = LegacyConfigRepr {
            schema: 7,
            init: DirectoryInitRepr {
                environment: init.environment.clone(),
                issuer_namespace: init.issuer_namespace.clone(),
                user_homes: init.user_homes.clone(),
                principal_origin: init.principal_origin.clone(),
                controller_source: init.controller_source.clone(),
                delegation_service: init.delegation_service.clone(),
                profile_url_prefix: init.profile_url_prefix.clone(),
                custom_domains: vec!["id.dmsg.test".into()],
                governance: init.governance,
            },
        };
        let bytes = cbor2::to_vec(&legacy).unwrap();
        let decoded: Config = compact_from_bytes(&bytes);
        assert_eq!(decoded.schema, 7);
        assert_eq!(decoded.limits, DirectoryLimits::default());
        assert!(decoded.paused_homes.is_empty());
        assert!(!decoded.records_migrated);
        assert_eq!(decoded.http_cert_migration, CertMigration::Legacy);
        assert_eq!(decoded.doc_cert_migration, CertMigration::Legacy);
        assert!(!decoded.doc_backfill_active);
        assert!(!decoded.http_recertify_active);
    }

    #[test]
    fn record_roundtrip_preserves_exact_body_and_both_digests() {
        let document = br#"{"controllers":[],"type":"person"}"#.to_vec();
        let record = Record {
            home_user: Principal::from_slice(&[1]),
            version: 42,
            updated_at: 1_790_000_000_000,
            state_digest: Hash::new([7; 32]),
            document_digest: dmsg_protocol::sha256(&document),
            document: document.into(),
        };
        let bytes = compact_bytes(&record);
        let decoded: Record = compact_from_bytes(&bytes);
        assert_eq!(decoded, record);
        assert_eq!(
            decoded.document_digest,
            dmsg_protocol::sha256(&decoded.document)
        );
        assert_eq!(compact_bytes(&decoded), bytes);
    }
}
