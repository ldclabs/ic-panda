use dmsg_mail_guard::{
    Dmg1Image, DmgModel, EmptyOracle, GuardMessage, MailGuard, ModelFormatError, PackedNode,
    floor_to_f32, pack_sparse_kind,
};
use std::time::Instant;

fn sample_monotone_image() -> Dmg1Image {
    let hash_bits = 10;
    let slots = 1usize << hash_bits;
    let mut words = vec![0i8; slots];
    words[7] = 40;
    words[42] = -30;

    // 2 simple monotone trees over feature 2 (`link_ip`) and feature 24 (`word_score`).
    let nodes = vec![
        // Tree 0: feature 2 <= 0.5 -> -0.5, else +2.0
        PackedNode::split(2, 0.5, true, 2),
        PackedNode::leaf(-0.5),
        PackedNode::leaf(2.0),
        // Tree 1: word_score (index 24) <= 0.0 -> -0.3, else +1.8
        PackedNode::split(24, 0.0, true, 2),
        PackedNode::leaf(-0.3),
        PackedNode::leaf(1.8),
    ];

    Dmg1Image {
        feature_profile: 1,
        model_revision: 3,
        hash_bits,
        dense_dim: 24,
        word_scale: 0.05,
        word_bias: 0.0,
        kind_scale: 0.1,
        kind_bias: -0.2,
        platt_a: 1.0,
        platt_b: 0.0,
        base_score: -0.2,
        default_threshold: 0.90,
        words,
        sparse_kind: vec![pack_sparse_kind(7, 50), pack_sparse_kind(42, -25)],
        tree_roots: vec![0, 3],
        nodes,
    }
}

#[test]
fn floor_to_f32_preserves_exact_f32_vs_f64_branch_decisions() {
    let tricky_thresholds = [
        0.0,
        -0.0,
        0.1,
        0.9921253933514473,
        -1.1598771570056583,
        std::f64::consts::PI,
        1e-7,
        -1e-7,
        12345.678901234567,
    ];
    for t in tricky_thresholds {
        let t32 = floor_to_f32(t);
        let center = t as f32;
        for candidate in [
            center.next_down().next_down(),
            center.next_down(),
            center,
            center.next_up(),
            center.next_up().next_up(),
        ] {
            assert_eq!(
                f64::from(candidate) <= t,
                candidate <= t32,
                "mismatch for candidate={candidate} vs threshold={t} (t32={t32})"
            );
        }
    }
}

#[test]
fn dmg1_raw_and_deflate_roundtrip_integrity_and_monotonicity_gate() {
    let img = sample_monotone_image();
    let raw = img.encode_raw().unwrap();
    let deflated = img.encode_deflate().unwrap();
    assert!(deflated.len() < raw.len());

    let m_raw = DmgModel::from_bytes(&raw).unwrap();
    let m_z = DmgModel::from_bytes(&deflated).unwrap();
    assert_eq!(m_raw.revision(), 3);
    assert_eq!(m_z.revision(), 3);

    let mut dense = vec![0.0f32; 24];
    let p_low = m_z.predict(&dense, &[42]);
    dense[2] = 1.0;
    let p_high = m_z.predict(&dense, &[7]);
    assert!(p_high.probability > p_low.probability);
    assert!(p_high.flagged);
    assert!(p_high.phishing_leaning);

    // Monotonicity gate check passes for +1 constraint on feature 2.
    assert!(m_z.check_monotonicity(&[vec![0.0; 24]], &[(2, 1)], &[0.5, 1.0, 5.0]));

    // Flipping a byte triggers SHA-256 checksum rejection.
    let mut tampered = raw.clone();
    tampered[20] ^= 0x01;
    assert_eq!(
        DmgModel::from_bytes(&tampered).unwrap_err(),
        ModelFormatError::ChecksumMismatch
    );

    // Invalid jump offset is rejected by topology validator.
    let mut bad_tree = sample_monotone_image();
    bad_tree.nodes[0].right_rel = 99;
    assert_eq!(
        bad_tree.validate(),
        Err(ModelFormatError::InvalidTreeTopology)
    );
}

#[test]
fn hostile_200kb_html_completes_well_within_latency_budget() {
    let guard = MailGuard::new();
    let hostile_html = format!(
        "{}{}{}{}",
        "<a href=\"https://example.org/p\"><span class=\"x\">".repeat(2500),
        "<!-- unclosed comment ".repeat(400),
        "<style>body{color:red}</style>".repeat(400),
        "Verify your account at https://example.org ".repeat(1000),
    );
    let msg = GuardMessage {
        subject: "[tag] ".repeat(300).leak(),
        from: "\"Test\" <".repeat(100).leak(),
        text: "a@b.com ".repeat(8000).leak(),
        raw_html: Some(&hostile_html),
        ..GuardMessage::default()
    };

    let start = Instant::now();
    let _verdict = guard.evaluate(&msg, &EmptyOracle, None, None);
    let elapsed = start.elapsed();
    // Even in unoptimized dev/test profile, linear O(n) scanning finishes well under 50 ms (< 2 ms in mobile/release).
    assert!(
        elapsed.as_millis() < 80,
        "hostile input took too long: {elapsed:?}"
    );
}
