//! `--against-ci`: this host's shard merged with the other platforms' shards
//! from the newest CI run of a commit `HEAD` contains whose `coverage` job
//! passed, and gated as CI's `coverage` job gates. So an untested branch only
//! this host's tests show is caught before it lands.
//!
//! The other shards measured that run's commit. Each of their lines moves to
//! where `git diff` from that commit puts it, and a line the diff changed is
//! dropped, since nothing measured it as it is now. A side this host took
//! then and doesn't now counts as untaken everywhere.
//! A side this host takes in an unchanged line that CI's runner for this
//! host didn't take counts as untaken: that's most likely a difference between
//! the two machines.
//!
//! Without a Linux shard among this host's, a changed line that may run on
//! Linux alone leaves the verdict to one: see [`Changes::unvouched`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{
    check, compare, counted, merge, output, run, shards, Baseline, Gate, Measured, Record, Side,
};

/// A branch side in a file.
type Sided = (String, Side);

/// What the gate made of this host's shards.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Passed,
    Failed,
    /// Changed lines may run on Linux alone and no shard here is Linux's, so
    /// only an aarch64 Linux shard gated beside these can decide.
    NeedsLinux,
}

/// Runs the gate, then names the branch sides no test takes any more.
/// `measured` is this host's shards, if they were already measured, and
/// `run_id` the CI run to take the others from.
pub(crate) fn against_ci(
    root: &Path,
    release: bool,
    measured: Option<&str>,
    run_id: Option<&str>,
) -> Verdict {
    let (id, commit) = green_run(root, run_id);
    println!("against CI run {id}, of {commit}");
    let downloaded = download(root, &id);
    let present = git(root)
        .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !present {
        run(git(root).args(["fetch", "--quiet", "origin", &commit]));
    }
    let changes = Changes::parse(&output(git(root).args([
        "diff",
        "-U0",
        "--no-renames",
        &commit,
        "--",
        "cli",
        "crates",
    ])));

    let here = match measured {
        Some(dir) => shards(Path::new(dir)),
        None => {
            let gate = Gate::new(root.to_path_buf(), release);
            gate.build(None);
            gate.measure(None);
            shards(&gate.target.join("shard"))
        }
    };
    let green = shards(&downloaded);
    let starts = starts(&here);
    for warning in changes.stale(&green, &here, &starts) {
        println!("warning: {warning}");
    }
    let then = changes.remap(&green, &starts);
    let mut here = here;
    let held = hold_to_ci(&then, &mut here);
    let mut now = then.clone();
    now.extend(here.clone());
    stop_everywhere(&then, &mut now, &here);
    let passed = check(root, &now, true);

    let (changed, unchanged): (Vec<_>, Vec<_>) = unreached(&then, &now)
        .into_iter()
        .partition(|(path, side)| changes.changed(path, side));
    let named = |sides: &[(String, Side)]| {
        sides
            .iter()
            .map(|(path, (_, span, _, side))| {
                let which = if *side == 0 { "true" } else { "false" };
                format!("\n  {path}:{}:{}, the {which} side", span[0], span[1])
            })
            .collect::<String>()
    };
    if !held.is_empty() {
        println!(
            "\nThis host takes these {} branch side(s) in unchanged lines, and CI run {id}'s \
             runner for this host didn't, so they count as untaken. A difference between this \
             machine and CI's runner does that, such as instruction counters only a physical Mac \
             has. A new test reaching them does too, and CI will count those:{}",
            held.len(),
            named(&held)
        );
    }
    if !unchanged.is_empty() {
        println!(
            "\nNo test takes these {} branch side(s), which CI run {id} took. This host's tests \
             took them there and don't here, so they count as untaken everywhere (a difference \
             between this machine and CI's can do that too):{}",
            unchanged.len(),
            named(&unchanged)
        );
    }
    if !changed.is_empty() {
        println!(
            "\nNo test here takes these {} branch side(s) in lines changed since {}. The other \
             platforms' shards measured the code before, so they can't say if those take them:{}",
            changed.len(),
            &commit[..9.min(commit.len())],
            named(&changed)
        );
        if !passed {
            println!(
                "\nIf the other platforms took every one of them, {} branches would be untested.",
                if fails_if_taken(root, &now, &here, &changed) {
                    "still more"
                } else {
                    "no more"
                }
            );
        }
    }
    if !here.keys().any(|host| host.contains("-linux")) {
        let (unvouched, sides) = changes.unvouched(root, &here);
        if !unvouched.is_empty() {
            println!(
                "\nThese {} changed line(s) may run on Linux alone, and no shard here is Linux's, \
                 so this verdict can't stand. Measure an aarch64 Linux shard (`--measure` \
                 there), put it beside this host's in one directory, and gate both with \
                 `--against-ci=<dir> --run={id}`:{}",
                unvouched.len(),
                unvouched
                    .iter()
                    .map(|(path, line, why)| format!("\n  {path}:{line}, {why}"))
                    .collect::<String>()
            );
            if passed || !fails_if_taken(root, &now, &here, &sides) {
                return Verdict::NeedsLinux;
            }
            println!(
                "\nEven if an aarch64 Linux shard took every side above, more branches would be \
                 untested, so this fails here."
            );
        }
    }
    if passed {
        Verdict::Passed
    } else {
        Verdict::Failed
    }
}

/// CI merge for PRs that skipped secondary platforms: remaps the secondary
/// platforms' shards from `run_id` onto `HEAD`, combines them with this run's
/// shards in `dir`, writes carried-over shards to `target/coverage/carried` so
/// downstream PRs can reuse them, and runs the gate.
pub(crate) fn merge_with_base(
    root: &Path,
    dir: &Path,
    run_id: &str,
    base_commit: Option<&str>,
) -> bool {
    let (id, run_commit) = green_run(root, Some(run_id));
    let commit = base_commit.unwrap_or(&run_commit);
    println!("merging secondary platforms from CI run {id}, of {commit}");
    let downloaded = download(root, &id);
    let present = git(root)
        .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !present {
        run(git(root).args(["fetch", "--quiet", "--depth=1", "origin", commit]));
    }
    let changes = Changes::parse(&output(git(root).args([
        "diff",
        "-U0",
        "--no-renames",
        commit,
        "--",
        "cli",
        "crates",
    ])));
    let here = shards(dir);
    let green = shards(&downloaded);
    let now = combine_with_base(&changes, &green, &here);
    write_carried(&crate::target(root).join("carried"), &now, &here);
    check(root, &now, true)
}

/// Remaps `green` onto `HEAD`, overlays `here`, and zeroes any side `here`
/// stopped taking across all platforms.
fn combine_with_base(
    changes: &Changes,
    green: &BTreeMap<String, Measured>,
    here: &BTreeMap<String, Measured>,
) -> BTreeMap<String, Measured> {
    let starts = starts(here);
    let then = changes.remap(green, &starts);
    let mut now = then.clone();
    now.extend(here.clone());
    stop_everywhere(&then, &mut now, here);
    now
}

/// Writes each carried-over secondary platform (present in `now` but not
/// `here`) as a `1/1` shard under `out/<host>/`.
fn write_carried(out: &Path, now: &BTreeMap<String, Measured>, here: &BTreeMap<String, Measured>) {
    let _ = std::fs::remove_dir_all(out);
    for (host, measured) in now {
        if here.contains_key(host) {
            continue;
        }
        let dir = out.join(host);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("coverage.txt"), measured.render()).unwrap();
        std::fs::write(dir.join("shard"), format!("{host} 1/1\n")).unwrap();
    }
}

fn git(root: &Path) -> Command {
    let mut git = Command::new("git");
    git.current_dir(root);
    git
}

/// Run `id` and its commit, or else the newest CI run whose `coverage` job
/// passed, of a commit `HEAD` contains. Another job failing doesn't make its
/// shards wrong, and the baseline may already hold what they measured. Main's
/// runs skip coverage for a tree its `land/*` pull request run passed, so
/// that's usually the pull request run of main's commit.
fn green_run(root: &Path, id: Option<&str>) -> (String, String) {
    let gh = || {
        let mut gh = Command::new("gh");
        gh.current_dir(root).arg("run");
        gh
    };
    let found = match id {
        Some(id) => output(
            gh().args(["view", id, "--json", "databaseId,headSha", "--jq"])
                .arg("\"\\(.databaseId) \\(.headSha)\""),
        ),
        None => output(gh().args([
            "list",
            "--workflow",
            "ci.yml",
            "--status",
            "completed",
            "--limit",
            "40",
            "--json",
            "databaseId,headSha",
            "--jq",
            ".[] | \"\\(.databaseId) \\(.headSha)\"",
        ])),
    };
    let coverage_passed = |id: &str| {
        let jq = "[.jobs[] | select(.name == \"coverage\") | .conclusion] | first";
        output(gh().args(["view", id, "--json", "jobs", "--jq", jq])).trim() == "success"
    };
    let contained = |commit: &str| {
        git(root)
            .args(["merge-base", "--is-ancestor", commit, "HEAD"])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let (id, commit) = found
        .lines()
        .filter_map(|line| line.trim().split_once(' '))
        .find(|(run, commit)| id.is_some() || (contained(commit) && coverage_passed(run)))
        .unwrap_or_else(|| {
            panic!(
                "no CI run of a commit HEAD contains whose coverage passed: `{}`",
                found.trim()
            )
        });
    (id.to_string(), commit.to_string())
}

/// The run's shards, downloaded once into `target/coverage/ci/<id>`.
fn download(root: &Path, id: &str) -> PathBuf {
    let ci = crate::target(root).join("ci");
    let dir = ci.join(id);
    if dir.exists() {
        return dir;
    }
    let partial = ci.join(format!("{id}.partial"));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).unwrap();
    run(Command::new("gh")
        .current_dir(root)
        .args(["run", "download", id, "-p", "coverage-shard-*", "-D"])
        .arg(&partial));
    std::fs::rename(&partial, &dir).unwrap();
    dir
}

/// Where the function of each condition this host measured starts, by file,
/// span and copy. A side the other platforms measured takes it, so a function
/// whose first line changed still keeps their counts.
type Starts = BTreeMap<(String, [u32; 4], u32), [u32; 2]>;

fn starts(here: &BTreeMap<String, Measured>) -> Starts {
    let mut starts = Starts::new();
    for (path, record) in here.values().flat_map(|m| &m.files) {
        for &(start, span, nth, _) in record.branches.keys() {
            starts.insert((path.clone(), span, nth), start);
        }
    }
    starts
}

/// One `@@ -a,b +c,d @@`: the old lines it replaces and the new ones, each as
/// start and count. A count of 0 starts at the line before.
#[derive(Clone, Copy)]
struct Hunk {
    old: (u32, u32),
    new: (u32, u32),
}

/// What `git diff -U0` changed, per file.
#[derive(Default)]
struct Changes {
    hunks: BTreeMap<String, Vec<Hunk>>,
    deleted: BTreeSet<String>,
    /// Files whose changed lines name `target_os = "linux"`.
    linux: BTreeSet<String>,
}

impl Changes {
    fn parse(diff: &str) -> Changes {
        let mut changes = Changes::default();
        let mut path = String::new();
        let mut header = false;
        for line in diff.lines() {
            if line.starts_with("diff --git ") {
                header = true;
            } else if let Some(old) = line.strip_prefix("--- a/").filter(|_| header) {
                path = old.to_string();
            } else if let Some(new) = line.strip_prefix("+++ ").filter(|_| header) {
                match new.strip_prefix("b/") {
                    Some(new) => path = new.to_string(),
                    None => {
                        changes.deleted.insert(path.clone());
                    }
                }
            } else if let Some(rest) = line.strip_prefix("@@ -") {
                header = false;
                let range = |text: &str| {
                    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
                    (start.parse().unwrap(), count.parse().unwrap())
                };
                let mut words = rest.split(' ');
                let old = range(words.next().unwrap());
                let new = range(words.next().unwrap().trim_start_matches('+'));
                changes
                    .hunks
                    .entry(path.clone())
                    .or_default()
                    .push(Hunk { old, new });
            } else if !header && line.contains("target_os = \"linux\"") {
                changes.linux.insert(path.clone());
            }
        }
        changes
    }

    /// Where old `line` of `path` is now, unless the diff changed it.
    fn line(&self, path: &str, line: u32) -> Option<u32> {
        let mut now = line;
        for hunk in self.hunks.get(path).into_iter().flatten() {
            let ((old, old_count), (new, new_count)) = (hunk.old, hunk.new);
            if (old..old + old_count).contains(&line) {
                return None;
            }
            // The first line after the hunk, before and after.
            let old_end = old + old_count.max(u32::from(old_count == 0));
            let new_end = new + new_count.max(u32::from(new_count == 0));
            if line >= old_end {
                now = line - old_end + new_end;
            }
        }
        Some(now)
    }

    /// Whether the diff wrote any line of the condition `side` is on.
    fn changed(&self, path: &str, (_, span, _, _): &Side) -> bool {
        self.hunks.get(path).into_iter().flatten().any(|hunk| {
            let (new, count) = hunk.new;
            (span[0]..=span[2]).any(|line| (new..new + count).contains(&line))
        })
    }

    /// Where a side measured at the old commit is now, unless the diff
    /// changed its condition. Its function starts where this host's copy of
    /// the condition says, or else where its old first line moved.
    fn side(&self, path: &str, (start, span, nth, side): Side, starts: &Starts) -> Option<Side> {
        let (from, to) = (self.line(path, span[0])?, self.line(path, span[2])?);
        if to - from != span[2] - span[0] {
            return None;
        }
        let span = [from, span[1], to, span[3]];
        let start = match starts.get(&(path.to_string(), span, nth)) {
            Some(&start) => start,
            None => [self.line(path, start[0])?, start[1]],
        };
        Some((start, span, nth, side))
    }

    /// Every platform's measurement, at the lines it has now.
    fn remap(
        &self,
        platforms: &BTreeMap<String, Measured>,
        starts: &Starts,
    ) -> BTreeMap<String, Measured> {
        let moved = |path: &str, record: &Record| Record {
            folded: record.folded,
            lines: record
                .lines
                .iter()
                .filter_map(|(&at, &hits)| Some((self.line(path, at)?, hits)))
                .collect(),
            branches: record
                .branches
                .iter()
                .filter_map(|(&side, &taken)| Some((self.side(path, side, starts)?, taken)))
                .collect(),
        };
        platforms
            .iter()
            .map(|(host, measured)| {
                let files = measured
                    .files
                    .iter()
                    .filter(|(path, _)| !self.deleted.contains(*path))
                    .map(|(path, record)| (path.clone(), moved(path, record)))
                    .collect();
                (host.clone(), Measured { files })
            })
            .collect()
    }

    /// The changed lines `here` can't vouch for and a Linux shard might, with
    /// why, and the branch sides among them: a branch side no shard here
    /// takes, and a line of code no shard here built, in a file none built or
    /// under a platform `cfg` (see [`platform_lines`]). The other platforms'
    /// shards measured the code before the change, so without a Linux shard
    /// such a side counts as untaken, and a branch built on Linux alone isn't
    /// counted at all. Code every platform builds alike runs the same on
    /// Linux, so a side no test here takes there is untested, even beside a
    /// platform `cfg` in the same file.
    fn unvouched(
        &self,
        root: &Path,
        here: &BTreeMap<String, Measured>,
    ) -> (Vec<(String, u32, String)>, Vec<Sided>) {
        let mut unvouched = BTreeSet::new();
        let mut sides = BTreeSet::new();
        for (path, hunks) in self.hunks.iter().filter(|(path, _)| counted(path)) {
            let Ok(source) = std::fs::read_to_string(root.join(path)) else {
                continue;
            };
            let records: Vec<&Record> = here.values().filter_map(|m| m.files.get(path)).collect();
            let taken = |side: &Side| {
                records
                    .iter()
                    .any(|r| r.branches.get(side).is_some_and(|&t| t > 0))
            };
            let spans = platform_lines(&source);
            let platform =
                |line: u32| records.is_empty() || spans.iter().any(|s| s.contains(&line));
            for side in records.iter().flat_map(|r| r.branches.keys()) {
                if self.changed(path, side) && !taken(side) && platform(side.1[0]) {
                    let which = if side.3 == 0 { "true" } else { "false" };
                    let why = format!("column {}: no test here takes the {which} side", side.1[1]);
                    unvouched.insert((path.clone(), side.1[0], why));
                    sides.insert((path.clone(), *side));
                }
            }
            let lines: Vec<&str> = source.lines().collect();
            for &Hunk {
                new: (new, count), ..
            } in hunks
            {
                for line in new..new + count {
                    let text = lines.get(line as usize - 1).map_or("", |l| l.trim());
                    let code = !text.is_empty() && !text.starts_with("//");
                    let built = records.iter().any(|r| {
                        r.lines.contains_key(&line) || r.branches.keys().any(|b| b.1[0] == line)
                    });
                    if code && !built && platform(line) {
                        let why = "built on no platform here".to_string();
                        unvouched.insert((path.clone(), line, why));
                    }
                }
            }
        }
        (unvouched.into_iter().collect(), sides.into_iter().collect())
    }

    /// Why CI's shards from the platforms not `here` are stale for this
    /// change, per file: its changed lines name `target_os = "linux"`, or it
    /// changed a branch side that only those platforms took.
    fn stale(
        &self,
        green: &BTreeMap<String, Measured>,
        here: &BTreeMap<String, Measured>,
        starts: &Starts,
    ) -> Vec<String> {
        let mut stale: BTreeMap<&str, &str> = self
            .linux
            .iter()
            .map(|path| (path.as_str(), "changes `target_os = \"linux\"` code"))
            .collect();
        let taken_here = |path: &str, side: &Side| {
            here.keys().any(|host| {
                green
                    .get(host)
                    .and_then(|m| m.files.get(path))
                    .and_then(|r| r.branches.get(side))
                    .is_some_and(|&taken| taken > 0)
            })
        };
        let theirs = green.iter().filter(|(host, _)| !here.contains_key(*host));
        for (path, record) in theirs.flat_map(|(_, m)| &m.files) {
            let changed = record.branches.iter().any(|(side, &taken)| {
                taken > 0 && self.side(path, *side, starts).is_none() && !taken_here(path, side)
            });
            if changed {
                stale
                    .entry(path)
                    .or_insert("changes a branch only the other platforms took");
            }
        }
        stale
            .into_iter()
            .map(|(path, why)| {
                format!("{path} {why}, so their shards from CI, measured before it, are stale")
            })
            .collect()
    }
}

/// The lines of `source` under a `target_os`, `target_env` or `target_vendor`
/// condition, which another platform may build or run differently: the item a
/// `#[cfg(..)]` names, through its `;` or closing brace, a whole file after
/// `#![cfg(..)]`, and the line of a `cfg!(..)` with any block it opens, `else`
/// blocks included. A `cfg_attr` changes no code, so it's left out.
fn platform_lines(source: &str) -> Vec<std::ops::RangeInclusive<u32>> {
    let bytes = source.as_bytes();
    let line_at = |at: usize| 1 + bytes[..at].iter().filter(|&&b| b == b'\n').count() as u32;
    let platform = |text: &[u8]| {
        let text = String::from_utf8_lossy(text);
        ["target_os", "target_env", "target_vendor"]
            .iter()
            .any(|key| text.contains(key))
    };
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        at = skip(bytes, at);
        let rest = &bytes[at.min(bytes.len())..];
        let (open, attribute) = if rest.starts_with(b"#![cfg(") {
            (2, None)
        } else if rest.starts_with(b"#[cfg(") {
            (1, Some(true))
        } else if rest.starts_with(b"cfg!(") {
            (4, Some(false))
        } else {
            at += 1;
            continue;
        };
        let end = close(bytes, at + open);
        if platform(&bytes[at..end]) {
            let last = match attribute {
                None => line_at(bytes.len()),
                Some(attribute) => line_at(extent(bytes, end, attribute)),
            };
            spans.push(line_at(at)..=last);
        }
        at = end;
    }
    spans
}

/// Past a comment or a string or character literal at `at`, or `at` itself.
fn skip(bytes: &[u8], at: usize) -> usize {
    let rest = &bytes[at..];
    let find = |from: usize, end: &[u8]| {
        (from..bytes.len())
            .find(|&i| bytes[i..].starts_with(end))
            .map_or(bytes.len(), |i| i + end.len())
    };
    if rest.starts_with(b"//") {
        find(at, b"\n") - 1
    } else if rest.starts_with(b"/*") {
        find(at + 2, b"*/")
    } else if rest.starts_with(b"\"") {
        let mut i = at + 1;
        while i < bytes.len() && bytes[i] != b'"' {
            i += if bytes[i] == b'\\' { 2 } else { 1 };
        }
        i + 1
    } else if rest.starts_with(b"'\\") {
        find(at + 3, b"'")
    } else if rest.len() > 2 && rest[0] == b'\'' && rest[2] == b'\'' {
        at + 3
    } else {
        at
    }
}

/// Just past the bracket that closes the one opened at `open`.
fn close(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    let mut at = open;
    while at < bytes.len() {
        let next = skip(bytes, at);
        if next != at {
            at = next;
            continue;
        }
        match bytes[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    bytes.len()
}

/// Where the code a condition ending at `from` covers ends: an attribute's
/// item at its `;` or closing brace, a `cfg!` at the end of its line unless it
/// opens a block there. A block followed by `else` goes on to the next one.
fn extent(bytes: &[u8], from: usize, attribute: bool) -> usize {
    let mut depth = 0i32;
    let mut at = from;
    while at < bytes.len() {
        let next = skip(bytes, at);
        if next != at {
            at = next;
            continue;
        }
        match bytes[at] {
            b'\n' if depth == 0 && !attribute => return at,
            b';' if depth == 0 => return at,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' if depth == 0 => return at,
            b')' | b']' => depth -= 1,
            b'}' => {
                depth -= 1;
                if depth < 0 {
                    return at;
                }
                if depth == 0 {
                    let after = bytes[at + 1..]
                        .iter()
                        .position(|b| !b.is_ascii_whitespace())
                        .map_or(bytes.len(), |i| at + 1 + i);
                    if !bytes[after..].starts_with(b"else") {
                        return at;
                    }
                }
            }
            _ => {}
        }
        at += 1;
    }
    bytes.len().saturating_sub(1)
}

/// Zeroes each side `here` takes that the same platform left untaken in
/// `then`, and returns them. `then` holds only unchanged lines, so this
/// machine taking a side CI's runner for it didn't is most likely a
/// difference between the two, which CI would never count. Without it, a
/// side only this machine takes hides an untested branch CI sees.
fn hold_to_ci(
    then: &BTreeMap<String, Measured>,
    here: &mut BTreeMap<String, Measured>,
) -> Vec<(String, Side)> {
    let mut held = Vec::new();
    for (host, measured) in here.iter_mut() {
        let Some(ci) = then.get(host) else { continue };
        for (path, record) in &mut measured.files {
            for (side, taken) in &mut record.branches {
                let untaken_on_ci = ci
                    .files
                    .get(path)
                    .and_then(|r| r.branches.get(side))
                    .is_some_and(|&t| t == 0);
                if *taken > 0 && untaken_on_ci {
                    *taken = 0;
                    held.push((path.clone(), *side));
                }
            }
        }
    }
    held
}

/// Takes each side `here`'s platforms took in `then` and don't now out of
/// every platform in `now`: a change that stops a side here most likely stops
/// it everywhere.
fn stop_everywhere(
    then: &BTreeMap<String, Measured>,
    now: &mut BTreeMap<String, Measured>,
    here: &BTreeMap<String, Measured>,
) {
    for (host, measured) in here {
        for (path, record) in &measured.files {
            for (side, _) in record.branches.iter().filter(|(_, &taken)| taken == 0) {
                let took = then
                    .get(host)
                    .and_then(|m| m.files.get(path))
                    .and_then(|r| r.branches.get(side))
                    .is_some_and(|&taken| taken > 0);
                if !took {
                    continue;
                }
                for other in now.values_mut() {
                    if let Some(taken) = other
                        .files
                        .get_mut(path)
                        .and_then(|r| r.branches.get_mut(side))
                    {
                        *taken = 0;
                    }
                }
            }
        }
    }
}

/// Whether the gate still fails on `now` with `sides` taken on the hosts
/// `here`.
fn fails_if_taken(
    root: &Path,
    now: &BTreeMap<String, Measured>,
    here: &BTreeMap<String, Measured>,
    sides: &[Sided],
) -> bool {
    let mut taken = now.clone();
    for (path, side) in sides {
        for host in here.keys() {
            let record = taken.get_mut(host).and_then(|m| m.files.get_mut(path));
            if let Some(count) = record.and_then(|r| r.branches.get_mut(side)) {
                *count = 1;
            }
        }
    }
    let baseline = Baseline::parse(
        &std::fs::read_to_string(root.join("coverage").join("compiler-branches.txt"))
            .unwrap_or_default(),
    );
    let hosts = taken.keys().cloned().collect();
    compare(&baseline, &Baseline::of(&hosts, &merge(&taken))).failed
}

/// The sides `now` leaves untaken that `then`, the same platforms before,
/// took or didn't have.
fn unreached(
    then: &BTreeMap<String, Measured>,
    now: &BTreeMap<String, Measured>,
) -> Vec<(String, Side)> {
    let taken = |platforms: &BTreeMap<String, Measured>| {
        let mut sides: BTreeMap<(String, Side), bool> = BTreeMap::new();
        for (path, record) in platforms.values().flat_map(|m| &m.files) {
            for (&side, &count) in &record.branches {
                *sides.entry((path.clone(), side)).or_default() |= count > 0;
            }
        }
        sides
    };
    let before = taken(then);
    taken(now)
        .into_iter()
        .filter(|(key, taken)| !taken && before.get(key) != Some(&false))
        .map(|(key, _)| key)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &str = "x86_64-unknown-linux-gnu";
    const MAC: &str = "aarch64-apple-darwin";
    const BUILD: &str = "cli/src/commands/build.rs";

    /// Two lines inserted after line 2, line 6 changed, lines 9 and 10
    /// deleted, and a file deleted.
    const DIFF: &str = "diff --git a/cli/src/commands/build.rs b/cli/src/commands/build.rs
index 1..2 100644
--- a/cli/src/commands/build.rs
+++ b/cli/src/commands/build.rs
@@ -2,0 +3,2 @@ fn a() {
+    let x = 1;
+    #[cfg(target_os = \"linux\")]
@@ -6 +8 @@ fn b() {
-    if old {
+    if new {
@@ -9,2 +10,0 @@ fn c() {
-    gone();
--- a/x
diff --git a/crates/js/src/gone.rs b/crates/js/src/gone.rs
deleted file mode 100644
--- a/crates/js/src/gone.rs
+++ /dev/null
@@ -1,3 +0,0 @@
-fn gone() {}
";

    /// A side of the only condition on `line`, in a function that starts on
    /// line 1.
    fn side(line: u32, side: u32) -> Side {
        ([1, 1], [line, 5, line, 9], 0, side)
    }

    /// One side per `(path, line, side, taken)`.
    fn measured(sides: &[(&str, u32, u32, u64)]) -> Measured {
        let mut measured = Measured::default();
        for &(path, line, which, taken) in sides {
            let record = measured.files.entry(path.to_string()).or_default();
            record.branches.insert(side(line, which), taken);
            record.lines.insert(line, taken);
        }
        measured
    }

    fn platforms(of: &[(&str, Measured)]) -> BTreeMap<String, Measured> {
        of.iter()
            .map(|(host, m)| (host.to_string(), m.clone()))
            .collect()
    }

    #[test]
    fn platform_lines_cover_the_code_a_platform_condition_names() {
        let source = "fn plain() {
    if a { b() }
}
fn sizes() {
    #[cfg(target_os = \"macos\")]
    const PAGES: i32 = 200;
    let s = \"#[cfg(target_os = \\\"linux\\\")] {\";
    // cfg!(target_os = \"linux\")
    let n = if cfg!(target_os = \"linux\") {
        17
    } else {
        20
    };
    let m = cfg!(target_env = \"gnu\") && a;
}
#[cfg(not(target_os = \"macos\"))]
mod os {
    fn f() -> char { '}' }
}
#[cfg_attr(target_os = \"linux\", inline)]
fn everywhere() {}
";
        assert_eq!(
            platform_lines(source),
            vec![5..=6, 9..=13, 14..=14, 16..=19]
        );
        assert_eq!(
            platform_lines("#![cfg(target_os = \"linux\")]\nfn f() {}\n"),
            vec![1..=3]
        );
    }

    #[test]
    fn a_line_moves_by_what_the_diff_inserted_and_deleted_before_it() {
        let changes = Changes::parse(DIFF);
        let at = |line| changes.line(BUILD, line);
        assert_eq!(
            (1..=12).map(at).collect::<Vec<_>>(),
            [
                Some(1),
                Some(2),
                Some(5),
                Some(6),
                Some(7),
                None,
                Some(9),
                Some(10),
                None,
                None,
                Some(11),
                Some(12)
            ]
        );
        assert_eq!(changes.line("cli/src/main.rs", 6), Some(6));
        assert!(changes.deleted.contains("crates/js/src/gone.rs"));
        assert_eq!(changes.linux, BTreeSet::from([BUILD.to_string()]));
        let gone = changes.remap(
            &platforms(&[(LINUX, measured(&[("crates/js/src/gone.rs", 1, 0, 1)]))]),
            &Starts::new(),
        );
        assert!(gone[LINUX].files.is_empty());
        assert!(changes.changed(BUILD, &side(4, 0)));
        assert!(changes.changed(BUILD, &side(8, 1)));
        assert!(!changes.changed(BUILD, &side(9, 1)));
    }

    #[test]
    fn a_condition_an_insertion_splits_is_dropped() {
        let changes = Changes::parse(DIFF);
        let none = Starts::new();
        // Lines 2 and 3 are 2 and 5 now.
        assert_eq!(
            changes.side(BUILD, ([1, 1], [2, 5, 3, 9], 0, 1), &none),
            None
        );
        assert_eq!(
            changes.side(BUILD, ([1, 1], [3, 5, 4, 9], 0, 1), &none),
            Some(([1, 1], [5, 5, 6, 9], 0, 1))
        );
    }

    #[test]
    fn a_condition_keeps_its_counts_when_its_functions_first_line_changes() {
        let changes = Changes::parse(DIFF);
        // A function that started on line 6, which changed, and starts on 7 now.
        let old = ([6, 1], [7, 5, 7, 9], 0, 0);
        assert_eq!(changes.side(BUILD, old, &Starts::new()), None);
        let starts = Starts::from([((BUILD.to_string(), [9, 5, 9, 9], 0), [7, 1])]);
        assert_eq!(
            changes.side(BUILD, old, &starts),
            Some(([7, 1], [9, 5, 9, 9], 0, 0))
        );
    }

    #[test]
    fn a_side_this_host_stopped_taking_is_named_where_it_is_now() {
        let changes = Changes::parse(DIFF);
        let green = platforms(&[
            (LINUX, measured(&[(BUILD, 4, 0, 1), (BUILD, 7, 0, 0)])),
            (MAC, measured(&[(BUILD, 7, 0, 3), (BUILD, 4, 1, 2)])),
        ]);
        // This host's run after the change: line 7 is line 9 now, and no test
        // takes it.
        let here = platforms(&[(MAC, measured(&[(BUILD, 9, 0, 0), (BUILD, 6, 1, 2)]))]);
        let then = changes.remap(&green, &starts(&here));
        let mut now = then.clone();
        now.extend(here.clone());
        assert_eq!(unreached(&then, &now), [(BUILD.to_string(), side(9, 0))]);
        assert_eq!(
            changes.stale(&green, &here, &starts(&here)),
            [
                "cli/src/commands/build.rs changes `target_os = \"linux\"` code, so their shards \
              from CI, measured before it, are stale"
            ]
        );
    }

    #[test]
    fn a_side_only_this_machine_takes_counts_as_untaken() {
        let then = platforms(&[
            (LINUX, measured(&[(BUILD, 4, 0, 0), (BUILD, 5, 0, 0)])),
            (MAC, measured(&[(BUILD, 4, 0, 0), (BUILD, 5, 0, 1)])),
        ]);
        // Line 6's side is new, so CI's runner can't vouch either way.
        let mut here = platforms(&[(
            MAC,
            measured(&[(BUILD, 4, 0, 7), (BUILD, 5, 0, 1), (BUILD, 6, 0, 1)]),
        )]);
        assert_eq!(
            hold_to_ci(&then, &mut here),
            [(BUILD.to_string(), side(4, 0))]
        );
        let branches = &here[MAC].files[BUILD].branches;
        assert_eq!(branches[&side(4, 0)], 0);
        assert_eq!(branches[&side(5, 0)], 1);
        assert_eq!(branches[&side(6, 0)], 1);
    }

    #[test]
    fn a_side_this_host_stops_taking_stops_everywhere() {
        let then = platforms(&[
            (LINUX, measured(&[(BUILD, 4, 0, 1), (BUILD, 5, 0, 1)])),
            (MAC, measured(&[(BUILD, 4, 0, 1)])),
        ]);
        let here = platforms(&[(MAC, measured(&[(BUILD, 4, 0, 0), (BUILD, 5, 0, 0)]))]);
        let mut now = then.clone();
        now.extend(here.clone());
        stop_everywhere(&then, &mut now, &here);
        // Line 5's side, which this host never took, is still Linux's.
        assert_eq!(now[LINUX].files[BUILD].branches[&side(4, 0)], 0);
        assert_eq!(now[LINUX].files[BUILD].branches[&side(5, 0)], 1);
        assert_eq!(unreached(&then, &now), [(BUILD.to_string(), side(4, 0))]);
    }

    #[test]
    fn a_change_to_a_branch_only_the_other_platforms_took_makes_them_stale() {
        const A: &str = "crates/js/src/a.rs";
        let changes = Changes::parse(
            "diff --git a/crates/js/src/a.rs b/crates/js/src/a.rs
--- a/crates/js/src/a.rs
+++ b/crates/js/src/a.rs
@@ -6 +6 @@
-    if old {
+    if new {
",
        );
        let here = platforms(&[(MAC, Measured::default())]);
        let stale = |linux: u64, mac: u64| {
            let green = platforms(&[
                (LINUX, measured(&[(A, 6, 0, linux)])),
                (MAC, measured(&[(A, 6, 0, mac)])),
            ]);
            changes.stale(&green, &here, &Starts::new())
        };
        assert_eq!(
            stale(1, 0),
            [
                "crates/js/src/a.rs changes a branch only the other platforms took, so their \
              shards from CI, measured before it, are stale"
            ]
        );
        assert!(stale(1, 1).is_empty());
        assert!(stale(0, 0).is_empty());
    }

    #[test]
    fn carried_secondary_shards_round_trip_through_nested_dir() {
        let changes = Changes::parse(DIFF);
        let green = platforms(&[
            (LINUX, measured(&[(BUILD, 1, 0, 1), (BUILD, 9, 0, 1)])),
            (MAC, measured(&[(BUILD, 1, 0, 1), (BUILD, 5, 0, 1)])),
        ]);
        let here = platforms(&[(LINUX, measured(&[(BUILD, 1, 0, 1), (BUILD, 7, 0, 1)]))]);
        let now = combine_with_base(&changes, &green, &here);
        assert!(now.contains_key(MAC));
        // Line 5 shifted to line 7 after the 2-line insertion at line 3.
        assert_eq!(now[MAC].files[BUILD].branches[&side(7, 0)], 1);

        let dir = std::env::temp_dir().join(format!("buri-cov-carried-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let carried = dir.join("coverage-shard-carried");
        write_carried(&carried, &now, &here);
        let loaded = shards(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(loaded.keys().collect::<Vec<_>>(), vec![&MAC.to_string()]);
        assert_eq!(loaded[MAC].files[BUILD].branches[&side(7, 0)], 1);
    }
}
