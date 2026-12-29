//! Two-head statistical spam prior with co-occurrence bigrams, structural tokens, and 256-entry
//! non-linear LUT quantization (`DMG2`), learned exclusively from public mail corpora.
//!
//! Head 0 (`general`) scores spam against all wanted mail. Head 1 (`bulk`) acts as a Stage-2 confuser
//! re-check specifically trained to distinguish commercial/snowshoe spam carrying `List-Unsubscribe`
//! from legitimate newsletters, mailing lists, and automated service notices.

/// Bits of a slot index (`2^17 = 131,072` dual-head slots).
pub const SLOT_BITS: u32 = 17;

/// Number of feature slots in the table (`98,304` unigram/structural slots + `32,768` bigram slots).
pub const SLOTS: usize = 1 << SLOT_BITS;

/// Partition boundary: `[0..UNIGRAM_SLOTS)` holds unigrams and structural features;
/// `[UNIGRAM_SLOTS..SLOTS)` holds co-occurrence bigrams so bigrams never collide with unigrams.
pub const UNIGRAM_SLOTS: usize = 3 * (SLOTS / 4);
pub const BIGRAM_SLOTS: usize = SLOTS - UNIGRAM_SLOTS;

/// 4-byte format tag at the beginning of `spam_words.bin`.
pub const TABLE_MAGIC: [u8; 4] = *b"DMG2";

/// Number of non-linear `f32` quantization centroids per head (`codebook[0]` is always `0.0`).
pub const CODEBOOK_LEN: usize = 256;

/// Header byte length: 16-byte preamble (`magic`, `const_general`, `const_bulk`, `reserved`)
/// followed by two 256-entry little-endian `f32` codebooks (`2 * 1,024` bytes).
pub const TABLE_HEADER: usize = 16 + 2 * CODEBOOK_LEN * 4;

/// Total byte size of `spam_words.bin` (`258 KiB`).
pub const TABLE_BYTES: usize = TABLE_HEADER + 2 * SLOTS;

/// Embedded two-head quantized feature table.
static TABLE: &[u8; TABLE_BYTES] = include_bytes!("spam_words.bin");

/// Stage-1 log-odds threshold from which a non-list stranger's message is folded.
pub const FOLD_FROM: f32 = 7.3;

/// Stage-2 confuser re-check log-odds threshold required alongside [`FOLD_FROM`] when a message
/// carries `List-Unsubscribe` / `List-Id` headers.
pub const BULK_FOLD_FROM: f32 = 8.4;

/// Maximum informative body words paired into adjacent bigrams.
const MAX_BODY_PAIR_WORDS: usize = 160;

/// Extract sorted, deduplicated unigram and adjacent-bigram slots for `subject` and `body`.
#[allow(dead_code)]
pub(crate) fn word_slots(subject: &[String], body: &[String]) -> Vec<u32> {
    word_slots_ignoring(subject, body, None)
}

/// Same as [`word_slots`], optionally skipping archive-owner words during public corpus training so
/// neither unigrams nor bigrams can memorize archive metadata.
pub fn word_slots_ignoring(
    subject: &[String],
    body: &[String],
    ignore: Option<&dyn Fn(&str) -> bool>,
) -> Vec<u32> {
    let keep = |word: &str| says_something(word) && !ignore.is_some_and(|skip| skip(word));
    let mut slots = Vec::with_capacity(subject.len() * 2 + body.len().min(256) * 2 + 8);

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
    hash_slices(&[prefix, word.replace('’', "'").as_bytes()]) % (UNIGRAM_SLOTS as u32)
}

/// The slot of an adjacent word pair (co-occurrence bigram) in the subject or body.
/// Mapped into `[UNIGRAM_SLOTS..SLOTS)` so bigram hashes never collide with unigrams.
pub fn pair_slot(first: &str, second: &str, in_subject: bool) -> u32 {
    let prefix: &[u8] = if in_subject { b"sp:" } else { b"bp:" };
    let a = first.replace('’', "'");
    let b = second.replace('’', "'");
    (UNIGRAM_SLOTS as u32)
        + (hash_slices(&[prefix, a.as_bytes(), b"\x1f", b.as_bytes()]) % (BIGRAM_SLOTS as u32))
}

/// The slot of a structural message feature (`st:<name>`).
pub fn struct_slot(feature: &str) -> u32 {
    hash_slices(&[b"st:", feature.as_bytes()]) % (UNIGRAM_SLOTS as u32)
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

/// Count of unigram and structural slots in a sorted `slots` slice (excluding `[UNIGRAM_SLOTS..SLOTS)`
/// bigram slots so adding residual bigrams never distorts document-length scaling across short vs long mail).
pub fn unigram_slot_count(sorted_slots: &[u32]) -> usize {
    sorted_slots.partition_point(|&s| (s as usize) < UNIGRAM_SLOTS)
}

/// Sublinear length normalization factor over distinct unigram slots so long newsletters do not
/// accumulate unbounded log-odds.
pub fn length_factor(unigram_count: usize) -> f32 {
    1.0 / (unigram_count.max(16) as f32).sqrt()
}

fn read_f32(table: &[u8], at: usize) -> f32 {
    f32::from_le_bytes([table[at], table[at + 1], table[at + 2], table[at + 3]])
}

/// Evaluate `(general_log_odds, bulk_confuser_log_odds)` against an explicit `DMG2` byte slice.
pub fn spam_scores_from_bytes(table: &[u8], slots: &[u32]) -> (f32, f32) {
    if table.len() != TABLE_BYTES || table[..4] != TABLE_MAGIC {
        return (f32::NEG_INFINITY, f32::NEG_INFINITY);
    }
    let const_general = read_f32(table, 4);
    let const_bulk = read_f32(table, 8);
    let factor = length_factor(unigram_slot_count(slots));

    let mut sum_general = 0.0f32;
    let mut sum_bulk = 0.0f32;
    let cb_general_base = 16usize;
    let cb_bulk_base = 16 + CODEBOOK_LEN * 4;
    for &s in slots {
        let idx = (s as usize) & (SLOTS - 1);
        let q_gen = usize::from(table[TABLE_HEADER + 2 * idx]);
        let q_bulk = usize::from(table[TABLE_HEADER + 2 * idx + 1]);
        if q_gen != 0 {
            sum_general += read_f32(table, cb_general_base + 4 * q_gen);
        }
        if q_bulk != 0 {
            sum_bulk += read_f32(table, cb_bulk_base + 4 * q_bulk);
        }
    }
    (
        const_general + sum_general * factor,
        const_bulk + sum_bulk * factor,
    )
}

/// Return `(general_log_odds, bulk_confuser_log_odds)` for `slots`.
pub fn spam_scores(slots: &[u32]) -> (f32, f32) {
    spam_scores_from_bytes(TABLE, slots)
}

/// Stage-1 general log-odds that a message with these feature slots is spam.
pub fn spam_log_odds(slots: &[u32]) -> f32 {
    spam_scores(slots).0
}

/// True when a stranger's message passes Stage-1 general spam threshold, and — if carrying
/// `List-Unsubscribe` / `List-Id` headers — also passes Stage-2 newsletter confuser re-check.
pub(crate) fn reads_like_spam(slots: &[u32], has_list_headers: bool) -> bool {
    let (general, bulk) = spam_scores(slots);
    if has_list_headers {
        general >= FOLD_FROM && bulk >= BULK_FOLD_FROM
    } else {
        general >= FOLD_FROM
    }
}
