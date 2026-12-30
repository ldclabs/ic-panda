//! Judge saved mail with the guard the way a sync pass does, and compare the verdicts with an earlier
//! run. A table edit can silence a warning without failing any unit test. It shows up here.
//!
//! `examples/mail_guard_eval.rs` is the command line. The samples in `tests/mail_guard` run with the unit
//! tests. Mail is only read from disk, and results hold file names, domains and reason codes, not text.

use super::guard::{WorkspaceCorrespondents, evaluate_for_item, external_item};
use super::mime::parse_mime_email;
use super::{CachedEmailBody, make_snippet};
use dmsg_mail_guard::{
    GuardReason, GuardReasonCode, GuardVerdict, MailGuardStateV1, RiskLevel,
    links::{parse_sender, registrable_domain},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

/// What a sample really is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleLabel {
    /// Wanted or at least honest mail.
    Ham,
    /// Unwanted bulk mail and scams.
    Spam,
    /// Mail that poses as someone else to steal credentials or money.
    Phish,
}

/// The authentication result of a message that carries no `Authentication-Results`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AssumedAuth {
    /// The sender controls the domain, as with any domain bought for the purpose.
    #[default]
    Pass,
    /// The domain has no policy, and nothing proves the sender.
    None,
    /// The sender's address is forged.
    Fail,
}

/// The verdict on one message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleVerdict {
    /// Path below the given one, with `#n` for the nth message of a mailbox file.
    pub file: String,
    /// What the message really is.
    pub label: SampleLabel,
    /// Phishing risk.
    pub level: RiskLevel,
    /// Phishing score.
    pub score: u8,
    /// Whether the message goes to the suspected spam group.
    pub flagged: bool,
    /// Reasons for both.
    pub reasons: Vec<GuardReason>,
}

impl SampleVerdict {
    /// Join a verdict to its sample.
    pub fn new(file: String, label: SampleLabel, verdict: GuardVerdict) -> Self {
        // One reason can lead to a warning and to the spam group.
        let mut reasons = verdict.phishing.reasons;
        for reason in verdict.spam.reasons {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
        // The reader can show a word from the body, a contact address or an attachment name.
        // Only retain parameters known to describe domains or IP addresses in exported results.
        for reason in &mut reasons {
            use GuardReasonCode::*;
            if !matches!(
                reason.code,
                LinkTextMismatch
                    | LinkIpAddress
                    | LinkPunycode
                    | LinkShortenerToLogin
                    | LinkFreeHostLogin
                    | LinkStoredPage
                    | LinkResemblesTarget
                    | LookalikeCorrespondentDomain
                    | LinkCarriesReaderAddress
                    | ReplyToUnrelatedFreemail
                    | MxBlocklistHit
                    | NewlyRegisteredDomain
            ) {
                reason.params.clear();
            }
        }
        Self {
            file,
            label,
            level: verdict.phishing.level,
            score: verdict.phishing.score,
            flagged: verdict.spam.flagged,
            reasons,
        }
    }

    /// True if the reader shows a warning.
    pub fn warned(&self) -> bool {
        self.level >= RiskLevel::Medium
    }

    /// What the owner notices: the warning level and the folding.
    pub fn outcome(&self) -> (RiskLevel, bool) {
        (self.level, self.flagged)
    }

    /// The reasons without the names in them.
    pub fn codes(&self) -> Vec<GuardReasonCode> {
        self.reasons.iter().map(|reason| reason.code).collect()
    }
}

/// An account that has written to the recipients of some sent mail and has taught its guard nothing.
pub struct GuardEval {
    correspondents: WorkspaceCorrespondents,
    state: MailGuardStateV1,
    auth: AssumedAuth,
}

impl GuardEval {
    /// Take the correspondents from the `sent` messages.
    pub fn new(sent: &[PathBuf], auth: AssumedAuth) -> io::Result<Self> {
        let (mut addresses, mut domains) = (BTreeSet::new(), BTreeSet::new());
        let mut names = Vec::new();
        for path in sent {
            each_message(path, &mut |_, raw| {
                let mail = parse_mime_email(raw);
                for to in mail.to.iter().chain(&mail.cc).map(|to| parse_sender(to)) {
                    if !to.address.is_empty() {
                        if let Some(key) = dmsg_mail_guard::person_key(&to.display_name) {
                            names.push((key, to.address.clone()));
                        }
                        addresses.insert(to.address);
                    }
                    if !to.registrable.is_empty() {
                        domains.insert(to.registrable);
                    }
                }
            })?;
        }
        Ok(Self {
            correspondents: WorkspaceCorrespondents::new(
                BTreeSet::new(),
                addresses,
                domains,
                names,
            ),
            state: MailGuardStateV1::default(),
            auth,
        })
    }

    /// The verdict on a received message.
    pub fn judge(&self, raw: &[u8]) -> GuardVerdict {
        let mut mail = parse_mime_email(raw);
        let in_reply_to = mail.in_reply_to.take();
        let references = std::mem::take(&mut mail.references);
        let body = CachedEmailBody::from_mime(&mut mail);
        let mut item = external_item("sample", "screener", &mail.from, &make_snippet(&body.text));
        item.in_reply_to = in_reply_to;
        item.references = references;
        let summary = &mut item.summary;
        summary.subject = std::mem::take(&mut mail.subject);
        summary.mail_from = header(raw, "return-path").map(|value| parse_sender(&value).address);
        summary.rcpt_to = ["delivered-to", "x-original-to"]
            .iter()
            .find_map(|name| header(raw, name))
            .or_else(|| mail.to.first().cloned())
            .map(|value| parse_sender(&value).address);
        let auth = auth_results(raw, &summary.from, self.auth);
        summary.dmarc_pass = auth["dmarc_pass"].as_bool();
        item.auth_results = Some(auth);
        evaluate_for_item(
            &self.state,
            &[0; 16],
            &self.correspondents,
            &item,
            Some(&body),
        )
    }
}

/// What the relay reports about a message whose receiving server left this in its header.
fn auth_results(raw: &[u8], from: &str, assumed: AssumedAuth) -> Value {
    let (helo_suspect, ptr_missing) = receiving_hop_reputation(raw);
    let Some(clauses) = receiving_auth_clauses(raw) else {
        let mut base = match assumed {
            AssumedAuth::Pass => json!({"dmarc": "pass", "dmarc_pass": true, "author_pass": true}),
            AssumedAuth::None => {
                json!({"dmarc": "none", "dmarc_pass": false, "author_pass": false})
            }
            AssumedAuth::Fail => {
                json!({"dmarc": "fail", "dmarc_pass": false, "author_pass": false})
            }
        };
        if helo_suspect {
            base["helo_suspect"] = json!(true);
        }
        if ptr_missing {
            base["ptr_missing"] = json!(true);
        }
        return base;
    };
    let dmarc = clauses
        .iter()
        .find_map(|part| part.strip_prefix("dmarc="))
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("none");
    let pass = dmarc == "pass";
    // With no DMARC policy, a pass by a different signing domain or envelope sender
    // is not evidence about the visible author.
    let aligned = || {
        let author = parse_sender(from).registrable;
        !author.is_empty()
            && clauses.iter().any(|part| {
                let mut words = part.split_whitespace();
                let properties: &[&str] = match words.next() {
                    Some("dkim=pass") => &["header.d=", "header.i="],
                    Some("spf=pass") => &["smtp.mailfrom="],
                    _ => return false,
                };
                words.any(|word| {
                    let Some(identity) = properties.iter().find_map(|p| word.strip_prefix(p))
                    else {
                        return false;
                    };
                    let domain = identity
                        .trim_matches(['<', '>', '"'])
                        .rsplit('@')
                        .next()
                        .unwrap_or_default();
                    registrable_domain(domain) == author
                })
            })
    };
    let mut out = json!({
        "dmarc": dmarc,
        "dmarc_pass": pass,
        "author_pass": pass || (dmarc == "none" && aligned()),
    });
    if helo_suspect {
        out["helo_suspect"] = json!(true);
    }
    if ptr_missing {
        out["ptr_missing"] = json!(true);
    }
    out
}

/// Inspect the first external public-IP `Received:` trace written by the receiving MTA (skipping
/// internal `127.0.0.1` / RFC 1918 fetchmail or MDA hops) for bare-IP/single-label `HELO` greetings
/// and missing reverse DNS (`PTR`).
pub fn receiving_hop_reputation(raw: &[u8]) -> (bool, bool) {
    for hop in headers_named(raw, "received").into_iter().take(6) {
        let lower = hop.to_ascii_lowercase();
        let Some(ip_str) = extract_bracketed_ip(&lower) else {
            continue;
        };
        if is_internal_hop_ip(ip_str) {
            continue;
        }
        let ptr_missing = lower.contains("(unknown [") || lower.contains("rdns=none");
        let helo_suspect = lower
            .strip_prefix("from ")
            .and_then(|rest| rest.split_whitespace().next())
            .map(|tok| tok.trim_matches(['(', ')']))
            .is_some_and(dmsg_protocol::email::inbound::InboundReputation::is_suspicious_helo);
        return (helo_suspect, ptr_missing);
    }
    (false, false)
}

fn extract_bracketed_ip(lower_received: &str) -> Option<&str> {
    let mut rest = lower_received;
    while let Some((_, after_open)) = rest.split_once('[') {
        if let Some((inside, after_close)) = after_open.split_once(']') {
            let candidate = inside.strip_prefix("ipv6:").unwrap_or(inside);
            if candidate.parse::<std::net::IpAddr>().is_ok() {
                return Some(candidate);
            }
            rest = after_close;
        } else {
            break;
        }
    }
    None
}

fn is_internal_hop_ip(ip_str: &str) -> bool {
    match ip_str.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => true,
    }
}

fn headers_named(raw: &[u8], name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut active = false;
    for line in raw.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if active && let Some(last) = out.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            active = key.trim().eq_ignore_ascii_case(name);
            if active {
                out.push(value.trim().to_owned());
            }
        } else {
            active = false;
        }
    }
    out
}

/// Clauses from the receiving server's topmost `Authentication-Results` header(s).
/// Separate milters on the same receiving server may each prepend a header with the same
/// `authserv-id`; stop before any `Received` hop or any different `authserv-id`.
fn receiving_auth_clauses(raw: &[u8]) -> Option<Vec<String>> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in raw.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }

    let mut authserv: Option<String> = None;
    let mut clauses = Vec::new();
    for (key, value) in headers {
        if key == "received" {
            if authserv.is_some() {
                break;
            }
            continue;
        }
        if key != "authentication-results" {
            continue;
        }
        let cleaned = strip_header_comments(&value.to_ascii_lowercase());
        let mut parts = split_unquoted_semicolons(&cleaned);
        let server = parts.next().unwrap_or_default();
        match &authserv {
            None => authserv = Some(server.to_owned()),
            Some(expected) if !expected.is_empty() && expected == server => {}
            Some(_) => break,
        }
        clauses.extend(parts.filter(|s| !s.is_empty()).map(str::to_owned));
    }
    authserv.map(|_| clauses)
}

/// Strip RFC 5322 `(...)` comments outside quoted strings and keep quoted tokens unbroken on whitespace.
fn strip_header_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut depth = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(if in_quotes && ch.is_whitespace() {
                    '_'
                } else {
                    ch
                });
            }
            continue;
        }
        if ch == '\\' && (in_quotes || depth > 0) {
            escaped = true;
            if depth == 0 {
                out.push(ch);
            }
            continue;
        }
        if depth == 0 && ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
            continue;
        }
        if !in_quotes {
            if ch == '(' {
                if depth == 0 {
                    out.push(' ');
                }
                depth += 1;
                continue;
            }
            if ch == ')' && depth > 0 {
                depth -= 1;
                continue;
            }
        }
        if depth == 0 {
            out.push(if in_quotes && ch.is_whitespace() {
                '_'
            } else {
                ch
            });
        }
    }
    out
}

fn split_unquoted_semicolons(input: &str) -> impl Iterator<Item = &str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == ';' && !in_quotes {
            parts.push(input[start..idx].trim());
            start = idx + 1;
        }
    }
    parts.push(input[start..].trim());
    parts.into_iter()
}

/// The first `name` header, unfolded. Servers put theirs above those that came with the message.
fn header(raw: &[u8], name: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for line in raw.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches('\r');
        if let Some(value) = &mut found {
            if !line.starts_with([' ', '\t']) {
                break;
            }
            value.push(' ');
            value.push_str(line.trim());
        } else if line.is_empty() {
            break;
        } else if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case(name)
        {
            found = Some(value.trim().to_owned());
        }
    }
    found
}

/// Read every message below `path`: files of one message each, mailbox files, or folders of both.
pub fn each_message(path: &Path, run: &mut dyn FnMut(&str, &[u8])) -> io::Result<()> {
    if !path.is_dir() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return messages_in_file(path, &name, run);
    }
    let mut files = Vec::new();
    collect_files(path, &mut files)?;
    files.sort();
    for file in files {
        let name = file.strip_prefix(path).unwrap_or(&file).to_string_lossy();
        messages_in_file(&file, &name, run)?;
    }
    Ok(())
}

fn collect_files(folder: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        let kind = entry.file_type()?;
        if hidden {
            continue;
        } else if kind.is_dir() {
            collect_files(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

/// True for the line a mailbox file puts before each message: `From sender Mon Dec 28 09:00:00 2026`. Not
/// every program marks a sentence that begins with "From", so the time of day has to be there.
fn starts_message(line: &[u8]) -> bool {
    line.starts_with(b"From ")
        && line
            .windows(5)
            .any(|w| w[2] == b':' && [0, 1, 3, 4].iter().all(|&i| w[i].is_ascii_digit()))
}

/// Split a mailbox file, or read a file of one message.
fn messages_in_file(path: &Path, name: &str, run: &mut dyn FnMut(&str, &[u8])) -> io::Result<()> {
    let mut reader = BufReader::new(File::open(path)?);
    if !reader.fill_buf()?.starts_with(b"From ") {
        let mut raw = Vec::new();
        io::Read::read_to_end(&mut reader, &mut raw)?;
        run(name, &raw);
        return Ok(());
    }
    let (mut raw, mut line) = (Vec::new(), Vec::new());
    let (mut count, mut after_empty) = (0usize, true);
    loop {
        line.clear();
        let end = reader.read_until(b'\n', &mut line)? == 0;
        if end || (after_empty && starts_message(&line)) {
            if !raw.is_empty() {
                count += 1;
                run(&format!("{name}#{count}"), &raw);
                raw.clear();
            }
            if end {
                return Ok(());
            }
        } else {
            raw.extend_from_slice(&line);
        }
        after_empty = line.iter().all(u8::is_ascii_whitespace);
    }
}

/// The messages that `new` judges otherwise than `old`, each with its earlier verdict. Messages that only
/// one run has seen are left out.
pub fn changes<'a>(
    old: &'a [SampleVerdict],
    new: &'a [SampleVerdict],
) -> Vec<(&'a SampleVerdict, &'a SampleVerdict)> {
    let old: BTreeMap<_, _> = old
        .iter()
        .map(|verdict| ((verdict.label, verdict.file.as_str()), verdict))
        .collect();
    new.iter()
        .filter_map(|verdict| {
            let before = *old.get(&(verdict.label, verdict.file.as_str()))?;
            (before != verdict).then_some((before, verdict))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPDATE: &str = "Read the differences. If they are intended, run in src/dmsg_client: cargo run \
        --features testing --example mail_guard_eval -- --ham tests/mail_guard/ham --spam \
        tests/mail_guard/spam --phish tests/mail_guard/phish --sent tests/mail_guard/sent --out \
        tests/mail_guard/verdicts.jsonl";

    #[test]
    fn samples_keep_their_verdicts() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mail_guard");
        let guard = GuardEval::new(&[folder.join("sent")], AssumedAuth::default()).unwrap();
        let mut verdicts = Vec::new();
        for (label, name) in [
            (SampleLabel::Ham, "ham"),
            (SampleLabel::Spam, "spam"),
            (SampleLabel::Phish, "phish"),
        ] {
            each_message(&folder.join(name), &mut |file, raw| {
                verdicts.push(SampleVerdict::new(file.to_owned(), label, guard.judge(raw)));
            })
            .unwrap();
        }
        let false_alarms: Vec<_> = verdicts
            .iter()
            .filter(|v| v.label == SampleLabel::Ham && (v.warned() || v.flagged))
            .collect();
        assert!(false_alarms.is_empty(), "{false_alarms:#?}");

        let kept: Vec<SampleVerdict> = std::fs::read_to_string(folder.join("verdicts.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let changed = changes(&kept, &verdicts);
        assert!(changed.is_empty(), "{changed:#?}\n{UPDATE}");
        assert!(
            kept == verdicts,
            "A sample was added, removed or renamed. {UPDATE}"
        );
    }

    #[test]
    fn generated_plain_text_does_not_restore_hidden_html() {
        let guard = GuardEval::new(&[], AssumedAuth::Pass).unwrap();
        let mail =
            b"From: hello@paperflow.example\r\nSubject: Status\r\nContent-Type: text/html\r\n\r\n\
            <p>Ready</p><div hidden>0nly 5OO left http://198.51.100.7</div>";
        assert_eq!(parse_mime_email(mail).text_body.as_deref(), Some("Ready"));
        let verdict = guard.judge(mail);
        assert!(!verdict.has_phishing_warning() && !verdict.spam.flagged);

        let alternatives = b"From: hello@paperflow.example\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/plain\r\n\r\nhttp://198.51.100.7\r\n\
            --b\r\nContent-Type: text/html\r\n\r\n<p>Ready</p>\r\n--b--\r\n";
        assert!(guard.judge(alternatives).has_phishing_warning());
    }

    #[test]
    fn exported_reasons_do_not_contain_words_addresses_or_attachment_names() {
        let mut verdict = GuardVerdict::default();
        for code in [
            GuardReasonCode::KnownNameOtherAddress,
            GuardReasonCode::DisguisedWord,
            GuardReasonCode::RiskyExecutableAttachment,
            GuardReasonCode::PosesAsMailProvider,
        ] {
            verdict
                .phishing
                .reasons
                .push(GuardReason::new(code, ["private"]));
        }
        let sample = SampleVerdict::new("1.eml".into(), SampleLabel::Spam, verdict);
        assert_eq!(sample.codes().len(), 4);
        assert!(!serde_json::to_string(&sample).unwrap().contains("private"));
    }

    #[test]
    fn mailbox_files_and_folders_yield_single_messages() {
        let dir = crate::testing::TempDir::new();
        std::fs::create_dir(dir.0.join("inner")).unwrap();
        std::fs::write(dir.0.join(".hidden"), "Subject: no\n\n").unwrap();
        std::fs::write(dir.0.join("inner/one.eml"), "Subject: one\r\n\r\nFrom here").unwrap();
        std::fs::write(
            dir.0.join("box"),
            "From a@b.example Mon Dec 28 09:00:00 2026\nSubject: two\n\nFrom the start\n\nFrom c@d.example Tue Dec 29 10:30:00 2026\nSubject: three\n\nbody\n",
        )
        .unwrap();
        let mut seen = Vec::new();
        each_message(&dir.0, &mut |file, raw| {
            let mail = parse_mime_email(raw);
            seen.push((file.to_owned(), mail.subject, mail.text_body.unwrap()));
        })
        .unwrap();
        let expected = [
            ("box#1", "two", "From the start\n\n"),
            ("box#2", "three", "body\n"),
            ("inner/one.eml", "one", "From here"),
        ]
        .map(|(file, subject, text)| (file.into(), subject.into(), text.into()));
        assert_eq!(seen, expected);
    }

    #[test]
    fn the_receiving_server_decides_the_authentication() {
        let read = |headers: &str| {
            auth_results(
                format!("{headers}\r\n\r\n").as_bytes(),
                "news@c.example",
                AssumedAuth::Pass,
            )
        };
        assert_eq!(read("Subject: a")["author_pass"], true);
        let forged = read(
            "Authentication-Results: mx.a.example;\r\n\tdmarc=fail (p=NONE)\r\nAuthentication-Results: b; dmarc=pass",
        );
        assert_eq!(
            (&forged["dmarc"], &forged["author_pass"]),
            (&json!("fail"), &json!(false))
        );
        let signed =
            read("Authentication-Results: mx.a.example; dkim=pass header.d=c.example; dmarc=none");
        assert_eq!(
            (&signed["dmarc_pass"], &signed["author_pass"]),
            (&json!(false), &json!(true))
        );
        let unrelated =
            read("Authentication-Results: mx; dkim=pass header.d=other.example; dmarc=none");
        assert_eq!(unrelated["author_pass"], false);
        let aligned = read(
            "Authentication-Results: mx; spf=pass smtp.mailfrom=return@mx.c.example; dmarc=none",
        );
        assert_eq!(aligned["author_pass"], true);

        let opendkim = read(
            "Authentication-Results: mx.a.example; dkim=pass (2048-bit key; unprotected) header.d=c.example; dmarc=none",
        );
        assert_eq!(opendkim["author_pass"], true);

        let compact_comment = read("Authentication-Results: mx.a.example; dmarc=pass(p=reject)");
        assert_eq!(compact_comment["dmarc_pass"], true);

        let split_milters = read(
            "Authentication-Results: mx.a.example; dmarc=none (p=none)\r\nAuthentication-Results: mx.a.example; dkim=pass header.d=c.example",
        );
        assert_eq!(split_milters["author_pass"], true);

        let forged_below_hop = read(
            "Authentication-Results: mx.a.example; dmarc=none\r\nReceived: from sender by mx.a.example\r\nAuthentication-Results: mx.a.example; dkim=pass header.d=c.example",
        );
        assert_eq!(forged_below_hop["author_pass"], false);

        let quoted_reason = read(
            "Authentication-Results: mx.a.example; dkim=fail reason=\"bad; dkim=pass header.d=c.example\" header.d=other.example; dmarc=none",
        );
        assert_eq!(quoted_reason["author_pass"], false);

        let dir = crate::testing::TempDir::new();
        let sent_path = dir.0.join("sent.eml");
        std::fs::write(
            &sent_path,
            b"From: me@corp.example\r\nTo: Local User <root@localhost>\r\nSubject: local\r\n\r\nhi\r\n",
        )
        .unwrap();
        let eval = GuardEval::new(&[sent_path], AssumedAuth::Pass).unwrap();
        let empty_from_phish = b"From: PayPal <support@localhost>\r\nSubject: Verify\r\n\r\nPlease verify your account.\r\n";
        assert!(eval.judge(empty_from_phish).has_phishing_warning());
    }
}
