//! Core input/output contracts, structured localized reason codes, and zeroize semantics.

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

/// Current schema version of [`GuardVerdict`].
pub const VERDICT_VERSION: u8 = 1;

/// Monotonic revision of the deterministic rule & policy engine.
pub const ENGINE_REV: u16 = 3;

/// Origin transport class of a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageSource {
    /// External internet message delivered over SMTP through `dmsg-mx`.
    #[default]
    SmtpInbound,
    /// Native in-network `dmsg-email/1` message authenticated by ICP evidence.
    DmsgInternal,
    /// Cross-provider `PQMail/1` end-to-end encrypted message.
    PqmailExternal,
    /// Migrated legacy private letter.
    LegacyLetter,
}

/// Cryptographic and SMTP edge authentication facts verified by `dmsg-mx` or `dmsg_client`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransportAuth {
    /// Transport channel that delivered the message.
    pub source: MessageSource,
    /// Strict DMARC alignment result computed by `dmsg-mx` (`None` for internal mail).
    pub dmarc_pass: Option<bool>,
    /// Author domain authentication (`dmarc_pass` or `dmarc=none` with aligned DKIM/SPF).
    pub author_pass: Option<bool>,
    /// Native `dmsg/email-sig/1` or `PQMail/1` cryptographic signature verification status.
    pub crypto_signature_verified: bool,
    /// Outer RFC 5322 `From` differs from signed `PQMail/1` inner `Manifest.from`.
    pub outer_from_mismatch: bool,
    /// Surreptitious re-encryption / forwarding detected (`PQMail/1`).
    pub resealed_forward: bool,
    /// Optional real-time IP DNSBL hit count sealed by `dmsg-mx` (0 when absent).
    pub mx_dnsbl_hits: u8,
    /// Optional real-time domain/URI blocklist (DBL/SURBL) hit count sealed by `dmsg-mx`.
    pub mx_uri_dnsbl_hits: u8,
    /// Optional sender or primary link domain age in days sealed by `dmsg-mx` (`< 14` = NRD).
    pub domain_age_days: Option<u16>,
    /// True when the receiving MX observed missing/unverified reverse DNS (`PTR`).
    pub ptr_missing: bool,
    /// True when the sending MTA greeted with an IP literal, `localhost`, or single-label `HELO`.
    pub helo_suspect: bool,
}

impl TransportAuth {
    /// True if the visible author is proven, not only claimed.
    pub fn proves_author(&self) -> bool {
        match self.source {
            MessageSource::DmsgInternal | MessageSource::PqmailExternal => {
                self.crypto_signature_verified
                    && !self.outer_from_mismatch
                    && !self.resealed_forward
            }
            MessageSource::SmtpInbound => {
                self.author_pass == Some(true) && self.dmarc_pass != Some(false)
            }
            MessageSource::LegacyLetter => true,
        }
    }
}

/// Borrowed metadata for one attachment (never inspects raw attachment content bytes).
#[derive(Clone, Copy, Debug)]
pub struct AttachmentMeta<'a> {
    /// Sanitized attachment basename.
    pub filename: &'a str,
    /// Declared or sniffed MIME content type.
    pub content_type: &'a str,
    /// Plaintext byte length.
    pub size: u64,
    /// True if referenced as an inline `cid:` part inside the HTML body.
    pub is_inline_cid: bool,
    /// True if delivered as a `ShareDO` encrypted cloud attachment link.
    pub is_cloud_link: bool,
}

/// Borrowed fields of one decrypted message.
#[derive(Clone, Copy, Debug)]
pub struct GuardMessage<'a> {
    /// Subject header.
    pub subject: &'a str,
    /// Visible `From` header (`Display Name <user@domain>` or `user@domain`).
    pub from: &'a str,
    /// Author `Reply-To` addresses.
    pub reply_to: &'a [&'a str],
    /// Envelope `MAIL FROM` / `Return-Path`, if external.
    pub mail_from: Option<&'a str>,
    /// Receiving address (`RCPT TO`, handle, privacy alias, or BYOD address).
    pub rcpt_to: Option<&'a str>,
    /// Plain-text body.
    pub text: &'a str,
    /// HTML body as it came (`None` if plain-text only or body not cached).
    pub raw_html: Option<&'a str>,
    /// Whether the full body was present during this evaluation (`false` for header-only pass).
    pub body_present: bool,
    /// Attachment metadata list.
    pub attachments: &'a [AttachmentMeta<'a>],
    /// True when MIME headers include `List-Unsubscribe` or `List-Id`.
    pub has_list_headers: bool,
    /// True when MIME headers include `In-Reply-To` or `References` thread context.
    pub has_thread_headers: bool,
    /// True when `PQMail-AI/1` marks the sender as `automated` or `delegated_agent`.
    pub is_ai_origin: bool,
    /// Verified transport & cryptographic authentication facts.
    pub auth: TransportAuth,
}

impl<'a> Default for GuardMessage<'a> {
    fn default() -> Self {
        Self {
            subject: "",
            from: "",
            reply_to: &[],
            mail_from: None,
            rcpt_to: None,
            text: "",
            raw_html: None,
            body_present: true,
            attachments: &[],
            has_list_headers: false,
            has_thread_headers: false,
            is_ai_origin: false,
            auth: TransportAuth::default(),
        }
    }
}

/// Read-only O(1) lookup against the unlocked account's encrypted contacts and `SentMeta` graph.
pub trait CorrespondentOracle {
    /// True if `normalized_addr` is in the encrypted contacts or allowed straight into the inbox.
    fn is_trusted_contact(&self, normalized_addr: &str) -> bool;

    /// True if this account has previously sent or replied to `normalized_addr`.
    fn is_previous_correspondent(&self, normalized_addr: &str) -> bool;

    /// If `sender_reg_domain` visually or structurally mimics a known contact/correspondent domain
    /// (without being equal to any known contact/correspondent domain), returns the mimicked domain.
    fn find_lookalike_correspondent_domain(&self, sender_reg_domain: &str) -> Option<String>;

    /// The addresses that known people of this name write from, given its [`crate::person_key`].
    fn addresses_of_person(&self, _person_key: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Empty oracle used when no contacts or sent history exist.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyOracle;

impl CorrespondentOracle for EmptyOracle {
    fn is_trusted_contact(&self, _normalized_addr: &str) -> bool {
        false
    }

    fn is_previous_correspondent(&self, _normalized_addr: &str) -> bool {
        false
    }

    fn find_lookalike_correspondent_domain(&self, _sender_reg_domain: &str) -> Option<String> {
        None
    }
}

/// Severity level for phishing or spam assessments.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// No meaningful risk detected.
    #[default]
    None,
    /// Minor informational signal (does not show intrusive banners).
    Low,
    /// Suspicious indicators requiring user caution (hides contact nickname, blocks auto remote images).
    Medium,
    /// High-confidence phishing, malware attachment, or BEC impersonation.
    High,
}

/// Pure enum reason code safe for telemetry and `PQMail-AI/1` Agent MCP disclosure
/// (contains zero substrings copied from human message prose).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardReasonCode {
    /// Anchor visible text (or `<img alt>`) names domain A while `href` resolves to domain B.
    LinkTextMismatch,
    /// Link points directly to a bare IPv4, integer/hex IP, or IPv6 literal.
    LinkIpAddress,
    /// Link host uses Punycode (`xn--`) IDN lookalike labels.
    LinkPunycode,
    /// Link authority hides real host behind `user@host` userinfo syntax.
    LinkUserinfoSpoof,
    /// Link uses a URL shortener combined with credential/urgency lures.
    LinkShortenerToLogin,
    /// Link points to a free static/cloud hosting tenant on a login/verify path.
    LinkFreeHostLogin,
    /// Link opens a web page in online file storage, which hides who published it.
    LinkStoredPage,
    /// External link domain visually mimics the sender's or a protected brand's domain.
    LinkResemblesTarget,
    /// Sender domain is a visual homograph, typosquat, or `-billing`/`-security` cousin of a known contact.
    LookalikeCorrespondentDomain,
    /// Display name or domain impersonates a well-known brand without matching official domain ownership.
    BrandImpersonation,
    /// Display name embeds a different email address than the actual sender address.
    AddressInDisplayName,
    /// The sender uses the name of a known person who writes from another address.
    KnownNameOtherAddress,
    /// A stranger claims to run the reader's mailbox or domain.
    PosesAsMailProvider,
    /// A sender whose identity is in doubt asks for money, gift cards or new bank details.
    PaymentRequest,
    /// A link carries the reader's address in its fragment, which only the page's own script can read.
    LinkCarriesReaderAddress,
    /// `Reply-To` diverts replies to an unrelated free mailbox domain.
    ReplyToUnrelatedFreemail,
    /// Raw HTML contains an `<input type="password">` credential harvesting field.
    HtmlPasswordForm,
    /// Raw HTML contains a `<form>` submitting to an external origin.
    HtmlExternalForm,
    /// Raw HTML contains `<meta http-equiv="refresh">` auto-redirect.
    HtmlMetaRefresh,
    /// The message hides more text than it shows.
    HtmlHiddenDeception,
    /// Words mix Latin and Cyrillic/Greek scripts inside a single token (homograph evasion).
    MixedScriptHomograph,
    /// A word swaps a letter for its lookalike within ASCII (`cIaim`, `0nly`, `1OO`) to get past filters.
    DisguisedWord,
    /// Non-inline executable, script, shortcut, disk image, or macro-enabled attachment.
    RiskyExecutableAttachment,
    /// Attachment masks its true extension behind a double extension (e.g. `invoice.pdf.exe`).
    DoubleExtensionAttachment,
    /// Non-inline standalone HTML/XHTML/SVG file attachment (common credential harvester).
    HtmlAttachment,
    /// Dedicated privacy alias received mail from an unexpected new sender domain with lures/links.
    AliasUnexpectedDomain,
    /// Inbound SMTP message failed strict DMARC alignment while exhibiting risk indicators.
    DmarcFailed,
    /// Inbound SMTP edge reported real-time IP or domain/URI blocklist hits.
    MxBlocklistHit,
    /// Inbound SMTP edge reported a newly registered sender domain (`< 14` days old).
    NewlyRegisteredDomain,
    /// Account's personal CRDT online learner classified message as unwanted based on user feedback.
    PersonalLearnerSpam,
    /// The words are those of spam in public archives.
    #[serde(alias = "statistical_spam_model")]
    SpamWording,
}

/// Localized UI reason carrying bounded, control-stripped display parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardReason {
    /// Machine-readable reason identifier mapped to 23-locale UI templates.
    pub code: GuardReasonCode,
    /// Up to 2 bounded parameters (e.g. `[shown_domain, target_domain]` or `[filename]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
}

impl GuardReason {
    /// Construct a reason with sanitized parameters capped to 80 characters each.
    pub fn new(code: GuardReasonCode, params: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let params = params
            .into_iter()
            .take(2)
            .map(|p| sanitize_param(p.as_ref()))
            .filter(|p| !p.is_empty())
            .collect();
        Self { code, params }
    }
}

impl Zeroize for GuardReason {
    fn zeroize(&mut self) {
        for p in &mut self.params {
            p.zeroize();
        }
        self.params.clear();
    }
}

fn sanitize_param(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Track 1: Deterministic phishing, malware attachment, and BEC impersonation assessment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhishingAssessment {
    /// Computed phishing risk tier.
    pub level: RiskLevel,
    /// Cumulative deterministic risk score (`0..=100`).
    pub score: u8,
    /// Ordered reasons (highest severity first, at most 6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<GuardReason>,
}

impl Zeroize for PhishingAssessment {
    fn zeroize(&mut self) {
        self.score = 0;
        self.level = RiskLevel::None;
        for r in &mut self.reasons {
            r.zeroize();
        }
        self.reasons.clear();
    }
}

/// Track 2: Personalized and statistical unwanted-mail assessment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpamAssessment {
    /// Spam severity level.
    pub level: RiskLevel,
    /// Calibrated spam probability in basis points (`0..=10_000`).
    pub probability_bps: u16,
    /// True when the message should be folded or badged as suspected spam.
    pub flagged: bool,
    /// True when protected by correspondent trust or domain-self-consistent transactional guardrail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub protected_known_or_transactional: bool,
    /// Explanation reasons when `flagged` is true.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<GuardReason>,
}

impl Zeroize for SpamAssessment {
    fn zeroize(&mut self) {
        self.level = RiskLevel::None;
        self.probability_bps = 0;
        self.flagged = false;
        self.protected_known_or_transactional = false;
        for r in &mut self.reasons {
            r.zeroize();
        }
        self.reasons.clear();
    }
}

/// Combined two-track verdict stored in `EmailItemMeta` (`email-meta:<id>`) and exposed on summaries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardVerdict {
    /// Schema version (`1`).
    pub v: u8,
    /// Engine revision that produced this verdict.
    pub engine_rev: u16,
    /// True if evaluated with full body (`false` when body chunks are not yet downloaded).
    pub body_evaluated: bool,
    /// Reset epoch of [`crate::online::MailGuardStateV1`] when this verdict was evaluated.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub reset_epoch: u32,
    /// Track 1: Phishing / malware / BEC safety assessment.
    pub phishing: PhishingAssessment,
    /// Track 2: Unwanted / spam assessment.
    pub spam: SpamAssessment,
    /// Optional explicit user override (`"spam"` or `"not_spam"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_verdict: Option<FeedbackLabel>,
}

impl Default for GuardVerdict {
    fn default() -> Self {
        Self {
            v: VERDICT_VERSION,
            engine_rev: ENGINE_REV,
            body_evaluated: false,
            reset_epoch: 0,
            phishing: PhishingAssessment::default(),
            spam: SpamAssessment::default(),
            user_verdict: None,
        }
    }
}

impl GuardVerdict {
    /// True when Track 1 detected Medium or High phishing risk (must block remote images & hide nickname).
    pub fn has_phishing_warning(&self) -> bool {
        self.phishing.level >= RiskLevel::Medium
            && self.user_verdict != Some(FeedbackLabel::NotSpam)
    }

    /// Produce a prose-free summary safe for `PQMail-AI/1` Agent MCP tools (`human_body_omitted: true`).
    pub fn redacted_for_agent(&self) -> RedactedAgentGuard {
        let mut codes: Vec<GuardReasonCode> = self
            .phishing
            .reasons
            .iter()
            .chain(&self.spam.reasons)
            .map(|r| r.code)
            .collect();
        codes.dedup();
        RedactedAgentGuard {
            phishing_level: if self.user_verdict == Some(FeedbackLabel::NotSpam) {
                RiskLevel::None
            } else {
                self.phishing.level
            },
            spam_flagged: self.spam.flagged,
            reason_codes: codes,
        }
    }
}

impl Zeroize for GuardVerdict {
    fn zeroize(&mut self) {
        self.reset_epoch = 0;
        self.phishing.zeroize();
        self.spam.zeroize();
        self.user_verdict = None;
    }
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Prose-free security metadata returned inside `dmsg_pqmail_structured_parts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedAgentGuard {
    /// Phishing severity level.
    pub phishing_level: RiskLevel,
    /// Whether flagged as suspected spam.
    pub spam_flagged: bool,
    /// Pure enum codes without any body/header string parameters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reason_codes: Vec<GuardReasonCode>,
}

/// User explicit feedback label applied to the CRDT online learner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackLabel {
    /// Explicitly marked as spam or blocked from Screener.
    Spam,
    /// Explicitly marked as legitimate (`not_spam`).
    NotSpam,
    /// Allowed from Screener. Trains the spam classifier without dismissing phishing warnings.
    Allowed,
}
