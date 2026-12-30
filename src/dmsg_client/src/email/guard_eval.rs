//! Judge saved mail with the guard the way a sync pass does, and compare the verdicts with an earlier
//! run. A table edit can silence a warning without failing any unit test. It shows up here.
//!
//! `examples/mail_guard_eval.rs` is the command line. The samples in `tests/mail_guard` run with the unit
//! tests. Mail is only read from disk, and results hold file names, domains and reason codes, not text.

use super::guard::{WorkspaceCorrespondents, evaluate_for_item, external_item};
use super::mime::parse_mime_email;
use super::{CachedEmailBody, make_snippet};
pub use mail_model::{
    AssumedAuth, SampleLabel, SampleVerdict, changes, each_message, receiving_hop_reputation,
};
use mail_model::{
    GuardVerdict, MailGuardStateV1, extract_transport_auth, links::parse_sender, person_key,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, path::PathBuf};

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
                        if let Some(key) = person_key(&to.display_name) {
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
    let ta = extract_transport_auth(raw, from, assumed);
    let dmarc = match ta.dmarc_pass {
        Some(true) => "pass",
        Some(false) => "fail",
        None => "none",
    };
    let mut out = json!({
        "dmarc": dmarc,
        "dmarc_pass": ta.dmarc_pass == Some(true),
        "author_pass": ta.author_pass == Some(true),
    });
    if ta.helo_suspect {
        out["helo_suspect"] = json!(true);
    }
    if ta.ptr_missing {
        out["ptr_missing"] = json!(true);
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use mail_model::{GuardReason, GuardReasonCode};
    use std::path::Path;

    const UPDATE: &str = "Read the differences. If they are intended, run in src/dmsg_client: cargo run \
        --features testing --example mail_guard_eval -- --ham tests/mail_guard/ham --spam \
        tests/mail_guard/spam --phish tests/mail_guard/phish --sent tests/mail_guard/sent --out \
        tests/mail_guard/verdicts.jsonl";

    #[test]
    fn samples_keep_their_verdicts() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mail_guard");
        let guard = GuardEval::new(&[folder.join("sent")], AssumedAuth::Pass).unwrap();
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
