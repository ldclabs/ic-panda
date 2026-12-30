//! Train the two-head `DMG3` table of spam wording, sliding-window burst pooling, and document-level
//! dense structural calibration in `dmsg_mail_guard` strictly from public mail corpora.
//!
//! ```text
//! cargo run -p dmsg_client --features testing --example mail_guard_train -- \
//!     --ham lists/dev.mbox --ham corpus/newsletters --weight 5 --spam archive/2026-01 \
//!     --ignore bruce,untroubled --out src/dmsg_mail_guard/src/spam_words.bin
//! ```
//!
//! Each path is one source: a `.eml` file, a mailbox file or a folder. `--weight` applies to the source before
//! it. `--ignore` names words that only tell whose archive it is, stripping them from both unigrams and bigrams.
//! Never train on private mail: the table is committed to the public repository.
//!
//! Two heads are fit in three deterministic stages per head:
//! - Stage A: L2-regularized AdaGrad over collision-filtered unigrams (with asymmetric negative clamping
//!   on ubiquitous cross-campaign stopwords) and 24 length-invariant document-level dense features;
//! - Stage B: Stagewise L1+L2 residual co-occurrence bigrams and monotone 24-word sliding-window burst excess;
//! - Stage C: 256-entry `(1 + w^2)`-weighted `asinh` Lloyd-Max quantization followed by exact post-quantization
//!   re-calibration of `(const, win_weight, dense_weights)` so runtime quantized inference has zero drift.

use dmsg_client::email::{
    guard_eval::{each_message, receiving_hop_reputation},
    parse_mime_email,
};
use dmsg_mail_guard::{
    GuardMessage, TransportAuth,
    policy::{extract_message_ignoring, visible_body},
    prior::{
        CODEBOOK_LEN, DENSE_LEN, MAX_BODY_PAIR_WORDS, SLOTS, TABLE_BYTES, TABLE_HEADER,
        TABLE_MAGIC, UNIGRAM_SLOTS, WINDOW_WORDS, length_factor, pair_slot, says_something, slot,
        unigram_slot_count, window_burst_excess_with,
    },
    text::tokenize_for_prior,
};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    path::PathBuf,
    sync::Mutex,
};

const DEFAULT_PASSES: usize = 8;
const RESIDUAL_BIGRAM_PASSES: usize = 5;
const POST_QUANT_CALIBRATION_PASSES: usize = 2;
const LEARNING_RATE: f32 = 0.15;
const DENSE_LEARNING_RATE: f32 = 0.08;
const BIGRAM_LEARNING_RATE: f32 = 0.08;
const DEFAULT_DECAY: f32 = 1e-6;
const DENSE_DECAY: f32 = 1.5e-4;
const DEFAULT_L1: f32 = 5e-5;
const BIGRAM_DECAY_MULT: f32 = 35.0;
const DEFAULT_MIN_CAMPAIGNS: u32 = 3;
const MIN_SPAM_MESSAGES: u32 = 3;
const MIN_BIGRAM_SPAM_MESSAGES: u32 = 16;
const MIN_BIGRAM_CAMPAIGNS: u32 = 10;
const MIN_UNIGRAM_HAM_MASS: f32 = 2.0;
const MIN_BIGRAM_HAM_MASS: f32 = 8.0;
const MIN_ABS_WEIGHT: f32 = 0.03;
const UBIQUITOUS_SPAM_DOMS: u32 = 25;
const UBIQUITOUS_SPAM_MSGS: u32 = 40;
const UBIQUITOUS_NEG_FLOOR: f32 = -0.30;
const LARGE_SOURCE: f32 = 1_000.0;
const READERS: usize = 5;
const LLOYD_ITERS: usize = 20;

struct Source {
    spam: bool,
    path: PathBuf,
    weight: f32,
}

struct Sample {
    source: usize,
    spam: bool,
    has_list_headers: bool,
    is_html: bool,
    is_html_external: bool,
    domain_hash: u64,
    subject_hash: u64,
    subject_norm: String,
    language: usize,
    dense_mask: u32,
    slots: Vec<u32>,
    body_unigram_seq: Vec<u32>,
    exact_features: Vec<(u64, u32, bool)>,
    weight: f32,
}

#[derive(Clone, Copy)]
struct Weight {
    value: f32,
    squares: f32,
}

impl Weight {
    const NEW: Self = Self {
        value: 0.0,
        squares: 1e-6,
    };

    fn learn_with_lr(&mut self, gradient: f32, lr: f32) {
        self.squares += gradient * gradient;
        self.value -= lr / self.squares.sqrt() * gradient;
    }

    fn learn(&mut self, gradient: f32) {
        self.learn_with_lr(gradient, LEARNING_RATE);
    }

    fn learn_l1(&mut self, gradient: f32, lr: f32, l1: f32) {
        self.squares += gradient * gradient;
        let step = lr / self.squares.sqrt();
        let next = self.value - step * gradient;
        let thresh = step * l1;
        self.value = if next > thresh {
            next - thresh
        } else if next < -thresh {
            next + thresh
        } else {
            0.0
        };
    }
}

struct TrainConfig {
    passes: usize,
    decay: f32,
    l1: f32,
    min_campaigns: u32,
    bulk_list_ham_mult: f32,
    bulk_list_spam_mult: f32,
}

impl Default for TrainConfig {
    fn default() -> Self {
        Self {
            passes: DEFAULT_PASSES,
            decay: DEFAULT_DECAY,
            l1: DEFAULT_L1,
            min_campaigns: DEFAULT_MIN_CAMPAIGNS,
            bulk_list_ham_mult: 3.5,
            bulk_list_spam_mult: 1.35,
        }
    }
}

struct TrainedHead {
    constant: f32,
    win_weight: f32,
    dense: [f32; DENSE_LEN],
    codebook: [f32; CODEBOOK_LEN],
    q_indices: Vec<u8>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut sources: Vec<Source> = Vec::new();
    let (mut ignored_words, mut out) = (HashSet::<String>::new(), None);
    let mut cfg = TrainConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        let value = args.next().ok_or(format!("{option} needs a value"))?;
        match option.as_str() {
            "--ham" | "--spam" => sources.push(Source {
                spam: option == "--spam",
                path: value.into(),
                weight: 1.0,
            }),
            "--weight" => {
                let source = sources.last_mut().ok_or("--weight follows a source")?;
                source.weight = value.parse()?;
            }
            "--ignore" => {
                for word in value.split(',') {
                    let clean = word.trim().to_lowercase();
                    if !clean.is_empty() {
                        ignored_words.insert(clean.clone());
                        for part in clean.split('.') {
                            if !part.is_empty() {
                                ignored_words.insert(part.to_owned());
                            }
                        }
                    }
                }
            }
            "--passes" => cfg.passes = value.parse()?,
            "--decay" => cfg.decay = value.parse()?,
            "--l1" => cfg.l1 = value.parse()?,
            "--min-campaigns" => cfg.min_campaigns = value.parse()?,
            "--bulk-ham-mult" => cfg.bulk_list_ham_mult = value.parse()?,
            "--bulk-spam-mult" => cfg.bulk_list_spam_mult = value.parse()?,
            "--out" => out = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown option {option}").into()),
        }
    }
    let out = out.ok_or("--out is missing")?;

    let mut samples = read(&sources, &ignored_words)?;
    weigh(&mut samples, &sources);

    let (allow_pos, allow_neg, neg_floor, exact_pos, exact_neg) =
        select_stable_slots(&samples, &sources, cfg.min_campaigns);
    let active_eligible = (0..SLOTS).filter(|&i| allow_pos[i] || allow_neg[i]).count();

    // Head 0: General spam vs all wanted mail.
    let head_gen = train_head(
        &samples, &allow_pos, &allow_neg, &neg_floor, &cfg, false, &sources,
    );

    // Head 1: Stage-2 newsletter & bulk-mail confuser re-check.
    let head_bulk = train_head(
        &samples, &allow_pos, &allow_neg, &neg_floor, &cfg, true, &sources,
    );

    let mut table = Vec::with_capacity(TABLE_BYTES);
    table.extend_from_slice(&TABLE_MAGIC);
    table.extend_from_slice(&head_gen.constant.to_le_bytes());
    table.extend_from_slice(&head_bulk.constant.to_le_bytes());
    table.extend_from_slice(&head_gen.win_weight.to_le_bytes());
    table.extend_from_slice(&head_bulk.win_weight.to_le_bytes());
    table.extend_from_slice(&0u32.to_le_bytes());
    for &d in &head_gen.dense {
        table.extend_from_slice(&d.to_le_bytes());
    }
    for &d in &head_bulk.dense {
        table.extend_from_slice(&d.to_le_bytes());
    }
    for &c in &head_gen.codebook {
        table.extend_from_slice(&c.to_le_bytes());
    }
    for &c in &head_bulk.codebook {
        table.extend_from_slice(&c.to_le_bytes());
    }
    assert_eq!(table.len(), TABLE_HEADER);
    for i in 0..SLOTS {
        table.push(head_gen.q_indices[i]);
        table.push(head_bulk.q_indices[i]);
    }
    assert_eq!(table.len(), TABLE_BYTES);
    std::fs::write(&out, &table)?;

    let nz_gen = head_gen.q_indices.iter().filter(|&&q| q != 0).count();
    let nz_bulk = head_bulk.q_indices.iter().filter(|&&q| q != 0).count();
    println!(
        "{} messages, exact features (+{} / -{}), {} eligible slots ({:.1}%), head0 {} weights (const {:.2}, win {:.2}), head1 {} weights (const {:.2}, win {:.2})",
        samples.len(),
        exact_pos,
        exact_neg,
        active_eligible,
        active_eligible as f64 * 100.0 / SLOTS as f64,
        nz_gen,
        head_gen.constant,
        head_gen.win_weight,
        nz_bulk,
        head_bulk.constant,
        head_bulk.win_weight,
    );
    Ok(())
}

fn read(
    sources: &[Source],
    ignored_words: &HashSet<String>,
) -> Result<Vec<Sample>, Box<dyn Error>> {
    let next = Mutex::new(sources.iter().enumerate());
    let found: Vec<Result<Vec<Sample>, String>> = sources.iter().map(|_| Ok(Vec::new())).collect();
    let found = Mutex::new(found);
    std::thread::scope(|scope| {
        for _ in 0..READERS {
            scope.spawn(|| {
                loop {
                    let Some((index, source)) = next.lock().unwrap().next() else {
                        return;
                    };
                    let mut samples = Vec::new();
                    let done = each_message(&source.path, &mut |_, raw| {
                        samples.push(sample(index, source.spam, raw, ignored_words));
                    });
                    found.lock().unwrap()[index] = done
                        .map(|()| samples)
                        .map_err(|error| format!("{}: {error}", source.path.display()));
                }
            });
        }
    });
    let mut samples = Vec::new();
    for (found, source) in found.into_inner()?.into_iter().zip(sources) {
        let found: Vec<Sample> = found?;
        println!("{}: {}", source.path.display(), found.len());
        samples.extend(found);
    }
    Ok(samples)
}

fn sample(source: usize, spam: bool, raw: &[u8], ignored_words: &HashSet<String>) -> Sample {
    let mail = parse_mime_email(raw);
    let reply_refs: Vec<&str> = mail.reply_to.iter().map(String::as_str).collect();
    let skip = |word: &str| ignored_words.contains(word);
    let ignore_fn = (!ignored_words.is_empty()).then_some(&skip as &dyn Fn(&str) -> bool);
    let (helo_suspect, ptr_missing) = receiving_hop_reputation(raw);
    let has_thread_headers = mail.in_reply_to.is_some() || !mail.references.is_empty();

    let facts = extract_message_ignoring(
        &GuardMessage {
            subject: &mail.subject,
            from: &mail.from,
            reply_to: &reply_refs,
            text: mail.text_body.as_deref().unwrap_or_default(),
            raw_html: mail.html_body.as_deref(),
            has_list_headers: mail.has_list_headers,
            has_thread_headers,
            auth: TransportAuth {
                helo_suspect,
                ptr_missing,
                ..TransportAuth::default()
            },
            ..GuardMessage::default()
        },
        ignore_fn,
    );

    let visible_body = visible_body(
        facts.html.as_ref(),
        mail.text_body.as_deref().unwrap_or_default(),
    );
    let exact_features = collect_exact_features(&mail.subject, &visible_body, ignored_words);

    let mut slots = facts.text.word_slots;
    slots.shrink_to_fit();
    let mut body_unigram_seq = facts.text.body_unigram_seq;
    body_unigram_seq.shrink_to_fit();

    let mut words = mail.subject.to_lowercase();
    words.push('\n');
    words.push_str(&visible_body.to_lowercase());

    let subject_norm: String = mail
        .subject
        .chars()
        .map(|c| {
            if c.is_numeric() {
                '0'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    let domain_key = if !facts.sender.registrable.is_empty()
        && !dmsg_mail_guard::links::is_freemail_domain(&facts.sender.registrable)
    {
        facts.sender.registrable.as_str()
    } else if !facts.sender.address.is_empty() {
        facts.sender.address.as_str()
    } else {
        subject_norm.as_str()
    };
    let domain_hash = fnv64(&[domain_key.as_bytes()]);
    let subject_hash = fnv64(&[subject_norm.trim().as_bytes()]);
    let is_html = facts.html.is_some();
    let is_html_external = is_html && facts.links.links_outside_sender > 0;

    Sample {
        source,
        spam,
        has_list_headers: mail.has_list_headers,
        is_html,
        is_html_external,
        domain_hash,
        subject_hash,
        subject_norm,
        language: language(&words),
        dense_mask: facts.dense_mask,
        slots,
        body_unigram_seq,
        exact_features,
        weight: 1.0,
    }
}

/// Build collision-free 64-bit `(feature_hash64, slot17, is_bigram)` tuples matching
/// [`dmsg_mail_guard::prior::word_slots_ignoring`].
fn collect_exact_features(
    subject: &str,
    visible_body: &str,
    ignored_words: &HashSet<String>,
) -> Vec<(u64, u32, bool)> {
    let (raw_subj, raw_body) = tokenize_for_prior(subject, visible_body);
    let keep = |w: &String| says_something(w) && !ignored_words.contains(w.as_str());
    let subj_words: Vec<&str> = raw_subj
        .iter()
        .filter(|w| keep(w))
        .map(String::as_str)
        .collect();
    let body_words: Vec<&str> = raw_body
        .iter()
        .filter(|w| keep(w))
        .map(String::as_str)
        .collect();
    let mut out = Vec::with_capacity(subj_words.len() * 3 + body_words.len() * 2);

    let mut prev_s: Option<&str> = None;
    for &w in &subj_words {
        out.push((fnv64(&[b"s:", w.as_bytes()]), slot(w, true), false));
        if let Some(p) = prev_s {
            out.push((
                fnv64(&[b"sp:", p.as_bytes(), b"\x1f", w.as_bytes()]),
                pair_slot(p, w, true),
                true,
            ));
        }
        prev_s = Some(w);
    }

    let mut prev_b: Option<&str> = None;
    for (idx, &w) in body_words.iter().enumerate() {
        out.push((fnv64(&[b"b:", w.as_bytes()]), slot(w, false), false));
        if idx < MAX_BODY_PAIR_WORDS
            && let Some(p) = prev_b
        {
            out.push((
                fnv64(&[b"bp:", p.as_bytes(), b"\x1f", w.as_bytes()]),
                pair_slot(p, w, false),
                true,
            ));
        }
        prev_b = Some(w);
    }

    out.sort_unstable_by_key(|&(h64, _, _)| h64);
    out.dedup_by_key(|(h64, _, _)| *h64);
    out.shrink_to_fit();
    out
}

fn fnv64(slices: &[&[u8]]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for s in slices {
        for &b in *s {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// Down-weight repeated campaign subjects and oversized sources, then balance total spam and ham mass.
fn weigh(samples: &mut [Sample], given: &[Source]) {
    let mut subjects: HashMap<(bool, String), f32> = HashMap::new();
    for s in samples.iter() {
        *subjects
            .entry((s.spam, s.subject_norm.clone()))
            .or_default() += 1.0;
    }
    let mut sources: HashMap<usize, f32> = HashMap::new();
    for s in samples.iter_mut() {
        s.weight = 1.0 / subjects[&(s.spam, s.subject_norm.clone())].sqrt();
        *sources.entry(s.source).or_default() += s.weight;
    }
    let mut totals = [0f32; 2];
    for s in samples.iter_mut() {
        s.weight *= (LARGE_SOURCE / sources[&s.source]).min(1.0).sqrt() * given[s.source].weight;
        totals[usize::from(s.spam)] += s.weight;
    }
    if totals[0] > 0.0 {
        for s in samples.iter_mut().filter(|s| !s.spam) {
            s.weight *= totals[1] / totals[0];
        }
    }
}

#[derive(Default)]
struct ExactStat {
    slot17: u32,
    is_bigram: bool,
    ham_mass: f32,
    spam_msgs: u32,
    last_dom: u64,
    spam_doms: u32,
    last_subj: u64,
    spam_subjs: u32,
}

/// Select genuinely recurring 64-bit features BEFORE projecting onto 17-bit table slots, and compute
/// asymmetric negative-weight floors (`neg_floor`) for ubiquitous stopwords that appear across many
/// distinct spam domains so long spam prose cannot launder its score via ordinary English grammar.
fn select_stable_slots(
    samples: &[Sample],
    sources: &[Source],
    min_campaigns: u32,
) -> (Vec<bool>, Vec<bool>, Vec<f32>, usize, usize) {
    let mut stats: HashMap<u64, ExactStat> = HashMap::with_capacity(512_000);

    let mut by_dom: Vec<usize> = (0..samples.len()).collect();
    by_dom.sort_unstable_by_key(|&i| samples[i].domain_hash);
    for &idx in &by_dom {
        let s = &samples[idx];
        let src_w = sources[s.source].weight;
        let dom = s.domain_hash ^ 1;
        for &(h64, s17, is_bigram) in &s.exact_features {
            let st = stats.entry(h64).or_insert_with(|| ExactStat {
                slot17: s17,
                is_bigram,
                ..ExactStat::default()
            });
            if s.spam {
                st.spam_msgs += 1;
                if st.last_dom != dom {
                    st.last_dom = dom;
                    st.spam_doms += 1;
                }
            } else {
                st.ham_mass += src_w;
            }
        }
    }

    let mut by_subj: Vec<usize> = (0..samples.len()).filter(|&i| samples[i].spam).collect();
    by_subj.sort_unstable_by_key(|&i| samples[i].subject_hash);
    for &idx in &by_subj {
        let s = &samples[idx];
        let subj = s.subject_hash ^ 1;
        for &(h64, _, _) in &s.exact_features {
            if let Some(st) = stats.get_mut(&h64)
                && st.last_subj != subj
            {
                st.last_subj = subj;
                st.spam_subjs += 1;
            }
        }
    }

    let mut allow_pos = vec![false; SLOTS];
    let mut allow_neg = vec![false; SLOTS];
    let mut neg_floor = vec![f32::NEG_INFINITY; UNIGRAM_SLOTS];
    let mut exact_pos = 0usize;
    let mut exact_neg = 0usize;

    for st in stats.values() {
        let req_msgs = if st.is_bigram {
            MIN_BIGRAM_SPAM_MESSAGES
        } else {
            MIN_SPAM_MESSAGES
        };
        let req_camp = if st.is_bigram {
            min_campaigns.max(MIN_BIGRAM_CAMPAIGNS)
        } else {
            min_campaigns
        };
        let pos_ok =
            st.spam_msgs >= req_msgs && st.spam_doms >= req_camp && st.spam_subjs >= req_camp;
        let req_ham_mass = if st.is_bigram {
            MIN_BIGRAM_HAM_MASS
        } else {
            MIN_UNIGRAM_HAM_MASS
        };
        let neg_ok = st.ham_mass >= req_ham_mass;
        let slot_idx = st.slot17 as usize;
        if pos_ok {
            allow_pos[slot_idx] = true;
            exact_pos += 1;
        }
        if neg_ok {
            allow_neg[slot_idx] = true;
            exact_neg += 1;
        }
        if !st.is_bigram
            && slot_idx < UNIGRAM_SLOTS
            && st.spam_doms >= UBIQUITOUS_SPAM_DOMS
            && st.spam_msgs >= UBIQUITOUS_SPAM_MSGS
        {
            neg_floor[slot_idx] = neg_floor[slot_idx].max(UBIQUITOUS_NEG_FLOOR);
        }
    }

    (allow_pos, allow_neg, neg_floor, exact_pos, exact_neg)
}

fn dense_sum(dense: &[Weight; DENSE_LEN], mut mask: u32) -> f32 {
    let mut sum = 0.0f32;
    mask &= (1u32 << DENSE_LEN) - 1;
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        sum += dense[bit].value;
        mask &= mask - 1;
    }
    sum
}

/// Bits `12` (`DENSE_HEAVY_IMG_GRID`) and `23` (`DENSE_SELF_DOMAIN_LINKS`) may take negative
/// protective offsets on newsletters/first-party notices; the remaining 22 abuse-directional bits
/// are monotonically constrained to `>= 0.0` so archive quirks never turn an abuse flag into a ham shield.
const FREE_SIGN_DENSE_BITS: u32 = (1 << 12) | (1 << 23);

fn learn_dense(dense: &mut [Weight; DENSE_LEN], mut mask: u32, error: f32) {
    mask &= (1u32 << DENSE_LEN) - 1;
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        let w = &mut dense[bit];
        w.learn_with_lr(error + DENSE_DECAY * w.value, DENSE_LEARNING_RATE);
        if (FREE_SIGN_DENSE_BITS & (1u32 << bit)) == 0 && w.value < 0.0 {
            w.value = 0.0;
        }
        mask &= mask - 1;
    }
}

fn train_head(
    samples: &[Sample],
    allow_pos: &[bool],
    allow_neg: &[bool],
    neg_floor: &[f32],
    cfg: &TrainConfig,
    bulk_confuser_head: bool,
    sources: &[Source],
) -> TrainedHead {
    let mut head_weights: Vec<f32> = samples
        .iter()
        .map(|s| {
            if !bulk_confuser_head {
                return s.weight;
            }
            let mult = if s.spam {
                if s.has_list_headers {
                    cfg.bulk_list_spam_mult
                } else if s.is_html_external {
                    1.1
                } else {
                    0.75
                }
            } else if s.has_list_headers || sources[s.source].weight > 1.0 || s.is_html {
                cfg.bulk_list_ham_mult
            } else {
                0.85
            };
            s.weight * mult
        })
        .collect();

    if bulk_confuser_head {
        let mut totals = [0f32; 2];
        for (s, &w) in samples.iter().zip(&head_weights) {
            totals[usize::from(s.spam)] += w;
        }
        if totals[0] > 0.0 {
            let ratio = totals[1] / totals[0];
            for (s, w) in samples.iter().zip(&mut head_weights) {
                if !s.spam {
                    *w *= ratio;
                }
            }
        }
    }

    let mut weights = vec![Weight::NEW; SLOTS];
    let mut dense = [Weight::NEW; DENSE_LEN];
    let mut win_weight = Weight {
        value: if bulk_confuser_head { 0.0 } else { 0.25 },
        squares: 1e-4,
    };
    let mut constant = Weight::NEW;
    let mut languages = [Weight::NEW; LANGUAGES];

    let mut order: Vec<usize> = (0..samples.len()).collect();
    let mut random = if bulk_confuser_head {
        0x9e37_79b9_7f4a_7c15u64
    } else {
        88_172_645_463_325_252u64
    };

    // Stage A (`cfg.passes` passes): fit unigrams on their own so main-effect word weights and
    // the base intercept are never cannibalized by structural indicators or bigrams.
    for _ in 0..cfg.passes {
        shuffle(&mut order, &mut random);
        for &idx in &order {
            let sample = &samples[idx];
            let sample_w = head_weights[idx];
            let unigram_end = unigram_slot_count(&sample.slots);
            let factor = length_factor(unigram_end);
            let sum_u: f32 = sample.slots[..unigram_end]
                .iter()
                .map(|&s| weights[s as usize].value)
                .sum();
            let language = &mut languages[sample.language];
            let log_odds = sum_u * factor + constant.value + LANGUAGE_STRENGTH * language.value;
            let expected = 1.0 / (1.0 + (-log_odds).exp());
            let error = (expected - f32::from(u8::from(sample.spam))) * sample_w;

            for &s in sample.slots[..unigram_end]
                .iter()
                .filter(|&&s| allow_pos[s as usize] || allow_neg[s as usize])
            {
                let i = s as usize;
                let w = &mut weights[i];
                w.learn(error * factor + cfg.decay * w.value);
                if !allow_pos[i] && w.value > 0.0 {
                    w.value = 0.0;
                }
                if !allow_neg[i] && w.value < 0.0 {
                    w.value = 0.0;
                } else if !bulk_confuser_head && w.value < neg_floor[i] {
                    w.value = neg_floor[i];
                }
            }
            language.learn(error * LANGUAGE_STRENGTH);
            constant.learn(error);
        }
    }

    // Precompute frozen Stage-A unigram score & 24-word burst excess for Stage B residual fitting.
    let stage_a_u_and_burst: Vec<(f32, f32)> = samples
        .iter()
        .map(|sample| {
            let unigram_end = unigram_slot_count(&sample.slots);
            let factor = length_factor(unigram_end);
            let sum_u: f32 = sample.slots[..unigram_end]
                .iter()
                .map(|&s| weights[s as usize].value)
                .sum();
            let doc_u = sum_u * factor;
            let burst = if sample.body_unigram_seq.len() > WINDOW_WORDS {
                window_burst_excess_with(&sample.body_unigram_seq, doc_u, |s| {
                    weights[s as usize].value
                })
            } else {
                0.0
            };
            (doc_u, burst)
        })
        .collect();

    // Stage B (`RESIDUAL_BIGRAM_PASSES` passes): freeze unigrams, fit L1+L2 residual bigrams
    // alongside monotone `win_weight` and dense structural calibration.
    for _ in 0..RESIDUAL_BIGRAM_PASSES {
        shuffle(&mut order, &mut random);
        for &idx in &order {
            let sample = &samples[idx];
            let sample_w = head_weights[idx];
            let unigram_end = unigram_slot_count(&sample.slots);
            let factor = length_factor(unigram_end);
            let (doc_u, burst) = stage_a_u_and_burst[idx];
            let sum_b: f32 = sample.slots[unigram_end..]
                .iter()
                .map(|&s| weights[s as usize].value)
                .sum();
            let d_sum = dense_sum(&dense, sample.dense_mask);
            let language = &mut languages[sample.language];
            let log_odds = doc_u
                + sum_b * factor
                + win_weight.value * burst
                + d_sum
                + constant.value
                + LANGUAGE_STRENGTH * language.value;
            let expected = 1.0 / (1.0 + (-log_odds).exp());
            let error = (expected - f32::from(u8::from(sample.spam))) * sample_w;

            for &s in sample.slots[unigram_end..]
                .iter()
                .filter(|&&s| allow_pos[s as usize] || allow_neg[s as usize])
            {
                let i = s as usize;
                let w = &mut weights[i];
                w.learn_l1(
                    error * factor + (cfg.decay * BIGRAM_DECAY_MULT) * w.value,
                    BIGRAM_LEARNING_RATE,
                    cfg.l1,
                );
                if !allow_pos[i] && w.value > 0.0 {
                    w.value = 0.0;
                }
                if !allow_neg[i] && w.value < 0.0 {
                    w.value = 0.0;
                }
            }
            if !bulk_confuser_head && burst > 0.0 {
                win_weight.learn_with_lr(
                    error * burst + DENSE_DECAY * win_weight.value,
                    DENSE_LEARNING_RATE,
                );
                win_weight.value = win_weight.value.clamp(0.18, 0.85);
            }
            learn_dense(&mut dense, sample.dense_mask, error);
        }
    }

    let raw_weights: Vec<f32> = weights
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            if (allow_pos[i] || allow_neg[i]) && w.value.abs() >= MIN_ABS_WEIGHT {
                w.value
            } else {
                0.0
            }
        })
        .collect();

    // Stage C: Quantize word/bigram weights with Lloyd-Max, then recalibrate `(constant, win_weight, dense)`
    // against exact quantized slot lookups so runtime quantized inference has zero drift.
    let (codebook, q_indices) = quantize_lloyd_max(&raw_weights);
    let q_word_and_burst: Vec<(f32, f32)> = samples
        .iter()
        .map(|sample| {
            let unigram_end = unigram_slot_count(&sample.slots);
            let factor = length_factor(unigram_end);
            let sum_u: f32 = sample.slots[..unigram_end]
                .iter()
                .map(|&s| codebook[usize::from(q_indices[s as usize])])
                .sum();
            let sum_b: f32 = sample.slots[unigram_end..]
                .iter()
                .map(|&s| codebook[usize::from(q_indices[s as usize])])
                .sum();
            let doc_u = sum_u * factor;
            let burst = if sample.body_unigram_seq.len() > WINDOW_WORDS {
                window_burst_excess_with(&sample.body_unigram_seq, doc_u, |s| {
                    codebook[usize::from(q_indices[s as usize])]
                })
            } else {
                0.0
            };
            (doc_u + sum_b * factor, burst)
        })
        .collect();

    for _ in 0..POST_QUANT_CALIBRATION_PASSES {
        shuffle(&mut order, &mut random);
        for &idx in &order {
            let sample = &samples[idx];
            let sample_w = head_weights[idx];
            let (q_words, burst) = q_word_and_burst[idx];
            let d_sum = dense_sum(&dense, sample.dense_mask);
            let language = &mut languages[sample.language];
            let log_odds = q_words
                + win_weight.value * burst
                + d_sum
                + constant.value
                + LANGUAGE_STRENGTH * language.value;
            let expected = 1.0 / (1.0 + (-log_odds).exp());
            let error = (expected - f32::from(u8::from(sample.spam))) * sample_w;
            if !bulk_confuser_head && burst > 0.0 {
                win_weight.learn_with_lr(
                    error * burst + DENSE_DECAY * win_weight.value,
                    DENSE_LEARNING_RATE,
                );
                win_weight.value = win_weight.value.clamp(0.18, 0.85);
            }
            learn_dense(&mut dense, sample.dense_mask, error);
        }
    }

    let mut dense_out = [0.0f32; DENSE_LEN];
    for (dst, src) in dense_out.iter_mut().zip(&dense) {
        *dst = src.value;
    }

    TrainedHead {
        constant: constant.value,
        win_weight: win_weight.value,
        dense: dense_out,
        codebook,
        q_indices,
    }
}

fn shuffle(order: &mut [usize], random: &mut u64) {
    for i in (1..order.len()).rev() {
        *random ^= *random << 13;
        *random ^= *random >> 7;
        *random ^= *random << 17;
        order.swap(i, (*random % (i as u64 + 1)) as usize);
    }
}

/// Magnitude-weighted 1D Lloyd-Max non-linear quantizer (`codebook[0] = 0.0`, `codebook[1..=255]`).
/// Initializing uniformly in `asinh(w)` and weighting MSE by `1 + w^2` preserves fine resolution
/// near zero AND full precision across strong tail indicators (`|w| in 2..10`).
fn quantize_lloyd_max(weights: &[f32]) -> ([f32; CODEBOOK_LEN], Vec<u8>) {
    let mut codebook = [0.0f32; CODEBOOK_LEN];
    let mut sorted_nz: Vec<f32> = weights.iter().copied().filter(|w| *w != 0.0).collect();
    sorted_nz.sort_by(|a, b| a.total_cmp(b));

    if sorted_nz.is_empty() {
        return (codebook, vec![0u8; weights.len()]);
    }

    let k_active = CODEBOOK_LEN - 1;
    let min_asinh = sorted_nz[0].asinh();
    let max_asinh = sorted_nz[sorted_nz.len() - 1].asinh();
    let mut centroids = [0.0f32; CODEBOOK_LEN - 1];
    for (k, c) in centroids.iter_mut().enumerate() {
        let t = k as f32 / (k_active - 1) as f32;
        *c = (min_asinh + t * (max_asinh - min_asinh)).sinh();
    }

    for _ in 0..LLOYD_ITERS {
        let mut weighted_sums = [0.0f64; CODEBOOK_LEN - 1];
        let mut mass = [0.0f64; CODEBOOK_LEN - 1];
        let mut k = 0usize;
        for &val in &sorted_nz {
            while k + 1 < k_active && val > 0.5 * (centroids[k] + centroids[k + 1]) {
                k += 1;
            }
            let importance = 1.0 + f64::from(val) * f64::from(val);
            weighted_sums[k] += importance * f64::from(val);
            mass[k] += importance;
        }
        for idx in 0..k_active {
            if mass[idx] > 0.0 {
                centroids[idx] = (weighted_sums[idx] / mass[idx]) as f32;
            }
        }
    }

    codebook[1..].copy_from_slice(&centroids);

    let indices = weights
        .iter()
        .map(|&w| {
            if w == 0.0 {
                return 0u8;
            }
            let pos = centroids.partition_point(|&c| c < w);
            let best = if pos == 0 {
                0
            } else if pos >= k_active {
                k_active - 1
            } else if (w - centroids[pos - 1]).abs() <= (centroids[pos] - w).abs() {
                pos - 1
            } else {
                pos
            };
            (best + 1) as u8
        })
        .collect();

    (codebook, indices)
}

const LANGUAGE_STRENGTH: f32 = 4.0;

const SCRIPTS: &[(std::ops::RangeInclusive<char>, usize)] = &[
    ('\u{3040}'..='\u{30ff}', 1),
    ('\u{4e00}'..='\u{9fff}', 2),
    ('\u{ac00}'..='\u{d7af}', 3),
    ('\u{0400}'..='\u{052f}', 4),
    ('\u{0590}'..='\u{08ff}', 5),
    ('\u{0900}'..='\u{1fff}', 6),
    ('\u{0370}'..='\u{03ff}', 7),
];

const EVERYDAY_WORDS: &[&str] = &[
    "the and you your to of for is this with have from",
    "der die und sie ihre nicht für mit ist den von das",
    "le les vous votre pour est des une de la et dans",
    "el los su para por una de la que usted en con",
    "o os você seu sua para não uma de em com que",
    "il di che per è una non del la tuo con sono",
    "het een van uw voor niet je en de is met dit",
    "się nie na do jest w z twoje że i aby lub",
    "bir ve bu için ile hesabınız da değil olarak size",
    "yang dan untuk anda ini dari di tidak akun dengan",
    "och att du det är för en på inte din med av",
];

const LANGUAGES: usize = 8 + EVERYDAY_WORDS.len();

fn language(text: &str) -> usize {
    let mut scripts = [0usize; 8];
    let mut everyday = [0usize; EVERYDAY_WORDS.len()];
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(400);
    let mut count = 0;
    for word in words {
        count += 1;
        let script = SCRIPTS
            .iter()
            .find(|(range, _)| word.chars().any(|c| range.contains(&c)))
            .map_or(0, |(_, script)| *script);
        scripts[script] += 1;
        for (hits, list) in everyday.iter_mut().zip(EVERYDAY_WORDS) {
            *hits += usize::from(list.split(' ').any(|known| known == word));
        }
    }
    if scripts[1] * 12 > count {
        return 1;
    }
    if let Some(script) = (1..scripts.len()).find(|&script| scripts[script] * 3 > count) {
        return script;
    }
    let (best, hits) = everyday
        .iter()
        .enumerate()
        .rev()
        .max_by_key(|(_, hits)| **hits)
        .map_or((0, 0), |(best, hits)| (best, *hits));
    if hits < 2 || hits * 25 < count {
        0
    } else {
        8 + best
    }
}
