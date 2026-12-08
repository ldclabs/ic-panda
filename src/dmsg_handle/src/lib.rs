//! Reference implementation; public records are defined by dmsg_types.
mod api;
mod calls;
mod stable_codec;
mod store;

#[allow(unused_imports)]
use api::PreEncoded;
use candid::Principal;
use dmsg_runtime::admin::Validation;
#[allow(unused_imports)]
use dmsg_types::{AccountId, CertifiedBatch, Hash, Result as HandleResult, handle::*};
use icrc_ledger_types::icrc1::account::Account;

ic_cdk::export_candid!();
