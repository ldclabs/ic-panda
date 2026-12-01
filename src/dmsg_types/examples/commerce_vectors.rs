//! Deterministic public interoperability fixtures; every private key is a
//! fixed test seed. Run through scripts/verify-dmsg-vectors.mjs independently.
use candid::Principal;
use dmsg_protocol::billing::*;
use dmsg_protocol::*;
use dmsg_types::{billing::*, *};

#[path = "../tests/support/commerce.rs"]
mod commerce;
mod support;
use support::vector;

fn main() {
    let b = beneficiary(Principal::from_slice(&[1]), &AccountId([1; 12]));
    let mut values = vec![
        vector("beneficiary", canonical(&b)),
        vector(
            "entitlement_key",
            canonical(&(1u8, "dmsg/commerce/entitlement-key/v1", &b)),
        ),
        vector(
            "catalog_key",
            canonical(&(1u8, "dmsg/commerce/catalog-key/v1", "dmsg")),
        ),
        vector("plans", canonical(&default_plans(1))),
    ];
    assert_eq!(
        sha256(&canonical(&(1u8, "dmsg/commerce/entitlement-key/v1", &b))),
        entitlement_key(&b)
    );
    for (cents, num, den) in [
        (1000u64, 5000u128, 1u128),
        (1, 1, 3),
        (20000, u64::MAX as u128, u64::MAX as u128),
    ] {
        values.push(vector(
            &format!("panda_{cents}_{num}_{den}"),
            canonical(&(
                cents,
                num,
                den,
                8u8,
                dmsg_protocol::integration::required_panda_stake(
                    u128::from(cents) * 10_000,
                    num,
                    den,
                )
                .unwrap(),
            )),
        ));
    }
    for month in [202402, 202609, 202612] {
        let (a, b) = month_bounds(month).unwrap();
        let segments = vec![
            MonthSegment {
                start_ms: a,
                end_ms: a + (b - a) / 2,
                monthly_units: 3,
                source_contract_id: None,
            },
            MonthSegment {
                start_ms: a + (b - a) / 2,
                end_ms: b,
                monthly_units: 50,
                source_contract_id: Some(Hash::new([9; 32])),
            },
        ];
        values.push(vector(
            &format!("month_{month}"),
            canonical(&(
                month,
                a,
                b,
                &segments,
                monthly_allowance(month, a, &segments).unwrap(),
            )),
        ));
    }
    for start in [1_709_208_000_123u64, 1_800_000_000_000] {
        values.push(vector(
            &format!("year_{start}"),
            canonical(&(start, next_year(start).unwrap())),
        ));
    }
    let q = commerce::checkout();
    values.push(vector(
        "checkout_terms_v2",
        canonical(&(1u8, "dmsg/checkout/quote/v2", &q)),
    ));
    values.push(vector(
        "panda_application_v2",
        canonical(&(1u8, "dmsg/panda/application/v2", commerce::terms())),
    ));
    let request_id = execution_request_id(&AccountId([1; 12]), 1, Hash::new([21; 32]), 0);
    let grant = dmsg_types::cose::ExecutionGrant {
        account_id: AccountId([1; 12]),
        home_user: Principal::from_slice(&[1]),
        home_cose: Principal::from_slice(&[22]),
        request_id,
        execution_sequence: 1,
        security_epoch: 1,
        device_id: Hash::new([21; 32]),
        device_sequence: 0,
        approved_at: 1_800_000_000_000,
        expires_at: 1_800_000_060_000,
        generation: 3,
        transport_key: ic_bls12_381::G1Affine::generator().to_compressed().into(),
        max_cycles: 70_000_000_000,
    };
    values.push(vector(
        "execution_grant_v4",
        canonical(&(1u8, "dmsg/cose-execution/v4", &grant)),
    ));
    println!("{}", serde_json::to_string_pretty(&values).unwrap());
}
