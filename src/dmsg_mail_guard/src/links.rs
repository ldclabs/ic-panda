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
    "cloudapp.azure.com",
    "blob.core.windows.net",
    "amazonaws.com",
    "cloudfront.net",
    "storage.googleapis.com",
    "sites.google.com",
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

/// Pages that mail systems and social networks send links through, by host and start of the path. The
/// original address is still inside the new link. A leading dot stands for any subdomain.
const LINK_REWRITERS: &[(&str, &str)] = &[
    (".awstrack.me", "/"),
    (".safelinks.protection.outlook.com", "/"),
    ("google.com", "/url?"),
    ("l.facebook.com", "/l.php?"),
    ("linkedin.com", "/redir/redirect?"),
    ("linkprotect.cudasvc.com", "/"),
    ("slack-redir.net", "/"),
    ("twitter.com", "/i/redirect?"),
    ("urldefense.com", "/"),
    ("x.com", "/i/redirect?"),
    ("youtube.com", "/redirect?"),
];

/// Mailing services and mail filters whose links hide the address they lead to.
const OPAQUE_REDIRECTORS: &[&str] = &[
    "activehosted.com",
    "aweber.com",
    "awstrack.me",
    "beehiiv.com",
    "cmail19.com",
    "cmail20.com",
    "convertkit-mail.com",
    "convertkit-mail2.com",
    "createsend1.com",
    "customeriomail.com",
    "exct.net",
    "hs-sales-engage.com",
    "hubspotemail.net",
    "hubspotlinks.com",
    "intercom-clicks.com",
    "klaviyomail.com",
    "klclick.com",
    "klclick1.com",
    "klclick2.com",
    "klclick3.com",
    "list-manage.com",
    "mandrillapp.com",
    "mimecast.com",
    "mimecastprotect.com",
    "mjt.lu",
    "mlsend.com",
    "proofpoint.com",
    "pstmrk.it",
    "rs6.net",
    "sendgrid.net",
    "sendibt2.com",
    "sendibt3.com",
    "substack.com",
];

/// Common 2nd-level registry labels under country-code TLDs (e.g. `example.com.cn`, `bank.co.uk`).
const SLD_REGISTRY_LABELS: &[&str] = &[
    "ac", "co", "com", "edu", "go", "gob", "gouv", "gov", "gr", "lg", "mil", "ne", "net", "nom",
    "or", "org", "per", "plc", "priv", "sch",
];

/// Countries in which protected brands run their own sites (`amazon.es`, `hsbc.co.in`).
const COUNTRY_TLDS: &[&str] = &[
    "ae", "at", "au", "be", "br", "ca", "ch", "cl", "cn", "cz", "de", "dk", "eg", "es", "fi", "fr",
    "gr", "hk", "hu", "id", "ie", "in", "it", "jp", "kr", "mx", "my", "nl", "no", "nz", "ph", "pl",
    "pt", "ro", "sa", "se", "sg", "th", "tr", "tw", "uk", "vn", "za",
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
    "bid", "buzz", "cf", "cfd", "click", "cyou", "ga", "gq", "icu", "link", "loan", "men", "ml",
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

/// The host as a browser resolves it: percent-decoded, IDNA-mapped and lowercase ASCII.
fn clean_host(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(literal) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return literal
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|ip| format!("[{ip}]"));
    }
    let mapped = idna::domain_to_ascii(&percent_decode(raw)).ok()?;
    let host = mapped.trim_end_matches(['.', ',', ';', ':', ')', ']', '>']);
    (!host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    .then(|| host.to_owned())
}

pub(crate) fn percent_decode(raw: &str) -> std::borrow::Cow<'_, str> {
    if !raw.contains('%') {
        return raw.into();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| raw.get(i + 1..i + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(escaped.unwrap_or(bytes[i]));
        i += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned().into()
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

/// True if `registrable` is `name` under a country's domain (`amazon.es`, `amazon.com.mx`).
pub(crate) fn is_country_site(registrable: &str, name: &str) -> bool {
    let Some(suffix) = registrable
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('.'))
    else {
        return false;
    };
    let country = match suffix.split_once('.') {
        Some((registry, country)) if SLD_REGISTRY_LABELS.binary_search(&registry).is_ok() => {
            country
        }
        Some(_) => return false,
        None => suffix,
    };
    COUNTRY_TLDS.binary_search(&country).is_ok()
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

/// True if `registrable` is itself a public mailbox provider or a built-in high-assurance domain,
/// so a similar name elsewhere is no reason to take it for an imitation.
pub fn is_well_known_domain(registrable: &str) -> bool {
    FREEMAIL_DOMAINS.binary_search(&registrable).is_ok()
        || BUILTIN_DMARC_TRUSTED_DOMAINS
            .binary_search(&registrable)
            .is_ok()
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

/// True if a browser reads `host` as an IP address: a bracketed IPv6 literal, or any name whose
/// last label is a decimal or `0x` number (`192.0.2.7`, `192.519`, `3221225991`, `0xc0000207`).
pub fn is_ip_literal(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.');
    if host.starts_with('[') {
        return host.contains(':');
    }
    let last = host.rsplit('.').next().unwrap_or_default();
    match last.strip_prefix("0x").or_else(|| last.strip_prefix("0X")) {
        Some(hex) => hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// True if `host` is an address on the reader's own machine or network (`http://127.0.0.1:3000`), where
/// nobody else can wait for them.
pub(crate) fn is_private_ip(host: &str) -> bool {
    match host.trim_matches(['[', ']']).parse() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// True if `host` is a known URL shortener.
pub fn is_shortener(host: &str) -> bool {
    SHORTENERS.contains(&host)
}

/// True if `host` is hosted on a multi-tenant free cloud / static site domain.
pub fn is_free_cloud_host(host: &str) -> bool {
    MULTI_TENANT_CLOUD_SUFFIXES
        .iter()
        .any(|&suffix| is_host_under(host, suffix))
}

fn is_host_under(host: &str, parent: &str) -> bool {
    host.strip_suffix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Parsed security facts for a single URL extracted from HTML or plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    /// Lowercase ASCII host (without `www.` or port).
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
    /// Host is an internationalized name (`xn--`), however it was written.
    pub is_punycode: bool,
    /// Host is a URL shortener.
    pub is_shortener: bool,
    /// A mail system put its own address in front of the original one, which the URL still holds.
    pub is_rewritten: bool,
    /// Host is on a free multi-tenant cloud/static platform.
    pub is_free_host: bool,
    /// Host uses a high-abuse disposable gTLD.
    pub is_high_abuse_gtld: bool,
    /// URL path/query contains credential/account/wallet keywords.
    pub has_login_path: bool,
    /// URL names a site, without a page on it.
    pub is_front_page: bool,
    /// Host has 4 or more domain labels.
    pub is_deep_host: bool,
    /// Full URL exceeds 120 bytes.
    pub is_long: bool,
    /// URL contains repeated percent-encoding obfuscation.
    pub is_heavily_encoded: bool,
}

/// Parse a link as its reader follows it. A rewritten link counts as the address it carries, unless
/// it carries several that disagree.
pub fn parse_link(raw: &str) -> Option<ParsedUrl> {
    let outer = parse_url(raw)?;
    if !outer.is_rewritten {
        return Some(outer);
    }
    let decoded = percent_decode(raw.trim());
    let mut carried = ["http://", "https://"]
        .iter()
        .flat_map(|scheme| {
            decoded
                .match_indices(scheme)
                .filter(|(at, _)| *at > 0)
                .take(3)
        })
        .filter_map(|(at, _)| {
            let address = decoded[at..].split(['&', ';']).next()?;
            parse_url(address.trim_end_matches('_'))
        });
    match carried.next() {
        Some(first) if carried.all(|other| other.registrable == first.registrable) => Some(first),
        _ => Some(outer),
    }
}

/// True if `registrable` is a mailing service, mail filter or URL shortener, whose links hide where they
/// lead.
pub fn is_opaque_redirector(registrable: &str) -> bool {
    OPAQUE_REDIRECTORS.binary_search(&registrable).is_ok() || is_shortener(registrable)
}

/// Parse an HTTP(S) or `www.` URL as a browser reads it, after stripping ASCII control characters.
pub fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s = cleaned.trim();
    let (is_plain_http, rest) = if let Some(r) = strip_ascii_case_prefix(s, "http://") {
        (true, r)
    } else if let Some(r) = strip_ascii_case_prefix(s, "https://") {
        (false, r)
    } else {
        let r = strip_ascii_case_prefix(s, "www.")?;
        (false, r)
    };
    // Browsers skip any further slashes before the host.
    let rest = rest.trim_start_matches(['/', '\\']);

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
    let is_punycode = host.split('.').any(|label| label.starts_with("xn--"));
    let short = is_shortener(&host);
    let is_rewritten = LINK_REWRITERS.iter().any(|&(rewriter, path)| {
        path_and_query.starts_with(path)
            && (host == rewriter || (rewriter.starts_with('.') && host.ends_with(rewriter)))
    });
    let free_host = is_free_cloud_host(&host);
    let abuse_gtld = is_high_abuse_gtld(&host);
    let lower_path = path_and_query.to_ascii_lowercase();
    let has_login_path = [
        "login", "log-in", "signin", "sign-in", "verify", "secure", "account", "password",
        "passwd", "webscr", "banking", "wallet", "connect", "restore", "seed", "auth", "confirm",
    ]
    .iter()
    .any(|kw| lower_path.contains(kw) || host.contains(kw));
    let path = path_and_query.split(['?', '#']).next().unwrap_or_default();
    let is_front_page = path.trim_matches(['/', '\\']).is_empty();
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
        is_rewritten,
        is_free_host: free_host,
        is_high_abuse_gtld: abuse_gtld,
        has_login_path,
        is_front_page,
        is_deep_host,
        is_long,
        is_heavily_encoded,
    })
}

/// Parse a word that is a bare domain, with or without a path (`paypal.com/login`).
pub(crate) fn parse_bare_url(word: &str) -> Option<ParsedUrl> {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    let host = word.split(['/', '?', '#']).next().unwrap_or(word);
    looks_like_explicit_domain(host).then(|| parse_url(&format!("https://{word}")))?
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
        assert!(COUNTRY_TLDS.windows(2).all(|w| w[0] < w[1]));
        assert!(FREEMAIL_DOMAINS.windows(2).all(|w| w[0] < w[1]));
        assert!(
            BUILTIN_DMARC_TRUSTED_DOMAINS
                .windows(2)
                .all(|w| w[0] < w[1])
        );
        assert!(HIGH_ABUSE_GTLDS.windows(2).all(|w| w[0] < w[1]));
        assert!(OPAQUE_REDIRECTORS.windows(2).all(|w| w[0] < w[1]));
    }
}
