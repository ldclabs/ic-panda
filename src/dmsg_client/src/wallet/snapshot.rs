//! Wallet state from certified reads or frozen approvals, including pre-1.2 members.
//! Keep its original encoding: the job's approved digest covers that snapshot.

use crate::codec::{canonical, decode};
use crate::workspace::MAX_PRIVATE;
use cbor2::{RawValue, Value};
use dmsg_types::{Error, Result, ensure, wallet::WalletView};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};

/// Original wallet bytes and their validated projection. Decoding alone grants
/// no authority: live reads must verify their certificate before decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletSnapshot {
    encoded: RawValue,
    view: WalletView,
}

impl From<WalletView> for WalletSnapshot {
    fn from(view: WalletView) -> Self {
        let encoded = RawValue::new(canonical(&view)).expect("canonical CBOR");
        Self { encoded, view }
    }
}

impl WalletSnapshot {
    /// The state shown when the request was made; never execution authority.
    pub fn view(&self) -> &WalletView {
        &self.view
    }

    pub(super) fn into_view(self) -> WalletView {
        self.view
    }
}

impl Serialize for WalletSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            let value: Value = self.encoded.deserialized().map_err(ser::Error::custom)?;
            return value.serialize(serializer);
        }
        self.encoded.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WalletSnapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let (mut value, hint) = if deserializer.is_human_readable() {
            (Value::deserialize(deserializer)?, 0)
        } else {
            let raw = RawValue::deserialize(deserializer)?;
            if let Ok(view) = decode::<WalletView>(raw.as_bytes(), MAX_PRIVATE) {
                return Ok(Self { encoded: raw, view });
            }
            let hint = raw.as_bytes().len();
            (raw.deserialized().map_err(de::Error::custom)?, hint)
        };
        let mut encoded = Vec::with_capacity(hint);
        cbor2::to_canonical_vec_into(&value, &mut encoded).map_err(de::Error::custom)?;
        let changed = project_members(&mut value).map_err(de::Error::custom)?;
        // Retain the normal strict typed check: unknown or changed fields,
        // invalid Principals, duplicate keys and malformed bindings still fail.
        let view = if changed {
            let mut projected = Vec::with_capacity(encoded.len());
            cbor2::to_canonical_vec_into(&value, &mut projected).map_err(de::Error::custom)?;
            decode(&projected, MAX_PRIVATE).map_err(de::Error::custom)?
        } else {
            decode(&encoded, MAX_PRIVATE).map_err(de::Error::custom)?
        };
        let encoded = RawValue::new(encoded).map_err(de::Error::custom)?;
        Ok(Self { encoded, view })
    }
}

fn project_members(value: &mut Value) -> Result<bool> {
    let Value::Map(fields) = value else {
        return Err(Error::IntegrityFailed);
    };
    let members = fields
        .iter_mut()
        .find(|(key, _)| key == &Value::Text("members".into()))
        .map(|(_, value)| value)
        .ok_or(Error::IntegrityFailed)?;
    let Value::Array(members) = members else {
        return Err(Error::IntegrityFailed);
    };
    let mut changed = false;
    for member in members {
        let Value::Map(fields) = member else {
            return Err(Error::IntegrityFailed);
        };
        let Some(at) = fields
            .iter()
            .position(|(key, _)| key == &Value::Text("principals".into()))
        else {
            continue;
        };
        ensure(
            !fields
                .iter()
                .any(|(key, _)| key == &Value::Text("bindings".into())),
            Error::IntegrityFailed,
        )?;
        let (key, principals) = &mut fields[at];
        let Value::Array(values) = principals else {
            return Err(Error::IntegrityFailed);
        };
        // Old snapshots recorded neither device IDs nor binding times.
        // The absent device and zero timestamp do not assert either fact.
        *principals = Value::Array(
            values
                .iter()
                .map(|principal| {
                    Value::Map(vec![
                        (Value::Text("principal".into()), principal.clone()),
                        (Value::Text("device".into()), Value::Null),
                        (Value::Text("bound_at_ms".into()), Value::Integer(0.into())),
                    ])
                })
                .collect(),
        );
        *key = Value::Text("bindings".into());
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
