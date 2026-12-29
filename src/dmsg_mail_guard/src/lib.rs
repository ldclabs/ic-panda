//! Pure-Rust client-side anti-phishing, BEC lookalike detection, domain-self-consistent
//! transactional protection, and CRDT online spam learning for dMsg.
//!
//! Designed for Desktop, CLI, MCP, iOS, and Android via `dmsg_client`:
//! - Zero network calls, zero async/filesystem coupling, zero C/C++ or heavy regex dependencies;
//! - Sanitizes mail HTML and judges the copy it writes, in one pass ([`html::read_html`]);
//! - Separates deterministic safety warnings (`PhishingAssessment`) from personalized spam
//!   classification (`SpamAssessment`);
//! - Provides prose-free redaction (`GuardVerdict::redacted_for_agent`) honoring `PQMail-AI/1`
//!   privilege boundaries.

pub mod html;
pub mod identity;
pub mod links;
pub mod online;
pub mod policy;
pub mod prior;
pub mod rules;
pub mod skeleton;
pub mod text;
pub mod types;

pub use identity::person_key;
pub use online::{
    AliasDomainProfile, FeatureCounter, FeedbackLookup, FeedbackRecord, MAIL_GUARD_STATE_FORMAT,
    MAX_ARCHIVED_TAGS, MailGuardStateV1, SketchFeatures, build_sketch_features, derive_guard_salt,
};
pub use policy::{
    ExtractedMessage, evaluate, extract_message, extract_online_sketch,
    is_domain_self_consistent_transactional,
};
pub use skeleton::{DomainLook, is_lookalike_domain, primary_domain_label, visual_skeleton};
pub use types::{
    AttachmentMeta, CorrespondentOracle, ENGINE_REV, EmptyOracle, FeedbackLabel, GuardMessage,
    GuardReason, GuardReasonCode, GuardVerdict, MessageSource, PhishingAssessment,
    RedactedAgentGuard, RiskLevel, SpamAssessment, TransportAuth, VERDICT_VERSION,
};
