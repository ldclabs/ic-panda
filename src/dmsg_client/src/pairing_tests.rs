use super::*;
use crate::codec::digest;
use crate::crypto::sign;
use crate::testing::{TempDir, unlocked};
use base64::Engine;
use dmsg_types::user::{AccountCommand, AccountMutation};
use dmsg_types::{Approval, Ed25519Signature};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn receiver(client: &Client) -> Receiver {
    let account = client.account().unwrap();
    Receiver {
        invitation: Invitation {
            home: account.home,
            account: account.id,
            relay: client.config.relay.clone(),
            invite_id: Hash::new([7; 32]),
            expires_at: now_ms() + LIFETIME,
            key: Hash::new([71; 32]),
            submit_token: Hash::new([72; 32]),
            binding: None,
            replaces: None,
            approval_key_required: false,
            single_enroll: false,
        },
        generation: client.session_generation,
    }
}

fn request(client: &Client, account: AccountId) -> String {
    #[derive(Serialize)]
    struct Packet {
        format: &'static str,
        home: Principal,
        request: AccountMutation,
    }
    let home = client.account().unwrap().home;
    let device = client.workspace.device_input(ControllerRole::Administrator);
    let request_id = Hash::new([31; 32]);
    let message = digest(
        "dmsg/add-device/v1",
        &(home, &account, &device, 1u64, request_id),
    );
    let proof = Ed25519Signature::new(sign(&client.keys().unwrap().signing, message.as_slice()));
    b64(&canonical(&Packet {
        format: "dmsg-device-request/2",
        home,
        request: AccountMutation {
            account_id: account,
            expected_version: 1,
            command: AccountCommand::AddDevice {
                device,
                proof,
                pq_public_key: None,
            },
            approval: Approval {
                device_id: client.workspace.meta.device_id,
                security_epoch: 1,
                sequence: 0,
                request_id,
                expires_at: now_ms() + 270_000,
                signature: Ed25519Signature::new([0; 64]),
                hardware: None,
            },
        },
    }))
}

fn delivery(host: &Receiver, token: &str) -> Value {
    json!({"id": host.id(), "expires_at": host.invitation.expires_at,
        "sealed": b64(&host.invitation.seal(token, &[17; 12]).unwrap())})
}

#[test]
fn encrypted_request_is_verified_without_authorizing_the_device() {
    let old_dir = TempDir::new();
    let new_dir = TempDir::new();
    let mut old = unlocked(&old_dir.0, false, None);
    let new = unlocked(&new_dir.0, false, None);
    let host = receiver(&old);
    let token = request(&new, new.account().unwrap().id);
    let qr = crate::qr::png_data(&token).unwrap();
    let image = base64::engine::general_purpose::STANDARD
        .decode(qr.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    assert_eq!(crate::qr::scan(&image).unwrap(), token);
    assert_eq!(
        hex::encode(*old.inspect_pairing(&token).unwrap().device.device_id),
        hex::encode(*new.workspace.meta.device_id)
    );
    let value = delivery(&host, &token);
    let preview = host.candidate(&old, &value, now_ms()).unwrap();
    assert_eq!(preview["candidate"]["token"], token);
    assert_eq!(
        preview["candidate"]["device_id"],
        hex::encode(*new.workspace.meta.device_id)
    );
    assert_eq!(preview["candidate"]["role"], "Administrator");
    assert!(old.approvals(true).unwrap().is_empty());
    assert_eq!(host.candidate(&old, &value, now_ms()).unwrap(), preview);
}

#[test]
fn another_account_tampering_and_missing_data_are_rejected() {
    let old_dir = TempDir::new();
    let new_dir = TempDir::new();
    let old = unlocked(&old_dir.0, false, None);
    let new = unlocked(&new_dir.0, false, None);
    let host = receiver(&old);
    for token in [
        request(&new, "00000000000000000000".parse().unwrap()),
        "invalid-device-request".into(),
    ] {
        assert!(
            host.candidate(&old, &delivery(&host, &token), now_ms())
                .is_err()
        );
    }
    let token = request(&new, new.account().unwrap().id);
    let mut value = delivery(&host, &token);
    let mut cipher = unb64(value["sealed"].as_str().unwrap()).unwrap();
    cipher[20] ^= 1;
    value["sealed"] = json!(b64(&cipher));
    assert_eq!(
        host.candidate(&old, &value, now_ms()),
        Err(Error::IntegrityFailed)
    );
    value.as_object_mut().unwrap().remove("sealed");
    assert_eq!(
        host.candidate(&old, &value, now_ms()),
        Err(Error::IntegrityFailed)
    );
    value["sealed"] = Value::Null;
    assert!(host.candidate(&old, &value, now_ms()).unwrap()["candidate"].is_null());
    value["id"] = json!("other-invitation");
    assert_eq!(
        host.candidate(&old, &value, now_ms()),
        Err(Error::IntegrityFailed)
    );
}

#[test]
fn submit_credential_is_not_a_decryption_key_and_context_is_bound() {
    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    let mut host = receiver(&client);
    let sealed = host.invitation.seal("request", &[9; 12]).unwrap();
    assert_eq!(host.invitation.open(&sealed).unwrap(), "request");
    let key = host.invitation.key;
    host.invitation.key = host.invitation.submit_token;
    assert!(host.invitation.open(&sealed).is_err());
    host.invitation.key = key;
    host.invitation.invite_id = Hash::new([8; 32]);
    assert!(host.invitation.open(&sealed).is_err());
    assert_eq!(
        host.invitation.open(&vec![0; MAX_SEALED + 1]),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(
        host.invitation.seal(&"x".repeat(4097), &[9; 12]),
        Err(Error::QuotaExceeded)
    );
}

#[test]
fn expiry_relay_change_and_reunlock_invalidate_the_invitation() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let host = receiver(&client);
    let token = host.view().unwrap()["token"].as_str().unwrap().to_owned();
    assert!(Invitation::parse(&token, now_ms()).is_ok());
    assert!(Invitation::parse(&token.replacen("/2:", "/1:", 1), now_ms()).is_err());
    assert_eq!(
        host.check_client(&client, host.invitation.expires_at),
        Err(Error::Expired)
    );
    client.config.relay = "https://elsewhere.example".into();
    assert_eq!(
        host.check_client(&client, now_ms()),
        Err(Error::VersionConflict)
    );
    client.config.relay = host.invitation.relay.clone();
    client.lock();
    client.keys = Some(client.workspace.unlock(&crate::testing::SECRET).unwrap());
    assert_eq!(host.check_client(&client, now_ms()), Err(Error::Locked));
}

async fn http_request(stream: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    loop {
        let mut buffer = [0; 1024];
        let n = stream.read(&mut buffer).await.unwrap();
        assert!(n > 0);
        data.extend_from_slice(&buffer[..n]);
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let header = String::from_utf8(data[..at].to_vec()).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|v| v.parse::<usize>().ok())
                })
                .unwrap_or(0);
            if data.len() >= at + 4 + length {
                return (header, data[at + 4..at + 4 + length].to_vec());
            }
        }
    }
}

async fn respond(stream: &mut tokio::net::TcpStream, data: Value) {
    let body = json!({"ok": true, "data": data}).to_string();
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
}

#[tokio::test]
async fn anonymous_submission_sends_only_the_capability_and_ciphertext() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    let host = receiver(&client);
    let sealed = host.invitation.seal("request", &[9; 12]).unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (header, body) = http_request(&mut stream).await;
        assert!(header.starts_with(&format!(
            "POST /v1/device-invites/{}/{} ",
            host.invitation.account,
            host.id()
        )));
        assert!(!header.to_lowercase().contains("x-dmsg-pop"));
        let fields: std::collections::BTreeMap<String, serde_bytes::ByteBuf> =
            decode(&body, 8192).unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(
            fields["submit_token"].as_ref(),
            host.invitation.submit_token.as_slice()
        );
        assert_eq!(fields["sealed"].as_ref(), sealed);
        assert!(
            !body
                .windows(32)
                .any(|v| v == host.invitation.key.as_slice())
        );
        respond(
            &mut stream,
            json!({"digest": hex::encode(*sha256(&sealed))}),
        )
        .await;
    };
    let cloud = crate::cloud::Cloud::new(&origin, true).unwrap();
    let send = cloud.pairing_submit(
        &host.invitation.account,
        &host.invitation.invite_id,
        &host.invitation.submit_token,
        &sealed,
    );
    let ((), sent) = tokio::join!(server, send);
    assert_eq!(sent.unwrap()["digest"], hex::encode(*sha256(&sealed)));
}

#[tokio::test]
async fn relay_wait_does_not_hold_the_client_and_late_reads_cannot_cross_a_lock() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    crate::testing::relay_to(&mut client, &origin);
    crate::testing::warm(&mut client);
    let host = receiver(&client);
    let h = client.hold();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (header, _) = http_request(&mut stream).await;
        assert!(header.to_lowercase().contains("x-dmsg-pop:"));
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            h.with(|c| {
                c.lock();
                Ok(())
            }),
        )
        .await
        .unwrap()
        .unwrap();
        respond(
            &mut stream,
            json!({"id": host.id(), "expires_at": host.invitation.expires_at, "sealed": null}),
        )
        .await;
    };
    let read = host.status(&h);
    let ((), result) = tokio::join!(server, read);
    assert_eq!(result, Err(Error::Locked));
}

#[test]
fn invitation_qr_and_encrypted_relay_vector_round_trip() {
    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    let mut host = receiver(&client);
    host.invitation.expires_at = 1_800_000_300_000;
    host.invitation.relay = "https://api.dmsg.test".into();
    let plaintext = "dmsg-device-request-fixture";
    let sealed = host.invitation.seal(plaintext, &[17; 12]).unwrap();
    let mut view = host.view().unwrap();
    view["test_only"] = json!(true);
    view["now"] = json!(1_800_000_000_000u64);
    view["registration_cbor"] = json!(b64(&canonical(&host.invitation.registration())));
    view["submission_cbor"] = json!(b64(&canonical(&std::collections::BTreeMap::from([
        (
            "submit_token",
            serde_bytes::Bytes::new(host.invitation.submit_token.as_slice())
        ),
        ("sealed", serde_bytes::Bytes::new(&sealed)),
    ]))));
    view["plaintext"] = json!(plaintext);
    view["request_qr"] = json!(crate::qr::png_data(plaintext).unwrap());
    view["sealed_digest"] = json!(hex::encode(*sha256(&sealed)));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/client/device-invite-v2.json");
    if std::env::var_os("DMSG_WRITE_CLIENT_VECTORS").is_some() {
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&view).unwrap()),
        )
        .unwrap();
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved, view);
    assert_eq!(host.invitation.open(&sealed).unwrap(), plaintext);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(
            view["qr"]
                .as_str()
                .unwrap()
                .strip_prefix("data:image/png;base64,")
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        crate::qr::scan(&bytes).unwrap(),
        view["token"].as_str().unwrap()
    );
}

#[test]
fn v3_invitation_parsing_and_dual_mailbox_resolution() {
    #[derive(Serialize)]
    struct Reply {
        token: String,
        device: dmsg_types::user::DeviceInput,
        proof: Ed25519Signature,
    }
    let now = now_ms();
    let old_dir = TempDir::new();
    let new_dir = TempDir::new();
    let other_dir = TempDir::new();
    let old = unlocked(&old_dir.0, false, None);
    let new = unlocked(&new_dir.0, false, None);
    let other = unlocked(&other_dir.0, false, None);
    let mut host = receiver(&old);
    host.invitation.expires_at = now + account::APPROVAL_MS;
    host.invitation.binding = Some(BindingMailbox {
        invite_id: Hash::new([9; 32]),
        key: Hash::new([73; 32]),
        submit_token: Hash::new([74; 32]),
    });
    let token = host.view().unwrap()["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with(ACCOUNT_PREFIX));
    assert!(Invitation::parse(&token, now).is_ok());
    // Prefix and binding presence must agree, and mailbox IDs must be distinct.
    assert_eq!(
        Invitation::parse(&token.replacen("/3:", "/2:", 1), now).err(),
        Some(Error::IntegrityFailed)
    );
    let mut duplicate = host.invitation.clone();
    duplicate.binding.as_mut().unwrap().invite_id = duplicate.invite_id;
    let bad = format!("{ACCOUNT_PREFIX}{}", b64(&canonical(&duplicate)));
    assert_eq!(
        Invitation::parse(&bad, now).err(),
        Some(Error::IntegrityFailed)
    );

    let slot = host.invitation.binding_slot().unwrap();
    let principal = Principal::from_slice(&[42; 29]);
    let account = old.account().unwrap();
    let earlier = host.invitation.expires_at - 10_000;
    let auth_token = b64(&canonical(&crate::security::AuthPacket {
        format: crate::security::AUTH_REQUEST.into(),
        home: account.home,
        account: account.id,
        principal,
        nonce: Hash::new([55; 32]),
        expires_at: earlier,
    }));
    let device_input = new.workspace.device_input(ControllerRole::Administrator);
    let proof_msg = digest(
        "dmsg/invited-login/v1",
        &(host.invitation.invite_id, &auth_token, &device_input),
    );
    let login_payload = b64(&canonical(&Reply {
        token: auth_token.clone(),
        device: device_input.clone(),
        proof: Ed25519Signature::new(sign(&new.keys().unwrap().signing, proof_msg.as_slice())),
    }));
    let login_sealed = json!({
        "id": hex::encode(*slot.invite_id),
        "expires_at": slot.expires_at,
        "sealed": b64(&slot.seal(&login_payload, &[19; 12]).unwrap()),
    });
    let empty_device = json!({
        "id": host.id(),
        "expires_at": host.invitation.expires_at,
        "sealed": Value::Null,
    });
    let empty_login = json!({
        "id": hex::encode(*slot.invite_id),
        "expires_at": slot.expires_at,
        "sealed": Value::Null,
    });

    // Login reply alone shows login_binding with capped expiry and comparison code.
    let login_only = host
        .resolve_dual(&old, &slot, &empty_device, &login_sealed, None, now)
        .unwrap();
    let expected_code = account_join::comparison(&host.invitation, Some(principal), &device_input);
    assert_eq!(login_only["candidate"]["kind"], "login_binding");
    assert_eq!(login_only["candidate"]["principal"], principal.to_text());
    assert_eq!(login_only["candidate"]["expires_at"], earlier);
    assert_eq!(login_only["candidate"]["code"], expected_code);

    // Matching device reply stays on login_binding until principal is bound, then advances with the same code.
    let device_token = request(&new, account.id);
    let device_sealed = delivery(&host, &device_token);
    let still_unbound = host
        .resolve_dual(&old, &slot, &device_sealed, &login_sealed, Some(&[]), now)
        .unwrap();
    assert_eq!(still_unbound["candidate"]["kind"], "login_binding");
    let now_bound = host
        .resolve_dual(
            &old,
            &slot,
            &device_sealed,
            &login_sealed,
            Some(&[principal]),
            now,
        )
        .unwrap();
    assert_eq!(now_bound["candidate"]["token"], device_token);
    assert_eq!(now_bound["candidate"]["code"], expected_code);

    // A device reply for a different device than the signed login reply is refused.
    let other_device = delivery(&host, &request(&other, account.id));
    assert_eq!(
        host.resolve_dual(
            &old,
            &slot,
            &other_device,
            &login_sealed,
            Some(&[principal]),
            now,
        ),
        Err(Error::IntegrityFailed)
    );

    // An already-linked login submits only the device mailbox and gets its null-principal code.
    let linked_only = host
        .resolve_dual(&old, &slot, &device_sealed, &empty_login, None, now)
        .unwrap();
    assert_eq!(linked_only["candidate"]["token"], device_token);
    assert_eq!(
        linked_only["candidate"]["code"],
        account_join::comparison(&host.invitation, None, &device_input)
    );
}

#[test]
fn v4_single_enroll_invitation_and_device_meta_round_trip() {
    use dmsg_types::user::{Capability, PendingAuthBinding};

    let now = now_ms();
    let old_dir = TempDir::new();
    let new_dir = TempDir::new();
    let old = unlocked(&old_dir.0, false, None);
    let mut new = unlocked(&new_dir.0, false, None);
    let _ = new
        .set_local_device_hint(Some("iPhone 17 Pro"), Some("iOS"))
        .unwrap();

    let mut host = receiver(&old);
    host.invitation.single_enroll = true;
    host.invitation.replaces = Some(Hash::new([0xaa; 32]));
    host.invitation.expires_at = now + account::APPROVAL_MS;
    let invite_view = host.view().unwrap();
    let invite_token = invite_view["token"].as_str().unwrap();
    assert!(invite_token.starts_with(ENROLL_INVITE_PREFIX));
    let parsed_invite = Invitation::parse(invite_token, now).unwrap();
    assert!(parsed_invite.single_enroll);
    assert_eq!(parsed_invite.replaces, Some(Hash::new([0xaa; 32])));
    assert!(parsed_invite.binding.is_none());

    let account = old.account().unwrap();
    let principal = Principal::from_slice(&[88; 29]);
    let pending_auth = PendingAuthBinding {
        principal,
        nonce: Hash::new([0x33; 32]),
    };
    let (packet, enroll_token) = new
        .create_enroll_packet(
            account.home,
            account.id,
            1,
            ControllerRole::Administrator,
            None,
            true,
            None,
            None,
            Some(pending_auth),
            parsed_invite.replaces,
            parsed_invite.expires_at,
        )
        .unwrap();
    assert_eq!(packet.label.as_deref(), Some("iPhone 17 Pro"));
    assert_eq!(packet.platform.as_deref(), Some("iOS"));

    let sealed = delivery(&host, &enroll_token);
    let preview = host.candidate(&old, &sealed, now).unwrap();
    assert_eq!(preview["candidate"]["kind"], "device_enroll");
    assert_eq!(preview["candidate"]["code"], packet.comparison_code());
    assert_eq!(preview["candidate"]["device_label"], "iPhone 17 Pro");
    assert_eq!(preview["candidate"]["device_platform"], "iOS");
    assert_eq!(preview["candidate"]["principal"], principal.to_text());
    assert_eq!(preview["candidate"]["replaces"], hex::encode([0xaa; 32]));

    // Admin can override role & capabilities without invalidating the joining device's proof.
    let mut inspected = old.inspect_pairing_at(&enroll_token, now).unwrap();
    let mut member_dev = inspected.device.clone();
    member_dev.role = ControllerRole::Member;
    member_dev.capabilities = vec![Capability::ContentSign, Capability::VaultUnlock];
    inspected
        .apply_admin_choice(member_dev.clone(), Some(Hash::new([0xbb; 32])))
        .unwrap();
    assert_eq!(inspected.device.role, ControllerRole::Member);
    assert_eq!(inspected.replaces, Some(Hash::new([0xbb; 32])));

    // Encrypted device metadata uses a valid 64-hex object ID and reads back cleanly.
    let meta_id = crate::device_meta::device_meta_object_id(&member_dev.device_id);
    assert_eq!(meta_id.len(), 64);
    crate::upload::hex_id(&meta_id).unwrap();
    assert_eq!(
        old.write(
            crate::device_meta::DEVICE_META_KIND,
            meta_id[..32].to_string(),
            None,
            false,
            b"{}",
            None,
        )
        .unwrap_err(),
        Error::IntegrityFailed
    );
    let recorded = old
        .record_device_meta(
            member_dev.device_id,
            packet.label.as_deref(),
            packet.platform.as_deref(),
        )
        .unwrap();
    assert_eq!(recorded.label.as_deref(), Some("iPhone 17 Pro"));
    let map = old.device_meta_map();
    assert_eq!(
        map[&member_dev.device_id].label.as_deref(),
        Some("iPhone 17 Pro")
    );
    assert_eq!(map[&member_dev.device_id].platform.as_deref(), Some("iOS"));

    // Legacy 32-hex device_meta records from 2.3.0-beta.1 migrate cleanly onto
    // the 64-hex ID, removing the invalid row, head and sync job.
    let own_old = old.workspace.meta.device_id;
    let short_id = crate::device_meta::device_meta_object_id(&own_old)[..32].to_string();
    let legacy_meta = crate::device_meta::DeviceMetaRecord {
        format: crate::device_meta::DEVICE_META_FORMAT.into(),
        device_id: hex::encode(*own_old),
        label: Some("MacBook Pro".into()),
        platform: Some("macOS".into()),
        updated_at: now,
    };
    let roots = old.roots().unwrap();
    let legacy_obj = crate::content::EncryptedObject::seal(
        old.environment(),
        (roots.generation, roots.key(roots.generation).unwrap()),
        &account.id.to_string(),
        &hex::encode(*own_old),
        crate::device_meta::DEVICE_META_KIND,
        short_id.clone(),
        None,
        false,
        &crate::codec::canonical(&legacy_meta),
        now,
    );
    let legacy_row = crate::store::ObjectRow {
        key: legacy_obj.key.clone(),
        item: legacy_obj.id.clone(),
        revision: legacy_obj.revision.clone(),
        kind: legacy_obj.kind.clone(),
        frame: crate::codec::canonical(&legacy_obj),
        state: crate::store::LOCAL.into(),
        conflict: false,
        resolved: false,
        created_at: now,
    };
    old.workspace.store.put_object(&legacy_row).unwrap();
    old.workspace
        .store
        .set_head(&short_id, &legacy_row.revision, &legacy_row.kind)
        .unwrap();
    old.workspace
        .store
        .set_job(
            &legacy_row.key,
            &old.prepare_job(&legacy_obj, None, now).unwrap(),
        )
        .unwrap();
    let migrated = old.flush_pending_device_meta().unwrap();
    assert_eq!(migrated, 1);
    assert!(
        old.workspace
            .store
            .object(&legacy_row.key)
            .unwrap()
            .is_none()
    );
    assert!(old.workspace.store.head(&short_id).unwrap().is_none());
    assert!(
        old.workspace
            .store
            .job::<serde_json::Value>(&legacy_row.key)
            .unwrap()
            .is_none()
    );
    let fixed_id = crate::device_meta::device_meta_object_id(&own_old);
    assert!(old.workspace.store.head(&fixed_id).unwrap().is_some());
    assert_eq!(
        old.device_meta_map()[&own_old].label.as_deref(),
        Some("MacBook Pro")
    );
    assert_eq!(
        old.device_meta_map()[&own_old].platform.as_deref(),
        Some("macOS")
    );
    assert!(
        old.workspace
            .store
            .objects_in(crate::store::LOCAL)
            .unwrap()
            .iter()
            .all(|row| crate::upload::hex_id(&row.item).is_ok())
    );

    // A handover approved too late says so.
    let (late, late_token) = new
        .create_enroll_packet(
            account.home,
            account.id,
            1,
            ControllerRole::Administrator,
            None,
            true,
            None,
            None,
            None,
            Some(old.workspace.meta.device_id),
            now - 1,
        )
        .unwrap();
    assert_eq!(
        old.approved_pairing(&late_token, &late.device, true, late.replaces)
            .unwrap_err(),
        Error::Expired
    );

    // A name the person set or cleared wins over what the host calls the device.
    let own_id = new.workspace.meta.device_id;
    assert_eq!(
        new.device_meta_map()[&own_id].label.as_deref(),
        Some("iPhone 17 Pro")
    );
    for name in [Some("Work Phone"), None] {
        new.record_device_meta(own_id, name, None).unwrap();
        new.set_local_device_hint(Some("iPhone 17 Pro"), Some("iOS"))
            .unwrap();
        assert_eq!(new.device_meta_map()[&own_id].label.as_deref(), name);
    }
}

#[tokio::test]
async fn a_join_request_with_every_field_fits_a_qr_code() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let label = "\u{754c}".repeat(26);
    client
        .set_local_device_hint(Some(&label), Some(&"x".repeat(40)))
        .unwrap();
    let account = client.account().unwrap().clone();
    let (packet, token) = client
        .create_enroll_packet(
            account.home,
            account.id,
            u64::MAX,
            ControllerRole::Administrator,
            None,
            true,
            None,
            None,
            Some(dmsg_types::user::PendingAuthBinding {
                principal: Principal::from_slice(&[88; 29]),
                nonce: Hash::new([0x33; 32]),
            }),
            Some(Hash::new([0xaa; 32])),
            now_ms() + account::APPROVAL_MS,
        )
        .unwrap();
    assert!(packet.pq_kem.is_some() && packet.legacy_fallback.is_some());
    assert_eq!(packet.label.as_ref(), Some(&label));
    crate::qr::png_data(&token).unwrap();

    // A self-handover join request carrying X-Wing KEM, P-256 approval key,
    // P-256 wallet cosigner, pending auth, replaces and maximum UTF-8 hints
    // also fits inside a single QR code and verifies end-to-end.
    let device_id = client.workspace.meta.device_id;
    let hw_key = p256::ecdsa::SigningKey::from_slice(&[5; 32]).unwrap();
    let hw_pub: serde_bytes::ByteBuf = hw_key
        .verifying_key()
        .to_sec1_point(true)
        .as_bytes()
        .to_vec()
        .into();
    let hw_msg = dmsg_protocol::approval_key_message(account.home, &account.id, device_id, &hw_pub);
    let hw_sig: p256::ecdsa::Signature =
        p256::ecdsa::signature::Signer::sign(&hw_key, hw_msg.as_slice());
    let approval_key = dmsg_types::user::ApprovalKeyInput {
        public_key: hw_pub,
        proof: dmsg_types::P256Signature::new(hw_sig.normalize_s().to_bytes().into()),
    };

    client.wallet_cosigner_create("e-123456", false).unwrap();
    let member = dmsg_types::wallet::MemberId::Account(account.id);
    let cosigner_input = client.wallet_cosigner_keys().unwrap()[0].input(member.clone());
    let cosign_digest =
        dmsg_protocol::wallet::possession_digest(&member, &cosigner_input.public_key);
    let cosign_sig = client
        .prepare_cosign(&cosigner_input.public_key)
        .unwrap()
        .sign(vec![cosign_digest])
        .await
        .unwrap()
        .remove(0);
    let cosigner = crate::wallet::rotate::Successor {
        input: cosigner_input,
        possession: dmsg_types::wallet::CosignerSig {
            cosigner: 0,
            digest_index: 0,
            signature: cosign_sig.into(),
            authenticator_data: None,
            client_data_json: None,
        },
    };

    // 1) Even with maximum UTF-8 device hints and an unbound `pending_auth`,
    //    `pq_kem + approval_key + replaces` fits inside a single QR code.
    let (ak_packet, ak_token) = client
        .create_enroll_packet(
            account.home,
            account.id,
            u64::MAX,
            ControllerRole::Administrator,
            None,
            true,
            Some(approval_key.clone()),
            None,
            Some(dmsg_types::user::PendingAuthBinding {
                principal: Principal::from_slice(&[88; 29]),
                nonce: Hash::new([0x33; 32]),
            }),
            Some(Hash::new([0xaa; 32])),
            now_ms() + account::APPROVAL_MS,
        )
        .unwrap();
    assert!(ak_packet.pq_kem.is_some() && ak_packet.approval_key.is_some());
    crate::qr::png_data(&ak_token).unwrap();

    // 2) Full self-handover carrying `pq_kem + approval_key + cosigner` ALSO
    //    fits inside a single QR code under all inputs (both unbound with
    //    maximum UTF-8 hints and linked-login with normal hints).
    let (full_packet, full_token) = client
        .create_enroll_packet(
            account.home,
            account.id,
            u64::MAX,
            ControllerRole::Administrator,
            None,
            true,
            Some(approval_key.clone()),
            Some(cosigner.clone()),
            Some(dmsg_types::user::PendingAuthBinding {
                principal: Principal::from_slice(&[88; 29]),
                nonce: Hash::new([0x33; 32]),
            }),
            Some(Hash::new([0xaa; 32])),
            now_ms() + account::APPROVAL_MS,
        )
        .unwrap();
    assert!(
        full_packet.pq_kem.is_some()
            && full_packet.approval_key.is_some()
            && full_packet.cosigner.is_some()
            && full_packet.legacy_fallback.is_none()
    );
    crate::qr::png_data(&full_token).unwrap();
    let (decoded, decoded_pq) = account::EnrollPacket::decode_checked(
        &full_token,
        account.home,
        &account.id,
        Some(now_ms()),
    )
    .unwrap();
    assert_eq!(decoded, full_packet);
    assert!(decoded_pq.is_some());
    assert_eq!(decoded.cosigner.unwrap().to_successor(account.id), cosigner);

    client
        .set_local_device_hint(Some("iPhone 17 Pro"), Some("iOS"))
        .unwrap();
    let (linked_packet, linked_qr_token) = client
        .create_enroll_packet(
            account.home,
            account.id,
            u64::MAX,
            ControllerRole::Administrator,
            None,
            true,
            Some(approval_key),
            Some(cosigner),
            None,
            Some(Hash::new([0xaa; 32])),
            now_ms() + account::APPROVAL_MS,
        )
        .unwrap();
    assert_eq!(linked_packet.label.as_deref(), Some("iPhone 17 Pro"));
    assert_eq!(linked_packet.platform.as_deref(), Some("iOS"));
    crate::qr::png_data(&linked_qr_token).unwrap();
}

#[test]
fn direct_unlock_settles_self_handover_and_writable_waiting_workspace_stores_pq_keys() {
    let old_dir = TempDir::new();
    let new_dir = TempDir::new();
    let old = unlocked(&old_dir.0, false, None);
    let account = old.account().unwrap().clone();
    let old_id = old.workspace.meta.device_id;

    // Create a provisional waiting workspace under `accounts/<account>/`, then
    // switch `new` to a separate login slot to verify `waiting_workspace_mut`
    // writes PQ keys without hitting `SQLITE_READONLY`.
    let mut new = Client::open(old.config.clone(), &new_dir.0, None).unwrap();
    new.select(crate::client::Slot::Account(account.id))
        .unwrap();
    assert!(new.workspace.provisional());
    let waiting_device_id = new.workspace.meta.device_id;
    let login_principal = Principal::from_slice(&[77; 29]);
    new.select(crate::client::Slot::Login(login_principal))
        .unwrap();
    new.keys = Some(new.workspace.unlock_provisional().unwrap());

    let now = now_ms();
    let (packet, token) = new
        .create_enroll_packet(
            account.home,
            account.id,
            2,
            ControllerRole::Administrator,
            None,
            true,
            None,
            None,
            None,
            Some(old_id),
            now + account::APPROVAL_MS,
        )
        .unwrap();
    assert_eq!(packet.device.device_id, waiting_device_id);
    assert!(packet.pq_kem.is_some());

    // Simulate direct unlock (`prepare_join_with_state` -> `settle_joined_handover`)
    // on the account workspace without going through `poll_join_progress`.
    new.select(crate::client::Slot::Account(account.id))
        .unwrap();
    new.keys = Some(new.workspace.unlock_provisional().unwrap());
    let nonce = new.binding_nonce(account.home, &account.id).unwrap();
    let join = account::ActiveJoinRecord {
        home: account.home,
        account: account.id,
        handle: None,
        principal: login_principal,
        nonce: Some(nonce),
        replaces: Some(old_id),
        approval_key: None,
        cosigner: None,
        device_id: waiting_device_id,
        token,
        code: packet.comparison_code(),
        expires_at: now + account::APPROVAL_MS,
    };
    new.save_active_join(&join).unwrap();

    let mut state = crate::testing::account_state(&old);
    state.security.devices.insert(
        waiting_device_id,
        dmsg_types::user::Device {
            input: packet.device.clone(),
            added_at: now,
            added_by: Some(old_id),
            revoked_at: None,
            next_sequence: 0,
        },
    );
    // The same administrator can approve just adding this device. Its
    // added_by field is identical, but there must be no handover to run.
    state.info.successions = Some(Default::default());
    new.settle_joined_handover(&state).unwrap();
    assert!(
        new.workspace
            .private_after::<crate::succession::Task>(new.keys().unwrap(), "succession:", "", 16)
            .unwrap()
            .is_empty()
    );

    new.save_active_join(&join).unwrap();
    state.info.successions = Some([(old_id, waiting_device_id)].into());
    new.settle_joined_handover(&state).unwrap();
    assert!(new.load_active_join().unwrap().is_none());
    assert_eq!(new.pending_binding_nonce(&account.id).unwrap(), None);
    let tasks: Vec<crate::succession::Task> = new
        .workspace
        .private_after(new.keys().unwrap(), "succession:", "", 16)
        .unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].side, crate::succession::Side::Successor);
    assert_eq!(tasks[0].predecessor, old_id);
    assert_eq!(tasks[0].successor, waiting_device_id);
}

#[test]
fn requests_of_one_login_share_a_nonce_until_it_is_accepted() {
    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    let account = client.account().unwrap();
    let nonce = client.binding_nonce(account.home, &account.id).unwrap();
    assert_eq!(
        client.binding_nonce(account.home, &account.id).unwrap(),
        nonce
    );
    client.forget_binding_nonce(&account.id).unwrap();
    assert_eq!(client.pending_binding_nonce(&account.id).unwrap(), None);
    assert_ne!(
        client.binding_nonce(account.home, &account.id).unwrap(),
        nonce
    );
}
