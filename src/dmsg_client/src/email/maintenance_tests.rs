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

type Relay = Arc<Mutex<Held>>;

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

    let held = Arc::new(Mutex::new(Held {
        generation: 4,
        public: sha256(&xwing_public(&[0x41; 32])),
        bound_root: RESET - 1,
        grace_prev_gen: None,
    }));
    let relay = held.clone();
    let device = hex::encode(*c.device_id().unwrap());
    let app = Router::new().fallback(any(move |method: Method, uri: Uri, body: Bytes| {
        let refuse = |code: &str| json!({"ok": false, "error": {"code": code, "message": ""}});
        let mut held = relay.lock().unwrap();
        let reply = if !uri.path().ends_with("/email-key") {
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
            let wrapper: serde_json::Value = decode(&body, MAX_RECORD).unwrap();
            let command = crate::cloud::verify_command::<serde_json::Value>(
                wrapper["cose_sign1"].as_str().unwrap(),
                &security.snapshot.issuer,
                &security.devices,
                "dmsg/email/key/v1",
            )
            .unwrap();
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
    (c, held)
}

/// The key maintenance of one sync pass, with the upload between its halves.
/// Returns whether there was anything to publish.
async fn pass(c: &mut Client) -> bool {
    let h = c.hold();
    let Some(refresh) = prepare(&h).await.unwrap() else {
        return false;
    };
    h.with(|c| {
        let (row, _) = c.current(&email_key_object(&c.account()?.id.to_string()))?;
        c.workspace
            .store
            .set_object(&row.key, crate::store::SYNCED, false)
    })
    .await
    .unwrap();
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
    let held = relay.lock().unwrap().clone();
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
        *relay.lock().unwrap(),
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
