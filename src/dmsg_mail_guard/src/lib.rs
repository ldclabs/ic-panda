//! Pure-Rust client-side anti-phishing, BEC lookalike detection, domain-self-consistent
//! transactional protection, CRDT online spam learning, and `DMG1` statistical classifier for dMsg.
//!
//! Designed for Desktop, CLI, MCP, iOS, and Android via `dmsg_client`:
//! - Zero network calls, zero async/filesystem coupling, zero C/C++ or heavy regex dependencies;
//! - Sanitizes mail HTML and judges the copy it writes, in one pass ([`html::read_html`]);
//! - Separates deterministic safety warnings (`PhishingAssessment`) from personalized/statistical
//!   spam classification (`SpamAssessment`);
//! - Provides prose-free redaction (`GuardVerdict::redacted_for_agent`) honoring `PQMail-AI/1`
//!   privilege boundaries.

pub mod format;
pub mod html;
pub mod identity;
pub mod links;
pub mod model;
pub mod online;
pub mod policy;
pub mod rules;
pub mod skeleton;
pub mod text;
pub mod types;

pub use format::{Dmg1Image, ModelFormatError, PackedNode, floor_to_f32, pack_sparse_kind};
pub use identity::person_key;
pub use model::{DmgModel, ModelPrediction};
pub use online::{
    AliasDomainProfile, FeatureCounter, FeedbackLookup, FeedbackRecord, MAIL_GUARD_STATE_FORMAT,
    MAX_ARCHIVED_TAGS, MailGuardStateV1, SketchFeatures, build_sketch_features, derive_guard_salt,
};
pub use policy::{
    ExtractedMessage, NATIVE_DENSE_DIM, build_native_dense_features, evaluate_with_context,
    extract_message, extract_online_sketch, is_domain_self_consistent_transactional,
};
pub use skeleton::{DomainLook, is_lookalike_domain, primary_domain_label, visual_skeleton};
pub use types::{
    AttachmentMeta, CorrespondentOracle, ENGINE_REV, EmptyOracle, FeedbackLabel, GuardMessage,
    GuardReason, GuardReasonCode, GuardVerdict, MessageSource, PhishingAssessment,
    RedactedAgentGuard, RiskLevel, SpamAssessment, TransportAuth, VERDICT_VERSION,
};

/// Stateless evaluator holding an optional pre-trained [`DmgModel`].
#[derive(Clone, Debug, Default)]
pub struct MailGuard {
    model: Option<DmgModel>,
}

impl MailGuard {
    /// Create a deterministic + CRDT-online-ready guard without a static pre-trained model.
    pub const fn new() -> Self {
        Self { model: None }
    }

    /// Create a guard backed by a validated `DMG1` / `DMGZ` pre-trained model image.
    pub fn with_model_bytes(bytes: &[u8]) -> Result<Self, ModelFormatError> {
        Ok(Self {
            model: Some(DmgModel::from_bytes(bytes)?),
        })
    }

    /// Evaluate `msg` using `oracle` and optional account-local `MailGuardStateV1`.
    pub fn evaluate(
        &self,
        msg: &GuardMessage<'_>,
        oracle: &dyn CorrespondentOracle,
        online_state: Option<(&MailGuardStateV1, &[u8; 16])>,
        email_id: Option<&str>,
    ) -> GuardVerdict {
        evaluate_with_context(msg, oracle, online_state, email_id, self.model.as_ref())
    }
}
