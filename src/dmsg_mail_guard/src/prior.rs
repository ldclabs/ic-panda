//! Two-head statistical spam model with unigram/bigram hashing, 24-word sliding-window burst
//! pooling, collision-free document-level dense calibration weights, and 256-entry non-linear LUT
//! quantization (`DMG3`), learned exclusively from public mail corpora.
//!
//! Head 0 (`general`) scores spam against all wanted mail. Head 1 (`bulk`) acts as a Stage-2 confuser
//! re-check specifically trained to distinguish commercial/snowshoe spam carrying `List-Unsubscribe`
//! from legitimate newsletters, mailing lists, and automated service notices.

/// Bits of a slot index (`2^17 = 131,072` dual-head slots).
pub const SLOT_BITS: u32 = 17;

/// Number of feature slots in the table (`98,304` unigram slots + `32,768` bigram slots).
pub const SLOTS: usize = 1 << SLOT_BITS;

/// Partition boundary: `[0..UNIGRAM_SLOTS)` holds unigrams; `[UNIGRAM_SLOTS..SLOTS)` holds
/// co-occurrence bigrams so bigrams never collide with unigrams.
pub const UNIGRAM_SLOTS: usize = 3 * (SLOTS / 4);
pub const BIGRAM_SLOTS: usize = SLOTS - UNIGRAM_SLOTS;

/// 4-byte format tag at the beginning of `spam_words.bin`.
pub const TABLE_MAGIC: [u8; 4] = *b"DMG3";

/// Number of collision-free, length-invariant document-level dense features per head.
pub const DENSE_LEN: usize = 24;

/// Width (in informative body words) of the sliding burst-detection window.
pub const WINDOW_WORDS: usize = 24;

/// Number of non-linear `f32` quantization centroids per head (`codebook[0]` is always `0.0`).
pub const CODEBOOK_LEN: usize = 256;

/// Byte offset of `dense_general` (`[f32; DENSE_LEN]`).
pub const DENSE_GENERAL_OFFSET: usize = 24;

/// Byte offset of `dense_bulk` (`[f32; DENSE_LEN]`).
pub const DENSE_BULK_OFFSET: usize = DENSE_GENERAL_OFFSET + DENSE_LEN * 4;

/// Byte offset of `codebook_general` (`[f32; CODEBOOK_LEN]`).
pub const CB_GENERAL_OFFSET: usize = DENSE_BULK_OFFSET + DENSE_LEN * 4;

/// Byte offset of `codebook_bulk` (`[f32; CODEBOOK_LEN]`).
pub const CB_BULK_OFFSET: usize = CB_GENERAL_OFFSET + CODEBOOK_LEN * 4;

/// Header byte length: 24-byte preamble + `2 * 24` dense `f32` weights + `2 * 256` `f32` codebooks.
pub const TABLE_HEADER: usize = CB_BULK_OFFSET + CODEBOOK_LEN * 4;

/// Total byte size of `spam_words.bin` (`264,408` bytes, ~258.2 KiB).
pub const TABLE_BYTES: usize = TABLE_HEADER + 2 * SLOTS;

/// Embedded two-head quantized feature table.
static TABLE: &[u8; TABLE_BYTES] = include_bytes!("spam_words.bin");

/// General threshold for a stranger's message.
pub const FOLD_FROM: f32 = 7.6;

/// Additional threshold for mail carrying list headers or linking to several domains.
pub const BULK_FOLD_FROM: f32 = 9.4;

/// For direct image-free solicitations, Head 0 must clear `DIRECT_FOLD_FROM` and Head 1 `DIRECT_BULK_FROM`.
pub const DIRECT_FOLD_FROM: f32 = 6.0;
const DIRECT_BULK_FROM: f32 = 5.0;

/// High-assurance ceiling above which even a domain-self-consistent unknown sender is folded
/// when both heads strongly agree the prose is blatant spam.
pub const SELF_CONSISTENT_FOLD_FROM: f32 = 10.5;

/// Reduced threshold applied when `dmsg-mx` seals a newly-registered domain (`< 14` days old).
pub const NRD_FOLD_FROM: f32 = 3.2;

/// Maximum informative body words paired into adjacent bigrams.
pub const MAX_BODY_PAIR_WORDS: usize = 384;

/// Extract ordered informative body unigram slots (up to 512) before deduplication, used by
/// [`window_burst_excess_with`] to detect localized spam pitches padded with filler prose.
pub fn body_unigram_slots_ignoring(
    body: &[String],
    ignore: Option<&dyn Fn(&str) -> bool>,
) -> Vec<u32> {
    let keep = |word: &str| says_something(word) && !ignore.is_some_and(|skip| skip(word));
    body.iter()
        .map(String::as_str)
        .filter(|w| keep(w))
        .map(|w| slot(w, false))
        .collect()
}

/// Extract sorted, deduplicated unigram and adjacent-bigram slots. During training, archive-owner
/// words are skipped in both unigrams and bigrams.
pub fn word_slots_ignoring(
    subject: &[String],
    body: &[String],
    ignore: Option<&dyn Fn(&str) -> bool>,
) -> Vec<u32> {
    let keep = |word: &str| says_something(word) && !ignore.is_some_and(|skip| skip(word));
    let mut slots = Vec::with_capacity(subject.len() * 2 + body.len().min(384) * 2 + 8);

    let mut prev_subj: Option<&str> = None;
    for word in subject.iter().map(String::as_str).filter(|w| keep(w)) {
        slots.push(slot(word, true));
        if let Some(prev) = prev_subj {
            slots.push(pair_slot(prev, word, true));
        }
        prev_subj = Some(word);
    }

    let mut prev_body: Option<&str> = None;
    for (idx, word) in body
        .iter()
        .map(String::as_str)
        .filter(|w| keep(w))
        .enumerate()
    {
        slots.push(slot(word, false));
        if idx < MAX_BODY_PAIR_WORDS
            && let Some(prev) = prev_body
        {
            slots.push(pair_slot(prev, word, false));
        }
        prev_body = Some(word);
    }

    slots.sort_unstable();
    slots.dedup();
    slots
}

/// The slot of a single word in the subject (`in_subject == true`) or body (`false`).
pub fn slot(word: &str, in_subject: bool) -> u32 {
    let prefix: &[u8] = if in_subject { b"s:" } else { b"" };
    hash_slices(&[prefix, canonical_word(word).as_bytes()]) % (UNIGRAM_SLOTS as u32)
}

/// The slot of an adjacent word pair (co-occurrence bigram) in the subject or body.
/// Mapped into `[UNIGRAM_SLOTS..SLOTS)` so bigram hashes never collide with unigrams.
pub fn pair_slot(first: &str, second: &str, in_subject: bool) -> u32 {
    let prefix: &[u8] = if in_subject { b"sp:" } else { b"bp:" };
    let a = canonical_word(first);
    let b = canonical_word(second);
    (UNIGRAM_SLOTS as u32)
        + (hash_slices(&[prefix, a.as_bytes(), b"\x1f", b.as_bytes()]) % (BIGRAM_SLOTS as u32))
}

/// The slot of a structural message feature (`st:<name>`), retained for caller compatibility.
pub fn struct_slot(feature: &str) -> u32 {
    hash_slices(&[b"st:", feature.as_bytes()]) % (UNIGRAM_SLOTS as u32)
}

fn canonical_word(word: &str) -> std::borrow::Cow<'_, str> {
    if word.contains('’') {
        word.replace('’', "'").into()
    } else {
        word.into()
    }
}

fn hash_slices(parts: &[&[u8]]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for part in parts {
        for &byte in *part {
            hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        }
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2c1b_3c6d);
    hash ^= hash >> 13;
    hash
}

/// Numbers and random identifiers are different in every message. Digits have become zeros here.
pub fn says_something(word: &str) -> bool {
    word.chars().any(char::is_alphabetic)
        && !(word.contains('0') && word.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

/// Count of unigram slots in a sorted `slots` slice (excluding `[UNIGRAM_SLOTS..SLOTS)` bigram slots).
pub fn unigram_slot_count(sorted_slots: &[u32]) -> usize {
    sorted_slots.partition_point(|&s| (s as usize) < UNIGRAM_SLOTS)
}

/// Sublinear length normalization factor over distinct unigram slots so long newsletters do not
/// accumulate unbounded log-odds.
pub fn length_factor(unigram_count: usize) -> f32 {
    1.0 / (unigram_count.max(16) as f32).sqrt()
}

/// Monotone localized burst excess over `WINDOW_WORDS`-word windows when a message exceeds one window.
/// Within each window, duplicate slots count only once so repeating a single word cannot inflate it.
pub fn window_burst_excess_with<F: Fn(u32) -> f32>(
    body_seq: &[u32],
    doc_unigram_score: f32,
    weight_of: F,
) -> f32 {
    if body_seq.len() <= WINDOW_WORDS {
        return 0.0;
    }
    let inv_win = 1.0 / (WINDOW_WORDS as f32).sqrt();
    let mut max_sum = f32::NEG_INFINITY;
    // Step by 4 tokens across up to 512 body words (<= 124 windows, zero heap allocation).
    let mut start = 0usize;
    loop {
        let end = (start + WINDOW_WORDS).min(body_seq.len());
        let slice = &body_seq[end - WINDOW_WORDS..end];
        let mut seen = [u32::MAX; WINDOW_WORDS];
        let mut seen_len = 0usize;
        let mut sum = 0.0f32;
        for &s in slice {
            if !seen[..seen_len].contains(&s) {
                seen[seen_len] = s;
                seen_len += 1;
                sum += weight_of(s);
            }
        }
        if sum > max_sum {
            max_sum = sum;
        }
        if end == body_seq.len() {
            break;
        }
        start += 4;
    }
    let peak = max_sum * inv_win;
    (peak - doc_unigram_score.max(4.0)).max(0.0)
}

fn read_f32(table: &[u8], at: usize) -> f32 {
    f32::from_le_bytes([table[at], table[at + 1], table[at + 2], table[at + 3]])
}

fn dense_dot(table: &[u8], base: usize, mut mask: u32) -> f32 {
    let mut sum = 0.0f32;
    mask &= (1u32 << DENSE_LEN) - 1;
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        sum += read_f32(table, base + 4 * bit);
        mask &= mask - 1;
    }
    sum
}

/// Evaluate `(general_log_odds, bulk_confuser_log_odds)` including sliding-window burst pooling and
/// document-level dense structural weights against an explicit `DMG3` byte slice.
pub fn spam_scores_full_from_bytes(
    table: &[u8],
    slots: &[u32],
    body_unigram_seq: &[u32],
    dense_mask: u32,
) -> (f32, f32) {
    if table.len() != TABLE_BYTES || table[..4] != TABLE_MAGIC {
        return (f32::NEG_INFINITY, f32::NEG_INFINITY);
    }
    let const_general = read_f32(table, 4);
    let const_bulk = read_f32(table, 8);
    let win_general = read_f32(table, 12);
    let win_bulk = read_f32(table, 16);

    let unigram_end = unigram_slot_count(slots);
    let factor = length_factor(unigram_end);

    let mut u_gen = 0.0f32;
    let mut u_bulk = 0.0f32;
    for &s in &slots[..unigram_end] {
        let idx = (s as usize) & (SLOTS - 1);
        let q_g = usize::from(table[TABLE_HEADER + 2 * idx]);
        let q_b = usize::from(table[TABLE_HEADER + 2 * idx + 1]);
        if q_g != 0 {
            u_gen += read_f32(table, CB_GENERAL_OFFSET + 4 * q_g);
        }
        if q_b != 0 {
            u_bulk += read_f32(table, CB_BULK_OFFSET + 4 * q_b);
        }
    }

    let mut b_gen = 0.0f32;
    let mut b_bulk = 0.0f32;
    for &s in &slots[unigram_end..] {
        let idx = (s as usize) & (SLOTS - 1);
        let q_g = usize::from(table[TABLE_HEADER + 2 * idx]);
        let q_b = usize::from(table[TABLE_HEADER + 2 * idx + 1]);
        if q_g != 0 {
            b_gen += read_f32(table, CB_GENERAL_OFFSET + 4 * q_g);
        }
        if q_b != 0 {
            b_bulk += read_f32(table, CB_BULK_OFFSET + 4 * q_b);
        }
    }

    let doc_u_gen = u_gen * factor;
    let doc_u_bulk = u_bulk * factor;
    let burst_gen = if win_general > 0.0 && body_unigram_seq.len() > WINDOW_WORDS {
        win_general
            * window_burst_excess_with(body_unigram_seq, doc_u_gen, |s| {
                let q = usize::from(table[TABLE_HEADER + 2 * ((s as usize) & (SLOTS - 1))]);
                if q == 0 {
                    0.0
                } else {
                    read_f32(table, CB_GENERAL_OFFSET + 4 * q)
                }
            })
    } else {
        0.0
    };
    let burst_bulk = if win_bulk > 0.0 && body_unigram_seq.len() > WINDOW_WORDS {
        win_bulk
            * window_burst_excess_with(body_unigram_seq, doc_u_bulk, |s| {
                let q = usize::from(table[TABLE_HEADER + 2 * ((s as usize) & (SLOTS - 1)) + 1]);
                if q == 0 {
                    0.0
                } else {
                    read_f32(table, CB_BULK_OFFSET + 4 * q)
                }
            })
    } else {
        0.0
    };

    let d_gen = dense_dot(table, DENSE_GENERAL_OFFSET, dense_mask);
    let d_bulk = dense_dot(table, DENSE_BULK_OFFSET, dense_mask);

    (
        const_general + doc_u_gen + b_gen * factor + burst_gen + d_gen,
        const_bulk + doc_u_bulk + b_bulk * factor + burst_bulk + d_bulk,
    )
}

/// Evaluate `(general_log_odds, bulk_confuser_log_odds)` against an explicit `DMG3` byte slice
/// using word slots alone.
pub fn spam_scores_from_bytes(table: &[u8], slots: &[u32]) -> (f32, f32) {
    spam_scores_full_from_bytes(table, slots, &[], 0)
}

/// Return `(general_log_odds, bulk_confuser_log_odds)` for `slots`, `body_unigram_seq`, and `dense_mask`.
pub fn spam_scores_full(slots: &[u32], body_unigram_seq: &[u32], dense_mask: u32) -> (f32, f32) {
    spam_scores_full_from_bytes(TABLE, slots, body_unigram_seq, dense_mask)
}

/// Return `(general_log_odds, bulk_confuser_log_odds)` for `slots`.
pub fn spam_scores(slots: &[u32]) -> (f32, f32) {
    spam_scores_from_bytes(TABLE, slots)
}

/// Stage-1 general log-odds that a message with these feature slots is spam.
pub fn spam_log_odds(slots: &[u32]) -> f32 {
    spam_scores(slots).0
}

/// Require the newsletter check on multi-site digests even when their list headers are missing.
pub(crate) fn reads_like_spam_full(
    slots: &[u32],
    body_unigram_seq: &[u32],
    dense_mask: u32,
    bulk_mail: bool,
    direct: bool,
    newly_registered_domain: bool,
) -> bool {
    let (general, bulk) = spam_scores_full(slots, body_unigram_seq, dense_mask);
    if newly_registered_domain && general.min(bulk) >= NRD_FOLD_FROM {
        return true;
    }
    if bulk_mail {
        general >= FOLD_FROM && bulk >= BULK_FOLD_FROM
    } else {
        general >= FOLD_FROM || (direct && general >= DIRECT_FOLD_FROM && bulk >= DIRECT_BULK_FROM)
    }
}

/// True when an unknown self-consistent domain sends prose so strongly matching spam on both heads
/// that transactional protection yields.
pub(crate) fn reads_like_self_consistent_spam(
    slots: &[u32],
    body_unigram_seq: &[u32],
    dense_mask: u32,
) -> bool {
    let (general, bulk) = spam_scores_full(slots, body_unigram_seq, dense_mask);
    general >= SELF_CONSISTENT_FOLD_FROM && bulk >= SELF_CONSISTENT_FOLD_FROM
}
