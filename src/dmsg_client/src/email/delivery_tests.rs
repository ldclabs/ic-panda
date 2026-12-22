//! Exercise the real sender, MX storage format, download, discovery and Sent restoration.
//! Only the HTTP relay and the MX authentication verdict are fixtures.
use super::*;
use crate::testing::{TempDir, account_state, relay_to, unlocked, warm};
use axum::{
    Router,
    body::Bytes,
    http::{Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::any,
};
use pqmail_core::discovery::{DkimSummary, DnsPqmailPolicy};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct MailRelay {
    plan: Value,
    chunks: BTreeMap<String, Vec<u8>>,
    mime: Vec<u8>,
    deliveries: usize,
    sent: Vec<Value>,
    incoming: Vec<Value>,
    directory: Vec<u8>,
    directory_reads: usize,
    directory_barrier: Option<Arc<tokio::sync::Barrier>>,
}

async fn relay(
    sender: &Client,
    state: Arc<Mutex<MailRelay>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let security = account_state(sender).security;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = origin.clone();
    let handle = move |method: Method, uri: Uri, body: Bytes| {
        let mut s = state.lock().unwrap();
        let path = uri.path();
        let command = |action| {
            let wrapper: Value = decode(&body, MAX_RECORD).unwrap();
            crate::cloud::verify_command::<Value>(
                wrapper["cose_sign1"].as_str().unwrap(),
                &security.snapshot.issuer,
                &security.devices,
                action,
            )
            .unwrap()
        };
        let mut status = StatusCode::OK;
        let mut response: Option<Response> = None;
        let data = if method == Method::POST && path.ends_with("/uploads") {
            s.plan = command("dmsg/upload/reserve/v1");
            json!({})
        } else if method == Method::PUT {
            let (_, key) = path.split_once("/uploads/").unwrap();
            s.chunks.insert(key.to_owned(), body.to_vec());
            json!({})
        } else if path.ends_with("/uploads/finalize") {
            json!({"upload_id":s.plan["upload_id"],"object_id":s.plan["object_id"],"version_id":s.plan["version_id"],"digest":s.plan["manifest_digest"]})
        } else if method == Method::GET && path.contains("/uploads/") {
            status = StatusCode::NOT_FOUND;
            Value::Null
        } else if method == Method::POST && path.ends_with("/shares") {
            let share = command("dmsg/share/create/v1");
            json!({"share_id":share["share_id"],"show_profile":false,"created_at":now_ms()})
        } else if path.ends_with("/send-external") {
            s.deliveries += 1;
            let submitted = command("dmsg/email/send-external/v1");
            s.mime = unb64(submitted["raw_mime_b64"].as_str().unwrap()).unwrap();
            json!({"message_id":"<smtp-receipt@fixture.test>"})
        } else if method == Method::POST && path.ends_with("/emails-sent") {
            let mut meta = command("dmsg/email/sent/v1");
            meta["cursor"] = json!(1);
            s.sent = vec![meta];
            json!({})
        } else if method == Method::POST && path.ends_with("/emails-index") {
            json!({})
        } else if path.ends_with("/pqmail-discover") {
            s.directory_reads += 1;
            json!({"policy":"directory","bundle_status":200,"bundle_b64":b64(&s.directory)})
        } else if path.ends_with("/download") {
            let id = path.split('/').rev().nth(1).unwrap();
            let key = format!("{id}/chunks/0");
            let chunk = &s.chunks[&key];
            json!({"upload_id":id,"chunks":[{"url":format!("{base}/__r2/{key}"),"digest":hex::encode(*sha256(chunk)),"size":chunk.len()}]})
        } else if let Some(key) = path.strip_prefix("/__r2/") {
            response = Some(s.chunks[key].clone().into_response());
            Value::Null
        } else if method == Method::GET {
            let entries = match path.rsplit('/').next().unwrap() {
                "emails-sent" => s.sent.clone(),
                "emails" => s.incoming.clone(),
                "emails-index" => vec![],
                _ => panic!("unexpected request {path}"),
            };
            json!({"next_cursor":entries.len(),"entries":entries})
        } else {
            panic!("unexpected request {method} {path}");
        };
        let reply = if status.is_success() {
            json!({"ok":true,"data":data})
        } else {
            json!({"ok":false,"error":{"code":"NOT_FOUND","message":"fixture"}})
        };
        let response = response.unwrap_or_else(|| (status, axum::Json(reply)).into_response());
        let barrier = if path.ends_with("/pqmail-discover") {
            s.directory_barrier.clone()
        } else {
            None
        };
        async move {
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            response
        }
    };
    let app = Router::new().fallback(any(handle));
    (
        origin,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

fn mx_delivery(
    account: &str,
    id: &str,
    public: &[u8],
    raw: &[u8],
    meta: Value,
) -> (Value, Vec<u8>) {
    let ctx = InboundContext {
        recipient: account,
        email_id: id,
        generation: 1,
    };
    let secret = random_key();
    let wrapped = xwing_seal_info(public, secret.as_slice(), &ctx.kem_info()).unwrap();
    let keys = InboundKeys::derive(&secret);
    let chunk = keys.seal_chunk(&ctx, 0, true, raw).unwrap();
    let row = json!({"email_id":id,"folder":"inbox","source":"smtp_inbound","suite":inbound::SUITE,"email_key_gen":1,
        "wrapped_mek":b64(&[wrapped.enc,wrapped.ciphertext].concat()),
        "sealed_meta":b64(&keys.seal_meta(&ctx,&serde_json::to_vec(&meta).unwrap()).unwrap()),
        "bytes":chunk.len(),"stored_at":now_ms()});
    (row, chunk)
}

fn pin(from: &mut Client, to: &Client, address: &str) {
    let now = (now_ms() / 1000) as i64;
    let header = from
        .export_pqmail_key_bundle(address, PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
        .unwrap()
        .pqmail_key_header;
    let evidence = DkimSummary {
        valid: true,
        domain: address.split_once('@').unwrap().1.into(),
        signed_headers: vec!["from".into(), "pqmail-key".into()],
    };
    to.pqmail_accept_profile0_header(
        &header,
        address,
        DnsPqmailPolicy::Absent,
        None,
        1,
        true,
        Some(&evidence),
        now,
    )
    .unwrap();
}

async fn send_and_receive(directory: bool) {
    let a = TempDir::new();
    let b = TempDir::new();
    let second = TempDir::new();
    let fixture = std::env::var_os("DMSG_PQMAIL_ROLLBACK_FIXTURE").map(std::path::PathBuf::from);
    let bob_dir = if directory {
        &b.0
    } else {
        fixture.as_ref().unwrap_or(&b.0)
    };
    let mut alice = unlocked(&a.0, false, None);
    let mut bob = unlocked(bob_dir, false, None);
    let sender = "alice@studio.example";
    let recipient = "bob@office.example";
    let ttl = PQMAIL_DEFAULT_BUNDLE_TTL_SECS;
    alice.ensure_email_key_ring(false).unwrap();
    let (_, mx_public) = bob.ensure_email_key_ring(false).unwrap();
    pin(&mut alice, &bob, sender);
    pin(&mut bob, &alice, recipient);
    pin(&mut bob, &alice, "visible@office.example");
    alice.ensure_email_key_ring(true).unwrap();
    let current = alice
        .export_pqmail_key_bundle(sender, ttl, None, &[])
        .unwrap();
    let shared = Arc::new(Mutex::new(MailRelay {
        directory: pqmail_core::smtp::parse_pqmail_key_header(&current.pqmail_key_header).unwrap(),
        ..Default::default()
    }));
    let (origin, server) = relay(&alice, shared.clone()).await;
    relay_to(&mut alice, &origin);
    warm(&mut alice);
    let attachment = vec![57; 64 * 1024];
    let input = serde_json::from_value(json!({"from_address":sender,"to":["visible@office.example"],"bcc":[recipient],"subject":"Rotation","text":"Delivered",
        "include_pqmail_key_header":!directory,
        "structured_parts":[{"schema_uri":"https://studio.example/receipt","content_type":"application/json","origin_class":"author_signed","data_b64":"e30=","size":2}],
        "attachments":[{"filename":"sample.bin","content_type":"application/octet-stream","data_b64":b64(&attachment)}]})).unwrap();
    let sent = send_email(&alice.hold(), input).await.unwrap();
    let raw = shared.lock().unwrap().mime.clone();
    assert!(raw.len() <= EMAIL_EXTERNAL_MIME_LIMIT);
    assert!(
        std::str::from_utf8(&raw)
            .unwrap()
            .contains("multipart/related")
    );
    let id = "22".repeat(32);
    let upload = "33".repeat(32);
    let account = bob.account().unwrap().id.to_string();
    let meta = json!({"v":1,"tls":{"active":true,"pq":true},"dmarc_pass":true,
        "header_from":sender,"mail_from":sender,"rcpt_tos":[recipient],"received_at_ms":now_ms(),
        "return_path":"<alice@studio.example>","received":"from studio.example by mx.office.example with ESMTPS",
        "pqmail_passthrough":true,"pqmail_dns_absent":!directory,"pqmail_dkim_domain":(!directory).then_some("studio.example")});
    let (mut row, chunk) = mx_delivery(&account, &id, &mx_public, &raw, meta.clone());
    row["upload_id"] = json!(upload);
    let ordinary_id = "44".repeat(32);
    let (mut ordinary, plain_chunk) = mx_delivery(&account,&ordinary_id,&mx_public,
        b"From: alice@studio.example\r\nTo: bob@office.example\r\nSubject: Ordinary\r\n\r\nOrdinary body",meta);
    ordinary["inline_ciphertext"] = json!(b64(&plain_chunk));
    {
        let mut s = shared.lock().unwrap();
        s.chunks.insert(format!("{upload}/chunks/0"), chunk);
        s.incoming = vec![
            json!({"cursor":1,"value":row}),
            json!({"cursor":2,"value":ordinary}),
        ];
    }
    relay_to(&mut bob, &origin);
    warm(&mut bob);
    // Both messages stay unopened: this is about their first reading.
    crate::testing::receive_all(&bob.hold()).await.unwrap();
    let received = if directory {
        // Both opens must try the old pin before either receives the refreshed bundle.
        shared.lock().unwrap().directory_barrier = Some(Arc::new(tokio::sync::Barrier::new(2)));
        let hold = bob.hold();
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(get_email(&hold, &id, false), get_email(&hold, &id, false))
        })
        .await
        .unwrap();
        assert_eq!(second.unwrap().text, "Delivered");
        first.unwrap()
    } else {
        get_email(&bob.hold(), &id, false).await.unwrap()
    };
    assert_eq!(
        received.summary.security_tier,
        EmailSecurityTier::PqmailE2eeTofu
    );
    assert!(received.summary.is_bcc_copy);
    assert_eq!(received.summary.to, ["visible@office.example"]);
    assert_eq!(
        bob.email_get_local(&ordinary_id, false)
            .unwrap()
            .summary
            .subject,
        "Ordinary"
    );
    assert_eq!(received.text, "Delivered");
    assert_eq!(
        received.attachments[0].data_b64.as_deref(),
        Some(b64(&attachment).as_str())
    );
    assert_eq!(received.structured_parts.len(), 1);
    assert_eq!(
        shared.lock().unwrap().directory_reads,
        2 * usize::from(directory)
    );
    let sent_id = sent["email_id"].as_str().unwrap();
    assert_eq!(
        alice.email_get_local(sent_id, false).unwrap().message_id,
        received.message_id
    );
    shared.lock().unwrap().incoming.clear();
    let mut restored = unlocked(&second.0, false, None);
    relay_to(&mut restored, &origin);
    warm(&mut restored);
    crate::testing::sync_mail(&restored.hold()).await.unwrap();
    let restored = get_email(&restored.hold(), sent_id, false).await.unwrap();
    assert_eq!(restored.message_id, received.message_id);
    assert_eq!(restored.structured_parts, received.structured_parts);
    server.abort();
}

#[tokio::test]
async fn profile0_rotated_mail_survives_smtp_and_sent_sync() {
    send_and_receive(false).await;
}

#[tokio::test]
async fn pinned_directory_sender_without_key_header_refreshes_on_concurrent_open() {
    send_and_receive(true).await;
}

#[tokio::test]
async fn oversized_rotated_mime_promotes_one_link_before_submission() {
    let a = TempDir::new();
    let b = TempDir::new();
    let mut sender = unlocked(&a.0, false, None);
    let mut peer = unlocked(&b.0, false, None);
    let from = "alice@studio.example";
    let to = "bob@office.example";
    sender.ensure_email_key_ring(false).unwrap();
    peer.ensure_email_key_ring(false).unwrap();
    pin(&mut peer, &sender, to);
    pin(&mut sender, &peer, from);
    sender.ensure_email_key_ring(true).unwrap();
    let shared = Arc::new(Mutex::new(MailRelay::default()));
    let (origin, server) = relay(&sender, shared.clone()).await;
    relay_to(&mut sender, &origin);
    warm(&mut sender);
    let file = vec![0x55; 88 * 1024];
    assert_eq!(
        plan_attachment_modes(&[file.len() as u64], 128, true).unwrap(),
        [AttachmentDeliveryMode::Native]
    );
    let path = a.path("report.bin");
    std::fs::write(&path, &file).unwrap();
    let imported = sender
        .files_import(&path, "root", true, &mut |_, _| {})
        .unwrap();
    let input = serde_json::from_value(json!({
        "from_address":from, "to":[to], "subject":"Document", "text":"Attached",
        "library_attachments":[{"file":imported.file.id}]
    }))
    .unwrap();
    let sent = send_email(&sender.hold(), input).await.unwrap();
    let links = sent["cloud_attachments"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["sha256"], hex::encode(*sha256(&file)));
    let s = shared.lock().unwrap();
    assert_eq!(s.deliveries, 1);
    assert!(s.mime.len() <= EMAIL_EXTERNAL_MIME_LIMIT);
    let opened = peer
        .open_inbound_pqmail(
            &s.mime,
            &json!({"dmarc_pass":true,"pqmail_dkim_domain":"studio.example",
        "pqmail_dns_absent":true,"rcpt_tos":[to]}),
            false,
        )
        .unwrap()
        .unwrap();
    assert!(opened.attachments.is_empty());
    assert!(
        opened
            .text
            .contains(links[0]["share_url"].as_str().unwrap())
    );
    server.abort();
}

/// Uses the loopback SMTP port provided by the MX/workerd integration harness.
pub(super) async fn receive_through_local_mx(reader: &mut Client, port: u16) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = TempDir::new();
    let mut sender = unlocked(&dir.0, false, None);
    let from = "studio.qa@dmsg.net";
    let to = "postmaster@dmsg.net";
    let prior: std::collections::BTreeSet<_> = reader
        .emails_list(None, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|row| row.email_id)
        .collect();
    sender.ensure_email_key_ring(false).unwrap();
    pin(reader, &sender, to);
    pin(&mut sender, reader, from);
    let shared = Arc::new(Mutex::new(MailRelay::default()));
    let (origin, server) = relay(&sender, shared.clone()).await;
    relay_to(&mut sender, &origin);
    warm(&mut sender);
    let input = serde_json::from_value(
        json!({"from_address":from,"to":[to],"subject":"PQMail over SMTP",
        "text":"Read from the MX","include_pqmail_key_header":true}),
    )
    .unwrap();
    let sent = send_email(&sender.hold(), input).await.unwrap();
    let raw = shared.lock().unwrap().mime.clone();
    server.abort();

    // The MX test harness already uses Python's standard SMTP client.
    let mut smtp = Command::new("python3")
        .args([
            "-c",
            "import smtplib,sys
with smtplib.SMTP('127.0.0.1', int(sys.argv[1]), timeout=30) as smtp:
 assert not smtp.sendmail('sender@local.test', ['Postmaster'], sys.stdin.buffer.read())",
            &port.to_string(),
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    smtp.stdin.take().unwrap().write_all(&raw).unwrap();
    assert!(smtp.wait().unwrap().success());

    // SMTP acceptance is durable before publication to the mailbox feed completes.
    let id = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            crate::testing::sync_mail(&reader.hold()).await.unwrap();
            if let Some(row) = reader
                .emails_list(None, usize::MAX)
                .unwrap()
                .into_iter()
                .find(|row| !prior.contains(&row.email_id))
            {
                break row.email_id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("accepted SMTP message must appear in the mailbox feed");
    let opened = get_email(&reader.hold(), &id, false).await.unwrap();
    assert_eq!(opened.summary.subject, "PQMail over SMTP");
    assert_eq!(
        opened.summary.security_tier,
        EmailSecurityTier::PqmailE2eeTofu
    );
    assert_eq!(opened.text, "Read from the MX");
    let sent_id = sent["email_id"].as_str().unwrap();
    assert_eq!(
        opened.message_id,
        sender.email_get_local(sent_id, false).unwrap().message_id
    );
}
