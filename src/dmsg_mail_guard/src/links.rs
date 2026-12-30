//! URL authority normalization, Public Suffix + multi-tenant cloud boundary extraction,
//! IP literal / userinfo / shortener / free-host detection, and RFC 5322 sender parsing.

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
    ("urldefense.proofpoint.com", "/"),
    ("x.com", "/i/redirect?"),
    ("youtube.com", "/redirect?"),
];

/// Mailing services and mail filters whose links hide the address they lead to.
const OPAQUE_REDIRECTORS: &[&str] = &[
    "acemlnb.com",
    "activehosted.com",
    "aweber.com",
    "awstrack.me",
    "beehiiv.com",
    "bmetrack.com",
    "campaign-archive.com",
    "cmail19.com",
    "cmail20.com",
    "convertkit-mail.com",
    "convertkit-mail2.com",
    "createsend1.com",
    "customeriomail.com",
    "etrack01.com",
    "exct.net",
    "feedblitz.com",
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
    "maillist-manage.com",
    "maillist-manage.net",
    "mandrillapp.com",
    "mimecast.com",
    "mimecastprotect.com",
    "mjt.lu",
    "mlsend.com",
    "mltrk.io",
    "postmarkapp.com",
    "proofpoint.com",
    "pstmrk.it",
    "rs6.net",
    "sendgrid.net",
    "sendibt2.com",
    "sendibt3.com",
    "sparkpostmail.com",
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

/// Public freemail domains (global, Chinese, European, Asian, and privacy-focused consumer providers).
const FREEMAIL_DOMAINS: &[&str] = &[
    "126.com",
    "139.com",
    "163.com",
    "189.cn",
    "abv.bg",
    "alice.it",
    "aliyun.com",
    "aol.com",
    "bk.ru",
    "centrum.cz",
    "daum.net",
    "dmsg.net",
    "fastmail.com",
    "foxmail.com",
    "free.fr",
    "freenet.de",
    "gmail.com",
    "gmx.at",
    "gmx.ch",
    "gmx.com",
    "gmx.de",
    "gmx.net",
    "googlemail.com",
    "hanmail.net",
    "hey.com",
    "hotmail.co.uk",
    "hotmail.com",
    "hotmail.fr",
    "icloud.com",
    "inbox.lv",
    "inbox.ru",
    "interia.pl",
    "laposte.net",
    "libero.it",
    "list.ru",
    "live.com",
    "mac.com",
    "mail.bg",
    "mail.com",
    "mail.ee",
    "mail.ru",
    "me.com",
    "msn.com",
    "naver.com",
    "o2.pl",
    "onet.pl",
    "orange.fr",
    "outlook.com",
    "pm.me",
    "proton.me",
    "protonmail.com",
    "qq.com",
    "rambler.ru",
    "rediffmail.com",
    "rocketmail.com",
    "seznam.cz",
    "sfr.fr",
    "sina.cn",
    "sina.com",
    "sohu.com",
    "t-online.de",
    "tin.it",
    "tiscali.it",
    "tut.by",
    "tuta.com",
    "tutanota.com",
    "ukr.net",
    "vip.163.com",
    "vip.qq.com",
    "virgilio.it",
    "wanadoo.fr",
    "web.de",
    "wp.pl",
    "yahoo.co.jp",
    "yahoo.co.uk",
    "yahoo.com",
    "yahoo.fr",
    "yandex.com",
    "yandex.ru",
    "yeah.net",
    "ymail.com",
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
    "beauty",
    "bid",
    "boats",
    "bond",
    "buzz",
    "cf",
    "cfd",
    "christmas",
    "click",
    "country",
    "cyou",
    "date",
    "download",
    "faith",
    "ga",
    "gdn",
    "gq",
    "hair",
    "icu",
    "kim",
    "link",
    "loan",
    "makeup",
    "men",
    "ml",
    "mom",
    "monster",
    "mov",
    "okinawa",
    "party",
    "quest",
    "racing",
    "rest",
    "review",
    "ryukyu",
    "sbs",
    "science",
    "skin",
    "stream",
    "surf",
    "tk",
    "top",
    "trade",
    "webcam",
    "win",
    "xyz",
    "zip",
];

/// Low-cost promotional gTLDs heavily used in snowshoe affiliate marketing campaigns.
const CHEAP_PROMO_GTLDS: &[&str] = &[
    "biz", "club", "digital", "guru", "info", "life", "live", "living", "online", "pro", "shop",
    "site", "space", "store", "today", "vip", "website", "work", "world",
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

/// True if `host` uses a low-cost promotional gTLD common in snowshoe marketing bulk mail.
pub fn is_cheap_promo_gtld(host: &str) -> bool {
    let Some(tld) = host.rsplit('.').next() else {
        return false;
    };
    CHEAP_PROMO_GTLDS.binary_search(&tld).is_ok()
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
    /// Authority contained `user@host` spoofing prefix.
    pub has_userinfo: bool,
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
    /// URL opens a web page in online file storage, such as `storage.googleapis.com/bucket/a.html`.
    pub is_stored_page: bool,
    /// URL path/query contains credential/account/wallet keywords.
    pub has_login_path: bool,
    /// URL names a site, without a page on it.
    pub is_front_page: bool,
}

/// Parse a link as its reader follows it. A rewritten link counts as the address it carries; if it
/// carries several, a redirect parameter or the riskiest external destination wins.
pub fn parse_link(raw: &str) -> Option<ParsedUrl> {
    link_destination(raw).map(|(link, _)| link)
}

/// Keep the destination text for checks that also need its fragment.
pub(crate) fn link_destination(raw: &str) -> Option<(ParsedUrl, std::borrow::Cow<'_, str>)> {
    let mut current = parse_url(raw)?;
    let mut current_raw = std::borrow::Cow::Borrowed(raw.trim());
    for _ in 0..2 {
        if !current.is_rewritten {
            break;
        }
        let Some((mut next, next_raw)) = unwrap_rewritten_url(&current_raw, &current) else {
            break;
        };
        next.has_userinfo |= current.has_userinfo;
        current = next;
        current_raw = next_raw.into();
    }
    Some((current, current_raw))
}

fn unwrap_rewritten_url(raw: &str, outer: &ParsedUrl) -> Option<(ParsedUrl, String)> {
    let without_frag = raw.split('#').next().unwrap_or(raw);
    let (path_part, query_opt) = match without_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (without_frag, None),
    };

    let mut candidates: Vec<(bool, u8, ParsedUrl, String)> = Vec::new();
    let push_candidate =
        |is_target: bool, candidate_str: &str, out: &mut Vec<(bool, u8, ParsedUrl, String)>| {
            let trimmed = candidate_str
                .split("__;")
                .next()
                .unwrap_or(candidate_str)
                .trim()
                .trim_end_matches('_');
            if let Some(parsed) = parse_url(trimmed) {
                let risk = carried_url_risk(&parsed);
                out.push((is_target, risk, parsed, trimmed.to_owned()));
            }
        };
    let scan_embedded =
        |is_target: bool, text: &str, out: &mut Vec<(bool, u8, ParsedUrl, String)>| {
            let lower = text.to_ascii_lowercase();
            let mut offsets: Vec<usize> = ["http://", "https://"]
                .iter()
                .flat_map(|scheme| lower.match_indices(scheme).map(|(at, _)| at))
                .collect();
            offsets.sort_unstable();
            offsets.dedup();
            for at in offsets.into_iter().take(32) {
                let tail = &text[at..];
                let end = tail
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '&' | ';' | '"' | '\'' | '<' | '>')
                    })
                    .unwrap_or(tail.len());
                push_candidate(is_target, &tail[..end], out);
            }
        };

    if let Some(query) = query_opt {
        for param in query.split(['&', ';']).take(64) {
            let (key, val) = param.split_once('=').unwrap_or(("", param));
            let key_low = key.trim().to_ascii_lowercase();
            let is_target = matches!(
                key_low.as_str(),
                "url"
                    | "u"
                    | "q"
                    | "a"
                    | "target"
                    | "dest"
                    | "destination"
                    | "redirect"
                    | "redirect_uri"
                    | "redirect_url"
                    | "to"
                    | "next"
                    | "goto"
                    | "link"
                    | "href"
            );
            let d1 = percent_decode(val.trim());
            let mut d2 = percent_decode(&d1).into_owned();
            if (outer.registrable == "urldefense.com" || outer.host == "urldefense.proofpoint.com")
                && (strip_ascii_case_prefix(&d2, "http-3a__").is_some()
                    || strip_ascii_case_prefix(&d2, "https-3a__").is_some())
            {
                d2 = decode_proofpoint_v2(&d2);
            }
            let d2_trim = d2.trim();
            let before = candidates.len();
            if strip_ascii_case_prefix(d2_trim, "http://").is_some()
                || strip_ascii_case_prefix(d2_trim, "https://").is_some()
            {
                push_candidate(is_target, d2_trim, &mut candidates);
            }
            if candidates.len() == before {
                scan_embedded(is_target, d2_trim, &mut candidates);
            }
        }
    }

    // Also inspect rewritten paths such as AWS SES `/L0/https:%2F%2F.../1/...` (one percent-encoded
    // path segment) and Proofpoint `/v3/__https://...__;` (literal slashes delimited by `__;`).
    if let Some(after_scheme) = path_part.find("://").map(|at| &path_part[at + 3..])
        && let Some(slash) = after_scheme.find('/')
    {
        let outer_path = &after_scheme[slash..];
        let before = candidates.len();
        for seg in outer_path.split('/').filter(|s| !s.is_empty()).take(16) {
            let s1 = percent_decode(seg);
            let s2 = percent_decode(&s1);
            let s2_trim = s2.trim();
            if strip_ascii_case_prefix(s2_trim, "http://").is_some()
                || strip_ascii_case_prefix(s2_trim, "https://").is_some()
            {
                push_candidate(true, s2_trim, &mut candidates);
            }
        }
        if candidates.len() == before {
            let p1 = percent_decode(outer_path);
            let p2 = percent_decode(&p1);
            scan_embedded(true, &p2, &mut candidates);
        }
    }

    if candidates.is_empty() {
        return None;
    }
    let has_external = candidates
        .iter()
        .any(|(_, _, u, _)| u.registrable != outer.registrable);
    let has_target = candidates.iter().any(|(is_target, _, u, _)| {
        *is_target && (!has_external || u.registrable != outer.registrable)
    });
    candidates
        .into_iter()
        .filter(|(is_target, _, u, _)| {
            (!has_external || u.registrable != outer.registrable) && (!has_target || *is_target)
        })
        .max_by_key(|(_, risk, _, _)| *risk)
        .map(|(_, _, parsed, raw_str)| (parsed, raw_str))
}

fn carried_url_risk(url: &ParsedUrl) -> u8 {
    let mut risk = 0u8;
    if url.is_ip {
        risk = risk.saturating_add(32);
    }
    if url.has_userinfo {
        risk = risk.saturating_add(32);
    }
    if url.is_stored_page {
        risk = risk.saturating_add(16);
    }
    if url.is_free_host && url.has_login_path {
        risk = risk.saturating_add(16);
    }
    if url.is_punycode {
        risk = risk.saturating_add(8);
    }
    if url.is_shortener {
        risk = risk.saturating_add(4);
    }
    if url.has_login_path {
        risk = risk.saturating_add(2);
    }
    if url.is_rewritten {
        risk = risk.saturating_add(1);
    }
    risk
}

fn decode_proofpoint_v2(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut pct = String::with_capacity(encoded.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-'
            && let Some(hex) = encoded.get(i + 1..i + 3)
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            pct.push('%');
            pct.push_str(hex);
            i += 3;
        } else if bytes[i] == b'_' {
            pct.push('/');
            i += 1;
        } else {
            let ch = encoded[i..].chars().next().unwrap_or('\0');
            pct.push(ch);
            i += ch.len_utf8();
        }
    }
    percent_decode(&pct).into_owned()
}

/// True if `registrable` is a mailing service or mail filter whose links hide where they lead.
/// Public anonymous URL shorteners do not qualify.
pub fn is_opaque_redirector(registrable: &str) -> bool {
    OPAQUE_REDIRECTORS.binary_search(&registrable).is_ok()
}

/// Parse an HTTP(S) or `www.` URL as a browser reads it, after stripping ASCII control characters.
pub fn parse_url(raw: &str) -> Option<ParsedUrl> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s = cleaned.trim();
    let rest = ["http://", "https://", "www."]
        .iter()
        .find_map(|prefix| strip_ascii_case_prefix(s, prefix))?;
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

    let raw_host = clean_host(strip_port(authority))?;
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
    let lower_path = path_and_query.to_ascii_lowercase();
    let has_login_path = [
        "login", "log-in", "signin", "sign-in", "verify", "secure", "account", "password",
        "passwd", "webscr", "banking", "wallet", "connect", "restore", "seed", "auth", "confirm",
        "dispute", "billing", "payment", "recover", "unlock", "suspend",
    ]
    .iter()
    .any(|kw| lower_path.contains(kw) || host.contains(kw));
    let path = path_and_query.split(['?', '#']).next().unwrap_or_default();
    let is_front_page = path.trim_matches(['/', '\\']).is_empty();

    let is_stored_page =
        is_file_storage(&host) && !is_front_page && !is_file_download(path_and_query);

    Some(ParsedUrl {
        host,
        registrable,
        has_userinfo,
        is_ip,
        is_punycode,
        is_shortener: short,
        is_rewritten,
        is_free_host: free_host,
        is_stored_page,
        has_login_path,
        is_front_page,
    })
}

/// True for services that keep single files under their own address. Hosting for whole sites, such as GitHub
/// Pages, is something else.
fn is_file_storage(host: &str) -> bool {
    [
        "storage.googleapis.com",
        "firebasestorage.googleapis.com",
        "blob.core.windows.net",
    ]
    .iter()
    .any(|service| {
        host.strip_suffix(service)
            .is_some_and(|bucket| bucket.is_empty() || bucket.ends_with('.'))
    }) || (host.ends_with(".amazonaws.com")
        && host
            .split('.')
            .any(|label| label == "s3" || label.starts_with("s3-")))
}

/// True if a path into file storage names a document or carries a signature that soon expires, as links to
/// invoices and exports do. What is left opens a page.
fn is_file_download(path_and_query: &str) -> bool {
    let end = path_and_query
        .find(['?', '#'])
        .unwrap_or(path_and_query.len());
    let (path, rest) = path_and_query.split_at(end);
    let decoded_path = percent_decode(path);
    let name = decoded_path.rsplit('/').next().unwrap_or(&decoded_path);
    if let Some((_, ext)) = name.rsplit_once('.')
        && (2..=5).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return !matches!(
            ext.to_ascii_lowercase().as_str(),
            "htm" | "html" | "mht" | "mhtml" | "shtml" | "svg" | "xhtml" | "xml"
        );
    }
    let rest = percent_decode(rest).to_ascii_lowercase();
    rest.contains("response-content-disposition=attachment")
        || [
            "x-amz-signature=",
            "x-goog-signature=",
            "signature=",
            "?sig=",
            "&sig=",
        ]
        .iter()
        .any(|key| rest.contains(key))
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

fn strip_port(authority: &str) -> &str {
    if authority.starts_with('[') {
        return authority
            .find(']')
            .map_or(authority, |close| &authority[..=close]);
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    }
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
        assert!(CHEAP_PROMO_GTLDS.windows(2).all(|w| w[0] < w[1]));
        assert!(OPAQUE_REDIRECTORS.windows(2).all(|w| w[0] < w[1]));
    }
}
