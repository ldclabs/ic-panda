use super::*;
use crate::vectors::{bytes, load, text};
use dmsg_types::Hash;
use std::collections::BTreeMap;

#[test]
fn notifications_publication_sidecar_preserves_command_and_binds_every_send_path() {
    let seed = [7u8; 32];
    let signer = Signer {
        issuer: "https://dmsg.test/u/040g2081040g2081040g",
        device_id: Hash::new([7; 32]),
        security_epoch: 1,
        seed: &seed,
        expires_at: u64::MAX,
    };
    let cloud = Cloud::new("https://api.dmsg.test", false).unwrap();
    let path = format!("/v1/channels/{}/messages", "ab".repeat(32));
    let request_id = Hash::new([3; 32]);
    let payload = serde_json::json!({"ciphertext":"original-ciphertext"});
    let action = "dmsg/channel/message/v1";
    let notice = PublishNotification {
        version: 1,
        kind: PublishKind::Message,
    };
    let original = cloud
        .prepare_post(&signer, &path, action, &payload, &request_id, None, 1_000)
        .unwrap();
    let new = cloud
        .prepare_post_notification(
            &signer,
            &path,
            action,
            &payload,
            &request_id,
            None,
            Some(notice),
            1_000,
        )
        .unwrap();
    let old_body: Json = cbor2::from_slice(original.body.as_ref().unwrap()).unwrap();
    let new_body: Json = cbor2::from_slice(new.body.as_ref().unwrap()).unwrap();
    assert_eq!(old_body["cose_sign1"], new_body["cose_sign1"]);
    assert_eq!(old_body.as_object().unwrap().len(), 1);
    assert_eq!(
        new_body["notification"],
        serde_json::json!({"version":1,"kind":"message"})
    );
    let cose = old_body["cose_sign1"].as_str().unwrap();
    let repost = cloud
        .prepare_signed_notification(
            &signer,
            &path,
            cose,
            &hex::encode(*request_id),
            46_000,
            Some(notice),
            1_000,
        )
        .unwrap();
    let presigned = cloud
        .presign_notification(
            &signer,
            &path,
            action,
            &payload,
            &request_id,
            "/v1/operations/id",
            Some(notice),
            1_000,
        )
        .unwrap();
    assert_eq!(repost.body, new.body);
    assert_eq!(presigned.body.as_ref(), new.body.as_ref().unwrap());
    assert_eq!(repost.pop, new.pop);
    assert_eq!(presigned.post, new.pop);
    let bare = command_body(&path, cose, None, None).unwrap();
    assert_eq!(bare, *original.body.as_ref().unwrap());
    assert_eq!(bare, canonical(&BTreeMap::from([("cose_sign1", cose)])));

    // The signature covers the body digest; changing only the sidecar cannot
    // satisfy that digest even though the original command signature is intact.
    let proof_bytes = unb64(&new.pop).unwrap();
    let Value::Array(parts) = decode_value(&proof_bytes[1..], 262_144).unwrap() else {
        panic!("COSE");
    };
    let protected = parts[0].as_bytes().unwrap();
    let proof_payload = parts[2].as_bytes().unwrap();
    let signature = parts[3].as_bytes().unwrap();
    verify(
        &Hash::new(crate::crypto::signing_public(&seed)),
        &sig_structure(protected, proof_payload),
        signature,
    )
    .unwrap();
    let proof: Json = cbor2::from_slice(proof_payload).unwrap();
    assert_eq!(
        proof["body_digest"],
        hex::encode(*sha256(new.body.as_ref().unwrap()))
    );
    let changed = command_body(
        &path,
        cose,
        None,
        Some(PublishNotification {
            kind: PublishKind::Update,
            ..notice
        }),
    )
    .unwrap();
    assert_ne!(proof["body_digest"], hex::encode(*sha256(&changed)));
    assert!(command_body("/v1/inbox/orders", cose, None, Some(notice)).is_err());
    assert!(
        command_body(
            &path,
            cose,
            None,
            Some(PublishNotification {
                version: 2,
                ..notice
            })
        )
        .is_err()
    );
}

#[test]
fn reproduces_commands_and_http_proofs() {
    // Preserve the historical fixture's exact encoding; the retired profile
    // command is no longer accepted by the relay's business protocol.
    let v = load("cloud-v1.json");
    let c = &v["context"];
    // Seed 7 is the fixture's test-only device key.
    let seed = [7u8; 32];
    let signer = Signer {
        issuer: text(&c["issuer"]),
        device_id: Hash::new(bytes(&c["deviceId"]).try_into().unwrap()),
        security_epoch: c["securityEpoch"].as_u64().unwrap(),
        seed: &seed,
        expires_at: u64::MAX,
    };
    let request_id = text(&c["requestId"]);
    let deadline = c["deadline"].as_u64().unwrap();
    let profile: BTreeMap<String, Json> = serde_json::from_value(v["profile"].clone()).unwrap();
    let command = sign_command(&signer, "dmsg/profile/v1", &profile, request_id, deadline);
    assert_eq!(command, text(&v["command"]["cose_sign1"]));

    let body = canonical(&BTreeMap::from([("cose_sign1", command.as_str())]));
    assert_eq!(body, bytes(&v["body_hex"]));
    assert_eq!(hex::encode(*sha256(&body)), text(&v["body_digest"]));
    let url = Url::parse(text(&v["url"])).unwrap();
    let pop = sign_http(&signer, &url, "POST", &body, request_id, deadline).unwrap();
    assert_eq!(pop, text(&v["http_pop"]));
}

#[test]
fn deadlines_stay_within_the_evidence() {
    let seed = [7u8; 32];
    let signer = Signer {
        issuer: "https://dmsg.test/u/040g2081040g2081040g",
        device_id: Hash::new([7; 32]),
        security_epoch: 1,
        seed: &seed,
        expires_at: 1_000_030_000,
    };
    assert_eq!(signer.deadline(1_000_000_000).unwrap(), 1_000_030_000);
    assert_eq!(signer.deadline(1_000_030_000), Err(Error::PolicyStale));
    let fresh = Signer {
        expires_at: u64::MAX,
        ..signer
    };
    assert_eq!(fresh.deadline(5).unwrap(), 45_005);
}

#[test]
fn targets_sort_queries_and_refuse_ambiguity() {
    let target = |u: &str| canonical_target(&Url::parse(u).unwrap());
    assert_eq!(
        target("https://a.test/v1/x?limit=100&after=0").unwrap(),
        "/v1/x?after=0&limit=100"
    );
    assert_eq!(target("https://a.test/v1/x").unwrap(), "/v1/x");
    assert!(target("https://a.test/v1/x?a=1&a=2").is_err());
    assert!(target("https://a.test/v1/a%2Fb").is_err());
    assert!(target("https://a.test/v1/x#f").is_err());
}

#[test]
fn relay_origins_are_https_or_local_loopback() {
    assert!(Cloud::new("https://api.dmsg.test", false).is_ok());
    assert!(Cloud::new("http://127.0.0.1:8787", true).is_ok());
    assert!(Cloud::new("http://127.0.0.1:8787", false).is_err());
    assert!(Cloud::new("http://api.dmsg.test", true).is_err());
    assert!(Cloud::new("https://api.dmsg.test/base", false).is_err());
}

#[tokio::test]
async fn admission_retries_without_reporting_an_unknown_registration() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for attempt in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let size = socket.read(&mut buffer).await.unwrap();
                assert_ne!(size, 0);
                request.extend_from_slice(&buffer[..size]);
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                    if request.len() >= end + 4 + length {
                        assert!(text.starts_with("post /v1/account-admission "));
                        bodies.push(request[end + 4..].to_vec());
                        break;
                    }
                }
            }
            let (status, body) = match attempt {
                0 => ("503 Service Unavailable", "unavailable".into()),
                1 => (
                    "200 OK",
                    serde_json::json!({"ok": true, "data": {
                        "expires_at": 123456, "signature": b64(&[7; 64])
                    }})
                    .to_string(),
                ),
                _ => ("403 Forbidden", "blocked".into()),
            };
            socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        }
        assert_eq!(
            bodies[0], bodies[1],
            "retry keeps the same ticket recipient"
        );
    });
    let cloud = Cloud::new(&origin, true).unwrap();
    let home = candid::Principal::from_slice(&[1]);
    let caller = candid::Principal::self_authenticating([7; 32]);
    let ticket = cloud.admission(home, caller).await.unwrap();
    assert_eq!(ticket.expires_at, 123456);
    assert!(matches!(
        cloud.admission(home, caller).await,
        Err(Error::Unavailable(_))
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn security_evidence_recovers_lost_replies_without_changing_the_certificate() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let evidence = Evidence {
        schema: 1,
        canister: "test-canister".into(),
        certificate: "original-certificate".into(),
        entries: vec![],
    };
    let expected = canonical(&evidence);
    let server = tokio::spawn(async move {
        for attempt in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buffer[..n]);
                if let Some(end) = request.windows(4).position(|p| p == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length: usize = headers
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    if request.len() >= end + 4 + length {
                        assert!(headers.starts_with("post /v1/security/evidence "));
                        assert_eq!(&request[end + 4..], expected);
                        break;
                    }
                }
            }
            // The first publication may already have been accepted. Drop its
            // response, then simulate a transient edge error before recovery.
            let (status, body) = match attempt {
                0 => continue,
                1 => ("503 Service Unavailable", "unavailable"),
                2 => ("200 OK", r#"{"ok":true,"data":{"accepted":1}}"#),
                _ => (
                    "422 Unprocessable Entity",
                    r#"{"ok":false,"error":{"code":"INTEGRITY_FAILED"}}"#,
                ),
            };
            socket.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept())
                .await
                .is_err(),
            "Verification rejection must not be retried"
        );
    });
    let cloud = Cloud::new(&origin, true).unwrap();
    cloud.publish_security(&evidence).await.unwrap();
    assert_eq!(
        cloud.publish_security(&evidence).await,
        Err(Error::IntegrityFailed)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn an_edge_error_page_is_a_lost_reply() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            // Read the whole request, then answer with a gateway's HTML page.
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                request.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    if n == 0 {
                        break;
                    }
                    continue;
                };
                let length = text
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if n == 0 || request.len() >= end + 4 + length {
                    break;
                }
            }
            let page = "<html><body>502 Bad Gateway</body></html>";
            let reply = format!(
                "HTTP/1.1 502 Bad Gateway\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                page.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let cloud = Cloud::new(&origin, true).unwrap();
    assert!(matches!(
        cloud.public("/public/accounts/x/avatar/y").await,
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        cloud
            .admission(
                candid::Principal::from_slice(&[1]),
                candid::Principal::from_slice(&[2])
            )
            .await,
        Err(Error::Unavailable(_))
    ));
    let evidence = Evidence {
        schema: 1,
        canister: String::new(),
        certificate: String::new(),
        entries: vec![],
    };
    assert!(matches!(
        cloud.publish_security(&evidence).await,
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        cloud
            .exchange(
                reqwest::Method::POST,
                cloud.url("/v1/accounts/test/mobile/purchase").unwrap(),
                Some((b"original-command".to_vec(), "application/cbor")),
                None,
                false
            )
            .await,
        Err(Error::ExecutionUnknown)
    ));
}

#[tokio::test]
async fn rate_limits_preserve_retry_after_for_reads_and_writes_without_hiding_storage_quota() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for body in [
            "Too Many Requests",
            "Too Many Requests",
            r#"{"error":"rate limited"}"#,
            r#"{"ok":false,"error":{"code":"QUOTA_EXCEEDED"}}"#,
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 8192];
            assert!(socket.read(&mut buffer).await.unwrap() > 0);
            let reply = format!(
                "HTTP/1.1 429 Too Many Requests\r\nretry-after: 90\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let cloud = Cloud::new(&origin, true).unwrap();
    for (i, method) in [
        reqwest::Method::GET,
        reqwest::Method::POST,
        reqwest::Method::POST,
        reqwest::Method::POST,
    ]
    .into_iter()
    .enumerate()
    {
        let error = cloud
            .exchange(method, cloud.url("/v1/limited").unwrap(), None, None, false)
            .await
            .err()
            .unwrap();
        if i < 3 {
            assert_eq!(crate::transport::retry_after(&error), Some(90_000));
        } else {
            assert_eq!(error, Error::QuotaExceeded);
        }
    }
    server.await.unwrap();
}

#[tokio::test]
async fn direct_downloads_are_bounded_verified_and_send_no_device_credentials() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let server = tokio::spawn(async move {
        for (status, body) in [(200, "abc"), (200, "bad"), (404, ""), (403, "")] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 8192];
            let n = socket.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..n]).to_lowercase();
            assert!(request.starts_with("get /__r2/"));
            assert!(
                !request.contains("x-dmsg-pop")
                    && !request.contains("cookie:")
                    && !request.contains("authorization:")
            );
            let response = format!(
                "HTTP/1.1 {status} Test\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let cloud = Cloud::new(&origin, true).unwrap();
    let slot = crate::downloads::Slot {
        url: format!("{origin}/__r2/bucket/key?X-Amz-Signature=secret"),
        digest: hex::encode(*sha256(b"abc")),
        size: 3,
    };
    assert_eq!(
        cloud.download_slot(&slot, &slot.digest).await.unwrap(),
        b"abc"
    );
    assert_eq!(
        cloud.download_slot(&slot, &slot.digest).await,
        Err(Error::IntegrityFailed)
    );
    assert_eq!(
        cloud.download_slot(&slot, &slot.digest).await,
        Err(Error::NotFound)
    );
    assert_eq!(
        cloud.download_slot(&slot, &slot.digest).await,
        Err(Error::Expired)
    );
    server.await.unwrap();
    for url in [
        "http://169.254.169.254/key",
        "https://evil.r2.cloudflarestorage.com/key",
        "https://user@11111111111111111111111111111111.r2.cloudflarestorage.com/key",
    ] {
        let bad = crate::downloads::Slot {
            url: url.into(),
            ..slot.clone()
        };
        assert_eq!(
            cloud.download_slot(&bad, &bad.digest).await,
            Err(Error::IntegrityFailed)
        );
    }
}

#[tokio::test]
async fn public_pq_key_and_upload_preparation_enforce_bounds_and_wire_shape() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let digest = Hash::new([0xab; 32]);
    let expected_path = format!("get /public/pq-keys/kem/{}", hex::encode(*digest));
    let payload = vec![0x5a; 1216];
    let oversized = vec![0x33; 4097];
    let not_found = br#"{"ok":false,"error":{"code":"NOT_FOUND","message":"missing"}}"#.to_vec();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let payload_srv = payload.clone();
    let server = tokio::spawn(async move {
        let cases = [
            (200, "application/octet-stream", payload_srv),
            (404, "application/json", not_found),
            (200, "application/octet-stream", oversized),
            (404, "text/html", vec![b'x'; 16_384]),
            (
                403,
                "application/json",
                br#"{"ok":false,"error":{"code":"FORBIDDEN"}}"#.to_vec(),
            ),
        ];
        for (status, content_type, body) in cases {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let n = socket.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..n]).to_lowercase();
            assert!(request.starts_with(&expected_path));
            assert!(!request.contains("x-dmsg-pop"));
            let head = format!(
                "HTTP/1.1 {status} Test\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        }
    });

    let cloud = Cloud::new(&origin, true).unwrap();
    assert_eq!(
        cloud.public_pq_key("kem", &digest).await.unwrap(),
        Some(payload.clone())
    );
    assert_eq!(cloud.public_pq_key("kem", &digest).await.unwrap(), None);
    assert_eq!(
        cloud.public_pq_key("kem", &digest).await,
        Err(Error::IntegrityFailed)
    );
    assert_eq!(cloud.public_pq_key("kem", &digest).await.unwrap(), None);
    assert!(matches!(
        cloud.public_pq_key("kem", &digest).await,
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        cloud.public_pq_key("other", &digest).await,
        Err(Error::InvalidInput(_))
    ));
    server.await.unwrap();

    let seed = [7u8; 32];
    let signer = Signer {
        issuer: "https://dmsg.test/u/040g2081040g2081040g",
        device_id: Hash::new([7; 32]),
        security_epoch: 1,
        seed: &seed,
        expires_at: u64::MAX,
    };
    let account = dmsg_types::AccountId([1; 12]);
    let items = vec![PqKeyUploadItem {
        device_id: hex::encode([7u8; 32]),
        kind: "kem",
        suite: dmsg_types::user::XWING_SUITE.into(),
        public_key: ByteBuf::from(payload),
    }];
    let prepared = cloud
        .prepare_publish_pq_keys(&signer, &account, &items, None, 1_000)
        .unwrap();
    assert_eq!(
        prepared.url.path(),
        format!("/v1/accounts/{account}/pq-keys")
    );
    let decoded = decode_value(prepared.body.as_ref().unwrap(), 16 * 1024).unwrap();
    let Value::Map(entries) = decoded else {
        panic!("expected CBOR map");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, Value::from("items"));
}
