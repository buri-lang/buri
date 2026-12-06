//! What `buri format` prints, one case per decision it makes.
//!
//! Each case is a directory with two files. `input.buri` is source somebody
//! might have typed — usually badly laid out, sometimes already right — and
//! `expected.buri` is the one output the formatter is allowed to produce for
//! it. There is no third file, because there is nothing to configure: a
//! formatter with options has no single right answer, and this suite exists to
//! say that this one does.
//!
//! A case whose name begins with `textproto_` is a **build file** rather than
//! source — `BUILD.buri` and `REPO.buri` go through the other of the two
//! printers `buri format` has. Its `input.buri` is still called that, because
//! a case is two files with fixed names; the case's own name is what says which
//! dialect it is in, which is also the first thing a reader of the directory
//! listing wants to know.
//!
//! A case whose name begins with `signatures_` is a **standard-library
//! module** — `core/*`, where a `fn` may be declared without a body because the
//! backend supplies the operation. It is the same formatter and the same
//! layout; only the parser has to be told, and the case's name is how it is
//! told (`formatting::Dialect`).
//!
//! A case whose name begins with `recovery_` is source with a **syntax error**
//! in it, and its `expected.buri` pins what the formatter does about that: the
//! declaration that did not parse comes back byte for byte, everything around
//! it is laid out. Every other case's input must parse, and the harness says so
//! rather than quietly formatting a broken file.
//!
//! Four claims per case, each its own test so that a failure names which of
//! them broke:
//!
//! 1. `buri format` turns input into expected, byte for byte.
//! 2. `format(expected) == expected`. A shape that moves when it is formatted
//!    again is a *formatter* bug and is reported as one, rather than as an
//!    expectation somebody got wrong. A `recovery_` output does not parse, and
//!    is still a fixed point: a region is re-emitted as it stands.
//! 3. Every comment in the input is in the output, as a set — the leading
//!    import run is sorted, and a comment travels with the import it was
//!    written above, so the sequence may legally change and the set may not.
//! 4. Every token in the input is in the output, modulo the four things
//!    layout is allowed to change: a redundant parenthesis, an optional
//!    trailing comma, a block put around an expression body that will not fit
//!    beside its `=>`, and the order of the leading import run and of the
//!    names inside a clause.
//!
//! ```text
//! BURI_BLESS=1 cargo test -p buri --test formatting    # record expected.buri
//! ```
//!
//! Blessing rewrites `expected.buri` and never `input.buri`, so the question a
//! case asks is fixed and only the answer is recorded. Read the diff: blessing
//! without reading it is the one way this suite proves nothing.
//!
//! This tree is deliberately not part of the repository-wide corpus. An
//! `input.buri` is misformatted on purpose, so a suite that asked "is every
//! source in the repository already formatted" would be asking these files a
//! question they exist to answer no to. `language/corpus.rs` reaches its files through
//! two explicit lists of directories rather than by walking `cli/tests`, and
//! neither names this one — which is also why the guards those suites apply to
//! the corpus are applied here, per case, rather than assumed.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test code. The lint set in `Cargo.toml` pins a promise about the \
              toolchain — that no input panics it — and a harness that drives \
              the toolchain is not the toolchain. A test that unwraps fails on \
              the line that broke, which is what a test is for, and threading \
              `?` through an assertion buys nothing. `clippy.toml` exempts \
              `#[test]` functions already; this covers the helpers around them."
)]
mod harness;

#[path = "harness/mutation.rs"]
mod mutation;

#[path = "harness/pinned.rs"]
mod pinned;

use buri::build::textproto;
use buri::diagnostics::{FileId, SourceMap};
use buri::formatting::{formatted as laid_out, source, Dialect};
use harness::shape::{comment_shape, token_shape, Shape};
use harness::{case_dirs, tests_dir, Golden, Scratch};
use std::path::{Path, PathBuf};

/// The floor stops a mis-set path from turning the whole suite into a pass.
const FLOOR: usize = 60;

/// The same, for the generated corpus, which is a floor on the sampler rather
/// than on the path: a rule that stopped choosing cases would otherwise leave
/// a suite that passes by having nothing to run.
const GENERATED_FLOOR: usize = 400;

/// How many generated pairs are checked in.
///
/// **The one constant that scales the corpus.** The sampler fills every
/// coverage cell it can and then thins them round-robin to this many, so
/// raising it adds cases to the shapes that have more to say and lowering it
/// takes them away evenly. `BURI_BLESS=1 cargo test -p buri --test formatting`
/// rewrites the tree to match.
const GENERATED_TOTAL: usize = 1_000;

fn cases() -> Vec<PathBuf> {
    let mut all = case_dirs(&tests_dir().join("formatting"), "input.buri", FLOOR);
    all.extend(generated_cases());
    all
}

/// The generated pairs, written first if this run is a blessing one.
///
/// `cases()` is what every test in this file starts from, so generation hangs
/// off it rather than off a test of its own: `cargo test` runs test functions
/// in whatever order it likes, and a corpus that had to be regenerated by one
/// test before another read it would be a race.
fn generated_cases() -> Vec<PathBuf> {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        if std::env::var_os("BURI_BLESS").is_some() {
            write_generated_inputs();
        }
    });
    case_dirs(&generated_dir(), "input.buri", GENERATED_FLOOR)
}

fn generated_dir() -> PathBuf {
    tests_dir().join("formatting/generated")
}

fn name(dir: &Path) -> String {
    dir.file_name().unwrap().to_string_lossy().to_string()
}

/// Which of the two things `buri format` formats a case is about.
///
/// The command decides by file name — `BUILD.buri` and `REPO.buri` are
/// textproto, everything else is source — and a case cannot say it that way,
/// because every case's input is `input.buri`. So the case's own name says it,
/// which is also the first thing a reader of the directory listing wants to
/// know.
fn is_textproto(case: &str) -> bool {
    case.starts_with("textproto_")
}

/// Whether a case's input is deliberately broken.
///
/// The prefix is the whole of the permission, the way `textproto_` and `width_`
/// are: a case that does not announce itself must parse, so a case that stops
/// parsing by accident is still caught rather than silently becoming a recovery
/// case.
fn is_recovery(case: &str) -> bool {
    case.starts_with("recovery_")
}

/// Whether a case is a standard-library module rather than source.
///
/// The same rule the two prefixes above are: a case that does not announce
/// itself is source, so a `fn` that lost its body by accident is still a case
/// that does not parse rather than one that quietly becomes a signature list.
fn is_signatures(case: &str) -> bool {
    case.starts_with("signatures_")
}

/// Which parser a case's text is read by.
fn dialect(case: &str) -> Dialect {
    if is_signatures(case) {
        Dialect::Std
    } else {
        Dialect::Source
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()))
}

/// The formatter's output for one file, with every reason it might not have
/// one spelled out.
///
/// A case whose input does not parse is a mistake in the case rather than a
/// finding about the formatter, and it is worth saying so: `source` returns
/// `None` for that and for output it cannot vouch for, and those two want very
/// different fixes.
fn formatted(label: &str, path: &Path, text: &str) -> String {
    if is_textproto(label.split('/').next().unwrap_or_default()) {
        let parsed = textproto::parse(text, FileId(0));
        assert!(
            parsed.errors.is_empty(),
            "{label} does not read, so there is nothing to format.\n\
             A case's input must be a valid build file — badly laid out, not \
             broken: {:?}",
            parsed
                .errors
                .iter()
                .map(|e| e.message.clone())
                .collect::<Vec<_>>()
        );
        return textproto::print(&parsed.document);
    }
    let case = label.split('/').next().unwrap_or_default();
    let mut map = SourceMap::new();
    let id = map.add(label.to_string(), path.to_path_buf(), text.to_string());
    let parsed = if is_signatures(case) {
        buri::parsing::parser::parse_stdlib(text, id)
    } else {
        buri::parsing::parser::parse(text, id)
    };
    if !parsed.errors.is_empty() && !is_recovery(case) {
        let mut out = String::new();
        for e in &parsed.errors {
            out.push_str(&map.render(e, false));
        }
        panic!(
            "{label} does not parse, so there is nothing to format.\n\
             A case's input must be valid Buri — badly laid out, not broken. \
             Name it `recovery_…` if the mistake is the question it asks:\n{out}"
        );
    }
    if parsed.errors.is_empty() && is_recovery(case) {
        panic!(
            "{label} parses, so it is not a recovery case. A `recovery_…` case's \
             input has a syntax error in it, and its output is what the formatter \
             does about that."
        );
    }
    laid_out(text, dialect(case))
        .map(|f| f.text)
        .unwrap_or_else(|| {
            panic!(
                "{label} parses, but `format::source` refused its own output for it.\n\
             That means the output did not parse or lost a comment — a formatter \
             bug, and one this case has caught."
            )
        })
}

/// `token_shape` with the edits layout is allowed to make taken out.
///
/// A trailing comma is the formatter's to add and to drop, and so is a
/// parenthesis it can prove redundant. Braces go too, because a lambda body
/// and a match arm body that will not fit beside their `=>` are wrapped in the
/// block form the grammar already has — `e` and `{ e }` are the same
/// expression, and choosing between them is layout. Order goes because the
/// leading import run is sorted and so are the names inside a clause. A
/// number's leading zeros go, because `007` and `7` are the same literal.
///
/// What is left is the claim that no name, keyword, operator or literal was
/// invented or lost.
fn tokens(text: &str) -> Vec<Shape> {
    const LAYOUT: &[&str] = &["`,`", "`(`", "`)`", "`{`", "`}`"];
    let mut out: Vec<Shape> = token_shape(text)
        .into_iter()
        .filter(|s| !matches!(s, Shape::Token(t) if LAYOUT.contains(&t.as_str())))
        .map(|s| match s {
            Shape::Token(t) => Shape::Token(unpadded(&t)),
            other => other,
        })
        .collect();
    out.sort();
    out
}

/// A described number token without the zeros before its first digit, and
/// any other token as it is: "`007`" is "`7`", "`00.5`" is "`0.5`".
fn unpadded(token: &str) -> String {
    let Some(raw) = token.strip_prefix('`').and_then(|t| t.strip_suffix('`')) else {
        return token.to_string();
    };
    let prefixed = raw.len() > 1 && raw.starts_with('0') && raw.as_bytes()[1].is_ascii_alphabetic();
    if !raw.starts_with(|c: char| c.is_ascii_digit()) || prefixed {
        return token.to_string();
    }
    let whole = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '_'))
        .unwrap_or(raw.len());
    let digits = raw[..whole].trim_start_matches(['0', '_']);
    let digits = if digits.is_empty() { "0" } else { digits };
    format!("`{digits}{}`", &raw[whole..])
}

fn comments(text: &str) -> Vec<Shape> {
    let mut out = comment_shape(text);
    out.sort();
    out
}

/// What each declaration the parser could not read says, line by line with
/// trailing spaces off — the one whitespace the formatter never keeps.
///
/// Empty for every case whose input parses, which is all but the `recovery_`
/// ones, so the comparison is free where it has nothing to say.
fn region_text(text: &str) -> Vec<String> {
    buri::formatting::broken_regions(text)
        .into_iter()
        .filter_map(|(lo, hi)| text.get(lo..hi))
        .map(|slice| {
            slice
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

/// The output the case pins. When blessing, that is whatever the formatter
/// prints right now; otherwise it is what is on disk, so a hand-edited
/// `expected.buri` is held to the same standard as a recorded one.
fn expected(dir: &Path, from_input: &str) -> String {
    let path = dir.join("expected.buri");
    if std::env::var_os("BURI_BLESS").is_some() || !path.is_file() {
        return from_input.to_string();
    }
    read(&path)
}

/// Through `buri format` itself: every source case is a file in one scratch
/// repository, formatted by one run. A build file case stays in-process,
/// because a `BUILD.buri` in a repository is a package.
#[test]
fn formatting_produces_the_expected_output() {
    let mut g = Golden::new();
    let cases = cases();
    let repo = Scratch::repo("formatting-cases");
    for dir in &cases {
        let case = name(dir);
        if !is_textproto(&case) {
            repo.write(&scratch_path(&case), &read(&dir.join("input.buri")));
        }
    }
    let run = repo.run(&["format", "cases"]);
    run.ok();
    for dir in &cases {
        let case = name(dir);
        let input = dir.join("input.buri");
        // The in-process read says whether the case parses as its name claims.
        let in_process = formatted(&format!("{case}/input.buri"), &input, &read(&input));
        let out = if is_textproto(&case) {
            in_process
        } else {
            repo.read(&scratch_path(&case))
        };
        g.check(
            &dir.join("expected.buri"),
            &format!("{case}/expected.buri"),
            &out,
        );
        let named = run
            .all()
            .contains(&format!("{}: has a syntax error", scratch_path(&case)));
        if named != is_recovery(&case) {
            let says = if named { "says" } else { "never says" };
            g.fail(format!(
                "{case}: `buri format` {says} it has a syntax error"
            ));
        }
    }
    g.finish("formatting", cases.len());
}

/// Where a source case sits in the scratch repository. A standard-library case
/// is a platform's surface, the one file outside `core/*` read as one.
fn scratch_path(case: &str) -> String {
    if is_signatures(case) {
        format!("cases/{case}/platform.buri")
    } else {
        format!("cases/{case}.buri")
    }
}

/// Formatting an output again must not move it.
///
/// Its own test, because a fixed point that is not one is a different fault
/// from a wrong answer: the answer above may be exactly what somebody wanted
/// and still be a shape the formatter cannot reproduce from itself, which
/// would make `buri format` and `buri format --check` disagree forever.
#[test]
fn formatting_every_expected_output_is_stable() {
    let cases = cases();
    let mut failures = Vec::new();
    for dir in &cases {
        let case = name(dir);
        let input = dir.join("input.buri");
        let once = expected(
            dir,
            &formatted(&format!("{case}/input.buri"), &input, &read(&input)),
        );
        let twice = formatted(
            &format!("{case}/expected.buri"),
            &dir.join("expected.buri"),
            &once,
        );
        if twice != once {
            failures.push(format!(
                "{case}: formatting the output again changes it, so the shape is not a \
                 fixed point. This is a formatter bug, not a wrong expectation.\n\
                 once:\n{}\ntwice:\n{}",
                harness::indent(&once),
                harness::indent(&twice)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} unstable case(s):\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    eprintln!("formatting: {} outputs are fixed points", cases.len());
}

/// Nothing a case was written with is missing from what it prints.
/// Every `#` comment in a build file, sorted. A comment travels with the field
/// beneath it and the fields are reordered, so the set is what survives.
fn proto_comments(document: &textproto::Document) -> Vec<String> {
    fn walk(fields: &[textproto::Field], out: &mut Vec<String>) {
        for f in fields {
            out.extend(f.comments.iter().cloned());
            if let textproto::Value::Message(m, _) = &f.value {
                out.extend(m.trailing.iter().cloned());
                walk(&m.fields, out);
            }
        }
    }
    let mut out = document.trailing.clone();
    walk(&document.fields, &mut out);
    out.sort();
    out
}

/// Every leaf of a build file as `path = value`, sorted.
///
/// The textproto answer to `tokens`: reordering the fields is the whole point,
/// so the *set* of what the file says is what must not change. It catches a
/// field dropped, invented, renamed or given a different value.
fn proto_leaves(document: &textproto::Document) -> Vec<String> {
    fn value(v: &textproto::Value) -> String {
        match v {
            textproto::Value::Str(s, _) => format!("{s:?}"),
            textproto::Value::Int(n, _) => n.to_string(),
            textproto::Value::Ident(s, _) => s.clone(),
            textproto::Value::Message(..) => "{}".to_string(),
            textproto::Value::List(items, _) => {
                items.iter().map(value).collect::<Vec<_>>().join(",")
            }
        }
    }
    fn walk(fields: &[textproto::Field], path: &str, out: &mut Vec<String>) {
        for f in fields {
            let here = format!("{path}/{}", f.name);
            match &f.value {
                textproto::Value::Message(m, _) => walk(&m.fields, &here, out),
                v => out.push(format!("{here} = {}", value(v))),
            }
        }
    }
    let mut out = Vec::new();
    walk(&document.fields, "", &mut out);
    out.sort();
    out
}

#[test]
fn formatting_keeps_every_case_whole() {
    let cases = cases();
    let mut failures = Vec::new();
    for dir in &cases {
        let case = name(dir);
        let input_path = dir.join("input.buri");
        let input = read(&input_path);
        let once = expected(
            dir,
            &formatted(&format!("{case}/input.buri"), &input_path, &input),
        );

        if is_textproto(&case) {
            let (before, after) = (
                textproto::parse(&input, FileId(0)),
                textproto::parse(&once, FileId(0)),
            );
            for e in &after.errors {
                failures.push(format!("{case}: the output does not read: {}", e.message));
            }
            if proto_comments(&before.document) != proto_comments(&after.document) {
                failures.push(format!(
                    "{case}: the comments are not the same set before and after.\n                       before: {:?}\n  after:  {:?}",
                    proto_comments(&before.document),
                    proto_comments(&after.document)
                ));
            }
            if proto_leaves(&before.document) != proto_leaves(&after.document) {
                failures.push(format!(
                    "{case}: a field was invented, lost or changed. Layout may put the \
                     fields in the schema's order; it may not do this.\n                       before: {:?}\n  after:  {:?}",
                    proto_leaves(&before.document),
                    proto_leaves(&after.document)
                ));
            }
            continue;
        }

        // The output parses. `source` already refuses output that does not,
        // so this is here to say what would have gone wrong if it had.
        //
        // A `recovery_` output does not, by construction: it carries a region
        // the parser could not read, and re-reading it says so again. What is
        // asked of it instead is that the mistake did not spread — the same
        // number of errors, and every region byte for byte what was written.
        // That is the honest form of "it parses outside its regions", and the
        // stronger half of it: what the formatter did not understand, it did
        // not touch.
        let mut map = SourceMap::new();
        let id = map.add(
            format!("{case}/expected.buri"),
            dir.join("expected.buri"),
            once.clone(),
        );
        let parsed = buri::parsing::parser::parse(&once, id);
        if is_recovery(&case) {
            let before = buri::parsing::parser::parse(&input, FileId(0)).errors.len();
            if parsed.errors.len() != before {
                failures.push(format!(
                    "{case}: the input has {before} syntax error(s) and the output {}. \
                     Formatting must not invent one or lose one.",
                    parsed.errors.len()
                ));
            }
            if region_text(&input) != region_text(&once) {
                failures.push(format!(
                    "{case}: a region the formatter did not read came back changed.\n  \
                     before: {:?}\n  after:  {:?}",
                    region_text(&input),
                    region_text(&once)
                ));
            }
        } else {
            for e in &parsed.errors {
                failures.push(format!(
                    "{case}: the output does not parse:\n{}",
                    map.render(e, false)
                ));
            }
        }

        if comments(&input) != comments(&once) {
            failures.push(format!(
                "{case}: the comments are not the same set before and after.\n  \
                 before: {:?}\n  after:  {:?}",
                comments(&input),
                comments(&once)
            ));
        }
        if tokens(&input) != tokens(&once) {
            failures.push(format!(
                "{case}: a token was invented or lost. Layout may drop a redundant \
                 parenthesis, add or drop a trailing comma, drop an empty \
                 type-argument list, and reorder the leading import run; it may not \
                 do this.\n  before: {:?}\n  after:  {:?}",
                tokens(&input),
                tokens(&once)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} broken case(s):\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    eprintln!(
        "formatting: {} cases keep their comments and tokens",
        cases.len()
    );
}

/// Every line is inside the margin, except where a case is named for the fact
/// that it cannot be.
///
/// `width_*` is the exception and says so in its name: a string literal and a
/// comment are the author's text, and there is no shape a formatter can give a
/// ninety-column atom. Everything else that leaves this formatter fits.
///
/// A `recovery_` case is the same argument in a second place, and it is made
/// per line rather than per case: a line inside a region the formatter did not
/// read is the author's, and every line it did lay out still has to fit.
#[test]
fn formatting_stays_inside_the_margin() {
    const WIDTH: usize = 88;
    let mut failures = Vec::new();
    for dir in &cases() {
        let case = name(dir);
        if case.starts_with("width_") {
            continue;
        }
        let input = dir.join("input.buri");
        let once = expected(
            dir,
            &formatted(&format!("{case}/input.buri"), &input, &read(&input)),
        );
        let regions = buri::formatting::broken_regions_in(&once, dialect(&case));
        let mut at = 0usize;
        for line in once.lines() {
            let start = at;
            at = at.saturating_add(line.len()).saturating_add(1);
            if regions.iter().any(|(lo, hi)| start < *hi && at > *lo) {
                continue;
            }
            if line.chars().count() > WIDTH {
                failures.push(format!(
                    "{case}: a line is {} columns:\n{line}",
                    line.chars().count()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} line(s) over the margin:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Every build file checked into the repository is already what `buri format`
/// prints.
///
/// The paired cases above say what the printer does; this says the repository
/// agrees with it. Without it a build file drifts silently — nothing reads
/// `BUILD.buri` for its layout — until somebody runs `format --check` in CI and
/// finds two hundred files to review at once.
#[test]
fn every_checked_in_build_file_is_formatted() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            let n = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if n.starts_with('.') || n == "target" || n == "node_modules" {
                continue;
            }
            if p.is_dir() {
                walk(&p, out);
            } else if n == "BUILD.buri" || n == "REPO.buri" {
                out.push(p);
            }
        }
    }

    let root = tests_dir()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let mut files = Vec::new();
    walk(&root.join("cli/tests"), &mut files);
    walk(&root.join("cli/src"), &mut files);
    walk(&root.join("crates"), &mut files);
    files.sort();
    assert!(
        files.len() > 50,
        "expected the fixture repositories, found {}",
        files.len()
    );

    // The two the suite keeps deliberately misformatted, each as the question
    // its case asks: `format --check` has to have something to report.
    let deliberate = ["cli/tests/repositories/cli/format_check/repo/cmd/f/BUILD.buri"];

    let mut stale = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&root).unwrap().display().to_string();
        if deliberate.contains(&rel.as_str()) {
            continue;
        }
        let text = read(path);
        // A fixture carrying `{{…}}` placeholders is a harness template — the
        // case runner substitutes host-dependent facts before the file is ever
        // read as textproto (see harness/case.rs) — so the formatted claim is
        // about what the harness writes, not these bytes.
        if text.contains("{{") {
            continue;
        }
        let parsed = textproto::parse(&text, FileId(0));
        assert!(parsed.errors.is_empty(), "{rel} does not read");
        let printed = textproto::print(&parsed.document);
        if printed == text {
            continue;
        }
        if std::env::var_os("BURI_BLESS").is_some() {
            std::fs::write(path, printed).unwrap();
        } else {
            stale.push(rel);
        }
    }
    assert!(
        stale.is_empty(),
        "{} build file(s) are not formatted. `buri format` fixes every one of \
         them, and so does `BURI_BLESS=1 cargo test -p buri --test formatting`:\n  {}",
        stale.len(),
        stale.join("\n  ")
    );
}

/// A case is two files and no more. A stray third file is either a leftover or
/// somebody reaching for an option, and neither should sit here unremarked.
#[test]
fn formatting_cases_are_two_files() {
    for dir in &cases() {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "NOTES.md")
            .collect();
        // A blessing run writes a new case's `expected.buri` from another
        // test, in whatever order `cargo test` runs them.
        if std::env::var_os("BURI_BLESS").is_some() && names == ["input.buri"] {
            names.push("expected.buri".to_string());
        }
        names.sort();
        assert_eq!(
            names,
            vec!["expected.buri".to_string(), "input.buri".to_string()],
            "{} holds something other than the two files a case is made of \
             (a `NOTES.md` explaining a shape is allowed)",
            name(dir)
        );
    }
}

// ---------------------------------------------------------------------------
// The generated corpus
// ---------------------------------------------------------------------------

/// Where the sample starts. The same seed `recovery.rs` draws its invariant
/// population with, so a case pinned here is a case that population holds.
const BASE_SEED: u64 = 0x0B00_1A57_5EC0_4E27;

/// Every claim this suite makes about a `recovery_` case, asked of one
/// mutation before it is checked in.
///
/// A candidate that fails one of them is passed over for the next in its cell,
/// and the counts are printed: a corpus that had to skip a hundred candidates
/// to find its cases is saying something about the formatter, and the number
/// is where it says it. The margin is the only expected skip — a mutation can
/// put a string literal where the formatter has to lay it out, which is the
/// question `width_*` asks and not this one.
fn recordable(text: &str) -> Result<String, &'static str> {
    let before = buri::parsing::parser::parse(text, FileId(0)).errors.len();
    if before == 0 {
        return Err("the mutation left a program that parses");
    }
    let Some(out) = source(text) else {
        return Err("the formatter refused the file");
    };
    if source(&out).as_deref() != Some(out.as_str()) {
        return Err("formatting the output again moved it");
    }
    if buri::parsing::parser::parse(&out, FileId(0)).errors.len() != before {
        return Err("the output has a different number of syntax errors");
    }
    if region_text(text) != region_text(&out) {
        return Err("a region came back changed");
    }
    if comments(text) != comments(&out) || tokens(text) != tokens(&out) {
        return Err("a comment or a token was invented or lost");
    }
    let regions = buri::formatting::broken_regions(&out);
    let mut at = 0usize;
    for line in out.lines() {
        let start = at;
        at = at.saturating_add(line.len()).saturating_add(1);
        if regions.iter().any(|(lo, hi)| start < *hi && at > *lo) {
            continue;
        }
        if line.chars().count() > 88 {
            return Err("a line the formatter laid out is over the margin");
        }
    }
    Ok(out)
}

/// The mutations this corpus is made of, and why the others were passed over.
fn picks() -> (
    Vec<pinned::Pick>,
    std::collections::BTreeMap<&'static str, usize>,
) {
    let sources = mutation::corpus(&harness::repo_root());
    assert!(
        sources.len() > 100,
        "the seed corpus is not reachable: {}",
        sources.len()
    );
    let mut skipped: std::collections::BTreeMap<&'static str, usize> =
        std::collections::BTreeMap::new();
    let mut keep = |m: &mutation::Mutation| match recordable(&m.source) {
        Ok(_) => true,
        Err(why) => {
            *skipped.entry(why).or_default() += 1;
            false
        }
    };
    let picks = pinned::select(&sources, BASE_SEED, GENERATED_TOTAL, &mut keep);
    (picks, skipped)
}

/// Writes `generated/<case>/input.buri` for every case the sampler chose, and
/// deletes the directories it no longer chooses.
fn write_generated_inputs() {
    let dir = generated_dir();
    let (picks, skipped) = picks();
    let wanted: std::collections::BTreeSet<String> = picks.iter().map(|p| p.name.clone()).collect();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.filter_map(Result::ok) {
            let n = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() && !wanted.contains(&n) {
                std::fs::remove_dir_all(e.path()).unwrap();
            }
        }
    }
    for p in &picks {
        let case = dir.join(&p.name);
        std::fs::create_dir_all(&case).unwrap();
        write_if_moved(&case.join("input.buri"), &p.mutation.source);
        // The pair, not the input alone: a case is two files, and the tests
        // that say so run beside the one that records the outputs.
        let out = recordable(&p.mutation.source).unwrap();
        write_if_moved(&case.join("expected.buri"), &out);
    }
    eprintln!(
        "formatting: {} generated pairs written, passed over {skipped:?}",
        picks.len()
    );
}

/// nextest blesses each test in its own process, and every one of them writes
/// this tree, so a file is left alone unless its bytes moved.
fn write_if_moved(path: &Path, text: &str) {
    if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
        std::fs::write(path, text).unwrap();
    }
}

/// **Regenerating the corpus produces the files that are checked in.**
///
/// The pairs are blessed, and a blessed file is only as good as the question
/// it answers. This is that question written down: the sampler, run again from
/// the same seed over the same sources, chooses exactly these cases and writes
/// exactly these bytes. A case edited by hand, a case left behind by a
/// narrowed rule, and a corpus whose seed drifted all fail here.
///
/// The *outputs* are regenerated by the golden tests above, which recompute
/// every `expected.buri` and compare it — so between this test and those,
/// `BURI_BLESS=1 cargo test -p buri --test formatting` is a byte-for-byte
/// idempotent operation.
#[test]
fn the_generated_corpus_is_what_the_generator_writes() {
    // Through `cases()`, so that a blessing run has written the tree before
    // this reads it — the same reason generation hangs off `cases()` at all.
    let _ = cases();
    let (picks, skipped) = picks();
    let dir = generated_dir();
    let on_disk: std::collections::BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    let wanted: std::collections::BTreeSet<String> = picks.iter().map(|p| p.name.clone()).collect();
    let stale: Vec<&String> = on_disk.difference(&wanted).collect();
    let missing: Vec<&String> = wanted.difference(&on_disk).collect();
    assert!(
        stale.is_empty() && missing.is_empty(),
        "the generated corpus is not what the sampler chooses. \
         `BURI_BLESS=1 cargo test -p buri --test formatting` rewrites it.\n  \
         checked in and no longer chosen ({}): {:?}\n  chosen and not checked in ({}): {:?}",
        stale.len(),
        stale.iter().take(8).collect::<Vec<_>>(),
        missing.len(),
        missing.iter().take(8).collect::<Vec<_>>()
    );
    let mut differ = Vec::new();
    for p in &picks {
        let path = dir.join(&p.name).join("input.buri");
        if read(&path) != p.mutation.source {
            differ.push(p.name.clone());
        }
    }
    assert!(
        differ.is_empty(),
        "{} generated input(s) are not what the mutator writes: {:?}",
        differ.len(),
        differ.iter().take(8).collect::<Vec<_>>()
    );
    assert!(
        picks.len() >= GENERATED_FLOOR,
        "the sampler chose {} cases, and the floor is {GENERATED_FLOOR}",
        picks.len()
    );
    let rows = pinned::coverage(&picks);
    eprintln!(
        "formatting: {} generated pairs over {} shapes, passed over {skipped:?}\n{}",
        picks.len(),
        rows.len(),
        rows.iter()
            .map(|(row, n)| format!("  {row:<28} {n:>5} cases\n"))
            .collect::<String>()
    );
}
