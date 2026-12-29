//! Wording that spam shares and wanted mail does not, learned from public mail. With it the guard folds
//! spam for an account that has not taught the personal learner anything yet.
//!
//! The table holds one weight per slot, and every word has its slot by hash, so it contains no text.
//! `examples/mail_guard_train.rs` of `dmsg_client` makes it.

/// Bits of a slot number.
const SLOT_BITS: u32 = 18;

/// Number of weights in the table.
pub const SLOTS: usize = 1 << SLOT_BITS;

/// Bytes before the weights: the constant term and the unit of the weights, both `f32` in little endian.
pub const TABLE_HEADER: usize = 8;

/// One signed byte per slot after the header.
static TABLE: &[u8; TABLE_HEADER + SLOTS] = include_bytes!("spam_words.bin");

/// The log-odds from which a stranger's message is folded. It was fixed before the table was first tried on
/// a real mailbox. Check that again before changing it.
const FOLD_FROM: f32 = 7.0;

/// The distinct slots of a message's words.
pub(crate) fn word_slots(subject: &[String], body: &[String]) -> Vec<u32> {
    let mut slots: Vec<u32> = subject
        .iter()
        .map(|word| (word, true))
        .chain(body.iter().map(|word| (word, false)))
        .filter(|(word, _)| says_something(word))
        .map(|(word, in_subject)| slot(word, in_subject))
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// The slot of a word as [`crate::text::analyze_text`] cuts it. A word in the subject is not the same as in
/// the body.
pub fn slot(word: &str, in_subject: bool) -> u32 {
    let prefix: &[u8] = if in_subject { b"s:" } else { b"" };
    let mut hash = prefix
        .iter()
        .copied()
        .chain(word.replace('’', "'").bytes())
        .fold(0x811c_9dc5u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2c1b_3c6d);
    hash ^= hash >> 13;
    hash & (SLOTS as u32 - 1)
}

/// Numbers and random identifiers are different in every message. Digits have become zeros here.
fn says_something(word: &str) -> bool {
    word.chars().any(char::is_alphabetic)
        && !(word.contains('0') && word.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

/// What each weight of a message with `count` slots is multiplied by, so that long mail does not add up to
/// spam.
pub fn length_factor(count: usize) -> f32 {
    1.0 / (count.max(16) as f32).sqrt()
}

/// The log-odds that a message with these words is spam.
pub fn spam_log_odds(slots: &[u32]) -> f32 {
    let number =
        |at: usize| f32::from_le_bytes([TABLE[at], TABLE[at + 1], TABLE[at + 2], TABLE[at + 3]]);
    let (constant, unit) = (number(0), number(4));
    let sum: i32 = slots
        .iter()
        .map(|&slot| i32::from(TABLE[TABLE_HEADER + slot as usize].cast_signed()))
        .sum();
    constant + sum as f32 * unit * length_factor(slots.len())
}

/// True if a stranger's message with these words is spam almost for certain.
pub(crate) fn reads_like_spam(slots: &[u32]) -> bool {
    spam_log_odds(slots) >= FOLD_FROM
}
