//! Full-text NFKC scanner, URL extraction, anti-truncation Markdown-safe tokenization,
//! mixed-script confusable detection, and multilingual lure counters.

use crate::skeleton::{is_invisible_char, is_latin_twin};
use icu_normalizer::ComposingNormalizerBorrowed;

/// Maximum subject bytes scanned.
pub const MAX_SUBJECT_BYTES: usize = 1_800;

/// Maximum plain/visible body bytes scanned.
pub const MAX_BODY_BYTES: usize = 60_000;

/// Maximum distinct words of a message that the learner sees.
const MAX_ONLINE_TOKENS: usize = 64;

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

/// Consonants that no English word begins with, so `0nly` and `0rder` lack an `o`, while `0min` and
/// `0users` lack a space.
const ONSETS_AFTER_O: &[&str] = &[
    "bt", "cc", "ct", "ff", "ld", "nc", "nl", "pp", "pt", "rd", "rg",
];

/// What stands before a capital `I` in some names: `McIan`, `DiIulio`, `DeIuliis` and the Irish `tIarla`.
const PREFIXES_BEFORE_I: &[&str] = &["De", "Di", "Mac", "Mc", "h", "n", "t"];

/// Text facts, URLs, and unkeyed canonical tokens.
#[derive(Clone, Debug, Default)]
pub struct TextFacts {
    /// Raw HTTP(S) / `www.` URLs discovered in plain/visible text.
    pub text_urls: Vec<String>,
    /// Latin words with Cyrillic or Greek lookalikes among their letters.
    pub mixed_script_words: u16,
    /// The first word with a letter swapped for its lookalike, such as `cIaim`, `0nly` or `1OO`.
    pub disguised_word: Option<String>,
    /// Urgency phrase matches.
    pub urgency_hits: u16,
    /// Credential / seed-phrase / password lure matches.
    pub credential_hits: u16,
    /// Requests for a payment, gift cards or a change of bank details.
    pub payment_hits: u16,
    /// Whether a line on the state of a mailbox names the reader's own address.
    pub about_own_mailbox: bool,
    /// Count of extracted visible body words (before deduplication).
    pub body_word_count: u16,
    /// Deduplicated canonical token strings for salted CRDT online learning.
    pub online_tokens: Vec<String>,
    /// Slots of the words in the table of spam wording.
    pub word_slots: Vec<u32>,
}

/// Analyze subject and visible body text in full (immune to `-- ` line truncation and `|` Markdown table
/// stripping). `own_address` is the lowercase address the message was delivered to, or empty.
pub fn analyze_text(subject: &str, body: &str, own_address: &str) -> TextFacts {
    analyze_text_ignoring(subject, body, own_address, None)
}

/// Same as [`analyze_text`], skipping words matched by `ignore` when computing [`TextFacts::word_slots`].
pub fn analyze_text_ignoring(
    subject: &str,
    body: &str,
    own_address: &str,
    ignore: Option<&dyn Fn(&str) -> bool>,
) -> TextFacts {
    let mut facts = TextFacts {
        // A link below the scanned part is still there to follow.
        text_urls: extract_urls(subject),
        ..TextFacts::default()
    };
    facts.text_urls.extend(extract_urls(body));

    let subj = truncate_utf8(subject, MAX_SUBJECT_BYTES);
    let body = truncate_utf8(body, MAX_BODY_BYTES);

    let clean_subj = normalize(subj);
    let clean_body = normalize(body);
    facts.mixed_script_words =
        count_homograph_words(&clean_subj).saturating_add(count_homograph_words(&clean_body));
    facts.disguised_word = disguised_word(&clean_subj).or_else(|| disguised_word(&clean_body));
    let norm_subj = collapse_spaced_single_cjk(clean_subj.to_lowercase());
    let norm_body = collapse_spaced_single_cjk(clean_body.to_lowercase());

    let combined_norm = format!("{norm_subj}\n{norm_body}");
    facts.urgency_hits = count_phrase_hits(&combined_norm, URGENCY_PHRASES);
    facts.credential_hits = count_phrase_hits(&combined_norm, CREDENTIAL_PHRASES);
    facts.payment_hits = count_phrase_hits(&combined_norm, PAYMENT_PHRASES);
    facts.about_own_mailbox = !own_address.is_empty()
        && combined_norm
            .lines()
            .any(|line| line.contains(own_address) && count_phrase_hits(line, MAILBOX_PHRASES) > 0);

    use crate::prior::word_slots_ignoring;
    let (subject_words, body_words) = tokenize_for_prior_inner(&norm_subj, &norm_body);
    facts.body_word_count = body_words.len().min(usize::from(u16::MAX)) as u16;
    facts.word_slots = word_slots_ignoring(&subject_words, &body_words, ignore);
    let mut online_tokens = Vec::with_capacity(MAX_ONLINE_TOKENS);
    for token in subject_words.into_iter().chain(body_words) {
        if online_tokens.len() >= MAX_ONLINE_TOKENS {
            break;
        }
        if !online_tokens.contains(&token) {
            online_tokens.push(token);
        }
    }
    facts.online_tokens = online_tokens;
    facts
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

/// Extract canonical NFKC + CJK-deobfuscated `(subject_words, body_words)` exactly as [`analyze_text`]
/// feeds them into [`crate::prior`].
pub fn tokenize_for_prior(subject: &str, body: &str) -> (Vec<String>, Vec<String>) {
    let subj = normalize(truncate_utf8(subject, MAX_SUBJECT_BYTES)).to_lowercase();
    let body = normalize(truncate_utf8(body, MAX_BODY_BYTES)).to_lowercase();
    tokenize_for_prior_inner(
        &collapse_spaced_single_cjk(subj),
        &collapse_spaced_single_cjk(body),
    )
}

fn tokenize_for_prior_inner(norm_subj: &str, norm_body: &str) -> (Vec<String>, Vec<String>) {
    (
        tokenize_section(norm_subj, 48),
        tokenize_section(norm_body, 512),
    )
}

fn tokenize_section(normalized_lower: &str, max_words: usize) -> Vec<String> {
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
        // Every address is different, so it is not a word to learn.
        if chunk.is_empty() || is_url_token(chunk) || is_email_token(chunk) {
            continue;
        }
        collect_subwords(chunk, max_words, &mut words);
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

/// The first word of `text` that swaps a letter for its lookalike to get past filters.
pub(crate) fn disguised_word(text: &str) -> Option<String> {
    text.split_whitespace()
        .filter(|chunk| !chunk.contains("://") && !chunk.contains("www.") && !chunk.contains('@'))
        .flat_map(|chunk| chunk.split(|c: char| !c.is_alphanumeric() || is_cjk_char(c)))
        .find(|word| is_disguised(word))
        .map(str::to_owned)
}

/// Code is full of names like `RemoteIp`, `groupId` and `newInstance`, but what begins with the capital
/// `I` in them never goes on with a vowel. In `deIivery` and `OnIy` a vowel follows the missing `l`.
fn is_disguised(word: &str) -> bool {
    let bytes = word.as_bytes();
    if !word.is_ascii() || !(3..=30).contains(&bytes.len()) {
        return false;
    }
    if bytes[0].is_ascii_digit() {
        let letters_o = bytes.iter().filter(|&&b| b == b'O').count();
        return (letters_o >= 2 && bytes.iter().all(|&b| b.is_ascii_digit() || b == b'O'))
            || (bytes[0] == b'0'
                && ONSETS_AFTER_O.contains(&&word[1..3])
                && bytes.len() >= 4
                && bytes[1..].iter().all(u8::is_ascii_lowercase));
    }
    bytes.len() >= 4
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b == b'I')
        && word.match_indices('I').any(|(at, _)| {
            word[..at].ends_with(|c: char| c.is_ascii_lowercase())
                && match bytes.get(at + 1) {
                    Some(b'i' | b'y') => true,
                    Some(b'a' | b'e' | b'u') => !PREFIXES_BEFORE_I.contains(&&word[..at]),
                    _ => false,
                }
        })
}

/// Rejoin runs of isolated single CJK characters split by spaces or inline decorative separators
/// (`"代·开·发·票"`, `"加 微 信 领 取"`) without merging normal multi-character CJK/Kana words (`"山田 太郎"`).
fn collapse_spaced_single_cjk(input: String) -> String {
    if input.is_ascii() || !input.chars().any(is_cjk_char) {
        return input;
    }
    let is_inline_sep = |c: char| {
        matches!(
            c,
            ' ' | '\t' | '·' | '•' | '‧' | '-' | '_' | '*' | '~' | '/'
        )
    };
    let chars: Vec<char> = input.chars().collect();
    if chars.len() < 3 {
        return input;
    }
    let is_isolated_cjk = |idx: usize| -> bool {
        is_cjk_char(chars[idx])
            && (idx == 0 || !is_cjk_char(chars[idx - 1]))
            && (idx + 1 >= chars.len() || !is_cjk_char(chars[idx + 1]))
    };

    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if is_isolated_cjk(i) {
            let mut sep_end = i + 1;
            let mut sep_count = 0usize;
            while sep_end < chars.len() && is_inline_sep(chars[sep_end]) && sep_count < 2 {
                sep_end += 1;
                sep_count += 1;
            }
            if sep_count > 0 && sep_end < chars.len() && is_isolated_cjk(sep_end) {
                out.push(chars[i]);
                i = sep_end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub(crate) fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3005..=0x3007 | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
    )
}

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
