//! The documentation's own tests.
//!
//! `docs/examples.rs` compiles what the documents *show*. This file
//! checks what the documents *are*: that every fence is scannable and tagged,
//! that every link resolves, and that the checked-in `crates/docs/src/docs/SPEC.md`
//! still matches what `buri docs assemble` produces.
use crate::hang::{Capped, CappedChild};
use crate::{pool, scanning, shard};
use buri::documentation::{assemble, markdown, topics};
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is <root>/cli.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// The `buri` binary, **under the runtime's test-mode heap check**.
///
/// `cli/tests/harness/mod.rs`'s section of the same name is the argument for
/// why every process a suite starts runs under it. This binary does not carry
/// the harness — it is about documents rather than about repositories — so the
/// two lines it needs are here, and every spawn in this file goes through them
/// rather than through `Command::new` so that there is nothing to remember.
///
/// `buri docs test` is the command in this file that runs Buri programs: it
/// compiles each transcript in the documentation and checks what it printed.
fn buri() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.env("BURI_RT_HEAP_CHECK", "1");
    cmd
}

/// Runs `buri` in `dir` and answers what it said, having first checked that no
/// Buri program it started leaked a block or reached a freed one.
pub fn ran(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = buri()
        .args(args)
        .current_dir(dir)
        .capped_output()
        .expect("the buri binary runs");
    heap_ok(&format!("buri {}", args.join(" ")), &out);
    out
}

/// Panics if the heap check has anything to say about a run.
///
/// The status, because a program run directly *is* the process the check
/// stopped; and the text, because a program `buri test` or `buri docs test` ran
/// is a child, and what comes back is the runner's exit code with the check's
/// sentence in its report.
fn heap_ok(what: &str, out: &std::process::Output) {
    let said =
        String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    let line = said
        .lines()
        .find(|l| l.contains("buri heap check:") && !l.contains("buri heap check: ok"));
    assert!(
        out.status.code() != Some(97) && line.is_none(),
        "`{what}` did not give back every block it allocated: {}\n{said}",
        line.unwrap_or("it exited 97, the heap-check status, and said nothing")
    );
}

/// Every markdown document the toolchain is responsible for that is not a
/// registered topic — the hand-written root `README.md` first among them.
///
/// Adding a document here is the one-line registration that subjects it to
/// every test in this file. The topics that are pages rather than
/// specification sections do not appear: `documents()` adds them from the
/// registry, because a topic that is a page rather than a section of an
/// assembled document would otherwise be checked by nothing.
const STANDALONE: &[&str] = &[
    "README.md",
    "crates/docs/src/docs/SPEC.md",
    "design/README.md",
    "design/non-goals.md",
    "cli/tests/README.md",
];

/// Every document these tests run over: the standalone files above, every
/// topic that is a page in its own right, and the prose half of each command's
/// reference page. `language/` topics are covered by `SPEC.md`, which is
/// byte-for-byte their concatenation.
///
/// The command pages are here because they are markdown a reader browses in
/// `crates/docs/src/docs/reference/cli/` like any other, and nothing else was checking
/// that their links still resolve — one of them had rotted.
fn documents() -> Vec<String> {
    let mut out: Vec<String> = STANDALONE.iter().map(|s| (*s).to_string()).collect();
    for t in topics::TOPICS {
        if t.kind != topics::Kind::Language {
            out.push(t.path());
        }
    }
    for c in buri::commands::COMMANDS {
        out.push(format!("crates/docs/src/docs/reference/cli/{}.md", c.name));
    }
    out
}

/// The one document whose links are still written from the repository root:
/// `crates/docs/src/docs/SPEC.md` and the `language/` topics it is assembled from say
/// `./crates/docs/src/docs/…` throughout. Resolving those where the file actually sits
/// would report every one of them as broken, which is a change to the language
/// reference rather than to this test. Everything else is checked where a
/// reader meets it.
const ROOT_RELATIVE: &[&str] = &["crates/docs/src/docs/SPEC.md"];

/// The assembled document a topic file is a section of, if it is one: a topic
/// met inside another file has its links written relative to *that* file,
/// unlike `build/tags`, which a reader meets where it is written. Only
/// `SPEC.md` is assembled, and its `language/` sections are covered through it
/// rather than one by one, so today this answers `None` for every document
/// below — it is the rule, not a case.
fn assembled_into(doc: &str) -> Option<&'static assemble::Document> {
    let topic = topics::TOPICS.iter().find(|t| t.path() == doc)?;
    assemble::document_of(topic)
}

fn read(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

#[test]
fn every_document_is_scannable() {
    let mut problems = Vec::new();
    for doc in &documents() {
        let text = read(doc);
        if let Some(line) = scanning::unterminated_fence(&text) {
            problems.push(format!("{doc}:{line}: this ``` is never closed"));
        }
        for f in markdown::fences(&text) {
            if let Err(msg) = markdown::parse_info(f.raw_info) {
                problems.push(format!("{doc}:{}: {msg}", f.line));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// A census, so that a scanner regression shows up as a changed count rather
/// than as every downstream suite passing vacuously over zero blocks.
#[test]
fn the_fence_census_is_what_we_think_it_is() {
    let mut buri = 0;
    let mut textproto = 0;
    let mut other = Vec::new();
    for doc in &documents() {
        for f in markdown::fences(&read(doc)) {
            match f.lang {
                "buri" => buri += 1,
                "textproto" => textproto += 1,
                "" => other.push(format!("{doc}:{}: fence with no language", f.line)),
                lang => other.push(format!("{doc}:{}: {lang}", f.line)),
            }
        }
    }
    assert!(
        buri >= 100,
        "only {buri} buri fences; the scanner is missing blocks"
    );
    assert!(textproto >= 20, "only {textproto} textproto fences");
    eprintln!(
        "buri: {buri}, textproto: {textproto}, other: {}",
        other.len()
    );
}

/// Every `[text](target)` and `[text](#anchor)` points at something real.
///
/// This is the cheapest staleness catch in the repository: a renamed heading
/// or a moved file breaks it immediately, and nothing else notices.
#[test]
fn every_link_resolves() {
    let root = repo_root();
    let mut broken = Vec::new();
    for doc in &documents() {
        let text = read(doc);
        let anchors: Vec<String> = scanning::headings(&text)
            .iter()
            .map(|h| scanning::slug(h.title))
            .collect();
        // A link resolves from wherever a reader meets the text. A topic
        // assembled into another file is met there, so its links are written
        // relative to that document's directory. Every other topic is a page
        // in its own right, read in `crates/docs/src/docs/` on GitHub, so its links
        // are relative to the directory the file sits in. One property, two
        // resolutions, and both of them the one the reader needs.
        let dir = if ROOT_RELATIVE.contains(&doc.as_str()) {
            root.clone()
        } else {
            match assembled_into(doc) {
                Some(document) => root.join(document.path).parent().unwrap().to_path_buf(),
                None => root.join(doc).parent().unwrap().to_path_buf(),
            }
        };

        for link in scanning::links(&text) {
            match &link.destination {
                scanning::Destination::External { .. } => {}
                scanning::Destination::Nowhere => {
                    broken.push(format!(
                        "{doc}:{}: `[{}]()` points nowhere",
                        link.line, link.text
                    ));
                }
                scanning::Destination::SameDocument { anchor } => {
                    if !anchors.contains(anchor) {
                        broken.push(format!(
                            "{doc}:{}: `#{anchor}` is not a heading in this document",
                            link.line
                        ));
                    }
                }
                scanning::Destination::File { path, anchor } => {
                    let target = dir.join(path);
                    if !target.exists() {
                        broken.push(format!("{doc}:{}: `{path}` does not exist", link.line));
                        continue;
                    }
                    let Some(anchor) = anchor.as_deref().filter(|_| path.ends_with(".md")) else {
                        continue;
                    };
                    let other = std::fs::read_to_string(&target).unwrap_or_default();
                    let other_anchors: Vec<String> = scanning::headings(&other)
                        .iter()
                        .map(|h| scanning::slug(h.title))
                        .collect();
                    if !other_anchors.iter().any(|a| a == anchor) {
                        broken.push(format!(
                            "{doc}:{}: `{path}` has no heading `#{anchor}`",
                            link.line
                        ));
                    }
                }
            }
        }
    }
    assert!(broken.is_empty(), "\n{}", broken.join("\n"));
}

/// The checked-in `SPEC.md` must be exactly what its topics assemble to. This
/// is the whole guarantee that there is one copy of every sentence: edit a
/// topic and forget to regenerate, and this fails.
#[test]
fn the_assembled_documents_are_not_stale() {
    let out = ran(
        &repo_root().join("crates/docs"),
        &["docs", "assemble", "--check"],
    );
    assert!(
        out.status.success(),
        "{}  Run `buri docs assemble` and commit the result.",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "no drift\n");
}

/// `buri docs assemble` writes the toolchain's own `SPEC.md`. In anyone
/// else's repository there is nothing for it to assemble, and it says so
/// rather than writing the toolchain's tree into theirs.
#[test]
fn assembling_is_refused_outside_the_toolchain_checkout() {
    let dir = std::env::temp_dir().join(format!("buri-assemble-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch repository");
    std::fs::write(dir.join("REPO.buri"), "").expect("its REPO.buri");
    for args in [
        &["docs", "assemble", "--check"][..],
        &["docs", "assemble"][..],
    ] {
        let out = ran(&dir, args);
        assert_eq!(out.status.code(), Some(2), "`buri {}`", args.join(" "));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "error: `buri docs assemble` must run inside the Buri repository\n"
        );
    }
    let written: Vec<_> = std::fs::read_dir(&dir)
        .expect("the scratch repository")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(written, ["REPO.buri"]);
}

/// In a checkout whose `SPEC.md` has drifted, `--check` names it and changes
/// nothing, `buri docs assemble` writes it back, and then neither finds drift.
/// The checkout is a scratch copy of its shape, so the real `SPEC.md` is never
/// written; without its `language/` directory it is no checkout at all.
#[test]
fn assembling_writes_back_what_drifted() {
    let dir = std::env::temp_dir().join(format!("buri-assemble-drift-{}", std::process::id()));
    let docs = dir.join("crates/docs/src/docs");
    std::fs::create_dir_all(&docs).expect("a scratch checkout");
    let spec = docs.join("SPEC.md");
    std::fs::write(&spec, "# An old specification\n").expect("a stale SPEC.md");
    let said = |args: &[&str]| {
        let out = ran(&dir, args);
        let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
        (out.status.code(), text(&out.stdout), text(&out.stderr))
    };

    let refused = said(&["docs", "assemble", "--check"]);
    assert_eq!(
        refused.0,
        Some(2),
        "a SPEC.md with no topics beside it is no checkout: {refused:?}"
    );

    std::fs::create_dir_all(docs.join("language")).expect("the topics' directory");
    assert_eq!(
        said(&["docs", "assemble", "--check"]),
        (
            Some(1),
            String::new(),
            "error: crates/docs/src/docs/SPEC.md is not what its topics assemble to\n  \
             = run `buri docs assemble` to regenerate it\n  \
             = edit the topics under crates/docs/src/docs, never the assembled file\n"
                .to_string()
        )
    );
    assert_eq!(
        std::fs::read_to_string(&spec).expect("SPEC.md"),
        "# An old specification\n"
    );

    assert_eq!(
        said(&["docs", "assemble"]),
        (
            Some(0),
            "wrote crates/docs/src/docs/SPEC.md\n".to_string(),
            String::new()
        )
    );
    let written = std::fs::read_to_string(&spec).expect("SPEC.md");
    for args in [
        &["docs", "assemble", "--check"][..],
        &["docs", "assemble"][..],
    ] {
        assert_eq!(
            said(args),
            (Some(0), "no drift\n".to_string(), String::new()),
            "`buri {}`",
            args.join(" ")
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(written, read("crates/docs/src/docs/SPEC.md"));
}

/// Outside any repository a page's examples each compile on their own, and
/// one that names a package has nothing to find it in.
#[test]
fn a_page_outside_a_repository_has_no_packages() {
    let dir = std::env::temp_dir().join(format!("buri-outside-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let page = "```buri\nexport fn one(): I64 {\n    1\n}\n```\n\n\
                ```buri package=//lib/money\nexport fn two(): I64 {\n    2\n}\n```\n";
    std::fs::write(dir.join("page.md"), page).expect("the page");
    let out = ran(&dir, &["docs", "test", "page.md"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "page.md:8: `package=//lib/money` needs a repository\n    \
         add `repo=...`, or run this inside the repository the package is in\n\
         1 example(s) do not do what the documentation says\n"
    );
}

/// A directory nobody can read is pages nobody checked: `buri docs test`
/// checks the pages it can reach and then fails, naming the directory, and so
/// does `buri format --check`.
#[test]
fn a_directory_that_cannot_be_read_fails_the_docs_test_and_the_format_check() {
    let dir = std::env::temp_dir().join(format!("buri-unreadable-{}", std::process::id()));
    let locked = dir.join("locked");
    std::fs::create_dir_all(&locked).expect("a scratch directory");
    std::fs::write(dir.join("REPO.buri"), "").expect("the repository");
    std::fs::write(
        dir.join("page.md"),
        "```buri\nexport fn one(): I64 {\n    1\n}\n```\n",
    )
    .expect("the page");
    std::fs::write(
        locked.join("page.md"),
        "```buri\nexport fn  two(): I64 { \"2\" }\n```\n",
    )
    .expect("a page");
    let closed = crate::restricted::restrict(&locked, 0o000);
    let tested = ran(&dir, &["docs", "test"]);
    let formatted = ran(&dir, &["format", "--check"]);
    drop(closed);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        (
            tested.status.code(),
            String::from_utf8_lossy(&tested.stderr).to_string()
        ),
        (
            Some(1),
            "error: cannot read locked: Permission denied (os error 13)\n".to_string()
        )
    );
    assert_eq!(
        (
            formatted.status.code(),
            String::from_utf8_lossy(&formatted.stdout).to_string()
        ),
        (
            Some(1),
            "cannot read locked: Permission denied (os error 13)\n".to_string()
        )
    );
}

/// In colour, a passing `buri docs test` dims the aside after its count.
#[test]
fn a_passing_docs_test_dims_its_aside_in_colour() {
    let dir = std::env::temp_dir().join(format!("buri-dimmed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    std::fs::write(dir.join("REPO.buri"), "").expect("the repository");
    std::fs::write(
        dir.join("page.md"),
        "```buri\nexport fn one(): I64 {\n    1\n}\n```\n",
    )
    .expect("the page");
    let tested = ran(&dir, &["docs", "test", "--color=always"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        (
            tested.status.code(),
            String::from_utf8_lossy(&tested.stdout).to_string()
        ),
        (
            Some(0),
            "1 example(s) in 1 document(s) compile\x1b[2m — and the ones that print \
             something were run\x1b[0m\n"
                .to_string()
        )
    );
}

/// Every file of `cli/tests/tutorial/` appears verbatim as a fence body of
/// the tutorial page. The harness already compiles the page's fences against
/// that repository, so a broken import fails on both sides — but a
/// comment-only divergence compiles happily in both places, and the page and
/// the repository quietly stop being the same program. Byte equality is the
/// other half of the invariant `cli/tests/tutorial/README.md` states.
#[test]
fn the_tutorial_page_and_its_repository_are_the_same_bytes() {
    let text = read("crates/docs/src/docs/getting-started/tutorial.md");
    let bodies: Vec<String> = markdown::fences(&text)
        .into_iter()
        .map(|f| f.body)
        .collect();
    let mut walk = vec![repo_root().join("cli/tests/tutorial")];
    let mut checked = 0usize;
    while let Some(dir) = walk.pop() {
        let entries =
            std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                // `.buri/` and `out/` are what running the repository leaves
                // behind; the fences show sources.
                if !name.starts_with('.') && name != "out" {
                    walk.push(path);
                }
            } else if name != "README.md" {
                let want = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
                assert!(
                    bodies.contains(&want),
                    "{} is not a fence body of tutorial.md.\n  The page and the repository \
                     have drifted; make them byte-for-byte again, whichever way is true.",
                    path.display()
                );
                checked += 1;
            }
        }
    }
    assert!(
        checked >= 11,
        "only {checked} files compared; the fixture has thinned"
    );
}

/// Every keyword the grammar names is a keyword the lexer has, and vice versa.
/// The grammar is hand-written and cannot be generated from the parser, so
/// this is what keeps the two honest about the one list they must share.
#[test]
fn every_grammar_keyword_is_a_keyword() {
    let grammar = topics::GRAMMAR;
    let mut missing = Vec::new();
    for keyword in buri::parsing::lexer::Keyword::ALL {
        let quoted = format!("\"{}\"", keyword.text());
        if !grammar.contains(&quoted) {
            missing.push(keyword.text());
        }
    }
    assert!(
        missing.is_empty(),
        "the grammar never mentions these keywords: {}",
        missing.join(", ")
    );
}

/// Every topic is served by the CLI under the id the registry gives it.
#[test]
fn every_topic_is_servable() {
    for source in buri::documentation::sources() {
        for entry in source.entries() {
            assert!(
                source.resolve(&entry.id).is_some(),
                "`{}` is listed but does not resolve",
                entry.id
            );
        }
    }
}

/// The manifest is the contract an agent reads before it asks for anything.
/// Every id it advertises must answer with exit 0 — otherwise the contract is
/// a lie and the agent's first request fails.
///
/// The ids are four tests, `every_manifest_id_is_fetchable::shard_0` to
/// `shard_3`, so nextest can run them side by side (`harness/shard.rs`).
fn manifest_shard(at: usize, count: usize) {
    let ids = manifest_ids();
    let mine = shard::of(&ids, at, count);

    // One process per id, as a user's agent would ask — but not one *at a
    // time*. The manifest advertises some two thousand pages and a debug
    // `buri docs` takes fifty milliseconds, so a sequential loop is minutes.
    // The work is independent and the assertion is per-id, so it goes through
    // the run's pool (`harness/pool.rs`) rather than being batched into one
    // invocation: what is being checked is that *a fresh process* answers,
    // and a batched form would no longer check it.
    let answered = pool::map(&mine, |id| {
        ran(&std::env::temp_dir(), &["docs", id, "--format=json"])
            .status
            .success()
    });
    let mut broken: Vec<&String> = mine
        .iter()
        .zip(answered)
        .filter(|(_, ok)| !ok)
        .map(|(id, _)| *id)
        .collect();
    broken.sort();
    assert!(
        broken.is_empty(),
        "the manifest advertises pages that do not exist: {broken:?}"
    );
}

shards! {
    every_manifest_id_is_fetchable(manifest_shard, manifest_id_count) =
        shard_0 shard_1 shard_2 shard_3;
}

fn manifest_id_count() -> usize {
    manifest_ids().len()
}

/// Every id `buri docs manifest` advertises, in its order.
fn manifest_ids() -> Vec<String> {
    let out = ran(&std::env::temp_dir(), &["docs", "manifest"]);
    assert!(out.status.success(), "`buri docs manifest` failed");
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.lines().count(), 1, "the manifest must be one line");

    let ids = ids_in(&text);
    assert!(
        ids.len() > 30,
        "the manifest advertises only {} pages",
        ids.len()
    );
    ids
}

/// `buri docs` has to work where there is no repository — that is most of
/// where an agent will run it.
#[test]
fn docs_work_outside_a_repository() {
    for args in [
        vec!["docs"],
        vec!["docs", "language/effects"],
        vec!["docs", "search", "effects"],
        vec!["docs", "grammar"],
    ] {
        let mut argv: Vec<&str> = args.clone();
        argv.push("--color=never");
        let out = ran(&std::env::temp_dir(), &argv);
        assert!(
            out.status.success(),
            "`buri {}` failed outside a repository",
            args.join(" ")
        );
        assert!(
            !out.stdout.is_empty(),
            "`buri {}` printed nothing",
            args.join(" ")
        );
    }
}

/// Search has to answer a question and not only a name.
///
/// Every query here is an incident from the transcripts that produced the
/// monorepo: an agent hand-wrote `compareInts` with `core/order.int` shipping,
/// copied a clock fixture between packages, and aligned columns with tab
/// characters after `padStart` had been printed into its own context. The
/// words it would have typed are the words below, and each one used to return
/// a page about something else — "compare ints" answered with a protobuf
/// varint encoder.
///
/// The assertion is that the page is *among* the results and that the line
/// offering it is a command that runs. Which of a dozen pages ranks first is a
/// judgement that will keep changing; leaving the answer out entirely is the
/// bug this pins.
#[test]
fn search_answers_an_intent_and_every_result_is_runnable() {
    for (query, want) in [
        (&["compare", "ints"][..], "core/order"),
        (&["compare", "ints"][..], "core/order.int"),
        (&["sort", "a", "list"][..], "core/list.sortBy"),
        (&["fixture"][..], "platform/effect/testing"),
        (&["pad"][..], "core/str.padStart"),
        (&["hex"][..], "core/bytes.toHex"),
        (&["ignore", "a", "result"][..], "core/result.ignore"),
        // A phrase in a title, a word that is a whole title, two words naming
        // one concept, and words that end in an `s` that isn't a plural.
        (
            &["your", "first", "program"][..],
            "getting-started/first-program",
        ),
        (&["installing"][..], "getting-started/installing"),
        (&["sort", "comparator"][..], "core/list.sortBy"),
        (&["address"][..], "core/actor.Address"),
        (&["its", "effects"][..], "language/effects"),
    ] {
        let mut argv: Vec<&str> = vec!["docs", "search"];
        argv.extend(query.iter().copied());
        argv.push("--color=never");
        let out = ran(&std::env::temp_dir(), &argv);
        assert!(
            out.status.success(),
            "`buri docs search {}` failed",
            query.join(" ")
        );
        let listing = String::from_utf8_lossy(&out.stdout).to_string();

        // Every result is offered as the command that reads it: the line opens
        // with `buri docs <id>` and then says what the page is.
        let offered: Vec<&str> = listing
            .lines()
            .filter_map(|l| l.strip_prefix("buri docs "))
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        assert!(
            offered.contains(&want),
            "searching `{}` should offer `buri docs {want}`, got:\n{listing}",
            query.join(" ")
        );

        // …and a command that is offered is a command that works. Running one
        // is what says the two halves agree: an id search prints and an id
        // `buri docs` accepts are the same id.
        let page = ran(&std::env::temp_dir(), &["docs", want, "--color=never"]);
        assert!(
            page.status.success(),
            "`buri docs {want}` was offered and does not run"
        );
        assert!(
            !page.stdout.is_empty(),
            "`buri docs {want}` printed nothing"
        );
    }
}

/// The same promise under `--format=json`, where an agent reads it: one
/// `command` per hit, spelled out rather than reassembled from the id.
#[test]
fn a_json_search_hit_carries_its_command() {
    let out = ran(
        &std::env::temp_dir(),
        &["docs", "search", "compare", "ints", "--format=json"],
    );
    assert!(out.status.success());
    let json = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(json.lines().count(), 1, "JSON output must be one line");
    assert!(
        json.contains("\"command\":\"buri docs core/order.int\""),
        "a hit does not carry its command:\n{json}"
    );
}

/// `cli/docs.md` shows a search and what it printed; the lines it shows are the
/// lines the search prints first, up to the `…` that stands for the rest.
#[test]
fn the_search_transcript_in_the_cli_page_is_what_search_prints() {
    let page =
        std::fs::read_to_string(repo_root().join("crates/docs/src/docs/reference/cli/docs.md"))
            .expect("the cli/docs page reads");
    let fence = markdown::fences(&page)
        .into_iter()
        .find(|f| f.body.starts_with("$ buri docs search "))
        .expect("cli/docs.md shows a `buri docs search` transcript");
    let mut lines = fence.body.lines();
    let command = lines.next().unwrap().strip_prefix("$ buri ").unwrap();
    let shown: Vec<&str> = lines.take_while(|l| *l != "…").collect();

    let mut argv: Vec<&str> = command.split_whitespace().collect();
    argv.push("--color=never");
    let out = ran(&std::env::temp_dir(), &argv);
    assert!(out.status.success(), "`buri {command}` failed");
    let printed = String::from_utf8_lossy(&out.stdout).to_string();
    let first: Vec<&str> = printed.lines().take(shown.len()).collect();
    assert_eq!(
        first, shown,
        "cli/docs.md's transcript of `buri {command}` is not what it prints:\n{printed}"
    );
}

/// A query of nothing but filler is searched as written rather than as
/// nothing. Which pages win is a judgement that will keep changing, so what
/// is held is that it answers, with commands.
#[test]
fn a_query_of_filler_still_answers() {
    let out = ran(
        &std::env::temp_dir(),
        &["docs", "search", "the", "--color=never"],
    );
    assert!(out.status.success(), "`buri docs search the` found nothing");
    let listing = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        listing.lines().any(|l| l.starts_with("buri docs ")),
        "no page offered:\n{listing}"
    );
}

/// The ids in one line of `buri docs` JSON, in order, without a JSON parser:
/// the toolchain has no dependencies, and the invariant matters more than
/// re-parsing its own output.
fn ids_in(json: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find("\"id\":\"") {
        rest = &rest[at + 6..];
        let end = rest.find('"').expect("an id is terminated");
        ids.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    ids
}

/// The front page as JSON: one line, one row per page, each with its kind,
/// id, title and summary, and every kind of page in it. The rows change with
/// every edit to the documentation, so it is their shape that is held.
fn index() -> String {
    let out = ran(&std::env::temp_dir(), &["docs", "--format=json"]);
    assert!(out.status.success(), "`buri docs --format=json` failed");
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn the_json_index_lists_every_page() {
    let json = index();
    assert_eq!(json.lines().count(), 1, "the index must be one line");
    assert!(
        json.starts_with("{\"topics\":[{\"kind\":") && json.ends_with("]}\n"),
        "{json}"
    );
    let rows = json.matches("{\"kind\":").count();
    for key in ["\",\"id\":", "\",\"title\":", "\",\"summary\":"] {
        assert_eq!(json.matches(key).count(), rows, "a row without `{key}`");
    }
    for kind in ["topic", "normative", "command", "error", "lint", "api"] {
        assert!(
            json.contains(&format!("{{\"kind\":\"{kind}\"")),
            "no `{kind}` page in the index"
        );
    }
    let ids = ids_in(&json);
    for topic in topics::TOPICS {
        assert!(
            ids.iter().any(|id| id == topic.id),
            "the index leaves out `{}`",
            topic.id
        );
    }
}

/// Every page that isn't one item of a library's API: the topics, the
/// commands, the diagnostics. The rendering is the same code for all of them.
fn pages() -> Vec<String> {
    ids_in(&index())
        .into_iter()
        .filter(|id| !id.contains('.'))
        .collect()
}

/// Every page of [`pages`] with what `buri docs <id> --format=markdown`
/// printed for it, one process per id.
///
/// Fetched once per test run (`sweep::once_per_run`) for the tests that read
/// the markdown: each runs in a process of its own, and fetching the pages
/// again would print the same bytes.
fn markdown_pages() -> &'static [(String, String)] {
    static PAGES: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    PAGES.get_or_init(|| {
        let said = crate::sweep::once_per_run("docs-markdown-pages", || {
            let ids = pages();
            let texts = pool::map(&ids, |id| {
                let page = ran(&std::env::temp_dir(), &["docs", id, "--format=markdown"]);
                String::from_utf8_lossy(&page.stdout).to_string()
            });
            // `<id bytes> <page bytes>\n<id><page>` per page
            ids.iter()
                .zip(texts)
                .map(|(id, text)| format!("{} {}\n{id}{text}", id.len(), text.len()))
                .collect()
        });
        let mut pages = Vec::new();
        let mut rest = said.as_str();
        while let Some((head, after)) = rest.split_once('\n') {
            let (id, text) = head.split_once(' ').expect("a page's header");
            let (id, text) = (id.parse().unwrap(), text.parse().unwrap());
            let (id_text, after) = after.split_at(id);
            let (page, after) = after.split_at(text);
            pages.push((id_text.to_string(), page.to_string()));
            rest = after;
        }
        pages
    })
}

/// `--color=always` changes a page by its escapes and nothing else: the same
/// words, the same lines, a heading's rule as long as the heading.
#[test]
fn colour_changes_nothing_but_the_escapes() {
    let pages = pages();
    let differ = pool::map(&pages, |id| {
        let plain = ran(&std::env::temp_dir(), &["docs", id, "--color=never"]);
        let colour = ran(&std::env::temp_dir(), &["docs", id, "--color=always"]);
        let colour = String::from_utf8_lossy(&colour.stdout).to_string();
        let stripped = strip_escapes(&colour);
        colour == stripped || stripped != String::from_utf8_lossy(&plain.stdout)
    });
    let mut broken: Vec<&String> = pages
        .iter()
        .zip(differ)
        .filter(|(_, d)| *d)
        .map(|(id, _)| id)
        .collect();
    broken.sort();
    assert!(
        broken.is_empty(),
        "these pages read differently in colour: {broken:?}"
    );
}

/// A hidden `# ` line is compiled and never shown, on a topic page and on a
/// library one alike.
#[test]
fn no_page_shows_a_hidden_line() {
    let mut broken: Vec<&String> = markdown_pages()
        .iter()
        .filter(|(_, page)| {
            markdown::fences(page)
                .iter()
                .filter(|f| f.lang == "buri")
                .any(|f| f.body.lines().any(|l| l == "#" || l.starts_with("# ")))
        })
        .map(|(id, _)| id)
        .collect();
    broken.sort();
    assert!(
        broken.is_empty(),
        "these pages show a hidden line: {broken:?}"
    );
}

/// The text with every `ESC [ … m` sequence taken out.
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find('m').map_or(rest.len(), |m| m + 1);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// `--dense` drops prose and keeps every fenced block verbatim, blank lines
/// and all: a dense page with its examples abridged would look complete and
/// not be.
#[test]
fn dense_keeps_every_example_verbatim() {
    let pages = markdown_pages();
    let abridged = pool::map(pages, |(id, full)| {
        let dense = ran(
            &std::env::temp_dir(),
            &["docs", id, "--format=markdown", "--dense"],
        );
        let dense = String::from_utf8_lossy(&dense.stdout).to_string();
        let bodies = |text: &str| {
            markdown::fences(text)
                .into_iter()
                .map(|f| f.body)
                .collect::<Vec<_>>()
        };
        dense.len() > full.len() || bodies(&dense) != bodies(full)
    });
    let mut broken: Vec<&String> = pages
        .iter()
        .zip(abridged)
        .filter(|(_, a)| *a)
        .map(|((id, _), _)| id)
        .collect();
    broken.sort();
    assert!(
        broken.is_empty(),
        "these pages lose an example under --dense: {broken:?}"
    );
}

/// An unknown topic is a bad invocation, not a failure of the thing asked
/// about, so it exits 2 and suggests something.
#[test]
fn an_unknown_topic_exits_two_with_a_suggestion() {
    let out = ran(
        &std::env::temp_dir(),
        &["docs", "language/effect", "--color=never"],
    );
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("language/effects"),
        "expected a suggestion, got:\n{err}"
    );
}

/// No document may name a flag the binary does not accept.
///
/// `--check-reproducible`, `query --output=proto`, and `lint --fix` were all
/// documented and all rejected by the parser. The command table is now the one
/// list of flags; this holds the prose to it.
#[test]
fn no_document_invents_a_flag() {
    let known: Vec<&str> = buri::commands::FLAGS.iter().map(|f| f.name).collect();
    let mut invented = Vec::new();
    for doc in &documents() {
        // `design/` is where the gaps are audited, so naming an absent flag is
        // the job of what is written there. `cli/tests/README.md` documents
        // `cargo`, not `buri`.
        if doc.starts_with("design/") || doc.as_str() == "cli/tests/README.md" {
            continue;
        }
        let text = read(doc);
        for (n, line) in text.lines().enumerate() {
            // A line that invokes `cargo` documents cargo's flags, not ours
            // (the install-from-source instructions in the guide).
            if line.trim_start().starts_with("cargo ") {
                continue;
            }
            // Everything after a bare `--` is passed to the program `buri run`
            // executes, so those are its flags and not ours.
            let mut rest = match line.split_once(" -- ") {
                Some((before, _)) => before,
                None => line,
            };
            while let Some(at) = rest.find("--") {
                let before = &rest[..at];
                rest = &rest[at + 2..];
                // A CSS custom property is not a command-line flag. `ui/style`
                // lowers a design token to `var(--cardlib-surface)`, and the
                // guide has to be able to write one down. `var(` is the whole
                // exemption: a flag is never spelled that way, so this cannot
                // hide one.
                if before.ends_with("var(") {
                    continue;
                }
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                // `--` alone (the passthrough marker) and prose em-dashes are
                // not flags.
                if name.len() < 3 || known.contains(&name.as_str()) {
                    continue;
                }
                invented.push(format!("{doc}:{}: `--{name}`", n + 1));
            }
        }
    }
    assert!(
        invented.is_empty(),
        "these flags are documented but not accepted by any command:\n{}",
        invented.join("\n")
    );
}

/// The pages an agent reads before it writes a suite: the shipped skills and
/// the testing guide.
const AGENT_TESTING_PAGES: &[&str] = &["crates/docs/src/docs/guides/testing.md"];

/// The two testing modules whose names those pages spell out, as
/// `<prefix>.<name>` — the prefix being what every one of them writes for
/// `import * as`.
const TESTING_MODULES: &[(&str, &str)] = &[
    ("assert", "core/testing/assert"),
    ("check", "core/testing/check"),
];

/// Every `assert.<name>` and `check.<name>` those pages write is a name the
/// module actually exports.
///
/// `buri-testing` carried a table row for `assert.fail(msg)` long after the
/// function was removed. Nothing caught it: the row is prose, and the suite
/// that compiles the documentation compiles fenced examples. The skill is the
/// first thing an agent reads, so the row cost a compile-and-fix cycle on the
/// first test anybody wrote that wanted to fail on purpose.
///
/// A denial is checked the other way round. "There is no `assert.fail`" is a
/// sentence the page has to be able to write, and it earns the same guarantee:
/// the name must be absent, so the sentence cannot outlive the removal it
/// describes either.
#[test]
fn every_assertion_the_agent_pages_name_exists() {
    let mut pages: Vec<(String, String)> = buri::commands::add::skills::SKILLS
        .iter()
        .map(|s| (format!("skill {}", s.name), s.text.to_string()))
        .collect();
    for doc in AGENT_TESTING_PAGES {
        pages.push(((*doc).to_string(), read(doc)));
    }

    let mut wrong = Vec::new();
    let mut checked = 0;
    for (prefix, module) in TESTING_MODULES {
        let exports = std_exports(module);
        assert!(
            exports.len() > 5,
            "`{module}` renders {} exports; is the scan still reading the source?",
            exports.len()
        );
        for (page, text) in &pages {
            for (n, line) in text.lines().enumerate() {
                for (name, denied) in member_mentions(line, prefix) {
                    checked += 1;
                    let at = format!("{page}:{}: `{prefix}.{name}`", n + 1);
                    match (exports.contains(&name), denied) {
                        (false, false) => {
                            wrong.push(format!("{at} — `{module}` exports no such name"));
                        }
                        (true, true) => {
                            wrong.push(format!("{at} — `{module}` does export it"));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    assert!(
        checked > 20,
        "only {checked} names were checked; are the pages still being read?"
    );
    assert!(
        wrong.is_empty(),
        "these pages name an assertion the module disagrees about:\n{}\n  \
         A page an agent reads before writing a suite is the one place a stale \
         name costs a compile-and-fix cycle on the first test.",
        wrong.join("\n")
    );
}

/// The names a standard library module exports, off its `export` lines. An
/// indented line is a body rather than a declaration, and a `//!` or `///`
/// line is a comment, so a top-level prefix is the whole rule.
fn std_exports(path: &str) -> std::collections::HashSet<String> {
    let module = buri::compiler::standard_library::MODULES
        .iter()
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("`{path}` is not a standard library module"));
    let mut out = std::collections::HashSet::new();
    for line in module.source.lines() {
        let Some(rest) = line.strip_prefix("export ") else {
            continue;
        };
        let rest = ["fn ", "let ", "struct ", "enum ", "type "]
            .iter()
            .find_map(|keyword| rest.strip_prefix(keyword))
            .unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            out.insert(name);
        }
    }
    out
}

/// Every `<prefix>.<name>` on one line, and whether the page wrote it as a
/// **denial** — "there is no `assert.fail`", in prose or in bold.
///
/// A name has to start immediately after the dot, which is what keeps the
/// sentence "the compiler will check." out of this: prose ends a `check` with
/// a space or a line break, never with an identifier.
fn member_mentions(line: &str, prefix: &str) -> Vec<(String, bool)> {
    let needle = format!("{prefix}.");
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = line[at..].find(&needle) {
        let start = at + found;
        let before = &line[..start];
        at = start + needle.len();
        // `core/testing/assert` and `list.check` are other words, not this one.
        if before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '/' || c == '.') {
            continue;
        }
        let name: String = line[at..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() || !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            continue;
        }
        at += name.len();
        out.push((name, denies(before)));
    }
    out
}

/// Whether the words in front of a mention deny it. Markdown emphasis and the
/// opening backtick are not words, so they come out first: "There is **no
/// `assert.fail`**" says `no` exactly as the unadorned sentence does.
fn denies(before: &str) -> bool {
    let words: String = before
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`'))
        .collect();
    let words = words.trim_end();
    words.ends_with(" no") || words.ends_with(" not") || words == "no"
}

/// `buri docs language/types | head` must not panic. A pipe closing early is the
/// reader saying it has enough, not an error — and it is the first thing
/// anybody does with a command that prints a page.
#[test]
fn a_closed_pipe_is_not_an_error() {
    use std::io::Read;
    use std::process::Stdio;

    for args in [
        vec!["docs", "language/types"],
        vec!["docs", "search", "match"],
        vec!["docs", "manifest"],
        vec!["docs"],
    ] {
        let mut child = buri()
            .args(&args)
            .arg("--color=never")
            .current_dir(std::env::temp_dir())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the buri binary runs");

        // Read a little, then drop the pipe while the child is still writing.
        let mut out = child.stdout.take().expect("stdout is piped");
        let mut head = [0u8; 64];
        let _ = out.read(&mut head);
        drop(out);

        let finished = child.capped_wait_with_output().expect("the child exits");
        let err = String::from_utf8_lossy(&finished.stderr);
        assert!(
            !err.contains("panicked"),
            "`buri {}` panicked when its reader went away:\n{err}",
            args.join(" ")
        );
    }
}

/// Every exported item in the standard library has a page, and the page is
/// built from the same AST the compiler checked.
#[test]
fn the_standard_library_reference_is_complete() {
    let mut map = buri::diagnostics::SourceMap::new();
    let analysis = buri::compiler::driver::analyze_stdlib(&mut map);
    assert!(
        !analysis.diagnostics.has_errors(),
        "the standard library must check"
    );
    let modules = buri::documentation::reference::from_loaded(
        &analysis.loaded,
        &buri::documentation::reference::std_filter,
    );

    let public = buri::compiler::standard_library::MODULES
        .iter()
        .filter(|m| !m.internal);
    assert_eq!(
        modules.len(),
        public.count(),
        "a module is missing from the reference"
    );
    let mut empty = Vec::new();
    for m in &modules {
        if m.items.is_empty() {
            empty.push(m.path.clone());
        }
    }
    assert!(empty.is_empty(), "these modules render no items: {empty:?}");
}

/// An internal standard-library module is the compiler's own: `buri docs`
/// neither lists it nor has a page for it or its functions, and a search
/// doesn't find it.
#[test]
fn buri_docs_leaves_out_internal_modules() {
    let dir = std::env::temp_dir();
    let index = ran(&dir, &["docs", "--color=never"]);
    let index = String::from_utf8_lossy(&index.stdout);
    assert!(
        index.contains("ui/style"),
        "the index lists no `ui/style`:\n{index}"
    );
    assert!(
        !index.contains("ui/style/classify"),
        "the index lists `ui/style/classify`:\n{index}"
    );

    for topic in ["ui/style/classify", "ui/style/classify.classify"] {
        let out = ran(&dir, &["docs", topic, "--color=never"]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains(&format!("there is no documentation topic `{topic}`")),
            "`buri docs {topic}` found a page:\n{}{said}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    let search = ran(&dir, &["docs", "search", "classify", "--color=never"]);
    let search = String::from_utf8_lossy(&search.stdout);
    assert!(
        !search.contains("ui/style/classify"),
        "a search finds `ui/style/classify`:\n{search}"
    );
}

/// Every conformance the source declares is on the module's page.
///
/// `derive Equal, Ordered, Show for Instant;` puts three methods on `Instant`, and
/// the page used to say nothing about any of them: the renderer read `impl`
/// blocks and walked past `derive` lines. A reader designing an enum with an
/// `Instant` payload read the page, concluded the type satisfied nothing, and
/// planned a hand-written `impl Equal` they did not need.
///
/// The walk is over the whole library rather than the one module, because a
/// renderer that cannot see a shape cannot see it anywhere — and it reads the
/// *source text* rather than the AST, because a test that asked the same AST
/// the renderer asks would agree with it about a declaration neither of them
/// saw.
#[test]
fn every_conformance_in_the_source_is_on_its_module_page() {
    let mut map = buri::diagnostics::SourceMap::new();
    let analysis = buri::compiler::driver::analyze_stdlib(&mut map);
    assert!(
        !analysis.diagnostics.has_errors(),
        "the standard library must check"
    );
    let modules = buri::documentation::reference::from_loaded(
        &analysis.loaded,
        &buri::documentation::reference::std_filter,
    );

    let mut missing = Vec::new();
    let mut checked = 0;
    for std_module in buri::compiler::standard_library::MODULES
        .iter()
        .filter(|m| !m.internal)
    {
        let m = modules
            .iter()
            .find(|m| m.path == std_module.path)
            .unwrap_or_else(|| panic!("`{}` has no page", std_module.path));
        let listed = conformances_on_the_page(&buri::documentation::reference::render(m));
        for (ty, satisfies) in declared_conformances(std_module.source) {
            checked += 1;
            if !listed.contains(&(ty.clone(), satisfies.clone())) {
                missing.push(format!("{}: {ty} satisfies {satisfies}", std_module.path));
            }
        }
    }
    assert!(
        checked > 100,
        "only {checked} conformances were checked; is the scan still reading the sources?"
    );
    missing.sort();
    assert!(
        missing.is_empty(),
        "these conformances are declared in the standard library and are on no page: \
         {missing:#?}.\n  A `derive` line is a conformance exactly as an `impl` block is, \
         and the page has to list the methods either one puts on the type."
    );
}

/// The `(type, trait)` pairs a module's source declares: one per trait named
/// on a `derive` line, one per `impl <trait> for <type>`. Both are top-level
/// declarations, so an indented line — and a line inside a `//!` or `///`
/// comment — is neither.
///
/// Conformances of a type the module keeps to itself are left out, because a
/// reference lists what is exported and nothing else.
fn declared_conformances(source: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in source.lines() {
        if let Some(rest) = line.strip_prefix("derive ") {
            let Some((traits, ty)) = rest.split_once(" for ") else {
                continue;
            };
            let ty = type_head(ty.trim().trim_end_matches(';'));
            for satisfies in traits.split(',') {
                out.push((ty.clone(), type_head(satisfies)));
            }
        } else if let Some(rest) = line.strip_prefix("impl") {
            // `impl<T> Show for Foo<T> {` — the parameters after `impl` belong
            // to the block rather than to either type.
            let rest = match rest.strip_prefix('<') {
                Some(generic) => match generic.split_once('>') {
                    Some((_, after)) => after,
                    None => continue,
                },
                None => rest,
            };
            // An inherent `impl Foo {` names no trait and promises nothing.
            let Some((satisfies, ty)) = rest.split_once(" for ") else {
                continue;
            };
            out.push((type_head(ty.trim_end_matches('{')), type_head(satisfies)));
        }
    }
    out.retain(|(ty, _)| exports_type(source, ty));
    out
}

/// Whether a module exports the type it named — `export struct Instant(…)`,
/// `export enum Order {`.
fn exports_type(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        for keyword in ["export struct ", "export enum "] {
            let Some(rest) = line.strip_prefix(keyword) else {
                continue;
            };
            let Some(after) = rest.strip_prefix(name) else {
                continue;
            };
            if !after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                return true;
            }
        }
        false
    })
}

/// The `(type, trait)` pairs a rendered page lists, off the `Duration.show —
/// via Show` headings that are how a page says a type conforms.
fn conformances_on_the_page(page: &str) -> std::collections::HashSet<(String, String)> {
    let mut out = std::collections::HashSet::new();
    for line in page.lines() {
        let Some(heading) = line.strip_prefix("### ") else {
            continue;
        };
        let Some((method, satisfies)) = heading.split_once(" — via ") else {
            continue;
        };
        let Some((owner, _)) = method.rsplit_once('.') else {
            continue;
        };
        out.insert((type_head(owner), type_head(satisfies)));
    }
    out
}

/// A type as its name alone. `Option<T>` and `Option` are the same type, and a
/// `derive` line, an `impl` head and a page each write it their own way.
fn type_head(written: &str) -> String {
    let written = written.trim();
    let head = written.split('<').next().unwrap_or(written).trim();
    head.rsplit('.').next().unwrap_or(head).trim().to_string()
}

/// The case from the issue, through the command a user runs: `Instant` and
/// `Monotonic` derive `Equal`, `Ordered` and `Show`, and the page has to say so the
/// way it already said `Duration.show`.
#[test]
fn a_derived_conformance_reaches_the_page_a_user_reads() {
    let out = ran(
        &std::env::temp_dir(),
        &["docs", "core/time", "--color=never"],
    );
    assert!(out.status.success(), "`buri docs core/time` failed");
    let page = String::from_utf8_lossy(&out.stdout);
    for want in [
        "Instant.compare — via Ordered",
        "Instant.equal — via Equal",
        "Instant.show — via Show",
        "Monotonic.compare — via Ordered",
        "Monotonic.equal — via Equal",
        "Monotonic.show — via Show",
        "Duration.compare — via Ordered",
        "Duration.equal — via Equal",
        "Duration.hash — via Hash",
        // The hand-written one, which was the only conformance the page ever
        // showed.
        "Duration.show — via Show",
    ] {
        assert!(
            page.contains(want),
            "`buri docs core/time` does not list `{want}`:\n{page}"
        );
    }
}

/// A `ui/node` builder takes one config struct, and that struct is private —
/// so its fields have nowhere to be learned unless the builder's own page
/// prints them. It does: the config struct's prose and its fields, with the
/// `///` on each field, land on the builder's page the way `ui/style.Shadow`
/// prints its own fields.
///
/// The fields checked here are the ones a reader gets wrong from a guess —
/// `Toggle.isOn` not `value`, `Dialog.isOpen` not `open`, `Image.alt` a plain
/// enum, `Picker.options` a list of pairs, and `spacer`'s `size` an `Option`.
#[test]
fn a_builder_page_prints_its_config_struct() {
    let cases: &[(&str, &[&str])] = &[
        (
            "ui/node.stack",
            &[
                "A container",
                "styles: [Style]",
                "children: [Node<C>]",
                "role: Option<Role>",
            ],
        ),
        (
            "ui/node.spacer",
            &["size: Option<Length>", "grows to push its siblings apart"],
        ),
        (
            "ui/node.toggle",
            &["isOn: Signal<Bool>", "on while it holds true"],
        ),
        (
            "ui/node.dialog",
            &["isOpen: Signal<Bool>", "Open while it holds true"],
        ),
        (
            "ui/node.image",
            &["alt: Alt", "What the picture is to a reader"],
        ),
        (
            "ui/node.picker",
            &[
                "options: [(Str, Node<C>)]",
                "one (key, content) pair per choice",
            ],
        ),
        (
            "ui/node.field",
            &["value: Signal<Str>", "isDisabled: Option<Prop<Bool>>"],
        ),
    ];
    for (topic, wants) in cases {
        let out = ran(&std::env::temp_dir(), &["docs", topic, "--color=never"]);
        assert!(out.status.success(), "`buri docs {topic}` failed");
        let page = String::from_utf8_lossy(&out.stdout);
        let words = page.split_whitespace().collect::<Vec<_>>().join(" ");
        for want in *wants {
            assert!(
                words.contains(want),
                "`buri docs {topic}` never prints `{want}`:\n{page}"
            );
        }
    }
}

/// The prose map and the library it maps, in lockstep.
///
/// A module's own page is *generated* — `buri docs core/list` and the site's
/// `reference/std/core/list` are both rendered from the source the compiler
/// checked, so no hand-written listing of items can drift from it. What is
/// still written by hand is
/// `crates/docs/src/docs/reference/standard-library.md`: the map over the top, which
/// says which modules there are and what each costs. That half *can* drift, in
/// exactly one way — a module lands and nothing on the map mentions it — and
/// this is the assertion that stops it. The check runs in both directions,
/// because a link to a source file that no longer backs a module is the same
/// bug seen from the other end. An internal module is the compiler's own, so
/// the map leaves it out.
#[test]
fn the_prose_map_names_every_module_and_no_others() {
    let root = repo_root();
    let page = read("crates/docs/src/docs/reference/standard-library.md");
    for module in buri::compiler::standard_library::MODULES
        .iter()
        .filter(|m| m.internal)
    {
        assert!(
            !page.contains(module.path),
            "the map names the internal module `{}`",
            module.path
        );
    }

    let mut missing = Vec::new();
    let mut unlinked = Vec::new();
    for module in buri::compiler::standard_library::MODULES
        .iter()
        .filter(|m| !m.internal)
    {
        if !page.contains(module.path) {
            missing.push(module.path);
            continue;
        }
        match std_source_file(&root, module.source) {
            Some(file) => {
                if !page.contains(&file) {
                    unlinked.push(module.path);
                }
            }
            None => panic!("`{}` has no source file", module.path),
        }
    }
    assert!(
        missing.is_empty(),
        "these modules exist and the standard library map never names them: {missing:?}.\n  \
         Add each to `crates/docs/src/docs/reference/standard-library.md` under the heading it \
         belongs to, with what it costs."
    );
    assert!(
        unlinked.is_empty(),
        "these modules are named on the map but not linked to their source: {unlinked:?}"
    );

    // The other direction: nothing on the map links at a file the library does
    // not ship, which is what a deleted or renamed module leaves behind.
    let shipped: std::collections::HashSet<String> = buri::compiler::standard_library::MODULES
        .iter()
        .filter_map(|m| std_source_file(&root, m.source))
        .filter_map(|link| link.strip_prefix("sources/").map(str::to_string))
        .collect();
    let mut stale = Vec::new();
    let mut rest = page.as_str();
    while let Some(at) = rest.find("sources/") {
        rest = &rest[at + "sources/".len()..];
        let end = rest.find(".buri").map(|i| i + ".buri".len());
        if let Some(end) = end {
            let named = &rest[..end];
            if named
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '_' || c == '.')
                && !shipped.contains(named)
            {
                stale.push(named.to_string());
            }
        }
    }
    stale.sort();
    stale.dedup();
    assert!(
        stale.is_empty(),
        "the map links at sources the library does not ship: {stale:?}"
    );
}

/// Where a module's text came from, as the map links it: `sources/http.buri`
/// for the standard library, `platforms/node/platform.buri` for a bundled
/// platform.
///
/// `MODULES` records what a module *is* and not where it was read from, and the
/// two do not follow one another — `core/net/http` is `sources/http.buri`. The
/// bytes are the only thing that cannot be wrong.
fn std_source_file(root: &std::path::Path, text: &str) -> Option<String> {
    let sources = root.join("crates/stdlib/src/compiler/standard_library/sources");
    for entry in std::fs::read_dir(&sources).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|x| x == "buri")
            && std::fs::read_to_string(&path).is_ok_and(|t| t == text)
        {
            return Some(format!("sources/{}", path.file_name()?.to_string_lossy()));
        }
    }
    for platform in buri::build::buildfile::PlatformName::BUNDLED.map(|p| p.name()) {
        let path = root.join(format!(
            "crates/stdlib/src/platforms/{platform}/platform.buri"
        ));
        if std::fs::read_to_string(&path).is_ok_and(|t| t == text) {
            return Some(format!("platforms/{platform}/platform.buri"));
        }
    }
    None
}

/// Every `///` on an exported standard library item ends up on its page. This
/// is what makes the doc comments load-bearing rather than decoration.
#[test]
fn documented_items_carry_their_documentation() {
    let mut map = buri::diagnostics::SourceMap::new();
    let analysis = buri::compiler::driver::analyze_stdlib(&mut map);
    let modules = buri::documentation::reference::from_loaded(
        &analysis.loaded,
        &buri::documentation::reference::std_filter,
    );
    let documented: usize = modules
        .iter()
        .flat_map(|m| &m.items)
        .filter(|i| !i.docs.is_empty())
        .count();
    assert!(
        documented > 20,
        "only {documented} items carry documentation; is `///` still attached?"
    );

    for m in &modules {
        assert!(!m.docs.is_empty(), "{} has no `//!` header", m.path);
        let page = buri::documentation::reference::render(m);
        for item in &m.items {
            for line in &item.docs {
                assert!(
                    page.contains(line.trim()),
                    "{}.{}'s documentation is not on its page: {line}",
                    m.path,
                    item.name
                );
            }
        }
    }
}

/// The same renderer, pointed at a repository, produces that repository's
/// public surface — following the re-exports in `lib.buri`, because the
/// re-export list *is* the API.
#[test]
fn a_workspace_library_renders_its_public_surface() {
    let out = ran(
        &repo_root().join("cli/tests/example"),
        &["docs", "//lib/money/lib.buri", "--format=markdown"],
    );
    assert!(
        out.status.success(),
        "`buri docs //lib/money/lib.buri` failed"
    );
    let page = String::from_utf8_lossy(&out.stdout);

    // Everything `lib.buri` re-exports, and nothing it deliberately withholds.
    for name in ["Cents", "fromCents", "fromDollars", "parse", "ParseError"] {
        assert!(page.contains(name), "the surface omits `{name}`:\n{page}");
    }
    assert!(
        !page.contains("toCents"),
        "`toCents` stops at the library boundary and must not be listed:\n{page}"
    );
    // A re-exported type brings its methods, because conformance travels with
    // the type.
    assert!(
        page.contains("Cents.add"),
        "methods of a re-exported type should be listed"
    );
}

/// A private type's `derive` is as private as the type: its methods stay off
/// the page, and the exported type's derive beside it still reaches it.
#[test]
fn a_derive_for_a_private_type_stays_off_the_page() {
    let dir = std::env::temp_dir().join(format!("buri-private-derive-{}", std::process::id()));
    let lib = dir.join("lib/shapes");
    std::fs::create_dir_all(&lib).expect("a scratch directory");
    std::fs::write(dir.join("REPO.buri"), "").expect("the repository");
    std::fs::write(
        lib.join("BUILD.buri"),
        "library {\n    sources: [\"shapes.buri\"]\n}\n",
    )
    .expect("the build file");
    std::fs::write(
        lib.join("shapes.buri"),
        "//! Shapes.\n\nexport struct Point {\n    x: Int,\n}\n\nstruct Hidden {\n    n: Int,\n}\n\n\
         derive Equal for Hidden;\nderive Equal for Point;\n",
    )
    .expect("the library");
    let out = ran(
        &dir,
        &["docs", "//lib/shapes/shapes.buri", "--format=markdown"],
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "`buri docs` failed");
    let page = String::from_utf8_lossy(&out.stdout);
    assert!(page.contains("Point.equal — via Equal"), "{page}");
    assert!(!page.contains("Hidden"), "{page}");
}

/// `//!` documents the module and may only appear before the first item.
#[test]
fn a_module_doc_comment_must_come_first() {
    let mut map = buri::diagnostics::SourceMap::new();
    let text = "//! fine\n\nexport fn a(): Int { 1 }\n\n//! too late\nexport fn b(): Int { 2 }\n";
    let file = map.add("x".to_string(), std::path::PathBuf::new(), text.to_string());
    let parsed = buri::parsing::parser::parse(map.text(file), file);
    assert!(
        parsed
            .errors
            .iter()
            .any(|d| d.message.contains("must come first")),
        "a late `//!` should be reported"
    );
    assert_eq!(
        parsed.module.tree.docs(parsed.module.docs),
        vec!["fine".to_string()]
    );
}

/// Every error page's reproduction still produces the code the page is about.
///
/// This is the invariant that makes the catalog worth having: a page that
/// describes an error the compiler no longer emits is worse than no page,
/// because it reads as current.
#[test]
fn every_error_page_is_provoked_by_its_own_example() {
    let mut paths = Vec::new();
    for e in buri::documentation::errors::ERRORS {
        let doc = format!("crates/docs/src/docs/reference/errors/{}.md", e.code);
        crate::examples::document(&repo_root(), &doc, e.text);
        paths.push(doc);
    }
    crate::examples::docs_test(&repo_root(), &paths);
}

/// Every lint page's example compiles, and `buri lint` reports the code its
/// fence names.
#[test]
fn every_lint_page_example_is_reported() {
    let mut paths = Vec::new();
    for l in buri::documentation::lints::LINTS {
        let doc = format!("crates/docs/src/docs/reference/lints/{}.md", l.code);
        crate::examples::document(&repo_root(), &doc, l.text);
        paths.push(doc);
    }
    crate::examples::docs_test(&repo_root(), &paths);
}

/// Every code the compiler can emit has a page, and every page names a code
/// the compiler can emit. Checked against the reject corpus, which is the set
/// of diagnostics we have a worked example of.
#[test]
fn the_catalog_and_the_compiler_agree() {
    let mut emitted = std::collections::BTreeSet::new();
    let dir = repo_root().join("cli/tests/reject");
    for entry in std::fs::read_dir(&dir).expect("the reject corpus exists") {
        let path = entry.expect("a corpus entry").path().join("expected.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            // No JSON parser here on purpose; the field is unambiguous.
            if let Some(at) = line.find("\"code\":\"") {
                let rest = &line[at + 8..];
                let end = rest.find('"').expect("a code is terminated");
                emitted.insert(rest[..end].to_string());
            }
        }
    }
    assert!(
        emitted.len() > 30,
        "only {} codes in the corpus",
        emitted.len()
    );

    let missing: Vec<&String> = emitted
        .iter()
        .filter(|c| buri::documentation::errors::find(c).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "the compiler emits codes with no page: {missing:?}"
    );
}

/// Every diagnostic in the reject corpus carries a code. An uncoded error is
/// one a reader cannot look up.
#[test]
fn every_rejected_program_names_the_rule_it_broke() {
    let mut uncoded = Vec::new();
    let dir = repo_root().join("cli/tests/reject");
    for entry in std::fs::read_dir(&dir).expect("the reject corpus exists") {
        let case = entry.expect("a corpus entry").path();
        let path = case.join("expected.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if !line.contains("\"code\":\"") {
                uncoded.push(format!("{}", case.file_name().unwrap().to_string_lossy()));
            }
        }
    }
    uncoded.sort();
    uncoded.dedup();
    assert!(
        uncoded.is_empty(),
        "these cases produce an uncoded diagnostic: {uncoded:?}"
    );
}

/// `buri docs test` gives any repository the whole documentation-testing
/// apparatus with nothing to configure: an example that imports the
/// repository's own packages just compiles, and one that prints something is
/// run and compared.
#[test]
fn a_repository_can_test_its_own_documentation() {
    // The monorepo's own pages are documentation this suite enforces, and they
    // are not compiled into anything — so a blessing run lays them out where
    // they live, before the copy below is taken.
    crate::examples::bless_documents_under(&repo_root(), "cli/tests/example");
    // A copy under `CARGO_TARGET_TMPDIR`, not the checked-in tree. The second
    // half of this test corrupts the README on purpose, and doing that in
    // place meant a panic between the write and the restore left a corrupted
    // tracked file in the working copy.
    let example = copy_of_the_example_monorepo();

    let ok = ran(&example, &["docs", "test", "--color=never"]);
    assert!(
        ok.status.success(),
        "`buri docs test` failed in the worked monorepo:\n{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let said = String::from_utf8_lossy(&ok.stdout);
    assert!(said.contains("compile"), "expected a summary, got: {said}");

    // And it fails when the documentation stops being true. The example's
    // README pins what its program prints; a wrong transcript must be caught.
    let readme = example.join("README.md");
    let original = std::fs::read_to_string(&readme).expect("the README exists");
    let broken = original.replace("a latte costs $4.50", "a latte costs $9.99");
    assert_ne!(
        broken, original,
        "the transcript this test perturbs has moved"
    );
    std::fs::write(&readme, &broken).expect("writing the README");

    let bad = ran(&example, &["docs", "test", "--color=never"]);

    assert_eq!(bad.status.code(), Some(1), "a wrong transcript must fail");
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        err.contains("prints something else"),
        "expected the transcript mismatch to be named:\n{err}"
    );
    let _ = std::fs::remove_dir_all(&example);
}

/// The worked monorepo, copied somewhere a test may write.
///
/// Named for this process, so two runs do not share a tree, and `.buri`/`out`
/// are skipped because they are build output rather than repository.
fn copy_of_the_example_monorepo() -> PathBuf {
    let to = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("buri-docs-example-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&to);
    copy_tree(&repo_root().join("cli/tests/example"), &to);
    to
}

pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("the scratch tree is creatable");
    for entry in std::fs::read_dir(from).expect("the source tree is readable") {
        let entry = entry.expect("a directory entry");
        let name = entry.file_name();
        if name == ".buri" || name == "out" || name == "target" {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if entry.file_type().expect("a file type").is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).expect("a file copies");
        }
    }
}

/// Every diagnostic code the compiler can emit is documented somewhere.
///
/// `documentation/errors.rs` has said this test exists since it was written; it did not.
/// The loop it closes is the one that matters — `every_error_page_is_provoked_by_its_own_example`
/// checks that each page describes a real error, and this checks the other
/// direction: that no error goes undescribed.
///
/// Two catalogues, because there are two kinds of diagnostic: an error, under
/// `reference/errors/` and registered in `documentation/errors.rs`, and a lint
/// finding, under `reference/lints/` and registered in `documentation/lints.rs`.
///
/// There is no third place. A prose table used to be allowed to stand in for a
/// page, and the CLI reference carried one; the catalogue now lives only in the
/// lints section, so a code is documented exactly where `buri docs <code>`
/// serves it from.
#[test]
fn every_emitted_code_is_documented() {
    let root = repo_root();
    let mut sources = Vec::new();
    rust_sources(&root.join("cli/src"), &mut sources);
    rust_sources(&root.join("crates"), &mut sources);
    assert!(
        sources.len() > 20,
        "only {} Rust sources found",
        sources.len()
    );

    let mut undocumented: Vec<String> = Vec::new();
    let mut found = 0;

    for path in &sources {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for code in codes_in(&text) {
            found += 1;
            let has_page = buri::documentation::errors::find(&code).is_some()
                || buri::documentation::lints::find(&code).is_some();
            if !has_page {
                undocumented.push(format!(
                    "{}: `{code}` is emitted and appears in neither catalogue",
                    path.strip_prefix(&root).unwrap_or(path).display()
                ));
            }
        }
    }
    undocumented.sort();
    undocumented.dedup();

    assert!(
        undocumented.is_empty(),
        "{} code(s) are emitted and documented nowhere:\n  {}\n\nAdd a page under \
         crates/docs/src/docs/reference/errors/ (and register it in documentation/errors.rs) for a \
         diagnostic one program can provoke, or one under crates/docs/src/docs/reference/lints/ \
         (registered in documentation/lints.rs) for a `buri lint` finding.",
        undocumented.len(),
        undocumented.join("\n  ")
    );
    // A scan that finds nothing passes vacuously.
    assert!(
        found > 50,
        "only {found} code sites found; the scan is not working"
    );
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            rust_sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The codes a Rust source attaches, read from `with_code`, `.code`, and the
/// `templated` constructor, whose first argument is the code its page is
/// named after. Textual on purpose: the alternative is a registry every call
/// site has to remember to use, which is the thing that drifts.
fn codes_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    // The quote is matched separately from the marker because rustfmt breaks a
    // long call after the `(`, which put `circular-dependency` on its own line and out of
    // sight of a `templated("` that had to be one piece.
    for marker in ["with_code(", ".code(", "templated("] {
        let mut rest = text;
        while let Some(i) = rest.find(marker) {
            rest = rest[i + marker.len()..].trim_start();
            let Some(quoted) = rest.strip_prefix('"') else {
                continue;
            };
            rest = quoted;
            if let Some(end) = rest.find('"') {
                let code = &rest[..end];
                if !code.is_empty() && code.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                    out.push(code.to_string());
                }
            }
        }
    }
    out
}

/// A topic's heading must carry the number `DOCUMENTS` pins for it. This is
/// what protects the `SPEC N.M` citations in `cli/src/` from a silent
/// renumber.
#[test]
fn every_section_number_is_pinned() {
    for doc in assemble::DOCUMENTS {
        for s in doc.sections {
            let topic = buri::documentation::topics::find(s.topic).expect("a section is a topic");
            let headings = scanning::headings(topic.text);
            let first = headings.first().expect("a topic has a heading");
            assert!(
                first.title.starts_with(&format!("{}. ", s.number)),
                "{} pins `{}` at section {}, but its heading reads `{}`",
                doc.path,
                s.topic,
                s.number,
                first.title
            );
        }
    }
}

/// A topic's registered title must be the heading a reader actually sees,
/// modulo the section number the specification carries. Otherwise the index
/// and the page disagree about what the page is called.
#[test]
fn every_title_matches_its_first_heading() {
    for t in topics::TOPICS {
        let headings = scanning::headings(t.text);
        let Some(h) = headings.first() else {
            panic!("`{}` has no heading", t.id);
        };
        let written = h
            .title
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.')
            .trim();
        let normalize = |s: &str| s.replace(['`', ':'], "").to_lowercase();
        assert!(
            normalize(written).starts_with(&normalize(t.title))
                || normalize(t.title).starts_with(&normalize(written)),
            "`{}` is titled `{}` but its heading reads `{written}`",
            t.id,
            t.title
        );
    }
}
