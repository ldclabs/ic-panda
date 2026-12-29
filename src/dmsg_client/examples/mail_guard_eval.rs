//! Measure the mail guard on saved mail, and compare its verdicts with those of an earlier version.
//!
//! ```text
//! cargo run -p dmsg_client --features testing --example mail_guard_eval -- \
//!     --ham ~/mail/inbox.mbox --phish ~/mail/phishing --sent ~/mail/sent.mbox --out new.jsonl --baseline old.jsonl
//! ```
//!
//! Each path is a `.eml` file, a mailbox file or a folder of them, and may be given several times. The
//! recipients of `--sent` mail count as known. `--auth pass|none|fail` sets the authentication of mail
//! without an `Authentication-Results` header (`pass` unless given). Nothing leaves this computer; the
//! `--out` file names the files and the domains in them. Add `--profile mobile` for meaningful times.

use dmsg_client::email::guard_eval::{
    AssumedAuth, GuardEval, SampleLabel, SampleVerdict, changes, each_message,
};
use std::{
    collections::BTreeMap,
    error::Error,
    io::{BufWriter, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

/// Changed messages to name for each kind of change.
const EXAMPLES: usize = 10;

fn main() -> Result<(), Box<dyn Error>> {
    let mut samples: Vec<(SampleLabel, PathBuf)> = Vec::new();
    let (mut sent, mut out, mut baseline) = (Vec::new(), None, None);
    let mut auth = AssumedAuth::default();
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        let value = args.next().ok_or(format!("{option} needs a value"))?;
        let path = PathBuf::from(&value);
        match option.as_str() {
            "--ham" => samples.push((SampleLabel::Ham, path)),
            "--spam" => samples.push((SampleLabel::Spam, path)),
            "--phish" => samples.push((SampleLabel::Phish, path)),
            "--sent" => sent.push(path),
            "--out" => out = Some(path),
            "--baseline" => baseline = Some(path),
            "--auth" => {
                auth = match value.as_str() {
                    "pass" => AssumedAuth::Pass,
                    "none" => AssumedAuth::None,
                    "fail" => AssumedAuth::Fail,
                    _ => return Err("--auth takes pass, none or fail".into()),
                }
            }
            _ => return Err(format!("unknown option {option}").into()),
        }
    }

    let guard = GuardEval::new(&sent, auth)?;
    let mut verdicts = Vec::new();
    let mut times = Vec::new();
    for (label, path) in &samples {
        each_message(path, &mut |file, raw| {
            let started = Instant::now();
            let verdict = guard.judge(raw);
            times.push(started.elapsed());
            verdicts.push(SampleVerdict::new(file.to_owned(), *label, verdict));
        })?;
    }

    for label in [SampleLabel::Ham, SampleLabel::Spam, SampleLabel::Phish] {
        summarize(label, &verdicts);
    }
    if !times.is_empty() {
        times.sort_unstable();
        let at = |share: usize| times[(times.len() - 1) * share / 100];
        let total: Duration = times.iter().sum();
        println!(
            "time per message, parsing included: mean {:?}, median {:?}, 99% below {:?}, longest {:?}",
            total / times.len() as u32,
            at(50),
            at(99),
            at(100)
        );
    }
    if let Some(path) = baseline {
        let old = std::fs::read_to_string(path)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<SampleVerdict>, _>>()?;
        compare(&old, &verdicts);
    }
    if let Some(path) = out {
        let mut file = BufWriter::new(std::fs::File::create(path)?);
        for verdict in &verdicts {
            writeln!(file, "{}", serde_json::to_string(verdict)?)?;
        }
        file.flush()?;
    }
    Ok(())
}

fn summarize(label: SampleLabel, verdicts: &[SampleVerdict]) {
    let of_label: Vec<_> = verdicts.iter().filter(|v| v.label == label).collect();
    if of_label.is_empty() {
        return;
    }
    let share = |count: usize| {
        format!(
            "{count} ({:.2}%)",
            count as f64 * 100.0 / of_label.len() as f64
        )
    };
    println!(
        "{label:?}: {} messages, {} with a warning, {} in the spam group, {} with either",
        of_label.len(),
        share(of_label.iter().filter(|v| v.warned()).count()),
        share(of_label.iter().filter(|v| v.flagged).count()),
        share(of_label.iter().filter(|v| v.warned() || v.flagged).count()),
    );
    let mut codes = BTreeMap::new();
    for verdict in of_label.iter().filter(|v| v.warned() || v.flagged) {
        for code in verdict.codes() {
            *codes.entry(code).or_insert(0usize) += 1;
        }
    }
    let mut codes: Vec<_> = codes.into_iter().collect();
    codes.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
    for (code, count) in codes {
        println!("  {:<28} {}", format!("{code:?}"), share(count));
    }
}

fn compare(old: &[SampleVerdict], new: &[SampleVerdict]) {
    let changed = changes(old, new);
    let mut kinds: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let mut same_outcome = 0;
    for (before, after) in &changed {
        if before.outcome() == after.outcome() {
            same_outcome += 1;
        } else {
            kinds
                .entry((after.label, before.outcome(), after.outcome()))
                .or_default()
                .push((before, after));
        }
    }
    println!(
        "compared with the baseline: {} changed, {same_outcome} of them only in score or reasons",
        changed.len()
    );
    for ((label, before, after), messages) in kinds {
        println!("  {label:?} {before:?} -> {after:?}: {}", messages.len());
        for (before, after) in messages.iter().take(EXAMPLES) {
            println!(
                "    {} {:?} -> {:?}",
                after.file,
                before.codes(),
                after.codes()
            );
        }
    }
}
