//! TR39-inspired visual homograph skeleton, typosquat / cousin-domain BEC detection,
//! and protected brand impersonation table (covering global, Chinese, Web3, and dMsg brands).

use crate::links::{
    ParsedSender, is_country_site, is_exact_freemail_domain, is_well_known_domain,
    registrable_domain,
};
use crate::text::{is_cjk_char, normalize};
use icu_normalizer::DecomposingNormalizerBorrowed;
use std::sync::LazyLock;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Protected brand entry: canonical brand display name, matching keywords in display names,
/// and the brand's official registrable domains.
pub struct ProtectedBrand {
    /// Human-readable brand label.
    pub label: &'static str,
    /// Lowercase names the brand goes by, without spaces.
    pub tokens: &'static [&'static str],
    /// Official registrable domains authorized to claim this brand. `amazon.*` stands for the
    /// brand's country sites (`amazon.es`, `amazon.com.mx`). Sites that hold its customers' pages and
    /// files (`sharepoint.com`) do not belong here.
    pub domains: &'static [&'static str],
}

impl ProtectedBrand {
    /// True if `registrable` is one of the brand's own domains.
    pub fn owns(&self, registrable: &str) -> bool {
        self.domains
            .iter()
            .any(|&domain| match domain.strip_suffix(".*") {
                Some(name) => is_country_site(registrable, name),
                None => domain == registrable,
            })
    }

    /// True if a display name, split into [`name_words`], presents its sender as this brand.
    fn is_named_by(&self, words: &[String]) -> bool {
        self.tokens.iter().any(|&token| {
            if !token.is_ascii() {
                return words.concat().contains(token);
            }
            (0..words.len()).any(|start| spells(&words[start..], token))
                || words.iter().any(|word| has_bait_affix(word, token))
        })
    }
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
            "paypal.*",
            "paypal.me",
            "paypal-communication.com",
            "paypalcredit.com",
        ],
    },
    ProtectedBrand {
        label: "Apple",
        tokens: &["apple", "icloud"],
        domains: &[
            "apple.com",
            "apple.com.cn",
            "appleid.com",
            "icloud.com",
            "icloud.com.cn",
            "itunes.com",
        ],
    },
    ProtectedBrand {
        label: "Microsoft",
        tokens: &["microsoft", "office365", "onedrive"],
        domains: &[
            "microsoft.com",
            "microsoftonline.com",
            "microsoft365.com",
            "office.com",
            "office365.com",
            "live.com",
            "outlook.com",
            "onedrive.com",
            "sharepointonline.com",
            "windows.com",
            "azure.com",
            "aka.ms",
        ],
    },
    ProtectedBrand {
        label: "Google",
        tokens: &["google"],
        domains: &[
            "google.com",
            "google.*",
            "googlegroups.com",
            "withgoogle.com",
            "youtube.com",
            "android.com",
            "g.co",
            "youtu.be",
        ],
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
            "amazon.*",
            "amazonaws.com",
            "amazonpay.com",
            "a.co",
            "amzn.to",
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
        domains: &["citi.com", "citibank.com", "citibank.*"],
    },
    ProtectedBrand {
        label: "HSBC",
        tokens: &["hsbc"],
        domains: &["hsbc.com", "hsbc.*"],
    },
    ProtectedBrand {
        label: "DHL",
        tokens: &["dhl"],
        domains: &["dhl.com", "dhl.*"],
    },
    ProtectedBrand {
        label: "FedEx",
        tokens: &["fedex"],
        domains: &["fedex.com"],
    },
    ProtectedBrand {
        label: "USPS",
        tokens: &["usps"],
        domains: &["usps.com"],
    },
    ProtectedBrand {
        label: "Royal Mail",
        tokens: &["royalmail"],
        domains: &["royalmail.com"],
    },
    ProtectedBrand {
        label: "bpost",
        tokens: &["bpost"],
        domains: &["bpost.be", "bpost.cloud"],
    },
    ProtectedBrand {
        label: "PostNL",
        tokens: &["postnl"],
        domains: &["postnl.nl", "postnl.be"],
    },
    ProtectedBrand {
        label: "Colissimo",
        tokens: &["colissimo", "chronopost"],
        domains: &["colissimo.fr", "chronopost.fr", "laposte.fr", "laposte.net"],
    },
    ProtectedBrand {
        label: "Evri",
        tokens: &["evri"],
        domains: &["evri.com"],
    },
    ProtectedBrand {
        label: "SF Express",
        tokens: &["sfexpress", "顺丰速运"],
        domains: &["sf-express.com"],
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
        domains: &["openai.com", "chatgpt.com"],
    },
    ProtectedBrand {
        label: "Anthropic",
        tokens: &["anthropic"],
        domains: &["anthropic.com", "claude.ai", "claude.com"],
    },
];

/// Names a protected brand's own domains go by, each with the brand it belongs to.
static BRAND_NAMES: LazyLock<Vec<(&'static str, DomainLook)>> = LazyLock::new(|| {
    let mut names: Vec<(&str, DomainLook)> = Vec::new();
    for brand in PROTECTED_BRANDS {
        for domain in brand.domains {
            if !names
                .iter()
                .any(|(_, look)| look.name() == primary_domain_label(domain))
            {
                names.push((brand.label, DomainLook::new(domain)));
            }
        }
    }
    names
});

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
/// 2. Apply NFKD normalization and lowercase;
/// 3. Strip accents, hyphens and zero-width characters;
/// 4. Fold Cyrillic/Greek/Latin visual confusables (`0->o`, `1/i/I->l`, `rn->m`, `vv->w`, `cl->d`).
pub fn visual_skeleton(raw_label: &str) -> String {
    let (decoded, _) = idna::domain_to_unicode(raw_label);
    let nfkd = DecomposingNormalizerBorrowed::new_nfkd().normalize(&decoded);
    let mut mapped = String::with_capacity(nfkd.len());
    for ch in nfkd.chars() {
        let accent = ('\u{0300}'..='\u{036F}').contains(&ch);
        if accent || matches!(ch, '-' | '_' | '.') || is_invisible_char(ch) {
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

/// True if `ch` is a Cyrillic or Greek letter drawn like a Latin one. Those that merely resemble one,
/// such as `к` and `α`, are not here.
pub(crate) fn is_latin_twin(ch: char) -> bool {
    matches!(
        ch,
        'а' | 'е'
            | 'о'
            | 'р'
            | 'с'
            | 'у'
            | 'х'
            | 'ѕ'
            | 'і'
            | 'ј'
            | 'һ'
            | 'ӏ'
            | 'ԁ'
            | 'ԛ'
            | 'ԝ'
            | 'А'
            | 'В'
            | 'Е'
            | 'К'
            | 'М'
            | 'Н'
            | 'О'
            | 'Р'
            | 'С'
            | 'Т'
            | 'У'
            | 'Х'
            | 'Ѕ'
            | 'І'
            | 'Ј'
            | 'Ӏ'
            | 'Ԛ'
            | 'Ԝ'
            | 'ν'
            | 'ο'
            | 'Α'
            | 'Β'
            | 'Ε'
            | 'Ζ'
            | 'Η'
            | 'Ι'
            | 'Κ'
            | 'Μ'
            | 'Ν'
            | 'Ο'
            | 'Ρ'
            | 'Τ'
            | 'Υ'
            | 'Χ'
    )
}

/// True if an internationalized host can be taken for a Latin one: a name that mixes Latin letters with
/// Cyrillic or Greek ones, or one of lookalikes alone under a Latin TLD (`аррӏе.com`).
pub(crate) fn passes_for_latin(host: &str) -> bool {
    let (host, _) = idna::domain_to_unicode(host);
    let latin_tld = host.rsplit('.').next().is_some_and(str::is_ascii);
    host.split('.').any(|label| {
        let latin = label.chars().any(|c| c.is_ascii_alphabetic());
        let twins = label.chars().any(is_latin_twin);
        let foreign = label
            .chars()
            .any(|c| ('\u{0370}'..='\u{052F}').contains(&c));
        (latin && foreign)
            || (latin_tld && twins && label.chars().all(|c| c.is_ascii() || is_latin_twin(c)))
    })
}

fn fold_confusable_char(c: char) -> char {
    match c {
        '0' | 'о' | 'ο' | 'օ' | 'ӧ' | 'ө' | 'ø' => 'o',
        '1' | 'i' | 'l' | '|' | 'ı' | 'ł' | 'і' | 'ї' | 'ӏ' | 'ι' | 'ℓ' => 'l',
        'а' | 'ɑ' | 'α' => 'a',
        'в' | 'β' => 'b',
        'с' | 'ϲ' => 'c',
        'е' | 'є' | 'ε' => 'e',
        'һ' | 'ħ' => 'h',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'м' => 'm',
        'н' | 'η' => 'n',
        'р' | 'ρ' => 'p',
        'ѕ' => 's',
        'т' | 'τ' | 'ŧ' => 't',
        'у' | 'υ' | 'ү' => 'y',
        'х' | 'χ' => 'x',
        'ɡ' => 'g',
        'ԁ' | 'đ' => 'd',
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

/// A registrable domain with the skeleton of its name, computed once for any number of comparisons.
#[derive(Clone, Debug, Zeroize, ZeroizeOnDrop)]
pub struct DomainLook {
    domain: String,
    skeleton: String,
    /// A public mailbox provider, trusted sender or brand domain is itself and imitates nobody.
    genuine: bool,
}

impl DomainLook {
    /// Take the registrable part of `domain`.
    pub fn new(domain: &str) -> Self {
        let domain = registrable_domain(domain);
        Self {
            skeleton: visual_skeleton(primary_domain_label(&domain)),
            genuine: is_well_known_domain(&domain) || is_brand_domain(&domain),
            domain,
        }
    }

    /// The registrable domain.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// True if this domain could pass for `target`: the same name to the eye (`paypa1.com`), a slip of
    /// the keyboard away (`paypall.com`), or the name with a bait word attached (`acme-billing.com`).
    pub fn imitates(&self, target: &Self) -> bool {
        let (name, real) = (self.name(), target.name());
        if self.genuine || name == real || real.len() < 4 {
            return false;
        }
        (self.skeleton.len() >= 4 && self.skeleton == target.skeleton)
            || is_misspelled(name.as_bytes(), real.as_bytes())
            || has_bait_affix(name, real)
    }

    /// The protected brand this domain could pass for (e.g. `metamask-sync.pages.dev`).
    pub fn imitated_brand(&self) -> Option<&'static str> {
        BRAND_NAMES
            .iter()
            .find(|(_, name)| self.imitates(name))
            .map(|(brand, _)| *brand)
    }

    fn name(&self) -> &str {
        primary_domain_label(&self.domain)
    }
}

/// Check whether `candidate` could pass for `target`. See [`DomainLook::imitates`].
pub fn is_lookalike_domain(candidate: &str, target: &str) -> bool {
    DomainLook::new(candidate).imitates(&DomainLook::new(target))
}

/// True if `name` is `real` with nothing but bait words in front of or behind it.
fn has_bait_affix(name: &str, real: &str) -> bool {
    let is_bait = |rest: &str| {
        let rest = rest.trim_matches('-');
        !rest.is_empty()
            && rest
                .split('-')
                .all(|part| BAIT_AFFIXES.binary_search(&part).is_ok())
    };
    name.strip_prefix(real).is_some_and(is_bait) || name.strip_suffix(real).is_some_and(is_bait)
}

/// True if `name` is `real` with two neighbouring letters swapped or a letter doubled or halved. From
/// eight letters on, any one different, extra or missing letter counts. Shorter names that close are
/// too often other companies (`strike` and `stripe`, `finance` and `binance`).
fn is_misspelled(name: &[u8], real: &[u8]) -> bool {
    if real.len() < 5 {
        return false;
    }
    let start = name.iter().zip(real).take_while(|(a, b)| a == b).count();
    let (a, b) = (&name[start..], &real[start..]);
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    match (&a[..a.len() - end], &b[..b.len() - end]) {
        ([x, y], [p, q]) => x == q && y == p,
        ([x], []) | ([], [x]) => real.len() >= 8 || (start > 0 && real[start - 1] == *x),
        ([_], [_]) => real.len() >= 8,
        _ => false,
    }
}

/// True if `registrable` belongs to a protected brand.
pub fn is_brand_domain(registrable: &str) -> bool {
    PROTECTED_BRANDS.iter().any(|brand| brand.owns(registrable))
}

/// Check if a sender's display name or domain impersonates a protected brand without belonging
/// to any of that brand's official domains. Returns `(brand_label, actual_registrable_domain)`.
pub fn detect_brand_impersonation(sender: &ParsedSender) -> Option<(&'static str, String)> {
    if sender.registrable.is_empty() && sender.display_name.is_empty() {
        return None;
    }
    let (name, github_account) = split_github_note(&sender.display_name);
    let words = name_words(name);
    // Anyone can open a mailbox at a brand's own public mail service.
    let anyone = is_exact_freemail_domain(&sender.domain);
    // Apple forwards the mail for a hidden address from here, under the name of the sender.
    let forwarded = sender.domain == "privaterelay.appleid.com";
    let brand = PROTECTED_BRANDS
        .iter()
        .find(|brand| {
            !forwarded
                && (anyone || sender.registrable.is_empty() || !brand.owns(&sender.registrable))
                && !(github_account && brand.label == "GitHub")
                && brand.is_named_by(&words)
        })
        .map(|brand| brand.label)
        .or_else(|| {
            (!sender.registrable.is_empty())
                .then(|| DomainLook::new(&sender.registrable).imitated_brand())
                .flatten()
        })?;
    let shown_domain = if sender.registrable.is_empty() {
        sender.display_name.clone()
    } else {
        sender.registrable.clone()
    };
    Some((brand, shown_domain))
}

/// Split a display name into the name itself and whether that is an account on GitHub. A mailing list that
/// carries over what people write there signs it `alice (via GitHub)` or `github-actions[bot] (via GitHub)`.
/// GitHub itself never writes that. DocuSign and Google Docs do use `via` in their own mail, and so does
/// who imitates them.
fn split_github_note(name: &str) -> (&str, bool) {
    match name.trim_end().strip_suffix("(via GitHub)").map(str::trim) {
        None | Some("") => (name, false),
        Some(author) => (
            author,
            !author.contains(char::is_whitespace) && !author.eq_ignore_ascii_case("github"),
        ),
    }
}

/// The words of a display name in lowercase. A word also ends where the script changes, at a number, and
/// before a capital letter (`Apple安全中心`, `Microsoft365`, `AmazonPrime`).
fn name_words(name: &str) -> Vec<String> {
    let kind = |c: char| match c {
        _ if !c.is_alphanumeric() => 0,
        _ if c.is_numeric() => 1,
        _ if is_cjk_char(c) => 2,
        _ => 3,
    };
    let name: Vec<char> = normalize(name).chars().collect();
    name.chunk_by(|&a, &b| kind(a) == kind(b) && !(a.is_lowercase() && b.is_uppercase()))
        .filter(|word| word[0].is_alphanumeric())
        .map(|word| word.iter().collect::<String>().to_lowercase())
        .collect()
}

/// True if `token` is the first word or words of `words` run together (`Office 365`, `Wells Fargo`).
fn spells(words: &[String], token: &str) -> bool {
    let mut rest = token;
    for word in words {
        match rest.strip_prefix(word.as_str()) {
            Some("") => return true,
            Some(left) => rest = left,
            None => return false,
        }
    }
    false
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
