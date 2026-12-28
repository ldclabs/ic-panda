//! TR39-inspired visual homograph skeleton, typosquat / cousin-domain BEC detection,
//! and protected brand impersonation table (covering global, Chinese, Web3, and dMsg brands).

use crate::links::{ParsedSender, is_exact_freemail_domain, registrable_domain};
use icu_normalizer::ComposingNormalizerBorrowed;

/// Protected brand entry: canonical brand display name, matching keywords in display names,
/// and the brand's official registrable domains.
pub struct ProtectedBrand {
    /// Human-readable brand label.
    pub label: &'static str,
    /// Lowercase compact keywords matched against display names or lookalike domains.
    pub tokens: &'static [&'static str],
    /// Official registrable domains authorized to claim this brand.
    pub domains: &'static [&'static str],
}

/// Curated high-value impersonation targets across finance, cloud/dev, Chinese platforms, Web3, and dMsg.
pub const PROTECTED_BRANDS: &[ProtectedBrand] = &[
    ProtectedBrand {
        label: "dMsg",
        tokens: &["dmsg"],
        domains: &["dmsg.net", "dmsg.io"],
    },
    ProtectedBrand {
        label: "PayPal",
        tokens: &["paypal"],
        domains: &[
            "paypal.com",
            "paypal.co.uk",
            "paypal.de",
            "paypal.fr",
            "paypal.ca",
            "paypal.com.au",
            "paypal.cn",
            "paypalcredit.com",
        ],
    },
    ProtectedBrand {
        label: "Apple",
        tokens: &["apple", "icloud"],
        domains: &["apple.com", "icloud.com", "itunes.com", "apple.com.cn"],
    },
    ProtectedBrand {
        label: "Microsoft",
        tokens: &["microsoft", "office365", "onedrive"],
        domains: &[
            "microsoft.com",
            "microsoftonline.com",
            "office.com",
            "live.com",
            "outlook.com",
            "onedrive.com",
            "windows.com",
        ],
    },
    ProtectedBrand {
        label: "Google",
        tokens: &["google"],
        domains: &["google.com", "youtube.com", "android.com", "withgoogle.com"],
    },
    ProtectedBrand {
        label: "GitHub",
        tokens: &["github"],
        domains: &["github.com", "github.io", "githubusercontent.com"],
    },
    ProtectedBrand {
        label: "GitLab",
        tokens: &["gitlab"],
        domains: &["gitlab.com"],
    },
    ProtectedBrand {
        label: "Cloudflare",
        tokens: &["cloudflare"],
        domains: &["cloudflare.com"],
    },
    ProtectedBrand {
        label: "Amazon",
        tokens: &["amazon", "aws"],
        domains: &[
            "amazon.com",
            "amazon.co.uk",
            "amazon.co.jp",
            "amazon.de",
            "amazon.fr",
            "amazon.ca",
            "amazon.com.au",
            "amazon.cn",
            "amazonaws.com",
        ],
    },
    ProtectedBrand {
        label: "Stripe",
        tokens: &["stripe"],
        domains: &["stripe.com"],
    },
    ProtectedBrand {
        label: "DocuSign",
        tokens: &["docusign"],
        domains: &["docusign.com", "docusign.net"],
    },
    ProtectedBrand {
        label: "Dropbox",
        tokens: &["dropbox"],
        domains: &["dropbox.com", "dropboxmail.com"],
    },
    ProtectedBrand {
        label: "Chase",
        tokens: &["jpmorganchase", "chasebank"],
        domains: &["chase.com", "jpmorgan.com"],
    },
    ProtectedBrand {
        label: "Bank of America",
        tokens: &["bankofamerica"],
        domains: &["bankofamerica.com"],
    },
    ProtectedBrand {
        label: "Wells Fargo",
        tokens: &["wellsfargo"],
        domains: &["wellsfargo.com", "wellsfargoemail.com"],
    },
    ProtectedBrand {
        label: "Citibank",
        tokens: &["citibank"],
        domains: &["citi.com", "citibank.com"],
    },
    ProtectedBrand {
        label: "HSBC",
        tokens: &["hsbc"],
        domains: &["hsbc.com", "hsbc.co.uk", "hsbc.com.hk"],
    },
    ProtectedBrand {
        label: "DHL",
        tokens: &["dhl"],
        domains: &["dhl.com", "dhl.de"],
    },
    ProtectedBrand {
        label: "FedEx",
        tokens: &["fedex"],
        domains: &["fedex.com"],
    },
    ProtectedBrand {
        label: "MetaMask",
        tokens: &["metamask"],
        domains: &["metamask.io"],
    },
    ProtectedBrand {
        label: "Coinbase",
        tokens: &["coinbase"],
        domains: &["coinbase.com"],
    },
    ProtectedBrand {
        label: "Binance",
        tokens: &["binance"],
        domains: &["binance.com", "binance.us"],
    },
    ProtectedBrand {
        label: "OKX",
        tokens: &["okx"],
        domains: &["okx.com"],
    },
    ProtectedBrand {
        label: "Ledger",
        tokens: &["ledgerwallet", "ledgerlive"],
        domains: &["ledger.com"],
    },
    ProtectedBrand {
        label: "Trezor",
        tokens: &["trezor"],
        domains: &["trezor.io"],
    },
    ProtectedBrand {
        label: "Alipay",
        tokens: &["alipay", "支付宝"],
        domains: &["alipay.com", "antgroup.com"],
    },
    ProtectedBrand {
        label: "WeChat",
        tokens: &["wechat", "微信支付", "微信安全"],
        domains: &["wechat.com", "qq.com", "tencent.com"],
    },
    ProtectedBrand {
        label: "ICBC",
        tokens: &["icbc", "工商银行"],
        domains: &["icbc.com.cn"],
    },
    ProtectedBrand {
        label: "CMB",
        tokens: &["cmbchina", "招商银行"],
        domains: &["cmbchina.com"],
    },
    ProtectedBrand {
        label: "OpenAI",
        tokens: &["openai", "chatgpt"],
        domains: &["openai.com"],
    },
    ProtectedBrand {
        label: "Anthropic",
        tokens: &["anthropic"],
        domains: &["anthropic.com", "claude.ai"],
    },
];

const BAIT_AFFIXES: &[&str] = &[
    "account",
    "accounts",
    "alert",
    "alerts",
    "auth",
    "billing",
    "claim",
    "confirm",
    "connect",
    "finance",
    "help",
    "helpdesk",
    "id",
    "invoice",
    "invoices",
    "live",
    "login",
    "mail",
    "notice",
    "online",
    "pay",
    "payment",
    "payments",
    "portal",
    "recover",
    "recovery",
    "restore",
    "secure",
    "security",
    "service",
    "signin",
    "sso",
    "support",
    "sync",
    "team",
    "update",
    "validate",
    "verification",
    "verify",
    "wallet",
];

/// Extract the primary tenant/organization label from a registrable domain
/// (e.g. `acme.com` -> `acme`, `acme.com.cn` -> `acme`, `metamask-sync.pages.dev` -> `metamask-sync`).
pub fn primary_domain_label(reg_domain: &str) -> &str {
    reg_domain.split('.').next().unwrap_or(reg_domain)
}

/// Convert a domain label into a canonical visual homograph skeleton:
/// 1. Decode IDN Punycode (`xn--...`) to Unicode;
/// 2. Apply NFKC normalization and lowercase;
/// 3. Strip hyphens and zero-width characters;
/// 4. Fold Cyrillic/Greek/Latin visual confusables (`0->o`, `1/i/I->l`, `rn->m`, `vv->w`, `cl->d`).
pub fn visual_skeleton(raw_label: &str) -> String {
    let (decoded, _) = idna::domain_to_unicode(raw_label);
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(&decoded);
    let mut mapped = String::with_capacity(nfkc.len());
    for ch in nfkc.chars() {
        if ch == '-' || ch == '_' || ch == '.' || is_invisible_char(ch) {
            continue;
        }
        for c in ch.to_lowercase() {
            mapped.push(fold_confusable_char(c));
        }
    }
    collapse_multichar_confusables(&mapped)
}

/// True if `ch` is a zero-width, bidi-override, or invisible format character.
pub fn is_invisible_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
    )
}

fn fold_confusable_char(c: char) -> char {
    match c {
        '0' | 'о' | 'ο' | 'օ' | 'ӧ' | 'ө' => 'o',
        '1' | 'i' | 'l' | '|' | 'і' | 'ї' | 'ӏ' | 'ι' | 'ℓ' => 'l',
        'а' | 'ɑ' | 'α' => 'a',
        'в' | 'β' => 'b',
        'с' | 'ϲ' => 'c',
        'е' | 'є' | 'ε' => 'e',
        'һ' => 'h',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'м' => 'm',
        'н' | 'η' => 'n',
        'р' | 'ρ' => 'p',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'у' | 'υ' | 'ү' => 'y',
        'х' | 'χ' => 'x',
        'ɡ' => 'g',
        'ԁ' => 'd',
        'ԛ' => 'q',
        'ԝ' => 'w',
        'ᴢ' | 'ζ' => 'z',
        other => other,
    }
}

fn collapse_multichar_confusables(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() {
            match (bytes[i], bytes[i + 1]) {
                (b'r', b'n') => {
                    out.push('m');
                    i += 2;
                    continue;
                }
                (b'v', b'v') => {
                    out.push('w');
                    i += 2;
                    continue;
                }
                (b'c', b'l') => {
                    out.push('d');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Check whether `candidate_reg` visually or structurally impersonates `target_reg`
/// (homograph skeleton match, 1-char typosquat on >= 5-char names, or `-billing`/`-verify` bait affix).
pub fn is_lookalike_domain(candidate_reg: &str, target_reg: &str) -> bool {
    let cand = registrable_domain(candidate_reg);
    let targ = registrable_domain(target_reg);
    if cand.is_empty() || targ.is_empty() || cand == targ {
        return false;
    }

    let cand_label = primary_domain_label(&cand);
    let targ_label = primary_domain_label(&targ);
    if targ_label.len() < 4 || cand_label.is_empty() {
        return false;
    }

    // 1. Exact visual homograph skeleton match (e.g. `paypa1.com`, `acrne.com`, `xn--pple-43d.com`, `acme-corp` vs `acmecorp` across different TLD/bait).
    let cand_skel = visual_skeleton(cand_label);
    let targ_skel = visual_skeleton(targ_label);
    if cand_skel.len() >= 4 && cand_skel == targ_skel && cand_label != targ_label {
        return true;
    }

    // 2. Single-character edit distance typosquat on labels of length >= 5 (e.g. `githuh.com` vs `github.com`).
    if targ_label.len() >= 5
        && cand_label.is_ascii()
        && targ_label.is_ascii()
        && edit_distance_at_most_one(cand_label.as_bytes(), targ_label.as_bytes())
        && cand_label != targ_label
    {
        return true;
    }

    // 3. Cousin-domain bait affixation (e.g. `acme-billing.com`, `verify-acme.org`, `metamask-sync.pages.dev`).
    has_bait_affix(cand_label, targ_label)
}

fn has_bait_affix(cand_label: &str, targ_label: &str) -> bool {
    let lower_cand = cand_label.to_ascii_lowercase();
    let lower_targ = targ_label.to_ascii_lowercase();
    if let Some(rest) = lower_cand.strip_prefix(&lower_targ) {
        let rest = rest.trim_start_matches('-');
        if !rest.is_empty()
            && rest
                .split('-')
                .all(|part| BAIT_AFFIXES.binary_search(&part).is_ok())
        {
            return true;
        }
    }
    if let Some(rest) = lower_cand.strip_suffix(&lower_targ) {
        let rest = rest.trim_end_matches('-');
        if !rest.is_empty()
            && rest
                .split('-')
                .all(|part| BAIT_AFFIXES.binary_search(&part).is_ok())
        {
            return true;
        }
    }
    false
}

fn edit_distance_at_most_one(a: &[u8], b: &[u8]) -> bool {
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > 1 {
        return false;
    }
    if la == lb {
        let mut diffs = 0usize;
        for i in 0..la {
            if a[i] != b[i] {
                diffs += 1;
                if diffs > 1 {
                    // Also check adjacent transposition (e.g. `gogle` / `payapl`).
                    if diffs == 2 && i > 0 && a[i - 1] == b[i] && a[i] == b[i - 1] {
                        return a[i + 1..] == b[i + 1..];
                    }
                    return false;
                }
            }
        }
        return diffs == 1;
    }
    let (short, long) = if la < lb { (a, b) } else { (b, a) };
    let (mut i, mut j, mut skipped) = (0, 0, false);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else if !skipped {
            skipped = true;
            j += 1;
        } else {
            return false;
        }
    }
    true
}

/// Check if a sender's display name or domain impersonates a protected brand without belonging
/// to any of that brand's official domains. Returns `(brand_label, actual_registrable_domain)`.
pub fn detect_brand_impersonation(sender: &ParsedSender) -> Option<(&'static str, String)> {
    if sender.registrable.is_empty() {
        return None;
    }
    let nfkc_name = ComposingNormalizerBorrowed::new_nfkc()
        .normalize(&sender.display_name)
        .to_lowercase();
    let compact_name: String = nfkc_name
        .chars()
        .filter(|c| !is_invisible_char(*c) && (c.is_alphanumeric() || !c.is_ascii()))
        .collect();
    let name_words: Vec<&str> = nfkc_name
        .split(|c: char| !c.is_alphanumeric() && c.is_ascii())
        .filter(|w| !w.is_empty())
        .collect();

    let bare_freemail = is_exact_freemail_domain(&sender.domain);
    for brand in PROTECTED_BRANDS {
        let is_official = !bare_freemail && brand.domains.contains(&sender.registrable.as_str());
        if is_official {
            continue;
        }
        let name_claims_brand = brand.tokens.iter().any(|&tok| {
            if !tok.is_ascii() || tok.len() >= 5 {
                compact_name.contains(tok)
            } else {
                name_words.contains(&tok)
            }
        });
        let domain_mimics_brand = !brand.domains.contains(&sender.registrable.as_str())
            && brand
                .domains
                .iter()
                .any(|&official| is_lookalike_domain(&sender.registrable, official));

        if name_claims_brand || domain_mimics_brand {
            return Some((brand.label, sender.registrable.clone()));
        }
    }
    None
}

/// Check if an external link host visually impersonates a protected brand (e.g. `metamask-sync.pages.dev`).
pub fn detect_link_brand_lookalike(link_registrable: &str) -> Option<&'static str> {
    for brand in PROTECTED_BRANDS {
        if brand.domains.contains(&link_registrable) {
            return None;
        }
    }
    for brand in PROTECTED_BRANDS {
        if brand
            .domains
            .iter()
            .any(|&official| is_lookalike_domain(link_registrable, official))
        {
            return Some(brand.label);
        }
    }
    None
}

/// True if `domain` embeds standalone phishing bait words (`secure-update-center.top`, `account-verify.org`).
pub fn is_bait_domain(reg_domain: &str) -> bool {
    let label = primary_domain_label(reg_domain).to_ascii_lowercase();
    if !label.contains('-') {
        return false;
    }
    let parts: Vec<&str> = label.split('-').filter(|p| !p.is_empty()).collect();
    let bait_hits = parts
        .iter()
        .filter(|p| BAIT_AFFIXES.binary_search(p).is_ok())
        .count();
    bait_hits >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bait_affixes_table_is_strictly_sorted() {
        assert!(BAIT_AFFIXES.windows(2).all(|w| w[0] < w[1]));
    }
}
