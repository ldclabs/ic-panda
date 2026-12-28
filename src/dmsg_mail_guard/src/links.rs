//! URL authority normalization, Public Suffix + multi-tenant cloud boundary extraction,
//! IP literal / userinfo / shortener / free-host detection, and RFC 5322 sender parsing.

/// Maximum number of unique URLs inspected per message.
pub const MAX_URLS: usize = 200;

const SHORTENERS: &[&str] = &[
    "bit.ly",
    "tinyurl.com",
    "t.co",
    "goo.gl",
    "ow.ly",
    "is.gd",
    "buff.ly",
    "rebrand.ly",
    "cutt.ly",
    "rb.gy",
    "shorturl.at",
    "t.ly",
    "s.id",
    "lnkd.in",
    "tiny.cc",
    "bl.ink",
    "v.gd",
    "qrco.de",
    "urlz.fr",
    "dwz.cn",
    "t.cn",
];

/// Multi-tenant cloud / static-hosting public suffixes where `<a>.<suffix>` and `<b>.<suffix>`
/// belong to completely independent untrusted tenants (MUST NOT collapse to `<suffix>`).
const MULTI_TENANT_CLOUD_SUFFIXES: &[&str] = &[
    "pages.dev",
    "workers.dev",
    "r2.dev",
    "trycloudflare.com",
    "web.app",
    "firebaseapp.com",
    "appspot.com",
    "vercel.app",
    "netlify.app",
    "github.io",
    "gitlab.io",
    "herokuapp.com",
    "azurewebsites.net",
    "blob.core.windows.net",
    "amazonaws.com",
    "cloudfront.net",
    "storage.googleapis.com",
    "weebly.com",
    "wixsite.com",
    "blogspot.com",
    "000webhostapp.com",
    "glitch.me",
    "repl.co",
    "replit.app",
    "webflow.io",
    "godaddysites.com",
    "ipfs.io",
    "dweb.link",
    "ngrok.io",
    "ngrok-free.app",
    "duckdns.org",
    "fly.dev",
    "onrender.com",
    "railway.app",
    "supabase.co",
];

/// Common 2nd-level registry labels under country-code TLDs (e.g. `example.com.cn`, `bank.co.uk`).
const SLD_REGISTRY_LABELS: &[&str] = &[
    "ac", "co", "com", "edu", "go", "gob", "gouv", "gov", "gr", "lg", "mil", "ne", "net", "nom",
    "or", "org", "per", "plc", "priv", "sch",
];

/// Public freemail domains (global, Chinese, and privacy-focused consumer providers).
const FREEMAIL_DOMAINS: &[&str] = &[
    "126.com",
    "139.com",
    "163.com",
    "189.cn",
    "aliyun.com",
    "aol.com",
    "fastmail.com",
    "foxmail.com",
    "free.fr",
    "gmail.com",
    "gmx.com",
    "gmx.de",
    "gmx.net",
    "googlemail.com",
    "hey.com",
    "hotmail.co.uk",
    "hotmail.com",
    "hotmail.fr",
    "icloud.com",
    "libero.it",
    "live.com",
    "mac.com",
    "mail.com",
    "mail.ru",
    "me.com",
    "msn.com",
    "orange.fr",
    "outlook.com",
    "pm.me",
    "proton.me",
    "protonmail.com",
    "qq.com",
    "rediffmail.com",
    "sina.cn",
    "sina.com",
    "sohu.com",
    "tuta.com",
    "tutanota.com",
    "vip.163.com",
    "vip.qq.com",
    "web.de",
    "yahoo.co.jp",
    "yahoo.co.uk",
    "yahoo.com",
    "yahoo.fr",
    "yandex.com",
    "yandex.ru",
    "yeah.net",
    "zoho.com",
];

/// Built-in high-assurance senders trusted ONLY when `dmsg-mx` confirms strict `dmarc_pass == true`.
const BUILTIN_DMARC_TRUSTED_DOMAINS: &[&str] = &[
    "1password.com",
    "adobe.com",
    "airbnb.com",
    "alipay.com",
    "amazon.ca",
    "amazon.co.jp",
    "amazon.co.uk",
    "amazon.com",
    "amazon.de",
    "amazon.fr",
    "americanexpress.com",
    "anthropic.com",
    "apple.com",
    "atlassian.com",
    "aws.amazon.com",
    "bankofamerica.com",
    "barclays.co.uk",
    "barclays.com",
    "binance.com",
    "bitbucket.org",
    "booking.com",
    "chase.com",
    "citi.com",
    "citibank.com",
    "cloudflare.com",
    "cmbchina.com",
    "coinbase.com",
    "dhl.com",
    "digitalocean.com",
    "dmsg.net",
    "docker.com",
    "docusign.com",
    "docusign.net",
    "dropbox.com",
    "ebay.com",
    "fedex.com",
    "figma.com",
    "github.com",
    "gitlab.com",
    "hsbc.co.uk",
    "hsbc.com",
    "icbc.com.cn",
    "jd.com",
    "jpmorgan.com",
    "kraken.com",
    "linear.app",
    "linkedin.com",
    "mastercard.com",
    "microsoft.com",
    "microsoftonline.com",
    "mozilla.org",
    "netflix.com",
    "netlify.com",
    "notion.so",
    "npmjs.com",
    "okx.com",
    "openai.com",
    "paypal.com",
    "revolut.com",
    "shopify.com",
    "slack.com",
    "spotify.com",
    "steampowered.com",
    "stripe.com",
    "taobao.com",
    "tencent.com",
    "uber.com",
    "ups.com",
    "usps.com",
    "vercel.com",
    "visa.com",
    "weixin.qq.com",
    "wellsfargo.com",
    "wise.com",
    "zoom.us",
];

/// High-abuse disposable gTLDs (note: country-code TLDs like `.cn`, `.jp`, `.de`, `.uk` are NEVER penalized).
const HIGH_ABUSE_GTLDS: &[&str] = &[
    "bid", "buzz", "cfd", "click", "cyou", "ga", "gq", "icu", "link", "loan", "men", "ml",
    "monster", "mov", "quest", "rest", "sbs", "tk", "top", "win", "xyz", "zip",
];

/// Parsed RFC 5322 `From` or `Reply-To` identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedSender {
    /// Display name stripped of outer quotes and control characters.
    pub display_name: String,
    /// Normalized lowercase `local@domain` address.
    pub address: String,
    /// Local part before `@`.
    pub local: String,
    /// Raw lowercase domain after `@`.
    pub domain: String,
    /// Registrable organizational / tenant domain.
    pub registrable: String,
}

/// Parse an RFC 5322 sender header (`"Display Name" <user@domain>` or `user@domain`).
pub fn parse_sender(raw: &str) -> ParsedSender {
    let bounded: String = raw.chars().filter(|c| !c.is_control()).take(500).collect();
    let trimmed = bounded.trim();

    let (raw_display, candidate_addr) = if let (Some(lt), Some(gt)) =
        (trimmed.rfind('<'), trimmed.rfind('>'))
        && lt < gt
    {
        (&trimmed[..lt], trimmed[lt + 1..gt].trim())
    } else {
        ("", extract_first_email_token(trimmed).unwrap_or(""))
    };

    let display_name = raw_display
        .trim()
        .trim_matches(['"', '\''])
        .trim()
        .to_owned();

    let address = normalize_email_address(candidate_addr).unwrap_or_default();
    let (local, domain) = match address.rsplit_once('@') {
        Some((l, d)) => (l.to_owned(), d.to_owned()),
        None => (String::new(), String::new()),
    };
    let registrable = if domain.is_empty() {
        String::new()
    } else {
        registrable_domain(&domain)
    };

    ParsedSender {
        display_name,
        address,
        local,
        domain,
        registrable,
    }
}

/// Normalize a single `local@domain` address if syntactically valid.
pub fn normalize_email_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(['<', '>', '"', '\'', ',', ';']);
    if trimmed.is_empty() || trimmed.len() > 320 {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain_raw) = trimmed.rsplit_once('@')?;
    if local.is_empty() || local.contains(['<', '>', '(', ')', ',', ';', ':']) {
        return None;
    }
    let domain = clean_host(domain_raw)?;
    if !domain.contains('.') && !is_ip_literal(&domain) {
        return None;
    }
    Some(format!("{}:{domain}", local.to_ascii_lowercase()).replacen(':', "@", 1))
}

fn extract_first_email_token(text: &str) -> Option<&str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '<' | '>' | '"' | '\''))
        .find(|tok| {
            if let Some((l, d)) = tok.rsplit_once('@') {
                !l.is_empty() && d.contains('.')
            } else {
                false
            }
        })
}

fn clean_host(raw: &str) -> Option<String> {
    if let Some(literal) = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    {
        return literal
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|ip| format!("[{ip}]"));
    }
    let host = raw
        .trim()
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '>'])
        .to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') || !c.is_ascii())
    {
        Some(host)
    } else {
        None
    }
}

/// Extract the registrable organizational or multi-tenant domain from a lowercase host.
pub fn registrable_domain(host: &str) -> String {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h);
    if h.is_empty() || is_ip_literal(h) {
        return h.to_owned();
    }

    for &cloud in MULTI_TENANT_CLOUD_SUFFIXES {
        if h == cloud {
            return h.to_owned();
        }
        if let Some(prefix) = h.strip_suffix(cloud)
            && let Some(without_dot) = prefix.strip_suffix('.')
            && let Some(tenant) = without_dot.rsplit('.').next()
            && !tenant.is_empty()
        {
            return format!("{tenant}.{cloud}");
        }
    }

    let parts: Vec<&str> = h.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return parts.join(".");
    }
    let tld = parts[parts.len() - 1];
    let sld = parts[parts.len() - 2];
    if tld.len() == 2 && SLD_REGISTRY_LABELS.binary_search(&sld).is_ok() {
        parts[parts.len() - 3..].join(".")
    } else {
        parts[parts.len() - 2..].join(".")
    }
}

/// True if `domain` (or its registrable parent) is a known public freemail provider.
pub fn is_freemail_domain(domain: &str) -> bool {
    let lower = domain.to_ascii_lowercase();
    let reg = registrable_domain(&lower);
    FREEMAIL_DOMAINS.binary_search(&reg.as_str()).is_ok()
        || FREEMAIL_DOMAINS.binary_search(&lower.as_str()).is_ok()
}

/// True if `domain` itself is an exact public consumer freemail host (excludes corporate subdomains
/// such as `weixin.qq.com` or `insideicloud.icloud.com`).
pub fn is_exact_freemail_domain(domain: &str) -> bool {
    let lower = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    FREEMAIL_DOMAINS.binary_search(&lower.as_str()).is_ok()
}

/// True if `address` belongs to a high-assurance sender domain on the built-in DMARC list.
pub fn is_builtin_dmarc_trusted(address: &str) -> bool {
    let Some(norm) = normalize_email_address(address) else {
        return false;
    };
    let Some((_, domain)) = norm.rsplit_once('@') else {
        return false;
    };
    if is_exact_freemail_domain(domain) {
        return false;
    }
    if domain == "accounts.google.com"
        || norm == "noreply@google.com"
        || BUILTIN_DMARC_TRUSTED_DOMAINS.binary_search(&domain).is_ok()
    {
        return true;
    }
    if is_freemail_domain(domain) {
        return false;
    }
    let reg = registrable_domain(domain);
    BUILTIN_DMARC_TRUSTED_DOMAINS
        .binary_search(&reg.as_str())
        .is_ok()
}

/// True if `host` uses a high-abuse disposable gTLD (excludes all country-code TLDs).
pub fn is_high_abuse_gtld(host: &str) -> bool {
    let Some(tld) = host.rsplit('.').next() else {
        return false;
    };
    HIGH_ABUSE_GTLDS.binary_search(&tld).is_ok()
}

/// True if `host` is an IPv4 dotted quad, packed integer/hex IP, or bracketed IPv6 literal.
pub fn is_ip_literal(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() {
        return false;
    }
    if h.starts_with('[') && h.contains(':') {
        return true;
    }
    if let Some(hex_part) = h.strip_prefix("0x").or_else(|| h.strip_prefix("0X"))
        && !hex_part.is_empty()
        && hex_part.chars().all(|c| c.is_ascii_hexdigit())
    {
        return true;
    }
    if h.as_bytes()[0].is_ascii_digit() && h.parse::<u32>().is_ok() {
        return true;
    }
    let mut octets = 0usize;
    for part in h.split('.') {
        if part.is_empty() {
            return false;
        }
        let ok = if let Some(hx) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            !hx.is_empty() && hx.len() <= 2 && hx.chars().all(|c| c.is_ascii_hexdigit())
        } else {
            part.len() <= 4 && part.chars().all(|c| c.is_ascii_digit())
        };
        if !ok {
            return false;
        }
        octets += 1;
    }
    octets == 4
}

/// True if `host` is a known URL shortener.
pub fn is_shortener(host: &str) -> bool {
    SHORTENERS.contains(&host)
}

/// True if `host` is hosted on a multi-tenant free cloud / static site domain.
pub fn is_free_cloud_host(host: &str) -> bool {
    MULTI_TENANT_CLOUD_SUFFIXES.iter().any(|&s| {
        host == s
            || (host.len() > s.len()
                && host.ends_with(s)
                && host.as_bytes()[host.len() - s.len() - 1] == b'.')
    })
}

/// Parsed security facts for a single URL extracted from HTML or plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    /// Normalized lowercase host (without `www.` or port).
    pub host: String,
    /// Registrable organizational or multi-tenant domain.
    pub registrable: String,
    /// Scheme is unencrypted `http://`.
    pub is_plain_http: bool,
    /// Authority contained `user@host` spoofing prefix.
    pub has_userinfo: bool,
    /// Non-standard TCP port (`!= 80` and `!= 443`).
    pub non_standard_port: bool,
    /// Host is an IP literal.
    pub is_ip: bool,
    /// Host contains Punycode (`xn--`) or raw non-ASCII IDN characters.
    pub is_punycode: bool,
    /// Host is a URL shortener.
    pub is_shortener: bool,
    /// Host is on a free multi-tenant cloud/static platform.
    pub is_free_host: bool,
    /// Host uses a high-abuse disposable gTLD.
    pub is_high_abuse_gtld: bool,
    /// URL path/query contains credential/account/wallet keywords.
    pub has_login_path: bool,
    /// Host has 4 or more domain labels.
    pub is_deep_host: bool,
    /// Full URL exceeds 120 bytes.
    pub is_long: bool,
    /// URL contains repeated percent-encoding obfuscation.
    pub is_heavily_encoded: bool,
}

/// Parse an HTTP(S) or `www.` URL after stripping ASCII control characters.
pub fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(1024).collect();
    let s = cleaned.trim();
    let (is_plain_http, rest) = if let Some(r) = strip_ascii_case_prefix(s, "http://") {
        (true, r)
    } else if let Some(r) = strip_ascii_case_prefix(s, "https://") {
        (false, r)
    } else {
        let r = strip_ascii_case_prefix(s, "www.")?;
        (false, r)
    };

    let authority_end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let mut authority = &rest[..authority_end];
    let path_and_query = &rest[authority_end..];
    if authority.is_empty() {
        return None;
    }

    let has_userinfo = if let Some(at_idx) = authority.rfind('@') {
        authority = &authority[at_idx + 1..];
        true
    } else {
        false
    };

    let (host_part, port_num) = split_host_port(authority);
    let raw_host = clean_host(host_part)?;
    let host = raw_host
        .strip_prefix("www.")
        .unwrap_or(&raw_host)
        .to_owned();
    if host.is_empty() || (!host.contains('.') && !is_ip_literal(&host)) {
        return None;
    }

    let registrable = registrable_domain(&host);
    let is_ip = is_ip_literal(&host);
    let is_punycode = host.split('.').any(|lbl| lbl.starts_with("xn--")) || !host.is_ascii();
    let short = is_shortener(&host);
    let free_host = is_free_cloud_host(&host);
    let abuse_gtld = is_high_abuse_gtld(&host);
    let lower_path = path_and_query.to_ascii_lowercase();
    let has_login_path = [
        "login", "log-in", "signin", "sign-in", "verify", "secure", "account", "password",
        "passwd", "webscr", "banking", "wallet", "connect", "restore", "seed", "auth", "confirm",
    ]
    .iter()
    .any(|kw| lower_path.contains(kw) || host.contains(kw));
    let is_deep_host = !is_ip && host.split('.').count() >= 4;
    let is_long = s.len() > 120;
    let is_heavily_encoded = count_percent_escapes(s) >= 3;

    Some(ParsedUrl {
        host,
        registrable,
        is_plain_http,
        has_userinfo,
        non_standard_port: matches!(port_num, Some(p) if p != 0 && p != 80 && p != 443),
        is_ip,
        is_punycode,
        is_shortener: short,
        is_free_host: free_host,
        is_high_abuse_gtld: abuse_gtld,
        has_login_path,
        is_deep_host,
        is_long,
        is_heavily_encoded,
    })
}

/// Extract a domain-like target shown inside anchor visible text (e.g. `https://paypal.com/login` or `www.mybank.com`).
pub fn extract_claimed_domain_in_label(label: &str) -> Option<String> {
    for raw_token in label.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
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
            )
    }) {
        let tok = raw_token.trim_matches(['.', ',', ';', ':', '!', '?']);
        if tok.len() < 4 {
            continue;
        }
        if (strip_ascii_case_prefix(tok, "http://").is_some()
            || strip_ascii_case_prefix(tok, "https://").is_some()
            || strip_ascii_case_prefix(tok, "www.").is_some())
            && let Some(u) = parse_url(tok)
        {
            return Some(u.registrable);
        }
        if !tok.contains('@') {
            let host_candidate = tok.split(['/', '?', '#']).next().unwrap_or(tok);
            if looks_like_explicit_domain(host_candidate)
                && let Some(u) = parse_url(&format!("https://{host_candidate}"))
            {
                return Some(u.registrable);
            }
        }
    }
    None
}

fn looks_like_explicit_domain(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('.').collect();
    if parts.len() < 2 || parts.len() > 5 {
        return false;
    }
    if !parts.iter().all(|p| {
        !p.is_empty()
            && !p.starts_with('-')
            && !p.ends_with('-')
            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    }) {
        return false;
    }
    matches!(
        parts[parts.len() - 1],
        "com"
            | "net"
            | "org"
            | "io"
            | "co"
            | "gov"
            | "edu"
            | "bank"
            | "app"
            | "dev"
            | "ai"
            | "me"
            | "cn"
            | "jp"
            | "uk"
            | "de"
            | "fr"
            | "es"
            | "it"
            | "nl"
            | "au"
            | "ca"
            | "ch"
            | "hk"
            | "sg"
            | "kr"
            | "tw"
            | "br"
            | "in"
            | "info"
            | "biz"
            | "finance"
            | "exchange"
    )
}

fn strip_ascii_case_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn split_host_port(authority: &str) -> (&str, Option<u16>) {
    if authority.starts_with('[') {
        if let Some(close) = authority.find(']') {
            let rest = &authority[close + 1..];
            let port = rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
            return (&authority[..=close], port);
        }
        return (authority, None);
    }
    if let Some((h, p)) = authority.rsplit_once(':')
        && !p.is_empty()
        && p.chars().all(|c| c.is_ascii_digit())
    {
        return (h, p.parse::<u16>().ok());
    }
    (authority, None)
}

fn count_percent_escapes(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'%' && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit()
        {
            count += 1;
            i += 3;
        } else {
            i += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_lookup_tables_are_strictly_sorted() {
        assert!(SLD_REGISTRY_LABELS.windows(2).all(|w| w[0] < w[1]));
        assert!(FREEMAIL_DOMAINS.windows(2).all(|w| w[0] < w[1]));
        assert!(
            BUILTIN_DMARC_TRUSTED_DOMAINS
                .windows(2)
                .all(|w| w[0] < w[1])
        );
        assert!(HIGH_ABUSE_GTLDS.windows(2).all(|w| w[0] < w[1]));
    }
}
