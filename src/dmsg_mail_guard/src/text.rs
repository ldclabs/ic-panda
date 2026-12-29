//! Full-text NFKC scanner, URL extraction, anti-truncation Markdown-safe tokenization,
//! mixed-script confusable detection, and multilingual lure counters.

use crate::skeleton::{is_invisible_char, is_latin_twin};
use icu_normalizer::ComposingNormalizerBorrowed;

/// Maximum subject bytes scanned.
pub const MAX_SUBJECT_BYTES: usize = 1_800;

/// Maximum plain/visible body bytes scanned.
pub const MAX_BODY_BYTES: usize = 60_000;

/// Hash bit width for `DMG1` linear word slots (`2^19 = 524,288` slots).
pub const DMG_HASH_BITS: u8 = 19;

/// Total slot count in `DMG1` word tables.
pub const DMG_SLOTS: usize = 1 << DMG_HASH_BITS;

const URGENCY_PHRASES: &[&str] = &[
    "act now",
    "action required",
    "as soon as possible",
    "deactivated",
    "deadline",
    "dringend",
    "expire",
    "expires",
    "expiring",
    "final notice",
    "final warning",
    "immediate",
    "immediately",
    "immédiatement",
    "last chance",
    "limited time",
    "locked",
    "restricted",
    "sofort",
    "suspend",
    "suspended",
    "terminated",
    "urgent",
    "urgente",
    "urgently",
    "within 24 hours",
    "within 48 hours",
    "срочно",
    "立即",
    "紧急",
    "尽快",
    "至急",
    "冻结",
    "停用",
    "24小时内",
];

const CREDENTIAL_PHRASES: &[&str] = &[
    "confirm your",
    "contraseña",
    "kennwort",
    "log in to",
    "login to",
    "mot de passe",
    "passwort",
    "private key",
    "reactivate",
    "re-activate",
    "recovery phrase",
    "reset your",
    "secret phrase",
    "security alert",
    "security update",
    "seed phrase",
    "senha",
    "sign in to",
    "unusual activity",
    "update your",
    "validate your",
    "verify your",
    "your account",
    "your mailbox",
    "your password",
    "your wallet",
    "验证您的",
    "核实您的",
    "重置密码",
    "登录密码",
    "助记词",
    "私钥",
    "账号异常",
    "账户异常",
    "パスワード",
];

/// Requests for money. They are ordinary business and count only where the sender's identity is in doubt.
const PAYMENT_PHRASES: &[&str] = &[
    "bank account",
    "bank details",
    "bankverbindung",
    "carte cadeau",
    "conta bancária",
    "coordonnées bancaires",
    "cuenta bancaria",
    "geschenkkarte",
    "gift card",
    "gift cards",
    "iban",
    "routing number",
    "tarjeta regalo",
    "transferencia",
    "transferência",
    "virement",
    "wire transfer",
    "überweis",
    "банковск",
    "реквизит",
    "银行账户",
    "收款账户",
    "新账户",
    "汇款",
    "转账",
    "打款",
    "货款",
    "礼品卡",
    "購物卡",
    "购物卡",
    "振込",
    "口座",
    "ギフトカード",
];

/// What a message about the state of the reader's mailbox says. Words that also mean "email address" (邮箱)
/// or a postal box (Postfach), and `mailbox` by itself ("this mailbox is not monitored"), are in too much
/// ordinary mail.
const MAILBOX_PHRASES: &[&str] = &[
    "dein postfach",
    "ihr postfach",
    "incoming mail",
    "incoming message",
    "mailbox full",
    "mailbox is almost full",
    "mailbox is full",
    "mailbox quota",
    "mailbox storage",
    "messages are on hold",
    "pending message",
    "quarantined message",
    "su buzón",
    "sua caixa de correio",
    "tu buzón",
    "undelivered message",
    "votre boîte mail",
    "your mailbox",
    "ящик переполнен",
    "容量已满",
    "空间已满",
    "邮箱容量",
    "邮箱空间",
    "邮箱升级",
    "升级邮箱",
    "隔离邮件",
    "メールボックス",
];

/// Extracted text facts, URLs, 19-bit `DMG1` slots, and unkeyed canonical tokens.
#[derive(Clone, Debug, Default)]
pub struct TextFacts {
    /// Raw HTTP(S) / `www.` URLs discovered in plain/visible text.
    pub text_urls: Vec<String>,
    /// Invisible / zero-width characters counted across subject and body.
    pub invisible_chars: u16,
    /// Latin words with Cyrillic or Greek lookalikes among their letters.
    pub mixed_script_words: u16,
    /// Mathematical / fullwidth styled lookalike letters (`U+1D400..=U+1D7FF`, `U+FF21..=U+FF5A`).
    pub styled_letters: u16,
    /// Urgency phrase matches.
    pub urgency_hits: u16,
    /// Credential / seed-phrase / password lure matches.
    pub credential_hits: u16,
    /// Requests for a payment, gift cards or a change of bank details.
    pub payment_hits: u16,
    /// Whether a line on the state of a mailbox names the reader's own address.
    pub about_own_mailbox: bool,
    /// Uppercase ratio across letters (`0.0..=1.0`).
    pub upper_share: f32,
    /// Exclamation mark count.
    pub exclamations: u16,
    /// Deduplicated 19-bit word/bigram/n-gram slots for `DMG1` inference.
    pub dmg_slots: Vec<u32>,
    /// Deduplicated canonical token strings (up to 64) for salted CRDT online learning.
    pub online_tokens: Vec<String>,
}

/// Analyze subject and visible body text in full (immune to `-- ` line truncation and `|` Markdown table
/// stripping). `own_address` is the lowercase address the message was delivered to, or empty.
pub fn analyze_text(subject: &str, body: &str, own_address: &str) -> TextFacts {
    let mut facts = TextFacts {
        // A link below the scanned part is still there to follow.
        text_urls: extract_urls(subject),
        ..TextFacts::default()
    };
    facts.text_urls.extend(extract_urls(body));

    let subj = truncate_utf8(subject, MAX_SUBJECT_BYTES);
    let body = truncate_utf8(body, MAX_BODY_BYTES);

    let mut letters = 0u32;
    let mut upper = 0u32;
    for src in [subj, body] {
        for ch in src.chars() {
            if is_invisible_char(ch) {
                facts.invisible_chars = facts.invisible_chars.saturating_add(1);
            }
            if is_styled_lookalike_letter(ch) {
                facts.styled_letters = facts.styled_letters.saturating_add(1);
            }
            if ch == '!' || ch == '！' {
                facts.exclamations = facts.exclamations.saturating_add(1);
            }
            if ch.is_alphabetic() {
                letters += 1;
                if ch.is_uppercase() {
                    upper += 1;
                }
            }
        }
    }
    facts.upper_share = if letters > 0 {
        (upper as f32) / (letters as f32)
    } else {
        0.0
    };

    let clean_subj = normalize(subj);
    let clean_body = normalize(body);
    facts.mixed_script_words =
        count_homograph_words(&clean_subj).saturating_add(count_homograph_words(&clean_body));
    let norm_subj = clean_subj.to_lowercase();
    let norm_body = clean_body.to_lowercase();

    let combined_norm = format!("{norm_subj}\n{norm_body}");
    facts.urgency_hits = count_phrase_hits(&combined_norm, URGENCY_PHRASES);
    facts.credential_hits = count_phrase_hits(&combined_norm, CREDENTIAL_PHRASES);
    facts.payment_hits = count_phrase_hits(&combined_norm, PAYMENT_PHRASES);
    facts.about_own_mailbox = !own_address.is_empty()
        && combined_norm
            .lines()
            .any(|line| line.contains(own_address) && count_phrase_hits(line, MAILBOX_PHRASES) > 0);

    let mut dmg_slots = Vec::with_capacity(256);
    let mut online_tokens = Vec::with_capacity(64);

    let subj_tokens = tokenize_section(&norm_subj, 48, &mut dmg_slots, "s:");
    let body_tokens = tokenize_section(&norm_body, 512, &mut dmg_slots, "b:");

    for tok in subj_tokens.into_iter().chain(body_tokens) {
        if online_tokens.len() >= 64 {
            break;
        }
        if !online_tokens.contains(&tok) {
            online_tokens.push(tok);
        }
    }

    dmg_slots.sort_unstable();
    dmg_slots.dedup();
    facts.dmg_slots = dmg_slots;
    facts.online_tokens = online_tokens;
    facts
}

/// Deterministic 32-bit FNV-1a + Murmur-style avalanche mix for `DMG1` 19-bit slots (operates on UTF-8 bytes).
pub fn fnv32_mix(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in text.as_bytes() {
        hash = (hash ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2c1b_3c6d);
    hash ^ (hash >> 13)
}

/// Salted 64-bit FNV-1a + SplitMix64 avalanche hash for privacy-preserving CRDT online learner keys.
pub fn salted_hash64(salt: &[u8; 16], namespace: &str, key: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for slice in [
        salt.as_slice(),
        namespace.as_bytes(),
        &[0xff],
        key.as_bytes(),
    ] {
        for &b in slice {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

fn tokenize_section(
    normalized_lower: &str,
    max_words: usize,
    dmg_slots: &mut Vec<u32>,
    prefix: &str,
) -> Vec<String> {
    let mut words: Vec<String> = Vec::with_capacity(max_words.min(128));
    // Markdown `|` and whitespace/quotes split tokens cleanly without dropping table rows.
    for raw_chunk in normalized_lower.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '|' | '<' | '>' | '"' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
            )
    }) {
        if words.len() >= max_words {
            break;
        }
        let chunk = raw_chunk.trim_matches(['.', ':', '\'', '’', '-', '_', '!', '?']);
        if chunk.is_empty() {
            continue;
        }
        // Emit dedicated sentinel slot without turning URLs/emails into English words `"url"` / `"email"`.
        if is_url_token(chunk) {
            push_slot(dmg_slots, prefix, "<url>");
            continue;
        }
        if is_email_token(chunk) {
            push_slot(dmg_slots, prefix, "<email>");
            continue;
        }
        collect_subwords(chunk, max_words, &mut words);
    }

    let mut char_ngrams = 0usize;
    for idx in 0..words.len() {
        let w = &words[idx];
        push_slot(dmg_slots, prefix, w);
        if idx > 0 {
            let mut bigram =
                String::with_capacity(prefix.len() + words[idx - 1].len() + 1 + w.len());
            bigram.push_str(prefix);
            bigram.push_str(&words[idx - 1]);
            bigram.push(' ');
            bigram.push_str(w);
            dmg_slots.push(fnv32_mix(&bigram) & ((DMG_SLOTS as u32) - 1));
        }
        // Latin 4-character boundary pieces for morphological / obfuscated word resilience (`v1agra`, etc.)
        if char_ngrams < 320 && w.is_ascii() && w.len() >= 4 && !w.starts_with('<') {
            let padded = format!("^{w}$");
            let bytes = padded.as_bytes();
            for start in 0..=bytes.len().saturating_sub(4) {
                let mut piece = String::with_capacity(6);
                piece.push_str("c:");
                piece.push_str(&padded[start..start + 4]);
                dmg_slots.push(fnv32_mix(&piece) & ((DMG_SLOTS as u32) - 1));
                char_ngrams += 1;
            }
        }
    }
    words
}

fn collect_subwords(chunk: &str, max_words: usize, out: &mut Vec<String>) {
    let mut current_latin = String::new();
    let mut current_cjk: Vec<char> = Vec::new();

    let flush_latin = |buf: &mut String, dst: &mut Vec<String>, cap: usize| {
        if !buf.is_empty() && dst.len() < cap {
            let token = if buf.len() > 30 {
                "<long>".to_owned()
            } else {
                buf.chars()
                    .map(|c| if c.is_ascii_digit() { '0' } else { c })
                    .collect()
            };
            dst.push(token);
        }
        buf.clear();
    };

    let flush_cjk = |chars: &mut Vec<char>, dst: &mut Vec<String>, cap: usize| {
        if chars.len() == 1 && dst.len() < cap {
            dst.push(chars[0].to_string());
        } else if chars.len() >= 2 {
            // Emit both 2-char and 3-char CJK n-grams so terms like "验证码" / "助记词" / "电子发票" stay intact!
            for i in 0..chars.len() - 1 {
                if dst.len() >= cap {
                    break;
                }
                let mut bi = String::with_capacity(6);
                bi.push(chars[i]);
                bi.push(chars[i + 1]);
                dst.push(bi);
                if i + 2 < chars.len() && dst.len() < cap {
                    let mut tri = String::with_capacity(9);
                    tri.push(chars[i]);
                    tri.push(chars[i + 1]);
                    tri.push(chars[i + 2]);
                    dst.push(tri);
                }
            }
        }
        chars.clear();
    };

    for ch in chunk.chars() {
        if out.len() >= max_words {
            break;
        }
        if is_cjk_char(ch) {
            flush_latin(&mut current_latin, out, max_words);
            current_cjk.push(ch);
        } else if ch.is_alphanumeric() || matches!(ch, '$' | '€' | '£' | '¥' | '%') {
            flush_cjk(&mut current_cjk, out, max_words);
            current_latin.push(ch);
        } else if matches!(ch, '\'' | '’' | '-' | '_') && !current_latin.is_empty() {
            current_latin.push(ch);
        } else {
            flush_latin(&mut current_latin, out, max_words);
            flush_cjk(&mut current_cjk, out, max_words);
        }
    }
    flush_latin(&mut current_latin, out, max_words);
    flush_cjk(&mut current_cjk, out, max_words);
}

fn push_slot(slots: &mut Vec<u32>, prefix: &str, token: &str) {
    let mut buf = String::with_capacity(prefix.len() + token.len());
    buf.push_str(prefix);
    buf.push_str(token);
    slots.push(fnv32_mix(&buf) & ((DMG_SLOTS as u32) - 1));
}

/// Every HTTP(S) and `www.` address written out in `text`, in order.
pub(crate) fn extract_urls(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(skip) = bytes[i..]
        .iter()
        .position(|b| matches!(b, b'h' | b'H' | b'w' | b'W'))
    {
        i += skip;
        let rest = &text[i..];
        let prev_byte = (i > 0).then(|| bytes[i - 1]);
        let prefix_len = if (starts_ignore_case(rest, "https://")
            || starts_ignore_case(rest, "http://"))
            && !prev_byte.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            if starts_ignore_case(rest, "https://") {
                8
            } else {
                7
            }
        } else if starts_ignore_case(rest, "www.")
            && !prev_byte.is_some_and(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'/' | b'@')
            })
        {
            4
        } else {
            i += 1;
            continue;
        };

        let after_prefix = i + prefix_len;
        let mut in_ipv6 = prefix_len >= 7 && bytes.get(after_prefix) == Some(&b'[');
        let non_cjk_host = text[after_prefix..]
            .chars()
            .next()
            .is_some_and(|c| !is_cjk_char(c));
        let mut end = after_prefix;
        for (rel, ch) in text[after_prefix..].char_indices() {
            let pos = after_prefix + rel;
            if rel == 0 && in_ipv6 && ch == '[' {
                end = pos + 1;
                continue;
            }
            if in_ipv6 && ch == ']' {
                in_ipv6 = false;
                end = pos + 1;
                continue;
            }
            if is_url_delimiter(ch) || (non_cjk_host && is_cjk_char(ch)) {
                break;
            }
            end = pos + ch.len_utf8();
        }

        let candidate = text[i..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if is_url_token(candidate) {
            out.push(candidate.to_owned());
        }
        i = end.max(after_prefix);
    }
    out
}

pub(crate) fn is_url_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '<' | '>'
                | '"'
                | '\''
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '`'
                | '【'
                | '】'
                | '（'
                | '）'
                | '《'
                | '》'
                | '「'
                | '」'
                | '『'
                | '』'
                | '〈'
                | '〉'
                | '〔'
                | '〕'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '，'
                | '。'
                | '：'
                | '；'
                | '！'
                | '？'
                | '、'
        )
}

fn is_url_token(s: &str) -> bool {
    s.len() >= 7
        && (starts_ignore_case(s, "http://")
            || starts_ignore_case(s, "https://")
            || starts_ignore_case(s, "www."))
}

fn is_email_token(s: &str) -> bool {
    if let Some((l, d)) = s.rsplit_once('@') {
        !l.is_empty() && l.len() <= 64 && d.len() >= 3 && d.contains('.')
    } else {
        false
    }
}

/// How many of `phrases` occur, each starting a word: `locked` is not in `unlocked`.
fn count_phrase_hits(haystack_lower: &str, phrases: &[&str]) -> u16 {
    let occurs = |phrase: &str| {
        haystack_lower.match_indices(phrase).any(|(at, _)| {
            !phrase.as_bytes()[0].is_ascii_alphabetic()
                || at == 0
                || !haystack_lower.as_bytes()[at - 1].is_ascii_alphabetic()
        })
    };
    phrases.iter().filter(|phrase| occurs(phrase)).count() as u16
}

/// Count the Latin words of `text`, as [`normalize`] leaves it, in which Cyrillic or Greek letters pose
/// as Latin ones (`pаypal`). A Latin stem with a Cyrillic ending (`PDFку`), a compound (`СмартTV`) and a
/// Greek symbol (`TNFα`) are ordinary writing.
pub(crate) fn count_homograph_words(text: &str) -> u16 {
    text.split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_ascii() && is_homograph(word))
        .count()
        .try_into()
        .unwrap_or(u16::MAX)
}

/// True if a run of twins stands between Latin letters, or opens the word before a lowercase one.
fn is_homograph(word: &str) -> bool {
    let mut previous: Option<char> = None;
    // The letter before the run of twins being read, if any.
    let mut run: Option<Option<char>> = None;
    for ch in word.chars() {
        if is_latin_twin(ch) {
            run.get_or_insert(previous);
        } else if let Some(before) = run.take()
            && match before {
                Some(before) => before.is_ascii_alphabetic() && ch.is_ascii_alphabetic(),
                None => ch.is_ascii_lowercase(),
            }
        {
            return true;
        }
        previous = Some(ch);
    }
    false
}

pub(crate) fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3005..=0x3007 | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
    )
}

fn is_styled_lookalike_letter(ch: char) -> bool {
    matches!(ch as u32, 0x1D400..=0x1D7FF | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A)
}

/// `text` in NFKC without invisible characters.
pub(crate) fn normalize(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(text)
        .chars()
        .filter(|c| !is_invisible_char(*c))
        .collect()
}

fn starts_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
