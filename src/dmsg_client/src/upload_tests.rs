use super::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn upload_deadline_fits_the_relay_limit_with_five_minutes_of_clock_skew() {
    let server_now = 1_800_000_000_000_u64;
    for skew in [-300_000_i64, -60_000, 0, 5_000, 60_000, 300_000] {
        let client_now = server_now.checked_add_signed(skew).unwrap();
        let deadline = expires_at(client_now);
        for transit in [0, 2_000, 30_000] {
            let received = server_now + transit;
            // The relay enforces both ends of this interval, independently
            // of authentication's tighter clock/freshness requirements.
            assert!(deadline > received + UPLOAD_MARGIN_MS);
            assert!(deadline <= received + dmsg_types::DAY, "skew={skew}");
        }
    }
}

struct Relay {
    status: Value,
    result: Value,
    finalized: AtomicUsize,
}

impl Hold for Relay {
    async fn with<T: Send>(&self, _: impl FnOnce(&mut Client) -> Result<T> + Send) -> Result<T> {
        panic!("a committed upload must not read or upload local chunks")
    }

    async fn find(&self, _: &str) -> Result<Option<Value>> {
        Ok(Some(self.status.clone()))
    }

    async fn post<P: Serialize + Sync>(
        &self,
        path: &str,
        action: &str,
        payload: &P,
        _: &Hash,
    ) -> Result<Value> {
        assert!(path.ends_with("/uploads/finalize"));
        assert_eq!(action, "dmsg/upload/finalize/v1");
        assert_eq!(
            serde_json::to_value(payload).unwrap()["upload_id"],
            self.status["plan"]["upload_id"]
        );
        self.finalized.fetch_add(1, Ordering::SeqCst);
        Ok(self.result.clone())
    }
}

fn fixture(kind: &str, published: bool) -> (UploadPlan, Relay) {
    let plan = UploadPlan {
        management: None,
        upload_id: "01".repeat(32),
        object_id: "02".repeat(32),
        version_id: "03".repeat(32),
        root_generation: 0,
        epoch: 0,
        control_head: None,
        kind: kind.into(),
        chunks: vec![],
        manifest_digest: "04".repeat(32),
        manifest_size: 0,
        expires_at: 1,
    };
    let url = format!(
        "https://assets.dmsg.net/avatars/040g2081040g2081040g/{}",
        plan.upload_id
    );
    let relay = Relay {
        status: json!({"status":"committed", "plan":plan, "public_url":published.then_some(&url)}),
        result: json!({"upload_id":plan.upload_id, "object_id":plan.object_id, "version_id":plan.version_id, "digest":plan.manifest_digest, "public_url":url}),
        finalized: AtomicUsize::new(0),
    };
    (plan, relay)
}

#[tokio::test]
async fn committed_avatar_retries_publication_without_uploading_or_reserving_again() {
    let (plan, relay) = fixture("avatar", false);
    let result = upload(
        &relay,
        "/v1/accounts/040g2081040g2081040g",
        &plan,
        &[],
        0,
        Source::Store,
        |_, _| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(result.as_deref(), relay.result["public_url"].as_str());
    assert_eq!(relay.finalized.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn published_avatar_reuses_the_exact_server_url_and_private_uploads_need_no_publication() {
    for (kind, published) in [("avatar", true), ("file", false)] {
        let (plan, relay) = fixture(kind, published);
        let result = upload(
            &relay,
            "/v1/accounts/040g2081040g2081040g",
            &plan,
            &[],
            0,
            Source::Store,
            |_, _| Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(result.as_deref(), relay.status["public_url"].as_str());
        assert_eq!(relay.finalized.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn avatar_finalize_requires_a_matching_object_and_a_public_url() {
    for field in ["public_url", "digest", "upload_id"] {
        let (plan, mut relay) = fixture("avatar", false);
        relay.result.as_object_mut().unwrap().remove(field);
        assert_eq!(
            finalize(&relay, "/v1/accounts/040g2081040g2081040g", &plan).await,
            Err(Error::IntegrityFailed)
        );
    }
}

#[test]
#[ignore = "exports the public storage-management interoperability vector"]
fn print_storage_management_vector() {
    let (mut plan, _) = fixture("share", false);
    plan.chunks = vec![ChunkRef {
        digest: "05".repeat(32),
        size: 4,
    }];
    plan.manifest_size = 4;
    let account = "040g2081040g2081040g";
    let plaintext = json!({"name":"fixture.txt","source_file":"06".repeat(32),"source_version":"07".repeat(32),"intent":{"kind":"link","key":"test-only"}});
    let ciphertext = crate::codec::b64(&crate::crypto::seal_with_nonce(
        &[9; 32],
        &serde_json::to_vec(&plaintext).unwrap(),
        &(
            "dmsg/storage-management/1",
            account,
            &plan.upload_id,
            &plan.object_id,
            &plan.version_id,
            1u64,
        ),
        &[1; 12],
    ));
    plan.management = Some(ManagementEnvelope {
        generation: 1,
        ciphertext,
    });
    let seed = [7; 32];
    let signer = crate::cloud::Signer {
        issuer: "https://dmsg.test/u/040g2081040g2081040g",
        device_id: Hash::new([8; 32]),
        security_epoch: 1,
        seed: &seed,
        expires_at: u64::MAX,
    };
    let message = json!({"channel_id":"0a".repeat(32),"epoch":1,"control_head":"0b".repeat(32),"acl_version":1,"message_id":"0c".repeat(32),"client_created_at":1700000000000u64,"attachment_upload":plan.upload_id,"ciphertext":"Y2lwaGVy"});
    let operations = [
        (
            "dmsg/upload/reserve/v1",
            serde_json::to_value(&plan).unwrap(),
        ),
        ("dmsg/channel/message/v1", message),
        (
            "dmsg/storage/retry/v1",
            json!({"upload_id":plan.upload_id,"generation":1}),
        ),
    ];
    let cases:Vec<_>=operations.into_iter().map(|(action,payload)|json!({"action":action,"payload":payload,"cose_sign1":crate::cloud::sign_command(&signer,action,&payload,&"0d".repeat(32),1700000045000)})).collect();
    let vector = json!({"test_only":true,"namespace":"https://dmsg.test/u/","public_key":hex::encode(ed25519_dalek::SigningKey::from_bytes(&seed).verifying_key().to_bytes()),"cases":cases});
    if let Ok(path) = std::env::var("DMSG_STORAGE_VECTOR_OUT") {
        std::fs::write(path, serde_json::to_vec_pretty(&vector).unwrap()).unwrap();
    } else {
        println!("{}", serde_json::to_string_pretty(&vector).unwrap());
    }
}

#[tokio::test]
async fn device_envelopes_upload_together_and_finalize_only_after_all_acks() {
    for kind in ["envelopes", "file", "backup"] {
        concurrent_upload(kind).await;
    }
}

async fn concurrent_upload(kind: &str) {
    use crate::codec::hex_sha256;
    use crate::testing::{TempDir, relay_to, unlocked, warm};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::{Duration, timeout};

    struct Uploading {
        client: Mutex<Client>,
        plan: UploadPlan,
        acknowledged: Arc<AtomicUsize>,
    }
    impl Hold for Uploading {
        async fn with<T: Send>(
            &self,
            step: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            step(&mut self.client.lock().unwrap())
        }

        async fn find(&self, _: &str) -> Result<Option<Value>> {
            // A healthy existing reservation can have less than five minutes
            // left. Continuing it must not discard its uploaded chunks.
            Ok(Some(
                json!({"status": "staging", "plan": self.plan, "lease_expires_at":crate::now_ms() + 60_000}),
            ))
        }

        async fn post<P: Serialize + Sync>(
            &self,
            path: &str,
            _: &str,
            _: &P,
            _: &Hash,
        ) -> Result<Value> {
            assert!(path.ends_with("/uploads/finalize"));
            assert_eq!(self.acknowledged.load(Ordering::SeqCst), 4);
            Ok(
                json!({"upload_id": self.plan.upload_id, "object_id": self.plan.object_id,
                "version_id": self.plan.version_id, "digest": self.plan.manifest_digest}),
            )
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    relay_to(
        &mut client,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    warm(&mut client);
    client.cloud.disable_upload_urls();
    let (mut plan, _) = fixture(kind, false);
    plan.expires_at = crate::now_ms() + 600_000;
    for bytes in [b"one".as_slice(), b"two", b"three"] {
        let digest = hex_sha256(bytes);
        client.workspace.store.put_chunk(&digest, bytes).unwrap();
        plan.chunks.push(ChunkRef {
            digest,
            size: bytes.len() as u64,
        });
    }
    let acknowledged = Arc::new(AtomicUsize::new(0));
    let counted = acknowledged.clone();
    let server = tokio::spawn(async move {
        let mut sockets = vec![];
        let mut paths = std::collections::BTreeSet::new();
        // No request gets an answer until all three envelopes and the
        // manifest arrive. Sequential uploads would time out here.
        for _ in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![];
            loop {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse::<usize>()
                    .unwrap();
                if bytes.len() < end + 4 + length {
                    continue;
                }
                assert!(headers.starts_with("put "));
                paths.insert(
                    headers
                        .lines()
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .to_string(),
                );
                break;
            }
            sockets.push(socket);
        }
        assert_eq!(paths.len(), 4);
        assert!(paths.iter().any(|p| p.ends_with("/manifest")));
        for mut socket in sockets {
            counted.fetch_add(1, Ordering::SeqCst);
            let body = r#"{"ok":true,"data":{}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let h = Uploading {
        client: Mutex::new(client),
        plan: plan.clone(),
        acknowledged,
    };
    let mut progress = vec![];
    timeout(
        Duration::from_secs(5),
        upload(
            &h,
            "/v1/channels/test",
            &plan,
            b"manifest",
            0,
            Source::Store,
            |_, through| {
                progress.push(through);
                Ok(())
            },
        ),
    )
    .await
    .expect("envelopes must not wait for each other's ACK")
    .unwrap();
    server.await.unwrap();
    assert_eq!(progress.last(), Some(&3));
    assert!(progress.windows(2).all(|p| p[0] < p[1]));
}

/// The next HTTP request on `socket`: its first line and body.
async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    use tokio::io::AsyncReadExt as _;
    let mut buf = Vec::new();
    let header_end = loop {
        let mut part = [0u8; 4096];
        let n = socket.read(&mut part).await.unwrap();
        assert!(n > 0);
        buf.extend_from_slice(&part[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let length = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + length {
        let mut part = [0u8; 4096];
        let n = socket.read(&mut part).await.unwrap();
        assert!(n > 0);
        buf.extend_from_slice(&part[..n]);
    }
    let target = head.lines().next().unwrap().to_owned();
    (target, buf[header_end..header_end + length].to_vec())
}

/// More parts than go up at once, on a client others keep busy: a part
/// waiting for the client must not stop another from recording its progress.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_client_never_strands_parts_uploaded_side_by_side() {
    use crate::testing::{TempDir, relay_to, unlocked, warm};
    use std::sync::Arc;
    use std::time::Duration;

    #[derive(Clone)]
    struct Shared(Arc<tokio::sync::Mutex<Client>>, Arc<Value>);
    impl Hold for Shared {
        async fn with<T: Send>(
            &self,
            step: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            step(&mut *self.0.lock().await)
        }

        async fn find(&self, _: &str) -> Result<Option<Value>> {
            Ok(Some((*self.1).clone()))
        }

        async fn post<P: Serialize + Sync>(
            &self,
            _: &str,
            _: &str,
            _: &P,
            _: &Hash,
        ) -> Result<Value> {
            let plan = &self.1["plan"];
            Ok(
                json!({"upload_id": plan["upload_id"], "object_id": plan["object_id"],
                "version_id": plan["version_id"], "digest": plan["manifest_digest"]}),
            )
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    relay_to(
        &mut client,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    warm(&mut client);
    client.cloud.disable_upload_urls();
    let (mut plan, _) = fixture("backup", false);
    plan.expires_at = crate::now_ms() + 600_000;
    for index in 0..48u8 {
        let digest = crate::codec::hex_sha256(&[index]);
        client.workspace.store.put_chunk(&digest, &[index]).unwrap();
        plan.chunks.push(ChunkRef { digest, size: 1 });
    }
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                read_request(&mut socket).await;
                let body = r#"{"ok":true,"data":{}}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply.as_bytes()).await;
            });
        }
    });
    let status =
        json!({"status": "staging", "plan": plan, "lease_expires_at": crate::now_ms() + 60_000});
    let shared = Shared(Arc::new(tokio::sync::Mutex::new(client)), Arc::new(status));
    let others = shared.clone();
    let busy = tokio::spawn(async move {
        loop {
            let client = others.0.lock().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
            drop(client);
            tokio::task::yield_now().await;
        }
    });
    let sent = AtomicUsize::new(0);
    tokio::time::timeout(
        Duration::from_secs(20),
        upload(
            &shared,
            "/v1/accounts/test",
            &plan,
            b"manifest",
            0,
            Source::Store,
            |_, through| {
                sent.store(through, Ordering::SeqCst);
                Ok(())
            },
        ),
    )
    .await
    .expect("every part finishes")
    .unwrap();
    assert_eq!(sent.load(Ordering::SeqCst), 48);
    busy.abort();
    server.abort();
}

#[tokio::test]
async fn an_expired_upload_lease_is_not_resumed() {
    let (mut plan, mut relay) = fixture("backup", false);
    plan.expires_at = crate::now_ms() + 600_000;
    relay.status = json!({"status":"staging", "plan":plan, "lease_expires_at":crate::now_ms()});
    assert_eq!(
        upload(
            &relay,
            "/v1/accounts/test",
            &plan,
            &[],
            0,
            Source::Store,
            |_, _| Ok(())
        )
        .await,
        Err(Error::ResultExpired)
    );
}

#[tokio::test]
async fn a_quota_lease_about_to_end_asks_for_a_new_reservation_not_a_login() {
    struct Ending(Error);
    impl Hold for Ending {
        async fn with<T: Send>(
            &self,
            _: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            panic!("a refused grant uploads nothing")
        }

        async fn get(&self, path: &str) -> Result<Value> {
            assert!(path.ends_with("/upload-urls"));
            Err(self.0.clone())
        }
    }
    for (refused, expected) in [
        (Error::AuthRequired, Error::ResultExpired),
        (Error::NotFound, Error::NotFound),
        (Error::PolicyStale, Error::PolicyStale),
    ] {
        assert_eq!(
            fetch_upload_grant(&Ending(refused), "/v1/accounts/test/uploads/01")
                .await
                .err(),
            Some(expected)
        );
    }
}

#[tokio::test]
async fn upload_status_retries_one_unavailable_read_without_repeating_a_mutation() {
    struct StatusRead {
        relay: Relay,
        calls: AtomicUsize,
        error: Error,
        recover: bool,
    }
    impl Hold for StatusRead {
        async fn with<T: Send>(
            &self,
            _: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            panic!("a committed upload must not upload or sign again")
        }

        async fn find(&self, _: &str) -> Result<Option<Value>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 || !self.recover {
                Err(self.error.clone())
            } else {
                Ok(Some(self.relay.status.clone()))
            }
        }
    }
    for (error, recover, calls, succeeds) in [
        (
            Error::Unavailable("connection closed".into()),
            true,
            2,
            true,
        ),
        (Error::Unavailable("offline".into()), false, 2, false),
        (Error::Forbidden, true, 1, false),
        (Error::IntegrityFailed, true, 1, false),
    ] {
        let (plan, relay) = fixture("backup", false);
        let h = StatusRead {
            relay,
            calls: 0.into(),
            error,
            recover,
        };
        let result = upload(
            &h,
            "/v1/accounts/test",
            &plan,
            &[],
            0,
            Source::Store,
            |_, _| Ok(()),
        )
        .await;
        assert_eq!(result.is_ok(), succeeds);
        assert_eq!(h.calls.load(Ordering::SeqCst), calls);
    }
}

#[tokio::test]
async fn a_slow_failed_block_does_not_stall_or_reupload_acknowledged_neighbors() {
    use crate::testing::{TempDir, relay_to, unlocked, warm};
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{Arc, Mutex},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    struct Uploading {
        client: Mutex<Client>,
        plan: UploadPlan,
    }
    impl Hold for Uploading {
        async fn with<T: Send>(
            &self,
            step: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            step(&mut self.client.lock().unwrap())
        }
        async fn find(&self, _: &str) -> Result<Option<Value>> {
            Ok(Some(
                serde_json::json!({"status":"staging","plan":self.plan}),
            ))
        }
        async fn post<P: Serialize + Sync>(
            &self,
            _: &str,
            _: &str,
            _: &P,
            _: &Hash,
        ) -> Result<Value> {
            Ok(
                serde_json::json!({"upload_id":self.plan.upload_id,"object_id":self.plan.object_id,"version_id":self.plan.version_id,"digest":self.plan.manifest_digest}),
            )
        }
    }
    let dir = TempDir::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = unlocked(&dir.0, false, None);
    relay_to(
        &mut client,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    warm(&mut client);
    let (mut plan, _) = fixture("backup", false);
    plan.expires_at = crate::now_ms() + 600_000;
    for n in 0..6u8 {
        let bytes = vec![n; 32];
        let digest = hex::encode(*crate::codec::sha256(&bytes));
        client.workspace.store.put_chunk(&digest, &bytes).unwrap();
        plan.chunks.push(ChunkRef {
            digest,
            size: bytes.len() as u64,
        });
    }
    let requests = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let seen = requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let part = loop {
                    let mut buf = [0; 8192];
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .unwrap_or("0")
                        .trim()
                        .parse()
                        .unwrap();
                    if bytes.len() < end + 4 + length {
                        continue;
                    }
                    break head
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .rsplit('/')
                        .next()
                        .unwrap()
                        .to_owned();
                };
                let count = {
                    let mut seen = seen.lock().unwrap();
                    let n = seen.entry(part.clone()).or_default();
                    *n += 1;
                    *n
                };
                let failed = part == "0" && count <= 3;
                if part == "0" {
                    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                }
                let (status, body) = if part == "upload-urls" {
                    (
                        503,
                        r#"{"ok":false,"error":{"code":"UNAVAILABLE","message":"R2 upload PUT configuration"}}"#,
                    )
                } else if failed {
                    (
                        503,
                        r#"{"ok":false,"error":{"code":"UNAVAILABLE","message":"retry"}}"#,
                    )
                } else {
                    (200, r#"{"ok":true,"data":{}}"#)
                };
                let _ = socket.write_all(format!("HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
            });
        }
    });
    let h = Uploading {
        client: Mutex::new(client),
        plan: plan.clone(),
    };
    let mut acknowledged = BTreeSet::new();
    let first = upload_parts(
        &h,
        "/v1/accounts/test",
        &plan,
        b"manifest",
        &BTreeSet::new(),
        Source::Store,
        |_, event| {
            if let PartProgress::Stored(index) = event {
                acknowledged.insert(index);
            }
            Ok(())
        },
    )
    .await;
    assert!(matches!(first, Err(Error::Unavailable(_))));
    assert_eq!(acknowledged, BTreeSet::from([1, 2, 3, 4, 5]));
    upload_parts(
        &h,
        "/v1/accounts/test",
        &plan,
        b"manifest",
        &acknowledged,
        Source::Store,
        |_, _| Ok(()),
    )
    .await
    .unwrap();
    let requests = requests.lock().unwrap();
    // Single-attempt upload-urls probe avoids 3x READ retries on unconfigured 503.
    assert_eq!(requests["upload-urls"], 2);
    assert_eq!(requests["0"], 4);
    for n in 1..6 {
        assert_eq!(requests[&n.to_string()], 1);
    }
    server.abort();
}

#[tokio::test]
async fn lost_backup_and_root_commits_are_confirmed_under_the_original_plan() {
    struct Lost {
        plan: UploadPlan,
    }
    impl Hold for Lost {
        async fn with<T: Send>(
            &self,
            _: impl FnOnce(&mut Client) -> Result<T> + Send,
        ) -> Result<T> {
            panic!("no reupload")
        }
        async fn find(&self, _: &str) -> Result<Option<Value>> {
            Ok(Some(
                serde_json::json!({"status":"committed","plan":self.plan}),
            ))
        }
        async fn post<P: Serialize + Sync>(
            &self,
            _: &str,
            _: &str,
            _: &P,
            _: &Hash,
        ) -> Result<Value> {
            Err(Error::ExecutionUnknown)
        }
    }
    for kind in ["backup", "root"] {
        let (plan, _) = fixture(kind, false);
        assert_eq!(
            finalize(&Lost { plan: plan.clone() }, "/v1/accounts/test", &plan).await,
            Ok(None)
        );
        let mut other = plan.clone();
        other.object_id = "ff".repeat(32);
        assert_eq!(
            finalize(&Lost { plan: other }, "/v1/accounts/test", &plan).await,
            Err(Error::IdempotencyConflict)
        );
    }
}

#[tokio::test]
async fn inline_upload_attaches_unpublished_evidence_and_falls_back_on_not_found() {
    use tokio::io::AsyncWriteExt;

    #[derive(serde::Deserialize)]
    struct InlineWire {
        cose_sign1: String,
        chunks: Vec<serde_bytes::ByteBuf>,
        manifest: serde_bytes::ByteBuf,
        evidence: Option<crate::cloud::Evidence>,
    }

    let make_root_plan = || {
        let mut plan = fixture("root", false).0;
        plan.root_generation = 1;
        plan.chunks = vec![ChunkRef {
            digest: hex::encode(*dmsg_protocol::sha256(b"chunk")),
            size: 5,
        }];
        plan.manifest_digest = hex::encode(*dmsg_protocol::sha256(b"manifest"));
        plan.manifest_size = 8;
        plan.expires_at = expires_at(crate::now_ms());
        plan
    };

    // 1. Inline upload attaches unpublished evidence and marks security published on success.
    {
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        crate::testing::warm(&mut client);
        client.published = None;
        let certified_at = client.security.as_ref().unwrap().certified_at;
        let plan = make_root_plan();
        client
            .workspace
            .store
            .put_chunk(&plan.chunks[0].digest, b"chunk")
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::testing::relay_to(
            &mut client,
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        let expected_plan = plan.clone();
        let server = tokio::spawn(async move {
            for digest in ["wrong digest", expected_plan.manifest_digest.as_str()] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (first_line, body) = read_request(&mut socket).await;
                assert!(first_line.starts_with("POST /v1/accounts/test/uploads/inline "));
                let wire: InlineWire = cbor2::from_slice(&body).unwrap();
                assert!(!wire.cose_sign1.is_empty());
                assert!(wire.evidence.is_some());
                assert_eq!(wire.chunks.len(), 1);
                assert_eq!(wire.chunks[0].as_ref(), b"chunk");
                assert_eq!(wire.manifest.as_ref(), b"manifest");
                let reply = serde_json::json!({
                    "ok": true,
                    "data": {
                        "upload_id": expected_plan.upload_id,
                        "object_id": expected_plan.object_id,
                        "version_id": expected_plan.version_id,
                        "digest": digest,
                        "total_bytes": 13,
                        "root_generation": expected_plan.root_generation,
                        "epoch": 0,
                        "kind": "root"
                    }
                })
                .to_string();
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                            reply.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        });
        assert_eq!(
            client
                .upload("/v1/accounts/test", &plan, b"manifest", Source::Store, true)
                .await,
            Err(Error::IntegrityFailed)
        );
        assert_eq!(client.published, None);
        client
            .upload("/v1/accounts/test", &plan, b"manifest", Source::Store, true)
            .await
            .unwrap();
        assert_eq!(client.published, Some(certified_at));
        server.await.unwrap();
    }

    // 2. Old relay returning NOT_FOUND falls back to three-step upload and caches unsupported flag.
    {
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        crate::testing::warm(&mut client);
        client.published = None;
        let plan = make_root_plan();
        client
            .workspace
            .store
            .put_chunk(&plan.chunks[0].digest, b"chunk")
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::testing::relay_to(
            &mut client,
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        let expected_plan = plan.clone();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_server = seen.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let (first_line, _) = read_request(&mut socket).await;
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_owned();
                seen_server.lock().unwrap().push(first_line.clone());
                let (status, body) =
                    if path.ends_with("/uploads/inline") || path.ends_with("/upload-urls") {
                        (
                            404,
                            r#"{"ok":false,"error":{"code":"NOT_FOUND","message":"NOT_FOUND"}}"#
                                .to_owned(),
                        )
                    } else if path.ends_with("/uploads/finalize") {
                        (
                            200,
                            serde_json::json!({
                                "ok": true,
                                "data": {
                                    "upload_id": expected_plan.upload_id,
                                    "object_id": expected_plan.object_id,
                                    "version_id": expected_plan.version_id,
                                    "digest": expected_plan.manifest_digest,
                                    "total_bytes": 13,
                                    "root_generation": expected_plan.root_generation,
                                    "epoch": 0,
                                    "kind": "root"
                                }
                            })
                            .to_string(),
                        )
                    } else {
                        (200, r#"{"ok":true,"data":{}}"#.to_owned())
                    };
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        client
            .upload("/v1/accounts/test", &plan, b"manifest", Source::Store, true)
            .await
            .unwrap();
        assert!(!client.cloud.supports_inline_upload());
        let first_count = seen.lock().unwrap().len();
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("POST /v1/accounts/test/uploads/inline "))
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("POST /v1/security/evidence "))
        );
        // Second upload skips /uploads/inline completely.
        client
            .upload("/v1/accounts/test", &plan, b"manifest", Source::Store, true)
            .await
            .unwrap();
        let second_slice = &seen.lock().unwrap()[first_count..];
        assert!(
            !second_slice
                .iter()
                .any(|l| l.starts_with("POST /v1/accounts/test/uploads/inline "))
        );
        server.abort();
    }
}

#[tokio::test]
async fn presigned_upload_urls_sends_direct_puts_handles_412_and_renews_on_403() {
    use crate::testing::{TempDir, relay_to, unlocked, warm};
    use base64::Engine as _;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = TempDir::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut client = unlocked(&dir.0, false, None);
    relay_to(&mut client, &origin);
    warm(&mut client);

    let chunk0 = vec![1u8, 2, 3, 4];
    let chunk1 = vec![9u8];
    let manifest = b"manifest-bytes".to_vec();
    let d0 = hex::encode(*crate::codec::sha256(&chunk0));
    let d1 = hex::encode(*crate::codec::sha256(&chunk1));
    let dm = hex::encode(*crate::codec::sha256(&manifest));
    client.workspace.store.put_chunk(&d0, &chunk0).unwrap();
    client.workspace.store.put_chunk(&d1, &chunk1).unwrap();
    let plan = UploadPlan {
        management: None,
        upload_id: "aa".repeat(32),
        object_id: "bb".repeat(32),
        version_id: "cc".repeat(32),
        root_generation: 1,
        epoch: 0,
        control_head: None,
        kind: "backup".into(),
        chunks: vec![
            ChunkRef {
                digest: d0.clone(),
                size: chunk0.len() as u64,
            },
            ChunkRef {
                digest: d1.clone(),
                size: chunk1.len() as u64,
            },
        ],
        manifest_digest: dm.clone(),
        manifest_size: manifest.len() as u64,
        expires_at: crate::now_ms() + 600_000,
    };
    let slot_json = |origin: &str, name: &str, bytes: &[u8], digest: &str, generation: usize| {
        let checksum =
            base64::engine::general_purpose::STANDARD.encode(*crate::codec::sha256(bytes));
        json!({
            "url": format!("{origin}/__r2/bucket/v1/account/test/{}/{name}/{digest}?gen={generation}", "aa".repeat(32)),
            "size": bytes.len(),
            "digest": digest,
            "signed_headers": {
                "content-length": bytes.len().to_string(),
                "if-none-match": "*",
                "x-amz-checksum-sha256": checksum
            }
        })
    };
    let expires_at = crate::now_ms() + 60_000;
    let grants = Arc::new(AtomicUsize::new(0));
    let slot0_puts = Arc::new(AtomicUsize::new(0));
    let legacy_puts = Arc::new(AtomicUsize::new(0));
    let stored = Arc::new(Mutex::new(BTreeSet::<String>::new()));
    let (grants_s, slot0_s, legacy_s, stored_s) = (
        grants.clone(),
        slot0_puts.clone(),
        legacy_puts.clone(),
        stored.clone(),
    );
    let (origin_s, plan_s, c0, c1, mf) = (
        origin.clone(),
        plan.clone(),
        chunk0.clone(),
        chunk1.clone(),
        manifest.clone(),
    );
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let (grants_s, slot0_s, legacy_s, stored_s) = (
                grants_s.clone(),
                slot0_s.clone(),
                legacy_s.clone(),
                stored_s.clone(),
            );
            let (origin_s, plan_s, c0, c1, mf) = (
                origin_s.clone(),
                plan_s.clone(),
                c0.clone(),
                c1.clone(),
                mf.clone(),
            );
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let (method, path, head, body) = loop {
                    let mut buf = [0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let Some(end) = raw.windows(4).position(|b| b == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                    let lower = head.to_lowercase();
                    let len: usize = lower
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .unwrap_or("0")
                        .trim()
                        .parse()
                        .unwrap();
                    if raw.len() < end + 4 + len {
                        continue;
                    }
                    let mut parts = head.lines().next().unwrap().split_whitespace();
                    let method = parts.next().unwrap().to_owned();
                    let path = parts.next().unwrap().to_owned();
                    break (method, path, lower, raw[end + 4..end + 4 + len].to_vec());
                };
                let (status, reply_body) = if method == "PUT" && path.starts_with("/__r2/") {
                    assert!(!head.contains("x-dmsg-pop:"));
                    assert!(head.contains("if-none-match: *"));
                    let clean = path.split('?').next().unwrap();
                    let segs: Vec<&str> = clean.split('/').collect();
                    let name = segs[segs.len() - 2];
                    let digest = segs[segs.len() - 1];
                    assert_eq!(hex::encode(*crate::codec::sha256(&body)), digest);
                    if name == "0" {
                        slot0_s.fetch_add(1, Ordering::SeqCst);
                    }
                    if name == "busy" {
                        (429, String::new())
                    } else if matches!(name, "0" | "1") && path.ends_with("?gen=1") {
                        (403, String::new())
                    } else {
                        stored_s.lock().unwrap().insert(name.to_owned());
                        (if name == "1" { 412 } else { 200 }, String::new())
                    }
                } else if method == "POST" && path.ends_with("/uploads") {
                    (200, r#"{"ok":true,"data":{}}"#.to_owned())
                } else if method == "GET" && path.ends_with("/upload-urls") {
                    let generation = grants_s.fetch_add(1, Ordering::SeqCst) + 1;
                    let data = json!({
                        "ok": true,
                        "data": {
                            "upload_id": plan_s.upload_id,
                            "expires_at": expires_at,
                            "manifest": slot_json(&origin_s, "manifest", &mf, &plan_s.manifest_digest, generation),
                            "chunks": [
                                slot_json(&origin_s, "0", &c0, &plan_s.chunks[0].digest, generation),
                                slot_json(&origin_s, "1", &c1, &plan_s.chunks[1].digest, generation)
                            ]
                        }
                    });
                    (200, data.to_string())
                } else if method == "POST" && path.ends_with("/uploads/finalize") {
                    (
                        200,
                        json!({
                            "ok": true,
                            "data": {
                                "upload_id": plan_s.upload_id,
                                "object_id": plan_s.object_id,
                                "version_id": plan_s.version_id,
                                "digest": plan_s.manifest_digest,
                                "total_bytes": c0.len() + c1.len() + mf.len(),
                                "root_generation": 1,
                                "epoch": 0,
                                "kind": "backup"
                            }
                        })
                        .to_string(),
                    )
                } else {
                    if path.contains("/chunks/") {
                        legacy_s.fetch_add(1, Ordering::SeqCst);
                    }
                    (
                        404,
                        r#"{"ok":false,"error":{"code":"NOT_FOUND","message":"NOT_FOUND"}}"#
                            .to_owned(),
                    )
                };
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply_body}",
                            reply_body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });

    client
        .upload("/v1/accounts/test", &plan, &manifest, Source::Store, false)
        .await
        .unwrap();
    assert_eq!(legacy_puts.load(Ordering::SeqCst), 0);
    assert_eq!(grants.load(Ordering::SeqCst), 2);
    assert_eq!(slot0_puts.load(Ordering::SeqCst), 2);
    assert_eq!(
        *stored.lock().unwrap(),
        BTreeSet::from(["0".to_owned(), "1".to_owned(), "manifest".to_owned()])
    );

    // Reject untrusted storage host before touching the network.
    let bad = UploadSlot {
        url: "https://evil.r2.cloudflarestorage.com/bucket/key".into(),
        digest: d1.clone(),
        size: 1,
        signed_headers: BTreeMap::from([
            ("content-length".into(), "1".into()),
            ("if-none-match".into(), "*".into()),
            (
                "x-amz-checksum-sha256".into(),
                base64::engine::general_purpose::STANDARD.encode(*crate::codec::sha256(&chunk1)),
            ),
        ]),
    };
    assert!(matches!(
        client.cloud.upload_slot(&bad, chunk1.clone()).await,
        Err(Error::IntegrityFailed)
    ));
    let slot = UploadSlot {
        url: format!("{origin}/__r2/busy/{d1}"),
        ..bad
    };
    let error = client
        .cloud
        .upload_slot(&slot, chunk1.clone())
        .await
        .unwrap_err();
    assert_eq!(crate::transport::retry_after(&error), Some(60_000));
    let queued = client.relay();
    client.cloud.network(false);
    assert_eq!(
        crate::diagnostic::Diagnostic::new("upload", "http").source,
        "upload"
    );
    assert_eq!(
        queued.upload_slot(&slot, chunk1).await,
        Err(crate::local::only())
    );
    // An already-past server expires_at (fast local clock) must not refetch upload-urls per chunk.
    client.cloud.network(true);
    let skew_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let skew_origin = format!("http://{}", skew_listener.local_addr().unwrap());
    relay_to(&mut client, &skew_origin);
    warm(&mut client);
    let skew_grants = Arc::new(AtomicUsize::new(0));
    let skew_grants_s = skew_grants.clone();
    let (skew_plan, skew_c0, skew_c1, skew_mf, skew_origin_s) = (
        plan.clone(),
        chunk0.clone(),
        vec![9u8],
        manifest.clone(),
        skew_origin.clone(),
    );
    let skew_server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = skew_listener.accept().await else {
                break;
            };
            let (skew_grants_s, skew_plan, skew_c0, skew_c1, skew_mf, skew_origin_s) = (
                skew_grants_s.clone(),
                skew_plan.clone(),
                skew_c0.clone(),
                skew_c1.clone(),
                skew_mf.clone(),
                skew_origin_s.clone(),
            );
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let (method, path) = loop {
                    let mut buf = [0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let Some(end) = raw.windows(4).position(|b| b == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                    let len: usize = head
                        .to_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .unwrap_or("0")
                        .trim()
                        .parse()
                        .unwrap();
                    if raw.len() < end + 4 + len {
                        continue;
                    }
                    let mut parts = head.lines().next().unwrap().split_whitespace();
                    break (
                        parts.next().unwrap().to_owned(),
                        parts.next().unwrap().to_owned(),
                    );
                };
                let (status, reply_body) = if method == "PUT" && path.starts_with("/__r2/") {
                    (200, String::new())
                } else if method == "POST" && path.ends_with("/uploads") {
                    (200, r#"{"ok":true,"data":{}}"#.to_owned())
                } else if method == "GET" && path.ends_with("/upload-urls") {
                    let g = skew_grants_s.fetch_add(1, Ordering::SeqCst) + 1;
                    (
                        200,
                        json!({
                            "ok": true,
                            "data": {
                                "upload_id": skew_plan.upload_id,
                                "expires_at": crate::now_ms().saturating_sub(60_000),
                                "manifest": slot_json(&skew_origin_s, "manifest", &skew_mf, &skew_plan.manifest_digest, g),
                                "chunks": [
                                    slot_json(&skew_origin_s, "0", &skew_c0, &skew_plan.chunks[0].digest, g),
                                    slot_json(&skew_origin_s, "1", &skew_c1, &skew_plan.chunks[1].digest, g)
                                ]
                            }
                        })
                        .to_string(),
                    )
                } else if method == "POST" && path.ends_with("/uploads/finalize") {
                    (
                        200,
                        json!({
                            "ok": true,
                            "data": {
                                "upload_id": skew_plan.upload_id,
                                "object_id": skew_plan.object_id,
                                "version_id": skew_plan.version_id,
                                "digest": skew_plan.manifest_digest,
                                "total_bytes": skew_c0.len() + skew_c1.len() + skew_mf.len(),
                                "root_generation": 1,
                                "epoch": 0,
                                "kind": "backup"
                            }
                        })
                        .to_string(),
                    )
                } else {
                    (
                        404,
                        r#"{"ok":false,"error":{"code":"NOT_FOUND","message":"NOT_FOUND"}}"#
                            .to_owned(),
                    )
                };
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply_body}",
                            reply_body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    client
        .upload("/v1/accounts/test", &plan, &manifest, Source::Store, false)
        .await
        .unwrap();
    assert_eq!(skew_grants.load(Ordering::SeqCst), 1);
    skew_server.abort();
    server.abort();
}
