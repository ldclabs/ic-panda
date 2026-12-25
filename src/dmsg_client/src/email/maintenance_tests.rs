//! Key publication after a history reset. The relay outlives the history: it
//! still holds the descriptor of a key no device can read any more.

use super::*;
use crate::testing::{TempDir, relay_to, unlocked};
use serde_json::json;
use std::sync::{Arc, Mutex};

const RESET: u64 = 3;

/// The descriptor the relay holds. A generation never goes back or changes
/// its key, and one bound to an earlier root is not served.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    generation: u64,
    /// Digest of the public key.
    public: Hash,
    bound_root: u64,
    grace_prev_gen: Option<u64>,
}

struct State {
    key: Held,
    /// Version and bytes of the bundle listed in the `PQMail/1` directory,
    /// under the same rules as a key generation.
    bundle: Option<(u64, Vec<u8>)>,
}

type Relay = Arc<Mutex<State>>;

/// A client whose account abandoned the history before root generation
/// [`RESET`], and the relay with the key of generation 4 published before it.
async fn after_reset(dir: &TempDir) -> (Client, Relay) {
    use axum::{Json, Router, body::Bytes, http::Method, http::Uri, routing::any};

    let mut c = unlocked(&dir.0, false, None);
    c.root = Some(crate::root::RootKeys::single(RESET, [7; 32]));
    let mut security = crate::testing::account_state(&c).security;
    security.certified_at = now_ms();
    security.snapshot.content_root_generation = RESET;
    security.pq = Some(dmsg_types::user::PqSnapshot {
        schema: dmsg_types::user::PQ_SNAPSHOT_SCHEMA,
        account_id: security.snapshot.account_id,
        home_user: security.snapshot.home_user,
        security_epoch: security.snapshot.security_epoch,
        content_root_generation: RESET,
        pq_keys_root: dmsg_protocol::pq_keys_root(&security.pq_commitments),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(RESET),
        offline_recovery_digest: None,
        content_root_reset_generation: Some(RESET),
    });
    c.published = Some(security.certified_at);
    c.security = Some(security.clone());
    c.homes = Some(vec![crate::testing::account().home]);

    let state = Arc::new(Mutex::new(State {
        key: Held {
            generation: 4,
            public: sha256(&xwing_public(&[0x41; 32])),
            bound_root: RESET - 1,
            grace_prev_gen: None,
        },
        bundle: None,
    }));
    let relay = state.clone();
    let device = hex::encode(*c.device_id().unwrap());
    let app = Router::new().fallback(any(move |method: Method, uri: Uri, body: Bytes| {
        let refuse = |code: &str| json!({"ok": false, "error": {"code": code, "message": ""}});
        let command = |action: &str| {
            let wrapper: serde_json::Value = decode(&body, MAX_RECORD).unwrap();
            crate::cloud::verify_command::<serde_json::Value>(
                wrapper["cose_sign1"].as_str().unwrap(),
                &security.snapshot.issuer,
                &security.devices,
                action,
            )
            .unwrap()
        };
        let State { key: held, bundle } = &mut *relay.lock().unwrap();
        let reply = if uri.path().ends_with("/pqmail-key-bundle") {
            let next = command("dmsg/email/pqmail-bundle/v1");
            let next = (
                next["version"].as_u64().unwrap(),
                unb64(next["bundle_b64"].as_str().unwrap()).unwrap(),
            );
            match bundle {
                Some(listed) if next.0 < listed.0 || (next.0 == listed.0 && next != *listed) => {
                    refuse("VERSION_CONFLICT")
                }
                _ => {
                    *bundle = Some(next);
                    json!({"ok": true, "data": {}})
                }
            }
        } else if uri.path().ends_with("/pqmail-discover") {
            json!({"ok": true, "data": {
                "policy": "optional",
                "bundle_status": if bundle.is_some() { 200 } else { 404 },
                "bundle_b64": bundle.as_ref().map(|(_, wire)| b64(wire)),
            }})
        } else if !uri.path().ends_with("/email-key") {
            refuse("NOT_FOUND")
        } else if method == Method::GET {
            match held.bound_root == RESET {
                true => json!({"ok": true, "data": {
                    "email_key_gen": held.generation,
                    "bound_root_generation": held.bound_root,
                    "post_quantum_signed": false,
                    "signer_device_id": device,
                }}),
                false => refuse("REKEY_REQUIRED"),
            }
        } else {
            let command = command("dmsg/email/key/v1");
            let next = dmsg_protocol::email::verify_email_key_descriptor(
                &unb64(command["cose_sign"].as_str().unwrap()).unwrap(),
                &security.snapshot,
                &security.devices,
                security.pq.as_ref(),
                Some(&security.pq_commitments),
                decode_optional_pq_sig_pub(command["pq_sig_pub"].as_str())
                    .unwrap()
                    .as_deref(),
            )
            .unwrap()
            .payload;
            let public = sha256(&next.email_xwing_pub);
            if next.email_key_gen < held.generation
                || (next.email_key_gen == held.generation && public != held.public)
            {
                refuse("VERSION_CONFLICT")
            } else {
                *held = Held {
                    generation: next.email_key_gen,
                    public,
                    bound_root: next.bound_root_generation,
                    grace_prev_gen: next.grace_prev_gen,
                };
                json!({"ok": true, "data": {}})
            }
        };
        async move { Json(reply) }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    relay_to(
        &mut c,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (c, state)
}

fn ring_synced(c: &Client) -> Result<()> {
    let (row, _) = c.current(&email_key_object(&c.account()?.id.to_string()))?;
    c.workspace
        .store
        .set_object(&row.key, crate::store::SYNCED, false)
}

/// The key maintenance of one sync pass, with the upload between its halves.
/// Returns whether there was anything to publish.
async fn pass(c: &mut Client) -> bool {
    let h = c.hold();
    let Some(refresh) = prepare(&h).await.unwrap() else {
        return false;
    };
    h.with(|c| ring_synced(c)).await.unwrap();
    // As in a sync, the directory bundles that follow have their own retries.
    let _ = finish(&h, refresh).await;
    true
}

fn active(c: &Client) -> (u64, Hash) {
    let ring = c.email_key_record().unwrap().unwrap();
    let key = ring.keys.iter().find(|k| k.r#gen == ring.current_gen);
    let seed = <[u8; 32]>::try_from(unb64(&key.unwrap().xwing_seed).unwrap()).unwrap();
    (ring.current_gen, sha256(&xwing_public(&seed)))
}

#[tokio::test]
async fn a_reset_account_publishes_a_key_above_the_abandoned_one() {
    let dir = TempDir::new();
    let (mut c, relay) = after_reset(&dir).await;
    assert!(pass(&mut c).await);
    let (generation, public) = active(&c);
    let held = relay.lock().unwrap().key.clone();
    assert_eq!(
        (held.generation, held.bound_root, held.public),
        (generation, RESET, public),
        "ring at generation {generation}, checked as {:?}",
        c.workspace
            .store
            .meta::<(u64, u64, u64)>(EMAIL_KEY_CHECKED_META)
            .unwrap(),
    );
    assert!(!pass(&mut c).await);

    // Later rotations count on from there.
    let (ring, _) = c.ensure_email_key_ring(true).unwrap();
    assert_eq!(ring.current_gen, generation + 1);
}

#[tokio::test]
async fn a_ring_restarted_below_the_abandoned_key_moves_above_it() {
    let dir = TempDir::new();
    let (mut c, relay) = after_reset(&dir).await;
    // An earlier version counted from one again and took the refusal as settled.
    let security = c.security.take();
    let (ring, _) = c.ensure_email_key_ring(false).unwrap();
    assert_eq!(ring.current_gen, 1);
    c.security = security;
    let stamp = email_key_stamp(&c.fresh().unwrap(), 1);
    c.workspace
        .store
        .set_meta(EMAIL_KEY_CHECKED_META, &stamp)
        .unwrap();

    assert!(pass(&mut c).await);
    let (generation, public) = active(&c);
    assert_eq!(
        relay.lock().unwrap().key,
        Held {
            generation,
            public,
            bound_root: RESET,
            // The relay may know generation 1 as a key from before the reset.
            grace_prev_gen: None,
        }
    );
    // Mail may already be sealed to the first key of the new history.
    assert_eq!(c.email_xwing_seeds(1).unwrap().len(), 1);
    assert!(!pass(&mut c).await);
}

#[tokio::test]
async fn a_reset_account_replaces_its_abandoned_directory_bundle() {
    use operations::publish_one_pqmail_bundle as publish;

    const ADDRESS: &str = "alice@dmsg.net";
    let ttl = PQMAIL_DEFAULT_BUNDLE_TTL_SECS;
    let (old_dir, dir) = (TempDir::new(), TempDir::new());
    let mut old = unlocked(&old_dir.0, false, None);
    old.ensure_email_key_ring(false).unwrap();
    old.export_pqmail_key_bundle(ADDRESS, ttl, None, &[])
        .unwrap();
    old.ensure_email_key_ring(true).unwrap();
    let abandoned = old
        .export_pqmail_key_bundle(ADDRESS, ttl, None, &[])
        .unwrap();
    assert_eq!(abandoned.bundle_version, 2);

    let (mut c, relay) = after_reset(&dir).await;
    let wire = |bundle: &ExportedPqmailKeyBundle| {
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            &bundle.bundle_cose_b64,
        )
        .unwrap()
    };
    relay.lock().unwrap().bundle = Some((2, wire(&abandoned)));
    c.ensure_email_key_ring(false).unwrap();
    ring_synced(&c).unwrap();

    let first = {
        let h = c.hold();
        let h = Unlocked::new(&h).await.unwrap();
        let (bundle, published) = publish(&h, "dmsg.net", "alice", ADDRESS).await.unwrap();
        assert!(published);
        bundle
    };
    assert!(first.bundle_version > abandoned.bundle_version);
    assert_eq!(
        relay.lock().unwrap().bundle,
        Some((first.bundle_version, wire(&first)))
    );

    // Nothing links it to the abandoned one: a reader who pinned that has to
    // give the pin up.
    old.accept_directory_bundle(ADDRESS, &wire(&abandoned))
        .unwrap();
    assert_eq!(
        old.accept_directory_bundle(ADDRESS, &wire(&first)),
        Err(Error::IntegrityFailed)
    );
    assert!(old.pqmail_clear_pin(ADDRESS).unwrap());
    old.accept_directory_bundle(ADDRESS, &wire(&first)).unwrap();

    // The next one counts on from there and keeps the pin.
    c.ensure_email_key_ring(true).unwrap();
    ring_synced(&c).unwrap();
    let h = c.hold();
    let h = Unlocked::new(&h).await.unwrap();
    let (second, _) = publish(&h, "dmsg.net", "alice", ADDRESS).await.unwrap();
    assert_eq!(second.bundle_version, first.bundle_version + 1);
    old.accept_directory_bundle(ADDRESS, &wire(&second))
        .unwrap();
}
