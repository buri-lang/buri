//! The gate's baseline and verdict: `instructions/baseline.txt`, and how a
//! run's counts compare with it. `cli/tests/build/kernels.rs` checks the verdict.

use std::collections::BTreeMap;

/// How much a count may grow before the gate fails.
pub const THRESHOLD: f64 = 0.02;

pub fn percent(base: u64, now: u64) -> f64 {
    if base == now {
        return 0.0;
    }
    (now as f64 - base as f64) / base as f64 * 100.0
}

/// `baseline.txt`: per architecture, the toolchain line and one line per workload.
#[derive(Default)]
pub struct Baseline {
    pub toolchains: BTreeMap<String, String>,
    pub counts: BTreeMap<(String, String), u64>,
    /// The `#` lines just above a workload's row, which say why its count is
    /// what it is. A re-bless keeps them.
    notes: BTreeMap<(String, String), Vec<String>>,
}

const HEADER: &str = "\
# Instructions each workload executes under cachegrind, per architecture.
# The gate fails when one grows by more than 2%, or when an exact count (a row
# named `<workload>:<count>`) changes at all. design/PERFORMANCE.md §9 says how
# to run it and re-bless; never edit a count by hand.
";

impl Baseline {
    pub fn parse(text: &str) -> Baseline {
        let mut b = Baseline::default();
        let mut note = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                note.clear();
                continue;
            }
            if line.starts_with('#') {
                note.push(line.to_string());
                continue;
            }
            if let Some(rest) = line.strip_prefix("toolchain ") {
                let (arch, tools) = rest.split_once(' ').unwrap_or((rest, ""));
                b.toolchains.insert(arch.to_string(), tools.to_string());
                note.clear();
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let [arch, name, count] = fields[..] {
                if let Ok(count) = count.parse() {
                    let key = (arch.to_string(), name.to_string());
                    if !note.is_empty() {
                        b.notes.insert(key.clone(), std::mem::take(&mut note));
                    }
                    b.counts.insert(key, count);
                }
            }
            note.clear();
        }
        b
    }

    /// This baseline with `arch`'s lines replaced: all of them when `whole`,
    /// otherwise only the measured ones.
    pub fn with(
        &self,
        arch: &str,
        toolchain: &str,
        measured: &BTreeMap<String, u64>,
        whole: bool,
    ) -> Baseline {
        let mut next = Baseline {
            toolchains: self.toolchains.clone(),
            counts: self.counts.clone(),
            notes: self.notes.clone(),
        };
        if whole {
            next.counts.retain(|(a, _), _| a != arch);
        }
        next.toolchains
            .insert(arch.to_string(), toolchain.to_string());
        for (name, count) in measured {
            next.counts.insert((arch.to_string(), name.clone()), *count);
        }
        next
    }

    pub fn render(&self) -> String {
        let mut out = String::from(HEADER);
        for (arch, tools) in &self.toolchains {
            out.push_str(&format!("\ntoolchain {arch} {tools}\n"));
            let width = self
                .counts
                .keys()
                .filter(|(a, _)| a == arch)
                .map(|(_, n)| n.len())
                .max()
                .unwrap_or(0);
            for ((a, name), count) in &self.counts {
                if a == arch {
                    for line in self
                        .notes
                        .get(&(a.clone(), name.clone()))
                        .into_iter()
                        .flatten()
                    {
                        out.push_str(line);
                        out.push('\n');
                    }
                    out.push_str(&format!("{arch} {name:<width$} {count:>14}\n"));
                }
            }
        }
        out
    }
}

pub struct Verdict {
    pub report: String,
    pub failed: bool,
}

pub fn compare(
    baseline: &Baseline,
    arch: &str,
    toolchain: &str,
    measured: &BTreeMap<String, u64>,
    whole: bool,
) -> Verdict {
    let mut report = String::new();
    let mut failed = false;
    let mut improved = false;
    let mut changed = false;
    report.push_str(&format!("toolchain {arch} {toolchain}\n\n"));
    report.push_str(&format!(
        "{:<34} {:>15} {:>15} {:>9}\n",
        "workload", "baseline", "now", "change"
    ));
    for (name, &now) in measured {
        match baseline.counts.get(&(arch.to_string(), name.clone())) {
            None => {
                failed = true;
                report.push_str(&format!("{name:<34} {:>15} {now:>15}   no baseline\n", "-"));
            }
            Some(&base) => {
                let change = percent(base, now);
                let mark = if name.contains(':') && now != base {
                    failed = true;
                    changed = true;
                    "  CHANGED"
                } else if change > THRESHOLD * 100.0 {
                    failed = true;
                    "  REGRESSED"
                } else if change < -THRESHOLD * 100.0 {
                    improved = true;
                    "  improved"
                } else {
                    ""
                };
                report.push_str(&format!(
                    "{name:<34} {base:>15} {now:>15} {change:>+8.3}%{mark}\n"
                ));
            }
        }
    }
    if whole {
        for (a, name) in baseline.counts.keys() {
            if a == arch && !measured.contains_key(name) {
                failed = true;
                report.push_str(&format!(
                    "{name:<34} is in the baseline but is no longer a workload\n"
                ));
            }
        }
    }
    match baseline.toolchains.get(arch) {
        Some(was) if was == toolchain => {}
        Some(was) => {
            failed = true;
            report.push_str(&format!(
                "\nThe toolchain changed, and counts move with it, so re-bless:\n  was {was}\n  now {toolchain}\n"
            ));
        }
        None => {
            failed = true;
            report.push_str(&format!("\nNo baseline for {arch} yet.\n"));
        }
    }
    if changed {
        report.push_str(
            "\nAn exact count changed. Re-bless only if the change is meant; one that rises needs the user's OK.\n",
        );
    }
    if improved && !failed {
        report.push_str("\nSome counts fell by more than 2%. Re-bless to hold the gain.\n");
    }
    Verdict { report, failed }
}
