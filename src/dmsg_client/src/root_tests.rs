use super::*;
use crate::crypto::hpke_public;
use crate::vectors::{bytes, key, load, text, value};
use serde_json::Value as Json;

fn hash(v: &Json) -> Hash {
    Hash::new(key(v))
}

#[test]
fn initial_setup_reuses_only_a_live_matching_reservation() {
    let mut job = RootJob {
        op_id: Hash::new([51; 32]),
        expected_generation: 0,
        context: None,
        candidate: None,
        bytes: None,
        plan: None,
        reset: false,
        pq_upgrade: false,
    };
    assert!(job.reservation_current(None, 1, 100));
    let mut slot = RootReservation {
        op_id: job.op_id,
        expected_generation: 0,
        generation: 2,
        security_epoch: 1,
        expires_at: 200,
    };
    job.context = Some(RootContext {
        account: crate::testing::account().id.to_string(),
        environment: "local".into(),
        generation: slot.generation,
        op_id: hex::encode(*job.op_id),
        security_epoch: 1,
    });
    // A retry retains the prepared job before expiry, but cannot use it
    // at the deadline, after a security change, or after another reservation.
    assert!(job.reservation_current(Some(&slot), 1, 199));
    assert!(!job.reservation_current(Some(&slot), 1, 200));
    assert!(!job.reservation_current(Some(&slot), 2, 100));
    assert!(!job.reservation_current(None, 1, 100));
    slot.op_id = Hash::new([52; 32]);
    assert!(!job.reservation_current(Some(&slot), 1, 100));
    slot.op_id = job.op_id;
    slot.generation += 1;
    assert!(!job.reservation_current(Some(&slot), 1, 100));
}

// A saved job from a release that used the full 24-hour upload lifetime.
fn old_initial_job() -> RootJob {
    let bytes = ByteBuf::from(b"sealed initial root bundle".to_vec());
    RootJob {
        op_id: Hash::new([51; 32]),
        expected_generation: 0,
        context: Some(RootContext {
            account: crate::testing::account().id.to_string(),
            environment: "local".into(),
            generation: 1,
            op_id: "33".repeat(32),
            security_epoch: 0,
        }),
        candidate: Some(ByteArray::new([52; 32])),
        plan: Some(UploadPlan {
            management: None,
            upload_id: "35".repeat(32),
            object_id: "36".repeat(32),
            version_id: "37".repeat(32),
            root_generation: 1,
            epoch: 0,
            control_head: None,
            kind: "root".into(),
            chunks: vec![ChunkRef {
                digest: "38".repeat(32),
                size: 1,
            }],
            manifest_digest: hex::encode(*sha256(&bytes)),
            manifest_size: bytes.len() as u64,
            expires_at: now_ms() + dmsg_types::DAY + 5_000,
        }),
        bytes: Some(bytes),
        reset: false,
        pq_upgrade: false,
    }
}

#[tokio::test]
async fn sync_can_schedule_a_saved_silent_upgrade_but_no_other_root_job() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    crate::testing::login(&mut client, 1).await;
    assert!(!client.pq_upgrade_pending().unwrap());

    let mut job = old_initial_job();
    job.expected_generation = 1;
    let save = |c: &Client, job: &RootJob| {
        c.workspace
            .put_private(c.keys().unwrap(), ROOT_JOB, job)
            .unwrap();
    };
    save(&client, &job);
    assert!(!client.pq_upgrade_pending().unwrap());
    assert_eq!(client.upgrade_pq_root_if_ready().await, Ok(None));

    job.pq_upgrade = true;
    save(&client, &job);
    assert!(client.pq_upgrade_pending().unwrap());
    client.lock();
    assert!(!client.pq_upgrade_pending().unwrap());
}

#[tokio::test]
async fn initial_setup_uses_certified_empty_state_and_recognizes_its_own_commit() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    crate::testing::warm(&mut client);
    client.published = None;
    client.root = None;
    client.workspace.delete_private(ROOT).unwrap();
    // No relay is running. An empty fresh commitment needs no publication.
    client.load_root().await.unwrap();
    assert!(client.root.is_none());
    assert!(client.status().unwrap().setup_pending);

    let mut job = old_initial_job();
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = Some(Hash::new([0x36; 32]));
    let save = |c: &Client, job: &RootJob| {
        c.workspace
            .put_private(c.keys().unwrap(), ROOT_JOB, job)
            .unwrap()
    };
    assert!(!client.status().unwrap().setup_pending);
    save(&client, &job);
    assert!(client.status().unwrap().setup_pending);
    job.expected_generation = 1;
    save(&client, &job);
    assert!(!client.status().unwrap().setup_pending);
    job.expected_generation = 0;
    job.plan.as_mut().unwrap().object_id = "44".repeat(32);
    save(&client, &job);
    assert!(!client.status().unwrap().setup_pending);
}

#[test]
fn legacy_retry_rebuilds_only_the_uncommitted_v3_bytes() {
    let vector = load("root-v2.json");
    let mut bundle = parse_bundle(&bytes(&vector["generations"][0]["bundle_hex"])).unwrap();
    bundle.body.format = ROOT_FORMAT.into();
    bundle.signature = ByteArray::new(sign(
        &key(&vector["signer"]["seed_hex"]),
        digest("dmsg/root-bundle/2", &bundle.body).as_slice(),
    ));
    let mut job = old_initial_job();
    job.bytes = Some(ByteBuf::from(canonical(&bundle)));
    let before = serde_json::to_value(&job).unwrap();
    for enabled in [true, false] {
        assert!(!job.legacy_format(Some(enabled)).unwrap());
        assert_eq!(serde_json::to_value(&job).unwrap(), before);
    }
    assert!(job.legacy_format(None).unwrap());
    assert!(job.bytes.is_none() && job.plan.is_none());
    let after = serde_json::to_value(&job).unwrap();
    for field in ["op_id", "expected_generation", "context", "candidate"] {
        assert_eq!(after[field], before[field]);
    }
    assert!(!job.legacy_format(None).unwrap());
    job.bytes = Some(ByteBuf::from(bytes(
        &vector["generations"][0]["bundle_hex"],
    )));
    assert!(
        !job.legacy_format(None).unwrap(),
        "v2 drafts keep their exact bytes"
    );
}

struct RootUploadRelay {
    client: std::sync::Mutex<Client>,
    reads: std::sync::Mutex<std::collections::VecDeque<Result<Option<Json>>>>,
    cancel: Result<Json>,
    cancellations: std::sync::atomic::AtomicUsize,
}

impl Hold for RootUploadRelay {
    async fn with<T: Send>(&self, step: impl FnOnce(&mut Client) -> Result<T> + Send) -> Result<T> {
        step(&mut self.client.lock().unwrap())
    }

    async fn find(&self, path: &str) -> Result<Option<Json>> {
        assert!(path.ends_with(&format!("/uploads/{}", "35".repeat(32))));
        self.reads
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected read")
    }

    async fn post<P: Serialize + Sync>(
        &self,
        path: &str,
        action: &str,
        payload: &P,
        _: &Hash,
    ) -> Result<Json> {
        assert!(path.ends_with("/uploads/cancel"));
        assert_eq!(action, "dmsg/upload/cancel/v1");
        assert_eq!(
            serde_json::to_value(payload).unwrap()["upload_id"],
            "35".repeat(32)
        );
        self.cancellations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.cancel.clone()
    }
}

fn root_relay(
    dir: &std::path::Path,
    job: &RootJob,
    reads: Vec<Result<Option<Json>>>,
    cancel: Result<Json>,
) -> RootUploadRelay {
    let mut client = crate::testing::unlocked(dir, false, None);
    client.root = None;
    client
        .workspace
        .put_private(client.keys().unwrap(), ROOT_JOB, job)
        .unwrap();
    RootUploadRelay {
        client: std::sync::Mutex::new(client),
        reads: std::sync::Mutex::new(reads.into()),
        cancel,
        cancellations: 0.into(),
    }
}

fn upload_status(job: &RootJob, status: &str) -> Result<Option<Json>> {
    Ok(Some(serde_json::json!({"status":status, "plan":job.plan})))
}

#[tokio::test]
async fn initial_root_retry_renews_only_the_uncommitted_upload_and_persists_it() {
    for staged in [false, true] {
        let dir = crate::testing::TempDir::new();
        let mut job = old_initial_job();
        let before = serde_json::to_value(&job).unwrap();
        let reads = if staged {
            vec![
                upload_status(&job, "staging"),
                upload_status(&job, "aborted"),
            ]
        } else {
            vec![Ok(None), Ok(None)]
        };
        let relay = root_relay(
            &dir.0,
            &job,
            reads,
            Ok(serde_json::json!({"status":"aborted"})),
        );
        let started = now_ms();
        job.renew_upload(&relay).await.unwrap();
        let plan = job.plan.as_ref().unwrap();
        assert_ne!(plan.upload_id, before["plan"]["upload_id"]);
        assert!(plan.expires_at >= crate::upload::expires_at(started));
        assert!(plan.expires_at <= crate::upload::expires_at(now_ms()));
        let mut after = serde_json::to_value(&job).unwrap();
        after["plan"]["upload_id"] = before["plan"]["upload_id"].clone();
        after["plan"]["expires_at"] = before["plan"]["expires_at"].clone();
        // Neither a second root key nor a second IC reservation is generated.
        assert_eq!(after, before);
        let client = relay.client.lock().unwrap();
        let saved: RootJob = client
            .workspace
            .private(client.keys().unwrap(), ROOT_JOB)
            .unwrap()
            .unwrap();
        assert_eq!(canonical(&saved), canonical(&job));
        assert!(client.root.is_none());
        assert_eq!(
            relay
                .cancellations
                .load(std::sync::atomic::Ordering::SeqCst),
            usize::from(staged)
        );
    }
}

#[tokio::test]
async fn initial_root_retry_keeps_a_committed_upload_even_if_its_plan_is_old() {
    for race in [false, true] {
        let dir = crate::testing::TempDir::new();
        let mut job = old_initial_job();
        job.plan.as_mut().unwrap().expires_at = 1;
        let before = canonical(&job);
        let reads = vec![
            upload_status(&job, if race { "staging" } else { "committed" }),
            upload_status(&job, "committed"),
        ];
        let relay = root_relay(&dir.0, &job, reads, Err(Error::VersionConflict));
        job.renew_upload(&relay).await.unwrap();
        assert_eq!(canonical(&job), before);
        assert_eq!(
            relay
                .cancellations
                .load(std::sync::atomic::Ordering::SeqCst),
            usize::from(race)
        );
    }
}

#[tokio::test]
async fn initial_root_retry_preserves_the_job_when_reconciliation_is_unsettled() {
    for case in 0..4 {
        let dir = crate::testing::TempDir::new();
        let mut job = old_initial_job();
        let before = canonical(&job);
        let (reads, cancel, error) = match case {
            0 => (
                vec![Err(Error::Unavailable("offline".into()))],
                Ok(Json::Null),
                Error::Unavailable("offline".into()),
            ),
            1 => (
                vec![upload_status(&job, "staging")],
                Err(Error::ExecutionUnknown),
                Error::ExecutionUnknown,
            ),
            2 => (
                vec![Ok(None), Err(Error::Unavailable("offline".into()))],
                Ok(Json::Null),
                Error::Unavailable("offline".into()),
            ),
            _ => (
                vec![
                    upload_status(&job, "staging"),
                    upload_status(&job, "staging"),
                ],
                Ok(Json::Null),
                Error::ExecutionUnknown,
            ),
        };
        let relay = root_relay(&dir.0, &job, reads, cancel);
        assert_eq!(job.renew_upload(&relay).await, Err(error));
        assert_eq!(canonical(&job), before);
        let client = relay.client.lock().unwrap();
        let saved: RootJob = client
            .workspace
            .private(client.keys().unwrap(), ROOT_JOB)
            .unwrap()
            .unwrap();
        assert_eq!(canonical(&saved), before);
    }
}

#[test]
fn opens_exported_bundles() {
    let v = load("root-v2.json");
    let account = text(&v["account"]);
    let devices = v["devices"].as_array().unwrap();
    let generations = v["generations"].as_array().unwrap();
    let mut chain: Vec<Vec<u8>> = vec![];
    for case in generations {
        let bundle_bytes = bytes(&case["bundle_hex"]);
        let bundle = parse_bundle(&bundle_bytes).unwrap();
        assert_eq!(canonical(&bundle.body), canonical(&value(&case["body"])));
        assert_eq!(
            hex::encode(*sha256(&bundle_bytes)),
            text(&case["bundle_sha256"])
        );
        let digests = bundle_digests(&bundle).unwrap();
        assert_eq!(digests.recipients, hash(&case["recipients_digest"]));
        assert_eq!(digests.body, hash(&case["body_digest"]));
        assert_eq!(digests.bundle, hash(&case["bundle_digest"]));
        // A pending v2 job from before upgrade still commits its original suite.
        let reference = root_reference(&bundle).unwrap();
        assert_eq!(reference.suite, "dmsg-root-v2");
        assert_eq!(reference.recovery_enabled, None);
        assert_eq!(reference.bundle_digest, digests.bundle);
        assert_eq!(
            commitment(&key(&case["root_hex"])),
            text(&case["commitment"])
        );
        chain.insert(0, bundle_bytes);
        let generation = case["generation"].as_u64().unwrap();
        for device in devices {
            let (root, history) = open_root(
                &chain,
                &digests.bundle,
                (account, "local", generation),
                &hash(&device["device_id"]),
                &key(&device["hpke_seed_hex"]),
            )
            .unwrap();
            assert_eq!(*root, key(&case["root_hex"]));
            for earlier in &generations[..generations.iter().position(|g| g == case).unwrap()] {
                let g = earlier["generation"].as_u64().unwrap();
                assert_eq!(*history[&g], key(&earlier["root_hex"]));
            }
        }
    }
    // A bundle opens only for its recipients, generation and committed digest.
    let latest = generations.last().unwrap();
    let digest = hash(&latest["bundle_digest"]);
    let device = &devices[0];
    let open = |chain: &[Vec<u8>], digest: &Hash, generation: u64, id: Hash| {
        open_root(
            chain,
            digest,
            (account, "local", generation),
            &id,
            &key(&device["hpke_seed_hex"]),
        )
        .err()
    };
    assert_eq!(
        open(&chain, &digest, 2, Hash::new([1; 32])),
        Some(Error::DeviceNotApproved)
    );
    let id = hash(&device["device_id"]);
    assert_eq!(open(&chain, &digest, 1, id), Some(Error::IntegrityFailed));
    assert_eq!(
        open(&chain, &Hash::new([2; 32]), 2, id),
        Some(Error::IntegrityFailed)
    );
    assert_eq!(
        open(&chain[..1], &digest, 2, id),
        Some(Error::RecoveryIncomplete)
    );
    let mut tampered = chain.clone();
    let last = tampered[1].len() - 1;
    tampered[1][last] ^= 1;
    assert_eq!(
        open(&tampered, &digest, 2, id),
        Some(Error::IntegrityFailed)
    );
}

#[test]
fn wraps_bundles_that_open_with_their_chain() {
    let v = load("root-v2.json");
    let account = text(&v["account"]);
    let recovery: RecoveryKey = serde_json::from_value(v["recovery_key"].clone()).unwrap();
    let signer = (
        hash(&v["signer"]["device_id"]),
        key(&v["signer"]["seed_hex"]),
    );
    let seeds: Vec<(Hash, Key)> = v["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (hash(&d["device_id"]), key(&d["hpke_seed_hex"])))
        .collect();
    let recipients: Vec<Recipient> = seeds
        .iter()
        .map(|(device, seed)| Recipient {
            device: *device,
            hpke_pub: Hash::new(hpke_public(seed)),
        })
        .collect();
    let context = |generation| RootContext {
        account: account.into(),
        environment: "local".into(),
        generation,
        op_id: "51".repeat(32),
        security_epoch: 3,
    };
    let first_root = [41u8; 32];
    let first = wrap_root_format(
        LEGACY_FORMAT,
        &context(1),
        &first_root,
        &recipients,
        Some(&recovery),
        (&signer.0, &signer.1),
        None,
    )
    .unwrap();
    let first_digest = bundle_digests(&parse_bundle(&first).unwrap()).unwrap();
    let sha = hex::encode(*sha256(&first));
    let upload = "61".repeat(32);
    let second_root = [42u8; 32];
    for format in [LEGACY_FORMAT, ROOT_FORMAT] {
        let second = wrap_root_format(
            format,
            &context(2),
            &second_root,
            &recipients,
            Some(&recovery),
            (&signer.0, &signer.1),
            Some(PreviousLink {
                digest: &sha,
                upload_id: &upload,
                generation: 1,
                root: &first_root,
            }),
        )
        .unwrap();
        let bundle = parse_bundle(&second).unwrap();
        assert!(
            bundle
                .body
                .envelopes
                .windows(2)
                .all(|w| w[0].device < w[1].device)
        );
        let reference = root_reference(&bundle).unwrap();
        assert_eq!(
            reference.suite,
            if format == LEGACY_FORMAT {
                "dmsg-root-v2"
            } else {
                ROOT_SUITE
            }
        );
        assert_eq!(
            reference.recovery_enabled,
            (format == ROOT_FORMAT).then_some(true)
        );
        let digests = bundle_digests(&bundle).unwrap();
        for (device, seed) in &seeds {
            let (root, history) = open_root(
                &[second.clone(), first.clone()],
                &digests.bundle,
                (account, "local", 2),
                device,
                seed,
            )
            .unwrap();
            assert_eq!(*root, second_root);
            assert_eq!(*history[&1], first_root);
            let (root, _) = open_root(
                std::slice::from_ref(&first),
                &first_digest.bundle,
                (account, "local", 1),
                device,
                seed,
            )
            .unwrap();
            assert_eq!(*root, first_root);
        }
    }
    // The signer must be a recipient.
    assert!(
        wrap_root(
            &context(1),
            &first_root,
            &recipients,
            Some(&recovery),
            (&Hash::new([3; 32]), &signer.1),
            None
        )
        .is_err()
    );
}

/// A vetKD derivation the PocketIC control-plane test produced for account
/// `c2a41dj7n47abbo00000`, generation 1, to the transport seed `[91; 32]`.
const RECOVERY_ACCOUNT: &str = "c2a41dj7n47abbo00000";
const RECOVERY_PUBLIC: &str = "a17778d816ab4617e53bcdfa47e806945ee427e61c00c64523f1e529d8214b0337f2ac37c53d6bda54df34047b2ffe8e12e75302bc3e704484ebccf3540afec3f42ef3772c8f1c6e6cf82df566d59f4f2232ea4ad35c4a6762417c51b6969ab9";
const RECOVERY_ENCRYPTED: &str = "adac5deb3bd35cf015cab21c69f56a475ebbba453ef2b0b3d824274dc6f27567f6df4f8491c400c8ebc560494db808178d0c99a522acac1afb312264b38f040952f7af852e2f538c33b506a4412fd0fc2fe8cdb4ad0fd548d0e38549193a3cb518a7b7fa83a3fa8979763f94aebf658b34fe4533ede0b09be50b1c7637ba6e867c9bb3591b57275915e86520af21a5e9af5405036e7924ee991eb6721dbe931b8ede3b278f27bfba1c100efe32e234262c97cf1570aa19631c04ffcdeb9e2f94";

#[test]
fn a_derived_key_opens_the_recovery_envelope_and_its_chain() {
    let public = hex::decode(RECOVERY_PUBLIC).unwrap();
    let recovery = RecoveryKey {
        home_cose: "aaaaa-aa".into(),
        key_name: "dfx_test_key".into(),
        public_key: b64(&public),
    };
    let signer = (Hash::new([1; 32]), [2u8; 32]);
    let recipients = [Recipient {
        device: signer.0,
        hpke_pub: Hash::new(hpke_public(&[3; 32])),
    }];
    let context = |generation| RootContext {
        account: RECOVERY_ACCOUNT.into(),
        environment: "local".into(),
        generation,
        op_id: "51".repeat(32),
        security_epoch: 1,
    };
    let earlier = wrap_root(
        &context(1),
        &[40; 32],
        &recipients,
        Some(&recovery),
        (&signer.0, &signer.1),
        None,
    )
    .unwrap();
    let digest = bundle_digests(&parse_bundle(&earlier).unwrap()).unwrap();
    let transport = ic_vetkeys::TransportSecretKey::from_seed(vec![91; 32]).unwrap();
    let vetkey =
        ic_vetkeys::EncryptedVetKey::deserialize(&hex::decode(RECOVERY_ENCRYPTED).unwrap())
            .unwrap()
            .decrypt_and_verify(
                &transport,
                &DerivedPublicKey::deserialize(&public).unwrap(),
                &recovery_identity(&RECOVERY_ACCOUNT.parse().unwrap(), 1),
            )
            .unwrap();
    let (root, history) = open_recovered(
        std::slice::from_ref(&earlier),
        &digest.bundle,
        (RECOVERY_ACCOUNT, "local", 1),
        &vetkey,
    )
    .unwrap();
    assert_eq!(*root, [40; 32]);
    assert!(history.is_empty());
    // The key of another generation's identity does not verify.
    assert!(
        ic_vetkeys::EncryptedVetKey::deserialize(&hex::decode(RECOVERY_ENCRYPTED).unwrap())
            .unwrap()
            .decrypt_and_verify(
                &transport,
                &DerivedPublicKey::deserialize(&public).unwrap(),
                &recovery_identity(&RECOVERY_ACCOUNT.parse().unwrap(), 2),
            )
            .is_err()
    );
    // Nor does the envelope open for another committed digest.
    assert_eq!(
        open_recovered(
            std::slice::from_ref(&earlier),
            &Hash::new([9; 32]),
            (RECOVERY_ACCOUNT, "local", 1),
            &vetkey,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
}

#[test]
fn a_root_without_recovery_opens_only_for_its_device() {
    let v = load("root-v2.json");
    let signer = (
        hash(&v["signer"]["device_id"]),
        key(&v["signer"]["seed_hex"]),
    );
    let seed = key(&v["devices"][0]["hpke_seed_hex"]);
    let device = hash(&v["devices"][0]["device_id"]);
    let mut recipients = vec![Recipient {
        device,
        hpke_pub: Hash::new(hpke_public(&seed)),
    }];
    if signer.0 != device {
        recipients.push(Recipient {
            device: signer.0,
            hpke_pub: Hash::new(hpke_public(&[99; 32])),
        });
    }
    let context = RootContext {
        account: text(&v["account"]).into(),
        environment: "local".into(),
        generation: 1,
        op_id: "75".repeat(32),
        security_epoch: 0,
    };
    let bytes = wrap_root(
        &context,
        &[76; 32],
        &recipients,
        None,
        (&signer.0, &signer.1),
        None,
    )
    .unwrap();
    let bundle = parse_bundle(&bytes).unwrap();
    assert!(bundle.body.recovery.is_none());
    assert!(bundle.body.recovery_key.is_none());
    assert!(
        !bytes
            .windows(b"recovery".len())
            .any(|part| part == b"recovery")
    );
    let digest = bundle_digests(&bundle).unwrap();
    let (key, _) = open_root(
        std::slice::from_ref(&bytes),
        &digest.bundle,
        (&context.account, "local", 1),
        &device,
        &seed,
    )
    .unwrap();
    assert_eq!(*key, [76; 32]);
    assert!(
        open_root(
            &[bytes],
            &digest.bundle,
            (&context.account, "local", 1),
            &device,
            &[77; 32]
        )
        .is_err()
    );
    // The generation and recovery recipient are part of the chain commitment.
    let ids = recipients.iter().map(|r| r.device).collect::<Vec<_>>();
    assert_ne!(digest.recipients, root_recipients_digest_v2(&ids, 1, true));
    let mut malformed = bundle.body;
    malformed.format = "dmsg-root-bundle/2".into();
    assert_eq!(check_body(&malformed), Err(Error::IntegrityFailed));
}

#[test]
fn wraps_v4_bundle_mixed_recipients_and_recovers_v4_to_v3_to_v2_chain_with_paper_card() {
    let v = load("root-v2.json");
    let account = text(&v["account"]);
    let recovery: RecoveryKey = serde_json::from_value(v["recovery_key"].clone()).unwrap();
    let signer = (
        hash(&v["signer"]["device_id"]),
        key(&v["signer"]["seed_hex"]),
    );
    let dev_a = hash(&v["devices"][0]["device_id"]);
    let dev_a_hpke = key(&v["devices"][0]["hpke_seed_hex"]);
    let dev_b = hash(&v["devices"][1]["device_id"]);
    let dev_b_hpke = key(&v["devices"][1]["hpke_seed_hex"]);
    let dev_a_pq_seed: Key = [0x61; 32];
    let dev_b_pq_seed: Key = [0x62; 32];
    let dev_a_pq_pub = xwing_public(&dev_a_pq_seed);
    let dev_b_pq_pub = xwing_public(&dev_b_pq_seed);

    let kit = PqRecoveryKit::from_parts([0x44; PQ_RECOVERY_KIT_ID_LEN], [0x88; 32]);
    let card_text = kit.to_card_text();
    let offline_target = OfflineRecoveryTarget {
        kit_id: kit.kit_id,
        suite: XWING_SUITE.into(),
        public_key: kit.public_key().to_vec(),
    };

    let ctx = |generation| RootContext {
        account: account.into(),
        environment: "local".into(),
        generation,
        op_id: format!("{:02x}", generation).repeat(32),
        security_epoch: generation,
    };

    // Gen 1: legacy v2 bundle.
    let vrk1 = [0x11u8; 32];
    let classic_recipients = vec![
        Recipient {
            device: dev_a,
            hpke_pub: Hash::new(hpke_public(&dev_a_hpke)),
        },
        Recipient {
            device: dev_b,
            hpke_pub: Hash::new(hpke_public(&dev_b_hpke)),
        },
    ];
    let b1 = wrap_root_format(
        LEGACY_FORMAT,
        &ctx(1),
        &vrk1,
        &classic_recipients,
        Some(&recovery),
        (&signer.0, &signer.1),
        None,
    )
    .unwrap();
    let b1_sha = hex::encode(*sha256(&b1));

    // Gen 2: classical v3 bundle without recovery, linked to Gen 1.
    let vrk2 = [0x22u8; 32];
    let b2 = wrap_root(
        &ctx(2),
        &vrk2,
        &classic_recipients,
        None,
        (&signer.0, &signer.1),
        Some(PreviousLink {
            digest: &b1_sha,
            upload_id: &"01".repeat(32),
            generation: 1,
            root: &vrk1,
        }),
    )
    .unwrap();
    let b2_sha = hex::encode(*sha256(&b2));

    // Gen 3: hybrid v4 bundle (dev_a = X-Wing, dev_b = Classic X25519) + OfflinePqKit.
    let vrk3 = [0x33u8; 32];
    let b3 = wrap_root_v4(
        &ctx(3),
        &vrk3,
        &[
            RecipientV4 {
                device: dev_a,
                key: RecipientKeyV4::XWing(dev_a_pq_pub.to_vec()),
            },
            RecipientV4 {
                device: dev_b,
                key: RecipientKeyV4::Classic(Hash::new(hpke_public(&dev_b_hpke))),
            },
        ],
        None,
        Some(&offline_target),
        (&signer.0, &signer.1),
        Some(PreviousLink {
            digest: &b2_sha,
            upload_id: &"02".repeat(32),
            generation: 2,
            root: &vrk2,
        }),
    )
    .unwrap();
    let b3_sha = hex::encode(*sha256(&b3));
    let b3_parsed = parse_any_bundle(&b3).unwrap();
    let b3_ref = root_reference_any(&b3_parsed).unwrap();
    assert_eq!(b3_ref.suite, ROOT_SUITE_V4);
    assert_eq!(b3_ref.recovery_enabled, Some(false));

    // Classic device B opens hybrid v4 Gen 3 and walks into v3 Gen 2 -> v2 Gen 1.
    let chain3 = vec![b3.clone(), b2.clone(), b1.clone()];
    let (opened_b, hist_b) = open_root_with_pq(
        &chain3,
        &b3_ref.bundle_digest,
        (account, "local", 3),
        &dev_b,
        &dev_b_hpke,
        None,
    )
    .unwrap();
    assert_eq!(*opened_b, vrk3);
    assert_eq!(*hist_b[&2], vrk2);
    assert_eq!(*hist_b[&1], vrk1);

    // X-Wing device A cannot open Gen 3 without its pq_seed, and succeeds with it.
    assert_eq!(
        open_root_with_pq(
            &chain3,
            &b3_ref.bundle_digest,
            (account, "local", 3),
            &dev_a,
            &dev_a_hpke,
            None,
        )
        .err(),
        Some(Error::DeviceNotApproved)
    );
    let (opened_a, hist_a) = open_root_with_pq(
        &chain3,
        &b3_ref.bundle_digest,
        (account, "local", 3),
        &dev_a,
        &dev_a_hpke,
        Some(&dev_a_pq_seed),
    )
    .unwrap();
    assert_eq!(*opened_a, vrk3);
    assert_eq!(*hist_a[&2], vrk2);
    assert_eq!(*hist_a[&1], vrk1);

    // Gen 4: strict all-X-Wing v4 bundle + OfflinePqKit, linked to Gen 3.
    let vrk4 = [0x44u8; 32];
    let b4 = wrap_root_v4(
        &ctx(4),
        &vrk4,
        &[
            RecipientV4 {
                device: dev_a,
                key: RecipientKeyV4::XWing(dev_a_pq_pub.to_vec()),
            },
            RecipientV4 {
                device: dev_b,
                key: RecipientKeyV4::XWing(dev_b_pq_pub.to_vec()),
            },
        ],
        None,
        Some(&offline_target),
        (&signer.0, &signer.1),
        Some(PreviousLink {
            digest: &b3_sha,
            upload_id: &"03".repeat(32),
            generation: 3,
            root: &vrk3,
        }),
    )
    .unwrap();
    let b4_ref = root_reference_any(&parse_any_bundle(&b4).unwrap()).unwrap();
    let chain4 = vec![b4.clone(), b3, b2, b1];

    // A device that opened Gen 2 needs only the bundles after it, and its
    // own history carries on from there.
    let held = |sha256: &str, root: Key, history: History| RootKeys {
        generation: 2,
        committed: Some(Commitment {
            digest: Hash::new([0; 32]),
            sha256: sha256.into(),
            upload_id: "02".repeat(32),
        }),
        root: Zeroizing::new(root),
        history,
    };
    let earlier: History = [(1, Zeroizing::new(vrk1))].into();
    let from = |bundles: &[Vec<u8>], held: Option<&RootKeys>| {
        open_root_from(
            bundles,
            &b4_ref.bundle_digest,
            (account, "local", 4),
            &dev_a,
            &dev_a_hpke,
            Some(&dev_a_pq_seed),
            held,
        )
    };
    let opened = held(&b2_sha, vrk2, earlier.clone());
    let (root, history) = from(&chain4[..2], Some(&opened)).unwrap();
    assert_eq!(*root, vrk4);
    assert_eq!(
        history.iter().map(|(g, k)| (*g, **k)).collect::<Vec<_>>(),
        [(1, vrk1), (2, vrk2), (3, vrk3)]
    );
    // Without that root, or from another bundle, the chain is incomplete.
    assert_eq!(
        from(&chain4[..2], None).err(),
        Some(Error::RecoveryIncomplete)
    );
    let other = held(&b1_sha, vrk2, earlier.clone());
    assert_eq!(
        from(&chain4[..2], Some(&other)).err(),
        Some(Error::RecoveryIncomplete)
    );
    // The chain must continue with the very key this device holds.
    let wrong = held(&b2_sha, [9; 32], earlier);
    assert_eq!(
        from(&chain4[..2], Some(&wrong)).err(),
        Some(Error::IntegrityFailed)
    );

    // Blank device recovers Gen 4 -> 3 -> 2 -> 1 solely from the paper card.
    let parsed_kit = PqRecoveryKit::parse_card_text(&card_text).unwrap();
    let (rec_root, rec_hist) = open_offline_recovered(
        &chain4,
        &b4_ref.bundle_digest,
        (account, "local", 4),
        &parsed_kit,
    )
    .unwrap();
    assert_eq!(*rec_root, vrk4);
    assert_eq!(*rec_hist[&3], vrk3);
    assert_eq!(*rec_hist[&2], vrk2);
    assert_eq!(*rec_hist[&1], vrk1);

    // Wrong paper card and wrong PQ seed are rejected cleanly.
    let wrong_kit = PqRecoveryKit::from_parts(kit.kit_id, [0x99; 32]);
    assert_eq!(
        open_offline_recovered(
            &chain4,
            &b4_ref.bundle_digest,
            (account, "local", 4),
            &wrong_kit,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
    assert_eq!(
        open_root_with_pq(
            &chain4,
            &b4_ref.bundle_digest,
            (account, "local", 4),
            &dev_a,
            &dev_a_hpke,
            Some(&dev_b_pq_seed),
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
    // Tampering envelope key_digest inside a re-signed bundle changes recipients_digest -> rejected.
    let mut tampered = parse_bundle_v4(&b4).unwrap();
    tampered.body.envelopes[0].key_digest = Hash::new([0xff; 32]);
    tampered.signature = ByteArray::new(sign(
        &signer.1,
        digest("dmsg/root-bundle/4", &tampered.body).as_slice(),
    ));
    let tampered_bytes = canonical(&tampered);
    let tampered_chain = vec![
        tampered_bytes,
        chain4[1].clone(),
        chain4[2].clone(),
        chain4[3].clone(),
    ];
    assert_eq!(
        open_root_with_pq(
            &tampered_chain,
            &b4_ref.bundle_digest,
            (account, "local", 4),
            &dev_a,
            &dev_a_hpke,
            Some(&dev_a_pq_seed),
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
}

#[tokio::test]
async fn offline_mainnet_recovery_key_matches_cose_pins_and_is_valid_g2() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    client.config.environment = Environment::Production;
    let cose = candid::Principal::from_text("wcwxh-xqaaa-aaaaj-qsjwq-cai").unwrap();
    let derived = client
        .recovery_key(&AccountId([1; 12]), 1, cose)
        .await
        .unwrap();
    assert!(matches!(
        client.recovery_key(&AccountId([0; 12]), 1, cose).await,
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(derived.home_cose, cose.to_text());
    assert_eq!(derived.key_name, "key_1");
    let raw = unb64(&derived.public_key).unwrap();
    assert_eq!(raw.len(), 96);
    assert!(DerivedPublicKey::deserialize(&raw).is_ok());
    let expected = dmsg_protocol::cose_pins::content_root_public_key(
        dmsg_protocol::cose_pins::KeySource::Mainnet,
        cose,
        &Environment::Production,
        "key_1",
    )
    .unwrap();
    assert_eq!(raw, expected);
    // Rejects invalid/unauthenticated certificate bytes on verify_certified_recovery_key.
    let bad = dmsg_types::cose::CertifiedKeyDescriptor {
        key: dmsg_types::cose::KeyDescriptor {
            account_id: AccountId([1; 12]),
            home_cose: cose,
            master_key_name: "key_1".into(),
            environment: Environment::Local,
            derivation_version: 2,
            key_generation: 1,
            public_key: raw.clone().into(),
            public_key_fingerprint: sha256(&raw),
        },
        certificate: vec![0xff, 0x00].into(),
    };
    assert_eq!(
        verify_certified_recovery_key(
            &bad,
            &AccountId([1; 12]),
            1,
            cose,
            &Environment::Local,
            &[0u8; 133],
            1_700_000_000_000,
        ),
        Err(Error::IntegrityFailed)
    );
}
