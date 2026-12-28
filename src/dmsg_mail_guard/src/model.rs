//! Track 2b: Optional `DMG1` pre-trained model evaluator with monotonicity verification.

use crate::format::{Dmg1Image, LEAF_FEATURE, ModelFormatError};

/// Output of evaluating a [`DmgModel`] on one message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelPrediction {
    /// Raw pre-sigmoid logit `platt_a * gbdt_raw + platt_b`.
    pub logit: f32,
    /// Calibrated unwanted probability in `0.0..=1.0`.
    pub probability: f32,
    /// Probability quantized to basis points (`0..=10_000`).
    pub probability_bps: u16,
    /// True if `probability >= model.threshold()`.
    pub flagged: bool,
    /// True if secondary linear head leans toward phishing rather than ordinary marketing spam.
    pub phishing_leaning: bool,
}

/// Validated `DMG1` statistical classifier.
#[derive(Clone, Debug)]
pub struct DmgModel {
    image: Dmg1Image,
}

impl DmgModel {
    /// Construct from an already-validated [`Dmg1Image`].
    pub fn from_image(image: Dmg1Image) -> Result<Self, ModelFormatError> {
        image.validate()?;
        Ok(Self { image })
    }

    /// Decode and validate a raw `DMG1` or deflate-compressed `DMGZ` byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ModelFormatError> {
        Ok(Self {
            image: Dmg1Image::decode(bytes)?,
        })
    }

    /// Model revision number.
    pub fn revision(&self) -> u32 {
        self.image.model_revision
    }

    /// Expected dense structural feature dimension (excluding trailing `word_score`).
    pub fn dense_dim(&self) -> usize {
        usize::from(self.image.dense_dim)
    }

    /// Shipped default probability threshold.
    pub fn threshold(&self) -> f32 {
        self.image.default_threshold
    }

    /// Evaluate the two-stage linear word slots + GBDT trees on `dense_features` and `word_slots`.
    pub fn predict(&self, dense_features: &[f32], word_slots: &[u32]) -> ModelPrediction {
        let mask = ((1u32 << self.image.hash_bits) - 1) as usize;
        let mut word_sum: i32 = 0;
        let mut kind_sum: i32 = 0;

        for &raw_slot in word_slots {
            let slot = (raw_slot as usize) & mask;
            word_sum += i32::from(self.image.words[slot]);
            let slot_u32 = slot as u32;
            if let Ok(idx) = self
                .image
                .sparse_kind
                .binary_search_by_key(&slot_u32, |e| e >> 8)
            {
                let w = (self.image.sparse_kind[idx] & 0xff) as u8 as i8;
                kind_sum += i32::from(w);
            }
        }

        let norm = if word_slots.is_empty() {
            0.0f32
        } else {
            1.0f32 / (word_slots.len() as f32).sqrt()
        };
        let word_score = (word_sum as f32) * norm * self.image.word_scale + self.image.word_bias;
        let kind_score = (kind_sum as f32) * norm * self.image.kind_scale + self.image.kind_bias;

        let raw = self.eval_trees(dense_features, word_score);
        let logit = self.image.platt_a * raw + self.image.platt_b;
        let probability = 1.0f32 / (1.0f32 + (-logit).exp());
        let probability_bps = (probability * 10_000.0).round().clamp(0.0, 10_000.0) as u16;
        let flagged = probability >= self.image.default_threshold;

        ModelPrediction {
            logit,
            probability,
            probability_bps,
            flagged,
            phishing_leaning: kind_score > 0.0,
        }
    }

    /// Gatekeeper check for Phase 2 models: verify that perturbing each constrained feature `idx`
    /// upward across `probe_vectors` satisfies the declared monotonicity sign (`+1` or `-1`).
    pub fn check_monotonicity(
        &self,
        probe_vectors: &[Vec<f32>],
        constraints: &[(usize, i8)],
        deltas: &[f32],
    ) -> bool {
        for base in probe_vectors {
            let base_raw = self.eval_trees(base, 0.0);
            for &(feat_idx, direction) in constraints {
                if direction == 0 || feat_idx >= base.len() || base[feat_idx].is_nan() {
                    continue;
                }
                for &delta in deltas {
                    if delta <= 0.0 {
                        continue;
                    }
                    let mut bumped = base.clone();
                    bumped[feat_idx] += delta;
                    let next_raw = self.eval_trees(&bumped, 0.0);
                    if direction > 0 && next_raw + 1e-6 < base_raw {
                        return false;
                    }
                    if direction < 0 && next_raw - 1e-6 > base_raw {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn eval_trees(&self, dense: &[f32], word_score: f32) -> f32 {
        let word_idx = usize::from(self.image.dense_dim);
        let nodes = &self.image.nodes;
        let mut sum = self.image.base_score;

        for &root in &self.image.tree_roots {
            let mut idx = root as usize;
            while nodes[idx].feature != LEAF_FEATURE {
                let node = nodes[idx];
                let f = usize::from(node.feature);
                let v = if f == word_idx {
                    word_score
                } else {
                    dense.get(f).copied().unwrap_or(f32::NAN)
                };
                let go_left = if v.is_nan() {
                    node.missing_left()
                } else {
                    v <= node.value
                };
                idx = if go_left {
                    idx + 1
                } else {
                    idx + usize::from(node.right_rel)
                };
            }
            sum += nodes[idx].value;
        }
        sum
    }
}
