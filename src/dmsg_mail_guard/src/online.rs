//! Track 2a: Privacy-preserving reversible CRDT Log-Odds Count Sketch (`kind = "mail_guard"`),
//! 256-entry explicit feedback undo/dedup ring, and per-privacy-alias domain profiler.
//!
//! All sender addresses, domains, aliases, and tokens are hashed with an account-specific
//! 128-bit salt. The encrypted state contains no plaintext addresses or words.

use crate::links::is_freemail_domain;
use crate::text::salted_hash64;
use crate::types::FeedbackLabel;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Canonical format string stored inside encrypted `kind = "mail_guard"` vault objects.
pub const MAIL_GUARD_STATE_FORMAT: &str = "dmsg-mail-guard/1";

/// Maximum sparse feature counters retained per account (`4,096 * 16 B = 64 KiB` raw memory).
pub const MAX_FEATURE_COUNTERS: usize = 4_096;

/// Maximum recent explicit feedback entries retained for idempotency and exact Undo.
pub const MAX_RECENT_FEEDBACK: usize = 256;

/// Maximum evicted feedback tags retained so CRDT merges distinguish rolled-off ancestors from concurrent offline votes.
pub const MAX_ARCHIVED_TAGS: usize = 512;

/// Maximum privacy aliases tracked for unexpected-domain anomaly detection.
pub const MAX_TRACKED_ALIASES: usize = 64;

/// Maximum historical approved sender domains tracked per privacy alias.
pub const MAX_DOMAINS_PER_ALIAS: usize = 16;

/// Laplace/Dirichlet virtual prior smoothing constant preventing single-sample log-odds spikes.
const PRIOR_ALPHA: f64 = 1.5;

/// Votes of each kind it takes before content alone may flag a message. After one spam vote every
/// ordinary word of that message looks like spam, so until then only senders the user marked count.
const MIN_VOTES_TO_JUDGE_CONTENT: u32 = 5;

/// Features seen in several spam votes and rarely elsewhere that content alone needs to flag a message.
const MIN_TELLING_FEATURES: usize = 3;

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
    /// Salted hash of sender registrable domain, unless empty or a public mail service.
    pub sender_domain_key: Option<u64>,
}

/// Build salted feature keys from normalized sender, external link domains, and message tokens.
/// A public mail service says nothing about its users, so only their full address counts.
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
    let sender_domain_key =
        (!sender_registrable.is_empty() && !is_freemail_domain(sender_registrable)).then(|| {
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackRecord {
    /// Salted 64-bit email identifier tag.
    pub email_tag: u64,
    /// Active feedback direction (`None` means user explicitly cleared/undid prior feedback).
    pub label: Option<FeedbackLabel>,
    /// Logical sequence counter / day stamp for deterministic LWW resolution across devices.
    pub seq: u32,
    /// Original hashed contributions. The body may be missing or different at undo time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<u64>>,
}

/// Historical approved sender domain counter for one privacy alias.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasDomainProfile {
    /// Salted 64-bit hash of the normalized privacy alias (`alias@dmsg.net`).
    pub alias_tag: u64,
    /// `(salted_sender_domain_hash, approved_delivery_count)` pairs (at most [`MAX_DOMAINS_PER_ALIAS`]).
    pub domains: Vec<(u64, u16)>,
}

/// Result of looking up an email in [`MailGuardStateV1::recent_feedback`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackLookup {
    /// Email is not currently present in `recent_feedback` (never voted, or evicted).
    Absent,
    /// User explicitly cleared/undid prior feedback (`label: None`) while still in the ring.
    Cleared,
    /// Explicit or Screener feedback record is present in `recent_feedback`.
    Active(FeedbackLabel),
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
    /// Highest passive (`Allowed`) feedback `seq` aged out beyond `archived_tags`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub archived_passive_floor: u32,
    /// Highest explicit (`Spam` / `NotSpam` / `None`) feedback `seq` aged out beyond `archived_tags`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub archived_explicit_floor: u32,
    /// Recently evicted `(is_explicit, seq, email_tag)` tuples from `recent_feedback`
    /// (sorted by `(seq, email_tag, is_explicit)`, length <= [`MAX_ARCHIVED_TAGS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived_tags: Vec<(bool, u32, u64)>,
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
            archived_passive_floor: 0,
            archived_explicit_floor: 0,
            archived_tags: Vec::new(),
            alias_profiles: Vec::new(),
        }
    }
}

/// What the owner's votes say about a message.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnerScore {
    /// Probability of spam in basis points.
    pub bps: u16,
    /// The votes are enough to fold it.
    pub flagged: bool,
    /// The votes speak for it: the owner let this sender through, or has voted often enough to know the
    /// wording. After a few allowed senders alone, every common word would look wanted.
    pub wanted: bool,
}

impl MailGuardStateV1 {
    /// Clear all learned spam/ham counters and recent feedback while preserving alias profiles.
    pub fn reset_learned(&mut self) {
        self.reset_epoch = self.reset_epoch.saturating_add(1);
        self.total_ham = 0;
        self.total_spam = 0;
        self.features.clear();
        self.recent_feedback.clear();
        self.archived_passive_floor = 0;
        self.archived_explicit_floor = 0;
        self.archived_tags.clear();
        self.next_seq = 1;
    }

    /// Distinguish an absent/evicted email from an explicit undo (`Cleared`) or active label.
    pub fn lookup_feedback(&self, salt: &[u8; 16], email_id: &str) -> FeedbackLookup {
        let tag = salted_hash64(salt, "email_id", email_id);
        match self.recent_feedback.iter().find(|r| r.email_tag == tag) {
            None => FeedbackLookup::Absent,
            Some(r) => match r.label {
                None => FeedbackLookup::Cleared,
                Some(label) => FeedbackLookup::Active(label),
            },
        }
    }

    /// Look up an existing explicit user verdict on `email_id`, if still in the recent ring.
    pub fn user_verdict(&self, salt: &[u8; 16], email_id: &str) -> Option<FeedbackLabel> {
        match self.lookup_feedback(salt, email_id) {
            FeedbackLookup::Active(label) => Some(label),
            FeedbackLookup::Absent | FeedbackLookup::Cleared => None,
        }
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
        let previous = self
            .recent_feedback
            .iter()
            .position(|r| r.email_tag == email_tag);
        if let Some(i) = previous {
            if self.recent_feedback[i].label == new_label {
                return false;
            }
        } else if new_label.is_none()
            && !self
                .archived_tags
                .iter()
                .any(|&(_, _, tag)| tag == email_tag)
        {
            return false;
        }

        let keys: Vec<_> = sketch.weighted_keys.iter().map(|&(k, _)| k).collect();
        if let Some(i) = previous {
            let old = self.recent_feedback.remove(i);
            if let Some(label) = old.label {
                // Older v1 records did not include the original keys.
                self.adjust_counts(label, -1, 0, old.keys.as_deref().unwrap_or(&keys));
            }
        }
        if let Some(label) = new_label {
            self.adjust_counts(label, 1, day, &keys);
        }
        self.recent_feedback.push(FeedbackRecord {
            email_tag,
            label: new_label,
            seq: self.next_seq,
            keys: new_label.map(|_| keys),
        });
        self.next_seq = self.next_seq.saturating_add(1);
        self.trim_recent_and_archived();
        self.enforce_feature_budget();
        true
    }

    /// Score a message using shrunk relative-rate Bayesian log-odds (Robinson smoothing) over learned features.
    /// Returns `Some((probability_bps, flagged))` when the learner has sufficient evidence.
    pub fn score_spam(&self, sketch: &SketchFeatures) -> Option<(u16, bool)> {
        self.judge(sketch, false).map(|s| (s.bps, s.flagged))
    }

    pub(crate) fn judge(&self, sketch: &SketchFeatures, protected: bool) -> Option<OwnerScore> {
        if self.total_spam == 0 && self.total_ham == 0 {
            return None;
        }

        let denom_spam = f64::from(self.total_spam) + 2.0;
        let denom_ham = f64::from(self.total_ham) + 2.0;
        let mut weighted_llr = 0.0f64;
        let mut weight_sum = 0.0f64;
        let mut matched_features = 0usize;
        let mut telling_features = 0usize;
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
            if fc.spam >= 2 && p_raw >= 0.8 {
                telling_features += 1;
            }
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

        let knows_content = self.total_spam.min(self.total_ham) >= MIN_VOTES_TO_JUDGE_CONTENT;
        let content_tells = !protected && knows_content && telling_features >= MIN_TELLING_FEATURES;
        let flagged = !direct_sender_ham
            && ((direct_sender_spam && bps >= 7_200) || (content_tells && bps >= 8_400));
        Some(OwnerScore {
            bps,
            flagged,
            wanted: direct_sender_ham || (knows_content && bps < 5_000),
        })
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

    /// Merge historical counters by maximum, then count each recent email exactly once.
    /// Taking the maximum of the full snapshots would lose concurrent votes and revive undos.
    pub fn merge_crdt(&mut self, other: &Self) {
        if self.reset_epoch != other.reset_epoch {
            if self.reset_epoch < other.reset_epoch {
                let aliases = std::mem::take(&mut self.alias_profiles);
                self.clone_from(other);
                self.merge_alias_profiles(&aliases);
            } else {
                self.merge_alias_profiles(&other.alias_profiles);
            }
            return;
        }

        // Track exact evicted email tags so concurrent offline branches sharing low local `seq`
        // numbers are never mistaken for already-archived ancestor votes.
        let passive_floor = self
            .archived_passive_floor
            .max(other.archived_passive_floor);
        let explicit_floor = self
            .archived_explicit_floor
            .max(other.archived_explicit_floor);
        let mut archived_map: BTreeMap<u64, (u32, bool)> = BTreeMap::new();
        for &(explicit, seq, tag) in self.archived_tags.iter().chain(&other.archived_tags) {
            let entry = archived_map.entry(tag).or_insert((seq, explicit));
            if (seq, explicit) > *entry {
                *entry = (seq, explicit);
            }
        }

        let mut right = other.clone();
        let mut latest = BTreeMap::new();
        for side in [&mut *self, &mut right] {
            for record in std::mem::take(&mut side.recent_feedback) {
                if let Some(label) = record.label {
                    side.adjust_counts(label, -1, 0, record.keys.as_deref().unwrap_or_default());
                }
                let tier_floor = if record.is_explicit() {
                    explicit_floor
                } else {
                    passive_floor
                };
                let already_archived = record.seq <= tier_floor
                    || archived_map
                        .get(&record.email_tag)
                        .is_some_and(|&(arch_seq, _)| record.seq <= arch_seq);
                if already_archived {
                    continue;
                }
                let entry = latest
                    .entry(record.email_tag)
                    .or_insert_with(|| record.clone());
                if record.order() > entry.order() {
                    *entry = record;
                }
            }
        }
        self.next_seq = self.next_seq.max(right.next_seq);
        self.total_ham = self.total_ham.max(right.total_ham);
        self.total_spam = self.total_spam.max(right.total_spam);
        let mut counters = BTreeMap::new();
        for feature in self.features.drain(..).chain(right.features) {
            let fc = counters.entry(feature.key).or_insert(feature);
            fc.ham = fc.ham.max(feature.ham);
            fc.spam = fc.spam.max(feature.spam);
            fc.day = fc.day.max(feature.day);
        }
        self.features = counters.into_values().collect();
        let mut recent: Vec<_> = latest.into_values().collect();
        recent.sort_by_key(|r| (r.seq, r.email_tag));
        for record in &recent {
            if let Some(label) = record.label {
                self.adjust_counts(label, 1, 0, record.keys.as_deref().unwrap_or_default());
            }
        }
        self.recent_feedback = recent;
        self.archived_passive_floor = passive_floor;
        self.archived_explicit_floor = explicit_floor;
        self.archived_tags = archived_map
            .into_iter()
            .map(|(tag, (seq, explicit))| (explicit, seq, tag))
            .collect();
        self.trim_recent_and_archived();
        self.merge_alias_profiles(&right.alias_profiles);
        self.enforce_feature_budget();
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

    fn adjust_counts(&mut self, label: FeedbackLabel, delta: i16, day: u16, keys: &[u64]) {
        let spam = label == FeedbackLabel::Spam;
        let total = if spam {
            &mut self.total_spam
        } else {
            &mut self.total_ham
        };
        *total = total.saturating_add_signed(i32::from(delta));
        for &key in keys {
            let idx = match self.features.binary_search_by_key(&key, |f| f.key) {
                Ok(idx) => idx,
                Err(idx) if delta > 0 => {
                    self.features.insert(
                        idx,
                        FeatureCounter {
                            key,
                            ham: 0,
                            spam: 0,
                            day,
                        },
                    );
                    idx
                }
                Err(_) => continue,
            };
            let entry = &mut self.features[idx];
            entry.day = entry.day.max(day);
            let count = if spam {
                &mut entry.spam
            } else {
                &mut entry.ham
            };
            *count = count.saturating_add_signed(delta);
        }
    }

    fn trim_recent_and_archived(&mut self) {
        let mut archived_map: BTreeMap<u64, (u32, bool)> = BTreeMap::new();
        for &(explicit, seq, tag) in &self.archived_tags {
            let entry = archived_map.entry(tag).or_insert((seq, explicit));
            if (seq, explicit) > *entry {
                *entry = (seq, explicit);
            }
        }
        if self.recent_feedback.len() > MAX_RECENT_FEEDBACK {
            // Evict passive Screener `Allowed` entries before explicit user `Spam`/`NotSpam`/undo records.
            self.recent_feedback
                .sort_by_key(|r| (r.is_explicit(), r.seq, r.email_tag));
            let overflow = self.recent_feedback.len() - MAX_RECENT_FEEDBACK;
            for evicted in self.recent_feedback.drain(..overflow) {
                let explicit = evicted.is_explicit();
                let entry = archived_map
                    .entry(evicted.email_tag)
                    .or_insert((evicted.seq, explicit));
                if (evicted.seq, explicit) > *entry {
                    *entry = (evicted.seq, explicit);
                }
            }
        }
        self.recent_feedback.sort_by_key(|r| (r.seq, r.email_tag));

        let mut archived_vec: Vec<(bool, u32, u64)> = archived_map
            .into_iter()
            .map(|(tag, (seq, explicit))| (explicit, seq, tag))
            .collect();
        archived_vec.sort_by_key(|&(explicit, seq, tag)| (seq, tag, explicit));
        if archived_vec.len() > MAX_ARCHIVED_TAGS {
            let drop_count = archived_vec.len() - MAX_ARCHIVED_TAGS;
            for (explicit, seq, _) in archived_vec.drain(..drop_count) {
                if explicit {
                    self.archived_explicit_floor = self.archived_explicit_floor.max(seq);
                } else {
                    self.archived_passive_floor = self.archived_passive_floor.max(seq);
                }
            }
        }
        self.archived_tags = archived_vec;
    }

    fn enforce_feature_budget(&mut self) {
        self.features.retain(|f| f.ham > 0 || f.spam > 0);
        // Conservative canonical CBOR costs, including the undo keys and archived tag history.
        // Reserve space for all alias profiles so passive deliveries never need to prune the learner.
        const AVAILABLE: usize =
            64 * 1024 - 512 - MAX_TRACKED_ALIASES * (32 + 13 * MAX_DOMAINS_PER_ALIAS);
        let budget = AVAILABLE
            .saturating_sub(60 * self.recent_feedback.len() + 18 * self.archived_tags.len());
        let keys = self
            .recent_feedback
            .iter()
            .filter_map(|r| r.keys.as_ref())
            .flatten();
        if self.features.len() <= MAX_FEATURE_COUNTERS
            && self.features.len() * 38 + keys.clone().count() * 9 <= budget
        {
            return;
        }
        let mut costs = BTreeMap::new();
        for key in keys {
            *costs.entry(*key).or_insert(38) += 9;
        }
        self.features.sort_by_key(|f| {
            std::cmp::Reverse((u32::from(f.ham) + u32::from(f.spam), f.day, f.key))
        });
        let mut remaining = budget;
        self.features.truncate(MAX_FEATURE_COUNTERS);
        self.features.retain(|f| {
            let cost = costs.get(&f.key).copied().unwrap_or(38);
            if cost > remaining {
                return false;
            }
            remaining -= cost;
            true
        });
        self.features.sort_by_key(|f| f.key);
        for keys in self
            .recent_feedback
            .iter_mut()
            .filter_map(|r| r.keys.as_mut())
        {
            keys.retain(|key| self.features.binary_search_by_key(key, |f| f.key).is_ok());
        }
    }
}

impl FeedbackRecord {
    fn is_explicit(&self) -> bool {
        self.label != Some(FeedbackLabel::Allowed)
    }

    fn order(&self) -> (u32, u8, &Option<Vec<u64>>) {
        let rank = match self.label {
            None => 0,
            Some(FeedbackLabel::Allowed) => 1,
            Some(FeedbackLabel::NotSpam) => 2,
            Some(FeedbackLabel::Spam) => 3,
        };
        (self.seq, rank, &self.keys)
    }
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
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
