//! The inbox and direct letters (implementation design §10).
//!
//! A recipient publishes a contact policy at the relay: closed, contacts
//! only, or free, with an inbox HPKE key (and optional companion X-Wing key)
//! its devices hold. The key is a synced content object, so every device of
//! the account opens letters.
//!
//! A sender seals a letter to the recipient's key and submits it. Every
//! step is journaled: a lost reply is reconciled by its order or request ID
//! and never submits twice.

pub(crate) mod maintenance;
mod operations;
pub use operations::{configure, mark, mark_contact, order, send};

use crate::client::Client;
use crate::cloud::{Evidence, sign_command};
use crate::codec::{MAX_RECORD, b64, canonical, decode, sha256, unb64};
use crate::crypto::{HpkeEnvelope, hpke_open, hpke_public, hpke_seal, random_key};
use crate::evidence::Trust;
use crate::hold::Hold;
use crate::now_ms;
use crate::pqc::{
    XWING_ENC_LEN, XWING_PUBLIC_LEN, XWING_SUITE, XWingEnvelope, xwing_open, xwing_public,
    xwing_seal, xwing_validate_public,
};
use crate::upload::random_hex;
use dmsg_types::{AccountId, Error, Result, ensure, ensure_valid};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;
use zeroize::Zeroizing;

/// Content kind of an inbox key.
pub const INBOX_KEY: &str = "inbox";
/// Content kind of the companion post-quantum inbox key, stored separately so
/// older devices decoding `InboxKey` with `deny_unknown_fields` stay unaffected.
pub const INBOX_PQ_KEY: &str = "inbox_pq";
/// Largest letter text in bytes.
pub const MAX_LETTER: usize = 6000;
const JOURNAL: &str = "inbox-job:";
const LETTER: &str = "inbox-letter:";
const CURSOR: &str = "inbox-cursor";
const UNREAD: &str = "inbox-unread";

const POLICY: &str = "dmsg/inbox/policy/v1";
const PQ_KEY: &str = "dmsg/inbox/pq-key/v1";
const CONTACT: &str = "dmsg/inbox/contact/v1";

/// An inbox key as the account syncs it (v1 schema preserved unchanged for old devices).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct InboxKey {
    pub(crate) format: String,
    pub(crate) version: u64,
    #[serde(rename = "rootGeneration")]
    pub(crate) root_generation: u64,
    pub(crate) seed: String,
}

/// Companion post-quantum X-Wing inbox key stored in its own `INBOX_PQ_KEY` object.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct InboxPqKey {
    pub(crate) format: String,
    pub(crate) version: u64,
    #[serde(rename = "rootGeneration")]
    pub(crate) root_generation: u64,
    pub(crate) seed: String,
}

/// Single-layer binary CBOR post-quantum inbox envelope (`v == 2`).
///
/// For a maximum 6,000 B letter, the encoded CBOR stays ~7,170 B (<= 8,192 B).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InboxPqEnvelope {
    /// Envelope version (`2`).
    pub v: u8,
    /// 1,120-byte X-Wing encapsulated key.
    #[serde(with = "serde_bytes")]
    pub enc: Vec<u8>,
    /// AES-256-GCM ciphertext and 16-byte tag.
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

/// The object ID of an inbox key version, hex.
pub fn key_object(account: &str, version: u64) -> String {
    hex::encode(*sha256(&canonical(&("dmsg/inbox-key/1", account, version))))
}

/// The object ID of a companion post-quantum inbox key version, hex.
pub fn pq_key_object(account: &str, version: u64) -> String {
    hex::encode(*sha256(&canonical(&(
        "dmsg/inbox-pq-key/1",
        account,
        version,
    ))))
}

/// The classical v1 HPKE context of a letter.
pub fn letter_context<'a>(
    sender: &'a str,
    recipient: &'a str,
    order: &'a str,
    version: u64,
) -> (&'static str, &'a str, &'a str, &'a str, u64) {
    ("dmsg/inbox-envelope/1", sender, recipient, order, version)
}

/// The post-quantum v2 X-Wing HPKE context of a letter.
pub fn letter_context_v2<'a>(
    sender: &'a str,
    recipient: &'a str,
    order: &'a str,
    version: u64,
) -> (&'static str, &'static str, &'a str, &'a str, &'a str, u64) {
    (
        "dmsg/inbox-envelope/2",
        XWING_SUITE,
        sender,
        recipient,
        order,
        version,
    )
}

/// Seal a letter body as a single-layer binary CBOR v2 X-Wing envelope.
///
/// # Errors
/// Returns `Error::IntegrityFailed` on malformed public keys and
/// `Error::QuotaExceeded` if the encoded CBOR exceeds 8,192 bytes.
pub fn seal_letter_pq(
    recipient_pq_pub: &[u8],
    text: &str,
    sender: &str,
    recipient: &str,
    order: &str,
    version: u64,
) -> Result<Vec<u8>> {
    xwing_validate_public(recipient_pq_pub)?;
    let sealed = xwing_seal(
        recipient_pq_pub,
        &canonical(&LetterBody { text: text.into() }),
        &letter_context_v2(sender, recipient, order, version),
    )?;
    let cbor = canonical(&InboxPqEnvelope {
        v: 2,
        enc: sealed.enc,
        ciphertext: sealed.ciphertext,
    });
    ensure(cbor.len() <= 8192, Error::QuotaExceeded)?;
    Ok(cbor)
}

/// Open a single-layer binary CBOR v2 X-Wing letter envelope.
///
/// # Errors
/// Returns `Error::IntegrityFailed` on malformed envelope or decryption failure.
pub fn open_letter_pq(
    pq_seed: &[u8; 32],
    envelope_cbor: &[u8],
    sender: &str,
    recipient: &str,
    order: &str,
    version: u64,
) -> Result<String> {
    let envelope: InboxPqEnvelope = decode(envelope_cbor, 16_384)?;
    ensure(
        envelope.v == 2 && envelope.enc.len() == XWING_ENC_LEN,
        Error::IntegrityFailed,
    )?;
    let plain = xwing_open(
        pq_seed,
        &XWingEnvelope {
            enc: envelope.enc,
            ciphertext: envelope.ciphertext,
        },
        &letter_context_v2(sender, recipient, order, version),
    )?;
    let body: LetterBody = decode(&plain, 16_384)?;
    Ok(body.text)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LetterBody {
    text: String,
}

/// Who may write directly to this inbox.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContactInvitation {
    /// Invitation ID, hex.
    pub id: String,
    /// The invited account.
    pub account: String,
    /// Unix milliseconds.
    pub expires_at: u64,
}

/// A contact policy to publish.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PolicyInput {
    /// `closed`, `contacts` or `free`.
    pub mode: String,
    /// Accounts allowed to write directly.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Blocked accounts; the current list when absent.
    #[serde(default)]
    pub block: Option<Vec<String>>,
    /// Single-use contact invitations; the current ones when absent.
    #[serde(default)]
    pub invitations: Option<Vec<ContactInvitation>>,
    /// Pending letters at once; the current number, else 100, when absent.
    #[serde(default)]
    pub capacity: Option<u64>,
}

/// `dmsg/inbox/policy/v1`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PolicyPayload {
    expected_version: u64,
    prev_hash: Option<String>,
    mode: String,
    block: Vec<String>,
    allow: Vec<String>,
    invitations: Vec<ContactInvitation>,
    capacity: u64,
    inbox_key_version: u64,
    inbox_hpke_pub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inbox_pq_pub: Option<String>,
    root_generation: u64,
    key_descriptor: CoseRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pq_key_descriptor: Option<CoseRef>,
}

/// Old free policies signed an explicit null offer. Canonical CBOR verification
/// must preserve that field. New policy commands use only `PolicyPayload`.
#[derive(Serialize, Deserialize)]
struct StoredPolicy {
    #[serde(flatten)]
    rules: PolicyPayload,
    #[serde(default)]
    offer: (),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct CoseRef {
    cose_sign1: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyDescriptor {
    inbox_key_version: u64,
    inbox_hpke_pub: String,
    root_generation: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PqKeyDescriptor {
    inbox_key_version: u64,
    inbox_pq_pub: String,
    root_generation: u64,
}

/// `dmsg/inbox/contact/v1`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContactPayload {
    /// The recipient.
    pub recipient: String,
    /// Order ID, hex.
    pub order_id: String,
    /// The recipient's key version.
    pub inbox_key_version: u64,
    /// The sealed letter, base64url.
    pub ciphertext: String,
    /// A contact invitation.
    pub invitation: Option<String>,
}

/// A signed relay command in flight.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Operation {
    action: String,
    path: String,
    payload: Json,
    request_id: String,
    cose: String,
    deadline: u64,
    result: Option<Json>,
}

/// Older senders could include a payer even for a free delivery. Preserve it
/// when verifying historical signatures and decoding the outgoing journal.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct StoredContact {
    #[serde(flatten)]
    contact: ContactPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payer: Option<LegacyPayer>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
struct LegacyPayer {
    owner: String,
    subaccount: Option<String>,
}

/// A letter this account sent.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Outgoing {
    recipient: String,
    text_digest: String,
    payload: StoredContact,
    /// What the letter said, for its sender on this device; none on letters
    /// sent before it was kept. The ciphertext is sealed for the recipient.
    #[serde(default)]
    text: String,
    #[serde(default)]
    sent_at: u64,
}

/// A letter as the recipient reads it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    /// Order ID.
    pub order_id: String,
    /// The sender.
    pub sender: String,
    /// `visible` or `aborted`.
    pub state: String,
    /// The text; empty for an aborted order.
    pub text: String,
    /// Unix milliseconds.
    pub created_at: u64,
    /// Read.
    pub read: bool,
    /// Archived.
    pub archived: bool,
    /// The cose of the letter, to recognize a cached one.
    pub signed: Option<String>,
    /// Why an order was aborted.
    pub abort_reason: Option<String>,
}

impl Letter {
    fn is_unread(&self, account: &str, blocked: &BTreeSet<String>) -> bool {
        self.state == "visible"
            && !self.read
            && !self.archived
            && self.sender != account
            && !blocked.contains(&self.sender)
    }
}

/// Most pages of letters [`list`] reads before it gives up.
pub const INBOX_PAGES: usize = 10_000;

impl Client {
    fn inbox_job<T: serde::de::DeserializeOwned + Serialize>(
        &self,
        key: &str,
    ) -> Result<Option<T>> {
        self.workspace
            .private(self.keys()?, &format!("{JOURNAL}{key}"))
    }

    fn save_inbox_job<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.workspace
            .put_private(self.keys()?, &format!("{JOURNAL}{key}"), value)
    }

    /// The inbox key of `version`, created on first use under the current root;
    /// returns its classical X25519 public key and, when `with_pq` is true, its
    /// companion X-Wing public key stored in a separate `INBOX_PQ_KEY` object.
    fn inbox_key(
        &mut self,
        version: u64,
        with_pq: bool,
    ) -> Result<([u8; 32], Option<[u8; XWING_PUBLIC_LEN]>)> {
        let account = self.account()?.id.to_string();
        let generation = self.roots()?.generation;
        let id = key_object(&account, version);
        let key = match self.current(&id) {
            Ok((_, record)) => {
                let key: InboxKey =
                    decode(&record.open(self.environment(), self.roots()?)?, MAX_RECORD)?;
                key
            }
            Err(Error::NotFound) => {
                let key = InboxKey {
                    format: "dmsg-inbox-key/1".into(),
                    version,
                    root_generation: generation,
                    seed: b64(&Zeroizing::new(random_key())[..]),
                };
                let payload = Zeroizing::new(canonical(&key));
                self.write(INBOX_KEY, id, None, false, &payload, None)?;
                key
            }
            Err(error) => return Err(error),
        };
        ensure(
            key.format == "dmsg-inbox-key/1" && key.version == version,
            Error::IntegrityFailed,
        )?;
        ensure(key.root_generation == generation, Error::RekeyRequired)?;
        let seed: [u8; 32] = unb64(&key.seed)?
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        let pq_pub = if with_pq {
            let pq_id = pq_key_object(&account, version);
            let pq_key = match self.current(&pq_id) {
                Ok((_, record)) => {
                    let key: InboxPqKey =
                        decode(&record.open(self.environment(), self.roots()?)?, MAX_RECORD)?;
                    key
                }
                Err(Error::NotFound) => {
                    let key = InboxPqKey {
                        format: "dmsg-inbox-pq-key/1".into(),
                        version,
                        root_generation: generation,
                        seed: b64(&Zeroizing::new(random_key())[..]),
                    };
                    let payload = Zeroizing::new(canonical(&key));
                    self.write(INBOX_PQ_KEY, pq_id, None, false, &payload, None)?;
                    key
                }
                Err(error) => return Err(error),
            };
            ensure(
                pq_key.format == "dmsg-inbox-pq-key/1" && pq_key.version == version,
                Error::IntegrityFailed,
            )?;
            ensure(pq_key.root_generation == generation, Error::RekeyRequired)?;
            let pq_seed: [u8; 32] = unb64(&pq_key.seed)?
                .try_into()
                .map_err(|_| Error::IntegrityFailed)?;
            Some(xwing_public(&Zeroizing::new(pq_seed)))
        } else {
            None
        };
        Ok((hpke_public(&Zeroizing::new(seed)), pq_pub))
    }

    /// The inbox classical X25519 seeds of `version`: the synced key and any conflict copy.
    fn inbox_seeds(&self, version: u64) -> Result<Vec<Zeroizing<[u8; 32]>>> {
        let account = self.account()?.id.to_string();
        let id = key_object(&account, version);
        let mut records = vec![
            self.current(&id)
                .map_err(|error| match error {
                    Error::NotFound => Error::RecoveryIncomplete,
                    other => other,
                })?
                .1,
        ];
        for copy in self.workspace.store.conflicts(INBOX_KEY)? {
            if copy.item == id {
                records.push(crate::content::record(&copy)?);
            }
        }
        records
            .iter()
            .map(|record| {
                let key: InboxKey =
                    decode(&record.open(self.environment(), self.roots()?)?, MAX_RECORD)?;
                let seed: [u8; 32] = unb64(&key.seed)?
                    .try_into()
                    .map_err(|_| Error::IntegrityFailed)?;
                Ok(Zeroizing::new(seed))
            })
            .collect()
    }

    /// The inbox post-quantum X-Wing seeds of `version`: synced companion key and conflict copies.
    fn inbox_pq_seeds(&self, version: u64) -> Result<Vec<Zeroizing<[u8; 32]>>> {
        let account = self.account()?.id.to_string();
        let id = pq_key_object(&account, version);
        let mut records = vec![
            self.current(&id)
                .map_err(|error| match error {
                    Error::NotFound => Error::RecoveryIncomplete,
                    other => other,
                })?
                .1,
        ];
        for copy in self.workspace.store.conflicts(INBOX_PQ_KEY)? {
            if copy.item == id {
                records.push(crate::content::record(&copy)?);
            }
        }
        records
            .iter()
            .map(|record| {
                let key: InboxPqKey =
                    decode(&record.open(self.environment(), self.roots()?)?, MAX_RECORD)?;
                ensure(
                    key.format == "dmsg-inbox-pq-key/1" && key.version == version,
                    Error::IntegrityFailed,
                )?;
                let seed: [u8; 32] = unb64(&key.seed)?
                    .try_into()
                    .map_err(|_| Error::IntegrityFailed)?;
                Ok(Zeroizing::new(seed))
            })
            .collect()
    }

    /// This account's contact policy at the relay.
    ///
    /// # Errors
    /// Relay errors as returned.
    pub async fn inbox_policy(&mut self) -> Result<Option<Json>> {
        policy(&self.hold()).await
    }

    /// Publish a contact policy with a fresh inbox key. An identical policy
    /// already in force is returned as it is.
    ///
    /// # Errors
    /// Returns `Error::VersionConflict` when another device changed the policy
    /// meanwhile.
    pub async fn inbox_configure(&mut self, input: &PolicyInput) -> Result<Json> {
        configure(&self.hold(), input).await
    }

    /// Write to `recipient`; repeating an order returns where it stands.
    ///
    /// # Errors
    /// Returns `Error::IdempotencyConflict` when an order ID is reused for
    /// another letter.
    pub async fn inbox_send(
        &mut self,
        recipient: &AccountId,
        text: &str,
        order: Option<&str>,
        invitation: Option<&str>,
    ) -> Result<Json> {
        send(&self.hold(), recipient, text, order, invitation).await
    }

    /// An order as the relay holds it; the sender's view is checked
    /// against the letter it sent.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for an unknown order.
    pub async fn inbox_order(&mut self, recipient: &AccountId, order: &str) -> Result<Json> {
        self::order(&self.hold(), recipient, order).await
    }

    /// Letters this account sent, by order.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn inbox_outgoing(&self) -> Result<Vec<Json>> {
        self.keys()?;
        let prefix = format!("{JOURNAL}outgoing:");
        let mut list = vec![];
        for key in self.workspace.store.sealed_keys(&prefix)? {
            let outgoing: Outgoing = self
                .workspace
                .private(self.keys()?, &key)?
                .ok_or(Error::IntegrityFailed)?;
            list.push(json!({
                "order_id": &key[prefix.len()..],
                "recipient": outgoing.recipient,
                "text": outgoing.text,
                "sent_at": outgoing.sent_at,
            }));
        }
        Ok(list)
    }

    pub(crate) fn inbox_has_outgoing(&self, order: &str) -> Result<bool> {
        Ok(self
            .inbox_job::<Outgoing>(&format!("outgoing:{order}"))?
            .is_some())
    }

    /// Verify and commit a page and its cursor together. An empty page can
    /// still advance past orders that are not visible to the recipient.
    fn inbox_page_settle(&mut self, after: u64, page: &Json, trust: &Trust) -> Result<Option<u64>> {
        let me = self.account()?.id.to_string();
        let start = after;
        let mut after = after;
        let now = now_ms();
        ensure(
            self.workspace.store.meta::<u64>(CURSOR)?.unwrap_or(0) == start,
            Error::VersionConflict,
        )?;
        let entries = page["entries"].as_array().ok_or(Error::IntegrityFailed)?;
        let next = page["next_cursor"].as_u64().ok_or(Error::IntegrityFailed)?;
        ensure(next >= after, Error::IntegrityFailed)?;
        let mut changed = vec![];
        for row in entries {
            let cursor = row["cursor"].as_u64().ok_or(Error::IntegrityFailed)?;
            ensure(cursor > after && cursor <= next, Error::IntegrityFailed)?;
            let value = &row["value"];
            let order = value["order_id"]
                .as_str()
                .ok_or(Error::IntegrityFailed)?
                .to_string();
            ensure(
                crate::channel_log::is_hash(&order)
                    && value["recipient"] == me.as_str()
                    && matches!(value["state"].as_str(), Some("visible" | "aborted")),
                Error::Forbidden,
            )?;
            let cached: Option<Letter> = self
                .workspace
                .private(self.keys()?, &format!("{LETTER}{order}"))?;
            let letter = match value["state"].as_str() {
                // Relay management metadata, never an authenticated letter.
                Some("aborted") => {
                    ensure(value.get("ciphertext").is_none(), Error::IntegrityFailed)?;
                    Letter {
                        order_id: order.clone(),
                        sender: value["sender"].as_str().unwrap_or_default().into(),
                        state: "aborted".into(),
                        text: String::new(),
                        created_at: value["created_at"].as_u64().unwrap_or_default(),
                        read: value["read"] == true,
                        archived: value["archived"] == true,
                        signed: None,
                        abort_reason: value["abort_reason"].as_str().map(str::to_string),
                    }
                }
                _ => {
                    let cose = value["signed"]["cose_sign1"]
                        .as_str()
                        .ok_or(Error::IntegrityFailed)?
                        .to_string();
                    let text = match cached
                        .as_ref()
                        .filter(|l| l.signed.as_deref() == Some(&cose))
                    {
                        Some(letter) => letter.text.clone(),
                        None => {
                            let evidence: Evidence =
                                serde_json::from_value(value["evidence"].clone())
                                    .map_err(|_| Error::IntegrityFailed)?;
                            let created =
                                value["created_at"].as_u64().ok_or(Error::IntegrityFailed)?;
                            let verified: crate::evidence::Verified<StoredContact> =
                                trust.command(&cose, &evidence, created, Some(CONTACT), now)?;
                            let payload = &verified.body.payload.contact;
                            ensure(
                                value["sender"] == verified.account.to_string().as_str()
                                    && payload.order_id == order
                                    && payload.recipient == me
                                    && value["ciphertext"] == payload.ciphertext.as_str(),
                                Error::IntegrityFailed,
                            )?;
                            let raw_envelope = unb64(&payload.ciphertext)?;
                            let sender = verified.account.to_string();
                            if let Ok(pq_env) = decode::<InboxPqEnvelope>(&raw_envelope, 16_384) {
                                ensure(
                                    pq_env.v == 2 && pq_env.enc.len() == XWING_ENC_LEN,
                                    Error::IntegrityFailed,
                                )?;
                                let context = letter_context_v2(
                                    &sender,
                                    &me,
                                    &order,
                                    payload.inbox_key_version,
                                );
                                let mut opened = None;
                                for seed in self.inbox_pq_seeds(payload.inbox_key_version)? {
                                    if let Ok(plain) = xwing_open(
                                        &seed,
                                        &XWingEnvelope {
                                            enc: pq_env.enc.clone(),
                                            ciphertext: pq_env.ciphertext.clone(),
                                        },
                                        &context,
                                    ) {
                                        opened = Some(plain);
                                        break;
                                    }
                                }
                                let plain = opened.ok_or(Error::IntegrityFailed)?;
                                let body: LetterBody = decode(&plain, 16_384)?;
                                body.text
                            } else {
                                let envelope: HpkeEnvelope = decode(&raw_envelope, 16_384)?;
                                let context =
                                    letter_context(&sender, &me, &order, payload.inbox_key_version);
                                let mut opened = None;
                                for seed in self.inbox_seeds(payload.inbox_key_version)? {
                                    if let Ok(plain) = hpke_open(&seed, &envelope, &context) {
                                        opened = Some(plain);
                                        break;
                                    }
                                }
                                let plain = opened.ok_or(Error::IntegrityFailed)?;
                                let body: LetterBody = decode(&plain, 16_384)?;
                                body.text
                            }
                        }
                    };
                    Letter {
                        order_id: order.clone(),
                        sender: value["sender"].as_str().unwrap_or_default().into(),
                        state: "visible".into(),
                        text,
                        created_at: value["created_at"].as_u64().unwrap_or_default(),
                        read: value["read"] == true,
                        archived: value["archived"] == true,
                        signed: Some(cose),
                        abort_reason: None,
                    }
                }
            };
            if cached.as_ref() != Some(&letter) {
                changed.push(letter);
            }
            after = cursor;
        }
        // Only what changed is written, in one go.
        let blocked = self.blocked_account_set()?;
        self.workspace.store.atomic(|_| {
            let baseline = !self
                .workspace
                .store
                .meta::<bool>("notification:inbox_initialized")?
                .unwrap_or(false);
            for letter in &changed {
                self.save_letter(letter, now, baseline, &blocked)?;
            }
            self.workspace.store.set_meta(CURSOR, &next)
        })?;
        if next == start {
            return Ok(None);
        }
        Ok(Some(next))
    }

    // Called inside the transaction that commits a verified page or a mark acknowledgement.
    fn save_letter(
        &self,
        letter: &Letter,
        now: u64,
        baseline: bool,
        blocked: &BTreeSet<String>,
    ) -> Result<()> {
        self.workspace.put_private(
            self.keys()?,
            &format!("{LETTER}{}", letter.order_id),
            letter,
        )?;
        self.project_inbox_notification(letter, now, baseline, blocked)?;
        self.workspace.store.delete_meta(UNREAD)
    }

    pub(crate) fn reconcile_inbox_notifications(
        &self,
        now: u64,
        blocked: &BTreeSet<String>,
    ) -> Result<()> {
        let account = self.me()?;
        let mut unread = 0u64;
        for letter in self.inbox_cached()? {
            unread += u64::from(letter.is_unread(&account, blocked));
            self.project_inbox_notification(&letter, now, true, blocked)?;
        }
        self.workspace.store.set_meta(UNREAD, &unread)
    }

    fn project_inbox_notification(
        &self,
        letter: &Letter,
        now: u64,
        baseline: bool,
        blocked: &BTreeSet<String>,
    ) -> Result<()> {
        use crate::notifications::{self, Item, Target};
        let account = self.account()?.id.to_string();
        let target = Target::Inbox(Some(letter.order_id.clone()));
        let mut old = self
            .workspace
            .store
            .notification_item(&notifications::item_id(&account, &target))?;
        // The order is immutable. Device-specific first-fetch cursors cannot be
        // shared viewing versions; normalize early local projections once.
        if let Some(item) = old.as_mut().filter(|item| item.version != 1) {
            item.version = 1;
            item.observed = u64::from(item.observed > 0);
            item.notified = u64::from(item.notified > 0);
            self.workspace.store.set_notification_item(item)?;
        }
        let mut item = Item::new(account.clone(), target, 1, now);
        item.group = notifications::item_id(&account, &Target::Inbox(None));
        item.open = letter.is_unread(&account, blocked);
        item.unread = Some(u64::from(item.open));
        item.quiet = baseline && old.is_none();
        notifications::upsert(&self.workspace.store, item)?;
        Ok(())
    }

    /// Unread visible letters from unblocked accounts other than this account.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn inbox_unread(&self) -> Result<u64> {
        self.keys()?;
        if let Some(unread) = self.workspace.store.meta(UNREAD)? {
            return Ok(unread);
        }
        let account = self.me()?;
        let blocked = self.blocked_account_set()?;
        let unread = self
            .inbox_cached()?
            .iter()
            .filter(|l| l.is_unread(&account, &blocked))
            .count() as u64;
        self.workspace.store.set_meta(UNREAD, &unread)?;
        Ok(unread)
    }

    /// Previously verified letters on this device, available offline.
    /// # Errors
    /// Returns `Error::Locked` while locked and errors for corrupt local data.
    pub fn inbox_observation(&self) -> Result<Json> {
        self.keys()?;
        Ok(
            serde_json::json!({"complete":self.workspace.store.meta::<bool>("notification:inbox_initialized")?.unwrap_or(false), "observed_at_ms":self.workspace.store.meta::<u64>("inbox-observed")?}),
        )
    }

    /// Locally verified letters; no network request.
    pub fn inbox_cached(&self) -> Result<Vec<Letter>> {
        let keys = self.keys()?;
        self.workspace
            .store
            .sealed_keys(LETTER)?
            .iter()
            .map(|name| {
                self.workspace
                    .private(keys, name)?
                    .ok_or(Error::IntegrityFailed)
            })
            .collect()
    }

    /// The last fetched contact policy, sealed locally.
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn inbox_cached_policy(&self) -> Result<Option<Json>> {
        Ok(self
            .cache_read(crate::cache::Kind::Inbox, "")?
            .and_then(|s| (!s.data.is_null()).then_some(s.data)))
    }

    /// Mark a letter read or archived; archiving reopens contact for its
    /// sender.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for an unknown order.
    pub async fn inbox_mark(&mut self, order: &str, read: bool, archived: bool) -> Result<Json> {
        mark(&self.hold(), order, read, archived).await
    }
}

/// This account's contact policy at the relay.
///
/// # Errors
/// Relay errors as returned.
pub async fn policy<H: Hold>(h: &H) -> Result<Option<Json>> {
    let h = operations::Unlocked::new(h).await?;
    let (me, scope) = h
        .with(|c| Ok((c.account()?.id, c.cache_scope(crate::cache::Kind::Inbox)?)))
        .await?;
    let policy = h.find(&format!("/v1/inboxes/{me}/policy")).await?;
    h.with(|c| {
        c.cache_save_checked(
            &scope,
            crate::cache::Kind::Inbox,
            "",
            &serde_json::to_value(&policy).map_err(|_| Error::IntegrityFailed)?,
            crate::now_ms(),
        )
    })
    .await?;
    Ok(policy)
}

/// Refresh letters from the last committed cursor, then read the local list.
/// A page and its cursor commit only after every visible letter is verified.
/// Each page waits on the relay without holding the client.
///
/// # Errors
/// Returns `Error::RecoveryIncomplete` when an inbox key is missing; a failed
/// page is retried on the next refresh without skipping any of its letters.
pub async fn list<H: Hold>(h: &H) -> Result<Vec<Letter>> {
    let h = operations::Unlocked::new(h).await?;
    sync_all(&h).await?;
    h.with(|c| c.inbox_cached()).await
}

/// Finish an inbox refresh and report committed changes without reopening every letter.
pub async fn sync_all<H: Hold>(h: &H) -> Result<SyncReport> {
    let report = sync(h, INBOX_PAGES).await?;
    ensure(!report.more, Error::QuotaExceeded)?;
    Ok(report)
}

/// One bounded background pass; each page retains the existing atomic verifier.
#[derive(Clone, Debug, Serialize)]
pub struct SyncReport {
    /// Last committed cursor, lossless across JSON.
    #[serde(with = "crate::notifications::decimal")]
    pub cursor: u64,
    /// Verified rows committed in this pass, deduplicated by order ID.
    pub changed: Vec<String>,
    /// The pass reached its page budget and should yield before continuing.
    pub more: bool,
}

/// Synchronize at most `max_pages` without a client lock across network waits.
/// Errors leave the failed page and its cursor uncommitted.
pub async fn sync<H: Hold>(h: &H, max_pages: usize) -> Result<SyncReport> {
    ensure(
        max_pages > 0 && max_pages <= INBOX_PAGES,
        Error::QuotaExceeded,
    )?;
    let h = operations::Unlocked::new(h).await?;
    let (me, mut after) = h
        .with(|c| {
            Ok((
                c.account()?.id,
                c.workspace.store.meta::<u64>(CURSOR)?.unwrap_or(0),
            ))
        })
        .await?;
    let trust = h.trust().await?;
    let mut changed = std::collections::BTreeSet::new();
    for _ in 0..max_pages {
        let page = h
            .get(&format!("/v1/inboxes/{me}?after={after}&limit=20"))
            .await?;
        match h
            .with(|c| c.inbox_page_settle(after, &page, &trust))
            .await?
        {
            Some(next) => {
                after = next;
                for row in page["entries"].as_array().ok_or(Error::IntegrityFailed)? {
                    if let Some(id) = row["value"]["order_id"].as_str() {
                        changed.insert(id.to_string());
                    }
                }
            }
            None => {
                h.with(|c| {
                    c.workspace
                        .store
                        .set_meta("notification:inbox_initialized", &true)?;
                    c.workspace.store.set_meta("inbox-observed", &now_ms())
                })
                .await?;
                return Ok(SyncReport {
                    cursor: after,
                    changed: changed.into_iter().collect(),
                    more: false,
                });
            }
        }
    }
    Ok(SyncReport {
        cursor: after,
        changed: changed.into_iter().collect(),
        more: true,
    })
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
