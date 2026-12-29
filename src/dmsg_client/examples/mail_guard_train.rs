//! Make the table of spam wording in `dmsg_mail_guard` from public mail.
//!
//! ```text
//! cargo run -p dmsg_client --features testing --example mail_guard_train -- \
//!     --ham lists/dev.mbox --ham corpus/newsletters --weight 5 --spam archive/2026-01 \
//!     --ignore bruce,untroubled --out src/dmsg_mail_guard/src/spam_words.bin
//! ```
//!
//! Each path is one source: a `.eml` file, a mailbox file or a folder. `--weight` applies to the source before
//! it. Newsletters need a high one: public archives have few, and their wording is closest to spam. `--ignore` names words that only tell
//! whose mail it is, such as the name of the archive's owner. Train on mail that may be used for it, and
//! never on private mail: the table is public. Afterwards run `mail_guard_eval` on other mail, above all on
//! a real mailbox, before the table goes anywhere.
//!
//! This is logistic regression on the words of each message, trained with AdaGrad.

use dmsg_client::email::{guard_eval::each_message, parse_mime_email};
use dmsg_mail_guard::{
    GuardMessage, extract_message,
    prior::{SLOTS, TABLE_HEADER, length_factor, slot},
};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    path::PathBuf,
    sync::Mutex,
};

/// Passes over the mail.
const PASSES: usize = 8;
const LEARNING_RATE: f32 = 0.15;
const DECAY: f32 = 1e-6;
/// A word in fewer messages than this keeps no weight.
const MIN_MESSAGES: u32 = 3;
/// Messages from which a source gains weight more slowly.
const LARGE_SOURCE: f32 = 1_000.0;
/// Paths read at the same time.
const READERS: usize = 5;

struct Source {
    spam: bool,
    path: PathBuf,
    weight: f32,
}

struct Sample {
    source: usize,
    spam: bool,
    subject: String,
    language: usize,
    slots: Vec<u32>,
    weight: f32,
}

/// The state of one weight in AdaGrad.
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

    fn learn(&mut self, gradient: f32) {
        self.squares += gradient * gradient;
        self.value -= LEARNING_RATE / self.squares.sqrt() * gradient;
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut sources: Vec<Source> = Vec::new();
    let (mut ignored, mut out) = (HashSet::new(), None);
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
            "--ignore" => ignored.extend(
                value
                    .split(',')
                    .flat_map(|word| [slot(word, true), slot(word, false)]),
            ),
            "--out" => out = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown option {option}").into()),
        }
    }
    let out = out.ok_or("--out is missing")?;

    let mut samples = read(&sources)?;
    weigh(&mut samples, &sources);
    let (constant, weights) = train(&samples, &ignored);

    let unit = weights.iter().fold(0f32, |max, w| max.max(w.abs())) / f32::from(i8::MAX);
    let mut table = Vec::with_capacity(TABLE_HEADER + SLOTS);
    table.extend(constant.to_le_bytes());
    table.extend(unit.to_le_bytes());
    table.extend(weights.iter().map(|w| (w / unit).round() as i8 as u8));
    std::fs::write(&out, &table)?;
    println!(
        "{} messages, {} weights, constant {constant:.2}, unit {unit:.4}",
        samples.len(),
        table[TABLE_HEADER..].iter().filter(|b| **b != 0).count()
    );
    Ok(())
}

/// Read every source as the guard reads mail.
fn read(sources: &[Source]) -> Result<Vec<Sample>, Box<dyn Error>> {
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
                        samples.push(sample(index, source.spam, raw));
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

fn sample(source: usize, spam: bool, raw: &[u8]) -> Sample {
    let mail = parse_mime_email(raw);
    let facts = extract_message(&GuardMessage {
        subject: &mail.subject,
        from: &mail.from,
        text: mail.text_body.as_deref().unwrap_or_default(),
        raw_html: mail.html_body.as_deref(),
        ..GuardMessage::default()
    });
    let mut words = mail.subject.to_lowercase();
    for text in [
        facts.html.as_ref().map(|html| html.visible_text.as_str()),
        mail.text_body.as_deref(),
    ] {
        words.push('\n');
        words.push_str(&text.unwrap_or_default().to_lowercase());
    }
    Sample {
        source,
        spam,
        subject: mail
            .subject
            .chars()
            .map(|c| if c.is_numeric() { '0' } else { c })
            .collect(),
        language: language(&words),
        slots: facts.text.word_slots,
        weight: 1.0,
    }
}

/// Mail with the same subject is mostly one campaign, and a large source must not drown the others. Spam
/// and wanted mail weigh the same in total.
fn weigh(samples: &mut [Sample], given: &[Source]) {
    let mut subjects: HashMap<(bool, String), f32> = HashMap::new();
    for s in samples.iter() {
        *subjects.entry((s.spam, s.subject.clone())).or_default() += 1.0;
    }
    let mut sources: HashMap<usize, f32> = HashMap::new();
    for s in samples.iter_mut() {
        s.weight = 1.0 / subjects[&(s.spam, s.subject.clone())].sqrt();
        *sources.entry(s.source).or_default() += s.weight;
    }
    let mut totals = [0f32; 2];
    for s in samples.iter_mut() {
        s.weight *= (LARGE_SOURCE / sources[&s.source]).min(1.0).sqrt() * given[s.source].weight;
        totals[usize::from(s.spam)] += s.weight;
    }
    for s in samples.iter_mut().filter(|s| !s.spam) {
        s.weight *= totals[1] / totals[0];
    }
}

/// The constant term and the weight of each slot.
fn train(samples: &[Sample], ignored: &HashSet<u32>) -> (f32, Vec<f32>) {
    let mut messages = vec![0u32; SLOTS];
    for &slot in samples.iter().flat_map(|s| &s.slots) {
        messages[slot as usize] += 1;
    }
    let learns = |slot: u32| messages[slot as usize] >= MIN_MESSAGES && !ignored.contains(&slot);
    let mut weights = vec![Weight::NEW; SLOTS];
    let mut constant = Weight::NEW;
    // Public mail has Japanese spam but no wanted Japanese mail. These terms take up what is only a matter of
    // language, and stay out of the table.
    let mut languages = [Weight::NEW; LANGUAGES];

    let mut order: Vec<usize> = (0..samples.len()).collect();
    let mut random = 88_172_645_463_325_252u64;
    for _ in 0..PASSES {
        for i in (1..order.len()).rev() {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            order.swap(i, (random % (i as u64 + 1)) as usize);
        }
        for sample in order.iter().map(|&i| &samples[i]) {
            let factor = length_factor(sample.slots.len());
            let sum: f32 = sample
                .slots
                .iter()
                .map(|&s| weights[s as usize].value)
                .sum();
            let language = &mut languages[sample.language];
            let log_odds = sum * factor + constant.value + LANGUAGE_STRENGTH * language.value;
            let expected = 1.0 / (1.0 + (-log_odds).exp());
            let error = (expected - f32::from(u8::from(sample.spam))) * sample.weight;
            for &slot in sample.slots.iter().filter(|&&slot| learns(slot)) {
                let weight = &mut weights[slot as usize];
                weight.learn(error * factor + DECAY * weight.value);
            }
            language.learn(error * LANGUAGE_STRENGTH);
            constant.learn(error);
        }
    }
    (
        constant.value,
        weights.into_iter().map(|w| w.value).collect(),
    )
}

/// How readily a language's own term takes up a difference.
const LANGUAGE_STRENGTH: f32 = 4.0;

/// Other scripts than Latin. Japanese comes first, since it uses Chinese letters too.
const SCRIPTS: &[(std::ops::RangeInclusive<char>, usize)] = &[
    ('\u{3040}'..='\u{30ff}', 1),
    ('\u{4e00}'..='\u{9fff}', 2),
    ('\u{ac00}'..='\u{d7af}', 3),
    ('\u{0400}'..='\u{052f}', 4),
    ('\u{0590}'..='\u{08ff}', 5),
    ('\u{0900}'..='\u{1fff}', 6),
    ('\u{0370}'..='\u{03ff}', 7),
];

/// Everyday words of the languages in Latin script.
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

/// Unknown, the other scripts, and the languages above.
const LANGUAGES: usize = 8 + EVERYDAY_WORDS.len();

/// The language of lowercase text, as a number below [`LANGUAGES`]. Zero is unknown.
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
