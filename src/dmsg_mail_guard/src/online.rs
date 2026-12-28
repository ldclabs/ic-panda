//! Track 2a: Privacy-preserving reversible CRDT Log-Odds Count Sketch (`kind = "mail_guard"`),
//! 256-entry explicit feedback undo/dedup ring, and per-privacy-alias domain profiler.
//!
//! All sender addresses, domains, aliases, and tokens are hashed with an account-specific
//! 128-bit salt derived from `VRK_g` so zero plaintext addresses or words ever appear in state.

use crate::text::salted_hash64;
use crate::types::FeedbackLabel;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Canonical format string stored inside encrypted `kind = "mail_guard"` vault objects.
pub const MAIL_GUARD_STATE_FORMAT: &str = "dmsg-mail-guard/1";

/// Maximum sparse feature counters retained per account (`4,096 * 16 B = 64 KiB` raw memory).
pub const MAX_FEATURE_COUNTERS: usize = 4_096;

/// Maximum recent explicit feedback entries retained for idempotency and exact Undo.
pub const MAX_RECENT_FEEDBACK: usize = 256;

/// Maximum privacy aliases tracked for unexpected-domain anomaly detection.
pub const MAX_TRACKED_ALIASES: usize = 64;

/// Maximum historical approved sender domains tracked per privacy alias.
pub const MAX_DOMAINS_PER_ALIAS: usize = 16;

/// Laplace/Dirichlet virtual prior smoothing constant preventing single-sample log-odds spikes.
const PRIOR_ALPHA: f64 = 1.5;

/// Derive a 128-bit domain-separated hash salt from an account secret or `AccountId` seed.
pub fn derive_guard_salt(secret_seed: &[u8]) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(b"dmsg/mail-guard-salt/1\0");
    hasher.update(secret_seed);
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

/// Extracted weighted feature hashes for one message in the CRDT online learner.
#[derive(Clone, Debug, Default)]
pub struct SketchFeatures {
    /// `(salted_key_hash, integer_weight)` pairs, deduplicated by `salted_key_hash`.
    pub weighted_keys: Vec<(u64, u8)>,
    /// Salted hash of exact sender address, if non-empty.
    pub sender_addr_key: Option<u64>,
    /// Salted hash of sender registrable domain, if non-empty.
    pub sender_domain_key: Option<u64>,
}

/// Build salted feature keys from normalized sender, external link domains, and message tokens.
pub fn build_sketch_features(
    salt: &[u8; 16],
    sender_address: &str,
    sender_registrable: &str,
    link_domains: &[String],
    tokens: &[String],
) -> SketchFeatures {
    let mut weighted_keys: Vec<(u64, u8)> = Vec::with_capacity(64);
    let mut push_unique = |key: u64, weight: u8| {
        if let Some(existing) = weighted_keys.iter_mut().find(|(k, _)| *k == key) {
            existing.1 = existing.1.max(weight);
        } else {
            weighted_keys.push((key, weight));
        }
    };

    let sender_addr_key = (!sender_address.is_empty()).then(|| {
        let k = salted_hash64(salt, "from_addr", sender_address);
        push_unique(k, 6);
        k
    });
    let sender_domain_key = (!sender_registrable.is_empty()).then(|| {
        let k = salted_hash64(salt, "from_dom", sender_registrable);
        push_unique(k, 4);
        k
    });

    for dom in link_domains.iter().take(8) {
        if !dom.is_empty() {
            push_unique(salted_hash64(salt, "link_dom", dom), 3);
        }
    }
    for tok in tokens.iter().take(48) {
        if tok.len() >= 2 {
            push_unique(salted_hash64(salt, "tok", tok), 2);
        }
    }

    SketchFeatures {
        weighted_keys,
        sender_addr_key,
        sender_domain_key,
    }
}

/// One sparse token/domain counter in the CRDT sketch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureCounter {
    /// Salted 64-bit feature key.
    pub key: u64,
    /// Explicit ham observations.
    pub ham: u16,
    /// Explicit spam observations.
    pub spam: u16,
    /// Last updated day since Unix epoch (`unix_ms / 86_400_000`).
    pub day: u16,
}

/// Recorded feedback for a single email enabling idempotent replay and exact Undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackRecord {
    /// Salted 64-bit email identifier tag.
    pub email_tag: u64,
    /// Active feedback direction (`None` means user explicitly cleared/undid prior feedback).
    pub label: Option<FeedbackLabel>,
    /// Logical sequence counter / day stamp for deterministic LWW resolution across devices.
    pub seq: u32,
}

/// Historical approved sender domain counter for one privacy alias.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasDomainProfile {
    /// Salted 64-bit hash of the normalized privacy alias (`alias@dmsg.net`).
    pub alias_tag: u64,
    /// `(salted_sender_domain_hash, approved_delivery_count)` pairs (at most [`MAX_DOMAINS_PER_ALIAS`]).
    pub domains: Vec<(u64, u16)>,
}

/// `VRK_g`-synced per-account online spam learner & privacy-alias behavioral profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailGuardStateV1 {
    /// Schema format tag (`"dmsg-mail-guard/1"`).
    pub format: String,
    /// Schema version (`1`).
    pub v: u8,
    /// Monotonic reset epoch (incremented by `reset_learned` so older pre-reset replicas never resurrect cleared counts).
    #[serde(default)]
    pub reset_epoch: u32,
    /// Monotonic local/merged feedback sequence number.
    pub next_seq: u32,
    /// Total explicit ham messages trained.
    pub total_ham: u32,
    /// Total explicit spam messages trained.
    pub total_spam: u32,
    /// Sorted sparse feature counters (`key` ascending, length <= [`MAX_FEATURE_COUNTERS`]).
    pub features: Vec<FeatureCounter>,
    /// Ring buffer of recent per-email feedback decisions (length <= [`MAX_RECENT_FEEDBACK`]).
    pub recent_feedback: Vec<FeedbackRecord>,
    /// Per-privacy-alias approved sender domain profiles (length <= [`MAX_TRACKED_ALIASES`]).
    pub alias_profiles: Vec<AliasDomainProfile>,
}

impl Default for MailGuardStateV1 {
    fn default() -> Self {
        Self {
            format: MAIL_GUARD_STATE_FORMAT.to_owned(),
            v: 1,
            reset_epoch: 0,
            next_seq: 1,
            total_ham: 0,
            total_spam: 0,
            features: Vec::new(),
            recent_feedback: Vec::new(),
            alias_profiles: Vec::new(),
        }
    }
}

impl MailGuardStateV1 {
    /// Clear all learned spam/ham counters and recent feedback while preserving alias profiles.
    pub fn reset_learned(&mut self) {
        self.reset_epoch = self.reset_epoch.saturating_add(1);
        self.total_ham = 0;
        self.total_spam = 0;
        self.features.clear();
        self.recent_feedback.clear();
        self.next_seq = 1;
    }

    /// Look up an existing explicit user verdict on `email_id`, if still in the recent ring.
    pub fn user_verdict(&self, salt: &[u8; 16], email_id: &str) -> Option<FeedbackLabel> {
        let tag = salted_hash64(salt, "email_id", email_id);
        self.recent_feedback
            .iter()
            .find(|r| r.email_tag == tag)
            .and_then(|r| r.label)
    }

    /// Apply or undo explicit user feedback (`Some(Spam)`, `Some(NotSpam)`, or `None` to clear).
    /// Returns `true` if state changed.
    pub fn apply_feedback(
        &mut self,
        salt: &[u8; 16],
        email_id: &str,
        day: u16,
        new_label: Option<FeedbackLabel>,
        sketch: &SketchFeatures,
    ) -> bool {
        let email_tag = salted_hash64(salt, "email_id", email_id);
        let prev_label = self
            .recent_feedback
            .iter()
            .find(|r| r.email_tag == email_tag)
            .and_then(|r| r.label);

        if prev_label == new_label {
            return false;
        }

        // 1. Exact rollback of prior feedback on the same email (reversible Undo!).
        if let Some(prev) = prev_label {
            self.adjust_counts(prev, -1, day, sketch);
        }

        // 2. Apply new feedback if non-None.
        if let Some(next) = new_label {
            self.adjust_counts(next, 1, day, sketch);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if let Some(existing) = self
            .recent_feedback
            .iter_mut()
            .find(|r| r.email_tag == email_tag)
        {
            existing.label = new_label;
            existing.seq = seq;
        } else {
            if self.recent_feedback.len() >= MAX_RECENT_FEEDBACK {
                self.recent_feedback.remove(0);
            }
            self.recent_feedback.push(FeedbackRecord {
                email_tag,
                label: new_label,
                seq,
            });
        }
        self.enforce_feature_budget();
        true
    }

    /// Score a message using shrunk relative-rate Bayesian log-odds (Robinson smoothing) over learned features.
    /// Returns `Some((probability_bps, flagged))` when the learner has sufficient evidence.
    pub fn score_spam(&self, sketch: &SketchFeatures) -> Option<(u16, bool)> {
        if self.total_spam == 0 && self.total_ham == 0 {
            return None;
        }

        let denom_spam = f64::from(self.total_spam) + 2.0;
        let denom_ham = f64::from(self.total_ham) + 2.0;
        let mut weighted_llr = 0.0f64;
        let mut weight_sum = 0.0f64;
        let mut matched_features = 0usize;
        let mut direct_sender_spam = false;
        let mut direct_sender_ham = false;

        for &(key, w) in &sketch.weighted_keys {
            let Ok(idx) = self.features.binary_search_by_key(&key, |f| f.key) else {
                continue;
            };
            let fc = self.features[idx];
            if fc.ham == 0 && fc.spam == 0 {
                continue;
            }
            if Some(key) == sketch.sender_addr_key || Some(key) == sketch.sender_domain_key {
                if fc.spam > fc.ham {
                    direct_sender_spam = true;
                } else if fc.ham > fc.spam {
                    direct_sender_ham = true;
                }
            }
            // Relative class rates prevent Laplace baseline inversion under class imbalance
            // (e.g. ham-only features stay negative even when total_ham >> total_spam, and
            // spam-only features stay positive even when total_spam >> total_ham).
            let r_spam = (f64::from(fc.spam) / denom_spam).min(1.0);
            let r_ham = (f64::from(fc.ham) / denom_ham).min(1.0);
            let p_raw = r_spam / (r_spam + r_ham);
            let n = f64::from(fc.spam) + f64::from(fc.ham);
            let p_shrunk = (PRIOR_ALPHA * 0.5 + n * p_raw) / (PRIOR_ALPHA + n);
            let llr = (p_shrunk / (1.0 - p_shrunk)).ln().clamp(-3.5, 3.5);
            let wf = f64::from(w);
            weighted_llr += wf * llr;
            weight_sum += wf;
            matched_features += 1;
        }

        if matched_features == 0
            || (!direct_sender_spam && !direct_sender_ham && matched_features < 3)
        {
            return None;
        }

        // Normalize while preserving evidence scale so 1-2 explicit spam feedbacks reliably cross threshold.
        let mean_llr = weighted_llr / weight_sum.max(1.0);
        let scale = (matched_features as f64).sqrt().min(3.0);
        let logit = (mean_llr * scale * 1.6).clamp(-8.0, 8.0);
        let prob = 1.0 / (1.0 + (-logit).exp());
        let bps = (prob * 10_000.0).round().clamp(0.0, 10_000.0) as u16;

        let flagged = !direct_sender_ham
            && self.total_spam > 0
            && ((direct_sender_spam && bps >= 7_200) || (matched_features >= 3 && bps >= 8_400));
        Some((bps, flagged))
    }

    /// Record a legitimate/approved delivery to a privacy alias (`rcpt_to`) from `sender_registrable`.
    pub fn record_approved_alias_domain(
        &mut self,
        salt: &[u8; 16],
        alias_address: &str,
        sender_registrable: &str,
    ) {
        if !looks_like_privacy_alias(alias_address) || sender_registrable.is_empty() {
            return;
        }
        let alias_tag = salted_hash64(salt, "alias", &alias_address.to_ascii_lowercase());
        let dom_tag = salted_hash64(salt, "alias_dom", sender_registrable);

        if let Some(profile) = self
            .alias_profiles
            .iter_mut()
            .find(|p| p.alias_tag == alias_tag)
        {
            if let Some(entry) = profile.domains.iter_mut().find(|(d, _)| *d == dom_tag) {
                entry.1 = entry.1.saturating_add(1);
            } else if profile.domains.len() < MAX_DOMAINS_PER_ALIAS {
                profile.domains.push((dom_tag, 1));
            }
            return;
        }

        if self.alias_profiles.len() >= MAX_TRACKED_ALIASES {
            self.alias_profiles.remove(0);
        }
        self.alias_profiles.push(AliasDomainProfile {
            alias_tag,
            domains: vec![(dom_tag, 1)],
        });
    }

    /// True if `alias_address` is a dedicated privacy alias (historically receiving >= 2 approved emails
    /// from only 1..=2 fixed domains) and `sender_registrable` has never been seen on this alias before.
    pub fn is_unexpected_alias_domain(
        &self,
        salt: &[u8; 16],
        alias_address: &str,
        sender_registrable: &str,
    ) -> bool {
        if !looks_like_privacy_alias(alias_address) || sender_registrable.is_empty() {
            return false;
        }
        let alias_tag = salted_hash64(salt, "alias", &alias_address.to_ascii_lowercase());
        let Some(profile) = self
            .alias_profiles
            .iter()
            .find(|p| p.alias_tag == alias_tag)
        else {
            return false;
        };
        if profile.domains.is_empty() || profile.domains.len() > 2 {
            return false;
        }
        let total_deliveries: u32 = profile.domains.iter().map(|(_, c)| u32::from(*c)).sum();
        if total_deliveries < 2 {
            return false;
        }
        let dom_tag = salted_hash64(salt, "alias_dom", sender_registrable);
        !profile.domains.iter().any(|(d, _)| *d == dom_tag)
    }

    /// Commutative, idempotent CRDT merge for resolving concurrent offline updates across devices.
    /// Uses component-wise max (G-Counter lattice join) on counters so merging identical ancestors
    /// or re-merging already-converged replicas never double-counts!
    pub fn merge_crdt(&mut self, other: &Self) {
        if other.reset_epoch > self.reset_epoch {
            self.reset_epoch = other.reset_epoch;
            self.next_seq = other.next_seq;
            self.total_ham = other.total_ham;
            self.total_spam = other.total_spam;
            self.features = other.features.clone();
            self.recent_feedback = other.recent_feedback.clone();
            self.merge_alias_profiles(&other.alias_profiles);
            return;
        }
        if self.reset_epoch > other.reset_epoch {
            self.merge_alias_profiles(&other.alias_profiles);
            return;
        }

        self.next_seq = self.next_seq.max(other.next_seq);
        self.total_ham = self.total_ham.max(other.total_ham);
        self.total_spam = self.total_spam.max(other.total_spam);

        // Merge sorted feature counter tables via G-Counter join (`max` per counter).
        let mut merged_features = Vec::with_capacity(
            (self.features.len() + other.features.len()).min(MAX_FEATURE_COUNTERS * 2),
        );
        let (mut i, mut j) = (0usize, 0usize);
        while i < self.features.len() && j < other.features.len() {
            let a = self.features[i];
            let b = other.features[j];
            match a.key.cmp(&b.key) {
                std::cmp::Ordering::Less => {
                    merged_features.push(a);
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    merged_features.push(b);
                    j += 1;
                }
                std::cmp::Ordering::Equal => {
                    merged_features.push(FeatureCounter {
                        key: a.key,
                        ham: a.ham.max(b.ham),
                        spam: a.spam.max(b.spam),
                        day: a.day.max(b.day),
                    });
                    i += 1;
                    j += 1;
                }
            }
        }
        merged_features.extend_from_slice(&self.features[i..]);
        merged_features.extend_from_slice(&other.features[j..]);
        self.features = merged_features;
        self.enforce_feature_budget();

        // Merge recent_feedback by LWW `(seq, label)` ordering.
        for rec in &other.recent_feedback {
            if let Some(existing) = self
                .recent_feedback
                .iter_mut()
                .find(|r| r.email_tag == rec.email_tag)
            {
                if (rec.seq, label_rank(rec.label)) > (existing.seq, label_rank(existing.label)) {
                    *existing = *rec;
                }
            } else {
                self.recent_feedback.push(*rec);
            }
        }
        self.recent_feedback.sort_by_key(|r| (r.seq, r.email_tag));
        if self.recent_feedback.len() > MAX_RECENT_FEEDBACK {
            let drop_n = self.recent_feedback.len() - MAX_RECENT_FEEDBACK;
            self.recent_feedback.drain(0..drop_n);
        }

        self.merge_alias_profiles(&other.alias_profiles);
    }

    /// Commutatively merge monotonic privacy-alias domain profiles via component-wise `max`.
    pub fn merge_alias_profiles(&mut self, other_profiles: &[AliasDomainProfile]) {
        for other_prof in other_profiles {
            if let Some(local_prof) = self
                .alias_profiles
                .iter_mut()
                .find(|p| p.alias_tag == other_prof.alias_tag)
            {
                for &(dom_tag, count) in &other_prof.domains {
                    if let Some(entry) = local_prof.domains.iter_mut().find(|(d, _)| *d == dom_tag)
                    {
                        entry.1 = entry.1.max(count);
                    } else {
                        local_prof.domains.push((dom_tag, count));
                    }
                }
                if local_prof.domains.len() > MAX_DOMAINS_PER_ALIAS {
                    local_prof
                        .domains
                        .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                    local_prof.domains.truncate(MAX_DOMAINS_PER_ALIAS);
                }
                local_prof.domains.sort_by_key(|(d, _)| *d);
            } else {
                let mut cloned = other_prof.clone();
                if cloned.domains.len() > MAX_DOMAINS_PER_ALIAS {
                    cloned
                        .domains
                        .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                    cloned.domains.truncate(MAX_DOMAINS_PER_ALIAS);
                }
                cloned.domains.sort_by_key(|(d, _)| *d);
                self.alias_profiles.push(cloned);
            }
        }
        self.alias_profiles.sort_by_key(|p| p.alias_tag);
        if self.alias_profiles.len() > MAX_TRACKED_ALIASES {
            self.alias_profiles.truncate(MAX_TRACKED_ALIASES);
        }
    }

    fn adjust_counts(
        &mut self,
        label: FeedbackLabel,
        delta: i32,
        day: u16,
        sketch: &SketchFeatures,
    ) {
        match label {
            FeedbackLabel::NotSpam => {
                self.total_ham = if delta > 0 {
                    self.total_ham.saturating_add(1)
                } else {
                    self.total_ham.saturating_sub(1)
                };
            }
            FeedbackLabel::Spam => {
                self.total_spam = if delta > 0 {
                    self.total_spam.saturating_add(1)
                } else {
                    self.total_spam.saturating_sub(1)
                };
            }
        }

        for &(key, _) in &sketch.weighted_keys {
            match self.features.binary_search_by_key(&key, |f| f.key) {
                Ok(idx) => {
                    let entry = &mut self.features[idx];
                    entry.day = entry.day.max(day);
                    match label {
                        FeedbackLabel::NotSpam => {
                            entry.ham = if delta > 0 {
                                entry.ham.saturating_add(1)
                            } else {
                                entry.ham.saturating_sub(1)
                            };
                        }
                        FeedbackLabel::Spam => {
                            entry.spam = if delta > 0 {
                                entry.spam.saturating_add(1)
                            } else {
                                entry.spam.saturating_sub(1)
                            };
                        }
                    }
                    if entry.ham == 0 && entry.spam == 0 {
                        self.features.remove(idx);
                    }
                }
                Err(insert_idx) if delta > 0 => {
                    let (ham, spam) = match label {
                        FeedbackLabel::NotSpam => (1, 0),
                        FeedbackLabel::Spam => (0, 1),
                    };
                    self.features.insert(
                        insert_idx,
                        FeatureCounter {
                            key,
                            ham,
                            spam,
                            day,
                        },
                    );
                }
                Err(_) => {}
            }
        }
    }

    fn enforce_feature_budget(&mut self) {
        self.features.retain(|f| f.ham > 0 || f.spam > 0);
        if self.features.len() <= MAX_FEATURE_COUNTERS {
            return;
        }
        // Keep highest-evidence & most recent features; keep `features` sorted by `key` afterward.
        let mut ranked: Vec<FeatureCounter> = std::mem::take(&mut self.features);
        ranked.sort_by(|a, b| {
            let strength_a = u32::from(a.ham) + u32::from(a.spam);
            let strength_b = u32::from(b.ham) + u32::from(b.spam);
            (strength_b, b.day, b.key).cmp(&(strength_a, a.day, a.key))
        });
        ranked.truncate(MAX_FEATURE_COUNTERS);
        ranked.sort_by_key(|f| f.key);
        self.features = ranked;
    }
}

fn label_rank(l: Option<FeedbackLabel>) -> u8 {
    match l {
        None => 0,
        Some(FeedbackLabel::NotSpam) => 1,
        Some(FeedbackLabel::Spam) => 2,
    }
}

/// dMsg privacy aliases are 7..=32 chars `[a-z0-9._-]` containing `-` or `.` under `@dmsg.net`.
fn looks_like_privacy_alias(address: &str) -> bool {
    let lower = address.trim().to_ascii_lowercase();
    let Some((local, domain)) = lower.rsplit_once('@') else {
        return false;
    };
    if domain != "dmsg.net" {
        return false;
    }
    let base = local.split('+').next().unwrap_or(local);
    (7..=32).contains(&base.len()) && (base.contains('-') || base.contains('.'))
}
