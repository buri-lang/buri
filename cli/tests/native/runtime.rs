//! The native runtime, driven the way a generated program drives it.
//!
//! What matters here is the **C ABI**: whether a caller that knows only
//! `cli/runtime/lib.rs`'s contract gets the answers the contract promises. A
//! `#[test]` inside the runtime cannot answer that — it agrees with the runtime
//! about Rust's own layout by construction, which is the thing under test.
//!
//! The runtime's own unit tests answer questions about Rust code rather than
//! about a C ABI. They run from `runtime-tests`, as `-p buri-rt-tests`.
//!
//! So the suite compiles a C driver against the embedded archive with `cc` and
//! runs it. `cc` is not a new requirement: the link step already drives the
//! platform C compiler (CODEGEN-STENCIL.md §12), so a machine that can build
//! a Buri artifact can build this driver.
//!
//! The four things it proves:
//!
//! 1. **The archive links.** A `buri_rt_*` symbol that is missing, or that has
//!    the wrong arity, is a link error here rather than a miscompile later.
//! 2. **The header is the header.** `rc`, `cap`, 16-byte alignment, the
//!    `IMMORTAL` sentinel, drop-glue dispatch, and a heap that returns to its
//!    starting size (MEMORY.md §2's leak property, on a corpus of one).
//! 3. **The abort messages match JavaScript byte for byte**, which
//!    `cli/tests/crash/` pins for the JavaScript backend and nothing pinned for
//!    the native one until now (VALUE-MODEL.md §12 row 14).
//! 4. **The host capabilities work**, including the byte forms, the write
//!    ordering between the buffered text stream and `writeBytes`, and the
//!    append/rename/sync sequence a write-ahead log commits through.
use crate::hang::{Capped, CappedChild};
use buri::compiler::backend::runtime_native::{declares, h3, net, ARCHIVE_NAME, AVAILABLE};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const DRIVER: &str = include_str!("driver.c");

/// A per-run directory under `CARGO_TARGET_TMPDIR`, so nothing is written
/// inside a checked-in tree.
///
/// Named by the process id, so two `cargo test` runs in two shells never write
/// into each other's files.
fn workspace() -> PathBuf {
    crate::sweep::once();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("runtime-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Build the driver once per test run, and hand every test the path to it.
///
/// `cc` on the driver plus a 6 MB archive is about a second. nextest runs each
/// test in a process of its own, so a build per process was a build per test.
/// The directory is named for the run (`sweep::run_name`). The first process
/// to take its lock builds, and every later one waits for the lock and finds
/// the driver built.
fn driver() -> &'static Path {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        crate::sweep::once();
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("runtime-driver-{}", crate::sweep::run_name()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = std::fs::File::options()
            .create(true)
            .append(true)
            .open(dir.join("lock"))
            .unwrap();
        lock.lock().unwrap();
        let binary = dir.join("driver");
        let built = dir.join("built");
        if built.exists() {
            return binary;
        }
        let archive = crate::shared::runtime_archive();
        let source = dir.join("driver.c");
        std::fs::write(&source, DRIVER).unwrap();

        // `build/link.rs`'s own driver and trailing arguments
        // (`shared::product_cc`). The archive this driver.c links against is
        // the one `cli/build.rs` built, and on Linux that is a musl archive —
        // so the old `-lpthread -ldl -lm` is not merely stale here, it is a
        // link against the wrong libc.
        let mut cc = crate::shared::product_cc();
        cc.arg("-std=c11")
            .arg("-O1")
            .arg("-o")
            .arg(&binary)
            .arg(&source)
            .arg(archive);
        cc.args(crate::shared::product_link_args());
        let out = cc.capped_output().unwrap();
        assert!(
            out.status.success(),
            "cc failed to link the driver against {ARCHIVE_NAME}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        crate::sweep::kept::settle(&binary);
        std::fs::write(&built, "").unwrap();
        binary
    })
}

fn run(args: &[&str]) -> Output {
    run_with(args, &[], "")
}

fn run_with(args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    run_command(driver_command(args), args, env, stdin)
}

/// The driver with the heap check off, whatever the suite's own environment
/// says.
///
/// For the rows that pin what an *unchecked* program does: a process that
/// inherited `BURI_RT_HEAP_CHECK=1` from a person running the whole suite
/// under it would otherwise answer a different question.
fn run_unchecked(args: &[&str]) -> Output {
    let mut cmd = driver_command(args);
    cmd.env_remove("BURI_RT_HEAP_CHECK")
        .env_remove("BURI_RT_HEAP_REPORT");
    run_command(cmd, args, &[], "")
}

/// The heap check's canaries break the rules on purpose, so they run bare.
/// Memcheck would report each bug, and its allocator hides it from the check.
const CANARIES: &[&str] = &[
    "heap-leak",
    "heap-use-after-free",
    "heap-double-free",
    "heap-write-after-free",
];

/// The driver for `args`, under Valgrind when asked, unless it's a canary.
fn driver_command(args: &[&str]) -> Command {
    match args.first() {
        Some(mode) if CANARIES.contains(mode) => Command::new(driver()),
        _ => crate::shared::program(driver(), "the runtime driver"),
    }
}

fn run_command(mut cmd: Command, args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    {
        use std::io::Write;
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(stdin.as_bytes()).unwrap();
    }
    child.capped_wait_with_output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Every host we build a runtime for runs these; the rest have nothing to run.
fn skip() -> bool {
    if !AVAILABLE {
        return crate::ci::missing(
            "runtime_native",
            "no runtime archive was built for this host, so there is nothing to link a driver \
             against",
        );
    }
    false
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The test-mode heap check, and that it can fail
// ---------------------------------------------------------------------------
//
// **A net nobody has seen fire is a net nobody should trust.** The heap check
// in `cli/runtime/memory.rs` is what makes "every block was freed" an
// invariant of every program this whole domain runs — `shared::ran` sets
// `BURI_RT_HEAP_CHECK` for all of them — and a check that quietly stopped
// working would look, from every one of those suites, exactly like a corpus
// with nothing wrong in it.
//
// So the five modes below are the canaries, driven from C because a Buri
// program cannot express any of them: the language has no spelling for
// "allocate this and never release it", and none for reading a block after
// freeing it. Each is run twice — with the check on, where it must stop the
// process with the runtime's own message, and with it off, where the program
// must be exactly the program it was.

/// The status `cli/runtime/memory.rs`'s heap check exits with.
const HEAP_CHECK_STATUS: i32 = 97;

/// The environment a checked run is made in: the audit and the quarantine.
const CHECKED: &[(&str, &str)] = &[("BURI_RT_HEAP_CHECK", "1")];

/// The audit alone, for the two rows that separate the layers: an *under*
/// decrement is a leak and the audit sees it with no quarantine at all, and an
/// *over* decrement is invisible to the audit and is exactly what the
/// quarantine is for.
const AUDIT_ONLY: &[(&str, &str)] = &[("BURI_RT_HEAP_CHECK", "leak")];

/// A block allocated and never freed stops the process, and says how many.
#[test]
fn the_heap_check_reports_a_leak() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-leak"], CHECKED, "");
    assert_eq!(
        out.status.code(),
        Some(HEAP_CHECK_STATUS),
        "stderr:\n{}",
        stderr(&out)
    );
    assert_eq!(stdout(&out).trim_end(), "allocated");
    assert!(
        stderr(&out).contains("buri heap check: leak: 1 block(s) and 64 byte(s)"),
        "the message did not name the leak:\n{}",
        stderr(&out)
    );
    // The *audit* is the layer that catches this one, and it catches it with
    // no quarantine: a leak is an under-decrement, and there is nothing for a
    // freed block to be poisoned into.
    let audited = run_with(&["heap-leak"], AUDIT_ONLY, "");
    assert_eq!(audited.status.code(), Some(HEAP_CHECK_STATUS));
}

/// A reference operation on a freed block stops the process where it happened.
#[test]
fn the_heap_check_reports_a_use_after_free() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-use-after-free"], CHECKED, "");
    assert_eq!(
        out.status.code(),
        Some(HEAP_CHECK_STATUS),
        "stderr:\n{}",
        stderr(&out)
    );
    // It stopped *inside* the `incref`, so the line after it never printed.
    assert_eq!(stdout(&out).trim_end(), "freed");
    assert!(
        stderr(&out).contains(
            "use after free: `incref` was called on a block that was already \
                               freed"
        ),
        "the message did not name the operation:\n{}",
        stderr(&out)
    );
    // And this is the row that says the two layers are not one layer: the
    // audit alone cannot see this, because the block *was* freed and the
    // counts balance. Only the quarantine can tell that something reached it
    // afterwards.
    //
    // What the audit-only run *does* is deliberately not pinned. With no
    // quarantine the block has gone back to the allocator, its header is the
    // free list's, and an `incref` through it is undefined — it may run to the
    // end or take the process down, by the allocator and by the day. The
    // assertion is the one thing that is defined: whatever happens, it is not
    // this section reporting a defect.
    let audited = run_with(&["heap-use-after-free"], AUDIT_ONLY, "");
    assert_ne!(
        audited.status.code(),
        Some(HEAP_CHECK_STATUS),
        "the audit alone must not see an over-decrement; that is the quarantine's half"
    );
}

/// A block freed twice is named as a double free rather than corrupting a
/// free list.
#[test]
fn the_heap_check_reports_a_double_free() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-double-free"], CHECKED, "");
    assert_eq!(
        out.status.code(),
        Some(HEAP_CHECK_STATUS),
        "stderr:\n{}",
        stderr(&out)
    );
    assert_eq!(stdout(&out).trim_end(), "freed");
    assert!(
        stderr(&out).contains(
            "use after free: `free` was called on a block that was already \
                               freed"
        ),
        "the message did not name the operation:\n{}",
        stderr(&out)
    );
}

/// A **write** through a stale pointer is caught by the poison, which is the
/// half of the quarantine no count can answer.
#[test]
fn the_heap_check_reports_a_write_after_free() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-write-after-free"], CHECKED, "");
    assert_eq!(
        out.status.code(),
        Some(HEAP_CHECK_STATUS),
        "stderr:\n{}",
        stderr(&out)
    );
    assert_eq!(stdout(&out).trim_end(), "wrote");
    assert!(
        stderr(&out).contains("a write reached a freed block"),
        "the message did not name the poison:\n{}",
        stderr(&out)
    );
}

/// A balanced program is unchanged: the same output, the same status, and
/// nothing on standard error.
///
/// This is the other half of the promise, and the one every suite in this
/// domain rests on — the check may only ever *add* a failure.
#[test]
fn the_heap_check_is_silent_on_a_balanced_program() {
    if skip() {
        return;
    }
    let checked = run_with(&["heap-clean"], CHECKED, "");
    let plain = run_unchecked(&["heap-clean"]);
    assert_eq!(
        checked.status.code(),
        Some(0),
        "stderr:\n{}",
        stderr(&checked)
    );
    assert_eq!(stdout(&checked), stdout(&plain));
    assert_eq!(stderr(&checked), "");
    assert_eq!(stderr(&plain), "");
}

/// A shared block that grows keeps its mark under the check.
///
/// The quarantine never grows a block in place, so a growth there allocates,
/// copies and frees. That path once copied the count and dropped the mark, so
/// a shared block came out counted without atomics.
#[test]
fn a_shared_block_stays_shared_when_it_grows_under_the_heap_check() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-realloc-shared"], CHECKED, "");
    assert_eq!(out.status.code(), Some(0), "stderr:\n{}", stderr(&out));
    assert_eq!(stdout(&out).trim_end(), "shared=1 cap=64");
}

/// Threads freeing at the same time do not corrupt the quarantine.
///
/// Each free makes room in a full ring and then takes a slot. When those were
/// two lock acquisitions, two threads could take the same slot, and one block
/// was released twice. The run reported a reference operation on a freed
/// block, or crashed, depending on what the allocator had done with the
/// memory in between.
#[test]
fn threads_freeing_at_once_are_clean_under_the_heap_check() {
    if skip() {
        return;
    }
    let out = run_with(&["heap-threads"], CHECKED, "");
    assert_eq!(out.status.code(), Some(0), "stderr:\n{}", stderr(&out));
    assert_eq!(stdout(&out).trim_end(), "freed 160000");
    assert_eq!(stderr(&out), "");
}

/// With the variable unset — every shipped artifact — the four defective modes
/// run to the end and say nothing.
///
/// The quarantine changes what the *allocator* does, so this is what says it
/// changes nothing a program can see: off is off.
#[test]
fn nothing_is_checked_unless_the_environment_asks() {
    if skip() {
        return;
    }
    // The two defective-but-defined modes only. `heap-use-after-free` and
    // `heap-double-free` are *undefined* with the check off — that is the
    // whole reason the quarantine exists — so what they do there is not
    // something a test may pin: the recycled block's header is the allocator's
    // free list, and clobbering it crashes or does not by the day.
    for mode in ["heap-leak", "heap-clean"] {
        let out = run_unchecked(&[mode]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "`{mode}` did not run to the end with the check off:\n{}",
            stderr(&out)
        );
        assert!(
            !stderr(&out).contains("buri heap check"),
            "`{mode}` reported a heap check with the check off:\n{}",
            stderr(&out)
        );
    }
}

/// A program that **aborts** says why it aborted, and nothing about its heap.
///
/// A failed assertion in the middle of a list is not a leak, and a report
/// about the heap on top of the reason a program stopped would bury the
/// reason. `abort::die` is where the audit is silenced and this is the row
/// that says so.
#[test]
fn an_abort_is_not_reported_as_a_leak() {
    if skip() {
        return;
    }
    let out = run_with(&["abort-div"], CHECKED, "");
    assert_eq!(
        out.status.code(),
        Some(70),
        "an abort exits 70, not the heap-check status"
    );
    assert!(
        !stderr(&out).contains("buri heap check"),
        "the audit spoke over an abort:\n{}",
        stderr(&out)
    );
}

/// The header, the counts, the drop glue, and the leak property.
#[test]
fn the_memory_contract_holds() {
    if skip() {
        return;
    }
    let out = run(&["memory"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "rc=1 cap=100 aligned=1 \
         after-incref=2 after-decref=1 \
         dropped=1 freed=1 \
         immortal-survives=1 \
         realloc-keeps-rc=1 realloc-cap=200 \
         leaked=0",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

// ---------------------------------------------------------------------------
// The renderer's closure trampolines (issue #53, phase 1)
// ---------------------------------------------------------------------------
//
// These rows prove the runtime can invoke the renderer's closure shapes across
// the C ABI with the one thunk shape a memo and a step already cross — no new
// thunk, no new argument the boundary cannot carry, and so no SPEC or
// type-system change. Each fails first the same way `buri-lang/buri#36`'s
// missing rows did: the symbol is absent, the driver does not link, and the
// shape cannot be reached. A row and a handler are driven from Buri source by
// `conformance/lib/ui/test/reactive.buri` on both native backends.
//
// The C driver plays the compiler's part, handing the runtime a closure whose
// body is an ordinary C function of `ComputeEntry`'s shape. That the *language*
// needs no new rule to compile such a body is the sibling claim, and it already
// runs: `stencil.rs`'s `a_memo_and_a_watcher_run_under_the_native_backend`
// compiles `fn(Scope) => T` from Buri source onto this same mechanism.

/// `build: fn(Scope) => Node` — a minted scope in, a `Node` stride out.
///
/// The body reads a signal through the scope it was handed (proving the scope
/// is live) and writes a three-word `Node`; the driver reads it back. `seen=5`
/// is the signal's value returned through the scope, `tag=111` the record.
#[test]
fn a_build_closure_is_driven_under_a_fresh_scope() {
    if skip() {
        return;
    }
    let out = run(&["ui-build"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "tag=111 seen=5",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// The fourth closure shape the native renderer drives (issue #53, phase 2):
/// `renderInto: fn(Builder, Node) => ()`, the walk `render` invokes to build
/// the document.
///
/// The driver hands the runtime a walk whose body is an ordinary C function of
/// `ComputeEntry`'s shape — the same one a memo and a step cross — and the
/// runtime invokes it with the builder handle as the index and the node as the
/// element. The walk reads the node it was handed (a heading level, proving the
/// pointer is live) and emits into the builder, so what is pinned is that the
/// runtime can drive a whole-tree walk into the document across the C ABI: no
/// new thunk shape, and so no SPEC or type-system change. It fails first the way
/// a missing runtime symbol does — the driver does not link.
#[test]
fn a_walk_closure_builds_the_document() {
    if skip() {
        return;
    }
    let out = run(&["ui-walk"]);
    assert_eq!(
        stdout(&out).trim_end(),
        concat!("e 0 class:fs-28\n", "t 1 hi\n", "::count h2=1"),
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// The scalar count `Str`'s ASCII flag stands in for (VALUE-MODEL.md §3.1),
/// `[T]` construction, and 128-bit division.
#[test]
fn the_value_contract_holds() {
    if skip() {
        return;
    }
    let out = run(&["values"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "ascii scalars=5 \
         utf8 scalars=5 \
         list len=4 cap=32 \
         divmod 142857 1 -142857 -1 \
         udivmod-high 6148914691236517205 21 1",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// The rendering surface — `cli/runtime/fmt.rs` and `hash.rs`.
///
/// Every string and every number here is what the JavaScript runtime produces
/// for the same input, which VALUE-MODEL.md §12 asks for and which this test is
/// what pins natively. The float corpus lives next door in
/// `native/float_parity.rs`, where four million values are checked against a
/// JavaScript engine; these are the ones a reader would look up.
#[test]
fn the_rendering_contract_matches_javascript() {
    if skip() {
        return;
    }
    let out = run(&["render"]);
    assert_eq!(
        stdout(&out).trim_end(),
        concat!(
            // `$f64`'s four rows: the default arm, the integral one with its
            // `.0`, the sign `Object.is(n, -0)` puts back, and the `1e21` cut
            // above which the value is already exponential.
            "f64 0.1\n",
            "int 1.0\n",
            "negzero -0.0\n",
            "big 1e+21\n",
            "denormal 5e-324\n",
            // An `F32` is a double on JavaScript, so it renders as the double
            // it widens to and not as the shortest `f32`.
            "f32 0.10000000149011612\n",
            "i128 -1\n",
            "u128 18446744073709551616\n",
            // `$show`'s `\"c\"` arm quotes and its `\"s\"` arm is
            // `JSON.stringify`; `$str` does neither.
            "char 'a'\n",
            "charstr a\n",
            "quoted \"a\\\"b\\n\"\n",
            "fromint -42\n",
            // `$hash(7)`, `$hash(\"ab\")`, `$hash('a')` and `$hash(NaN)`.
            "hash-int 34363494\n",
            "hash-str 1294271946\n",
            "hash-char 3826002220\n",
            "hash-nan 3428180608",
        ),
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `core/str` at the C boundary — `cli/runtime/text.rs`.
///
/// Each line is a rule that would be easy to get subtly wrong, and each is
/// `backend/js/runtime.js`'s answer: scalar indices instead of byte offsets,
/// views instead of copies, JavaScript's whitespace set instead of Unicode's,
/// and the `Option` discriminant of `cli/runtime/lib.rs` §2 rule 3 — `-1`
/// present, `0` absent.
///
/// "JavaScript's answer" is not the same as "what a JavaScript operator does",
/// and `compare` is where the two came apart. It used to be UTF-16 order here
/// because `$str_compare` was JavaScript's `<`; the order is the language's
/// rather than the host's, `$str_compare` spells the scalar order out, and this
/// side is a plain byte comparison. buri-lang/buri#35.
#[test]
fn the_string_surface_matches_javascript() {
    if skip() {
        return;
    }
    let out = run(&["text"]);
    assert_eq!(
        stdout(&out).trim_end(),
        concat!(
            "len 3\n",
            "slice é\n",
            // Scalar 2 of \"aé漢\" is U+6F22.
            "charat -1 28450\n",
            "charat-past 0\n",
            // U+FEFF is JavaScript whitespace and is not Unicode `White_Space`.
            "trim [x]\n",
            "starts 1 ends 1 contains 1\n",
            // A *scalar* index, so the two-byte and three-byte prefixes count
            // as one each.
            "indexof -1 3\n",
            "indexof-none 0\n",
            // The empty first half is what a null `ptr` would misreport as
            // `.None`, which is why the runtime's empty string has an address.
            "splitonce -1 [][b]\n",
            "splitonce-none 0\n",
            // `Less = 0`, `Equal = 1`, `Greater = 2`. The third pair is the one
            // that discriminates the candidate orders: it answered `2` while
            // this compared UTF-16 code units, where a surrogate pair sorts
            // below U+FFFD, and answers `0` now that it compares scalar values
            // — which for valid UTF-8 is the bytes. buri-lang/buri#35.
            "compare 0 1 0\n",
            "eq 1 0\n",
            "toint -1 42\n",
            "toint-wide -1 9223372036854775807\n",
            "toint-past 0\n",
            "tofloat -1 15\n",
            "tofloat-bad 0\n",
            "split 3 a b c\n",
            "join a-b-c\n",
            "lines 3\n",
            "splitany 3\n",
            "replace baNANA\n",
            "repeat ababab\n",
            "repeat-none []\n",
            "upper AÉ\n",
            "lower aé\n",
            "padstart 007\n",
            "padend 700\n",
            "chars 2 97 233\n",
            "fromchars aé",
        ),
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `core/list`'s block-copying half — `cli/runtime/list.rs`.
///
/// Including the retain glue, which is the part with no counterpart on the
/// JavaScript side at all: a copied `[Str]` has to take a count on every string
/// block it now names, and `repeat 3 3` is three elements and three retains.
#[test]
fn the_list_surface_copies_and_retains() {
    if skip() {
        return;
    }
    let out = run(&["list"]);
    assert_eq!(
        stdout(&out).trim_end(),
        concat!(
            "get -1 30\n",
            "get-past 0\n",
            "get-negative 0\n",
            "concat 4 10 40\n",
            "push 5 99\n",
            "reverse 40 10\n",
            // Clamped at both ends rather than aborting, as `xs.slice(a, b)` is.
            "slice 4\n",
            "repeat 3 3\n",
            "range 3 4\n",
            // An empty `[T]` allocates nothing, which is what makes
            // `list.empty` free.
            "range-empty 0 1",
        ),
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// The four messages `cli/tests/crash/` pins, byte for byte against
/// `runtime.js`, after `abort: `, plus the abort status, 70, which sets an
/// abort apart from `main` answering `.Err` (status 1).
///
/// A change to any of these on either backend breaks the other's corpus, which
/// is the point: VALUE-MODEL.md §12 row 14 says the message and the status must
/// agree, and this is the native half of the agreement.
#[test]
fn abort_messages_match_the_javascript_backend() {
    if skip() {
        return;
    }
    for (mode, message) in [
        ("abort-div", "division by zero"),
        ("abort-shift", "shift out of range"),
        ("abort-random", "random range is empty"),
        ("abort-entropy-count", "entropy count is negative"),
    ] {
        let out = run(&[mode]);
        assert_eq!(stderr(&out), format!("abort: {message}\n"), "mode {mode}");
        assert_eq!(out.status.code(), Some(70), "mode {mode} must exit 70");
    }
}

/// The aborts the JavaScript backend has no counterpart for. Nothing pins the
/// wording, so this is what pins it.
#[test]
fn the_unpinned_aborts_say_what_they_mean() {
    if skip() {
        return;
    }
    let out = run(&["abort-budget"]);
    assert_eq!(
        stderr(&out),
        "abort: allocation budget exhausted: 4096 bytes requested against a budget of 1024\n"
    );
    assert_eq!(out.status.code(), Some(70));
}

/// Buffered output is flushed before an abort, so the last thing a program
/// printed is above the reason it stopped — `generate.rs:337`'s ordering.
#[test]
fn an_abort_flushes_what_was_printed() {
    if skip() {
        return;
    }
    let out = run(&["abort-after-print"]);
    assert_eq!(stdout(&out), "printed before the abort\n");
    assert_eq!(stderr(&out), "abort: division by zero\n");
    assert_eq!(out.status.code(), Some(70));
}

/// The text stream, the byte stream, and the ordering between them.
///
/// `writeBytes` flushes the text buffer first, for the same reason
/// `$host_HostStdout_writeBytes` does: the two orderings a program can see are
/// the one it wrote.
#[test]
fn the_streams_interleave_as_written() {
    if skip() {
        return;
    }
    let out = run(&["streams"]);
    assert_eq!(stdout(&out), "one two\nthree\nfour");
    assert_eq!(stderr(&out), "err one\nerr two");
    assert!(out.status.success());
}

/// `FileSystem`, end to end, including the two error shapes a program can match on.
#[test]
fn the_filesystem_effect_works() {
    if skip() {
        return;
    }
    let dir = workspace().join("fs");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = run(&["fs", dir.to_str().unwrap()]);
    assert_eq!(
        stdout(&out).trim_end(),
        "write=ok exists=1 read=hello utf8=héllo \
         readdir=2 missing=0 notdir=4 exists-missing=0",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// The write-ahead log the seven new `FileSystem` operations exist for, against a real
/// filesystem.
///
/// `conformance/lib/semantics/test/effects.buri` runs the same sequence against
/// the `fs()` double on both backends. Two implementations of one story is the whole
/// argument for a fake: a divergence is a failure in one of them rather than a
/// difference between two sets of assertions.
///
/// It ends on `removeDir` (buri-lang/buri#38), which is where the story could
/// not end before: the mode's own `mkdir` had no inverse, so the scratch
/// directory it opened with stayed. `rmdir-held=6` is `IoError`'s `.Other` and
/// `rmdir-said=1` is that it came with a sentence — `lib.rs` §2.1's message,
/// read back through the C boundary rather than through a program, which is the
/// only tier that can see the out-pointer at all.
#[test]
fn a_write_ahead_log_commits_through_append_sync_and_rename() {
    if skip() {
        return;
    }
    let dir = workspace().join("wal");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = run(&["wal", dir.to_str().unwrap()]);
    assert_eq!(
        stdout(&out).trim_end(),
        "mkdir=ok,ok append=ok,ok sync=ok,ok log=1.10.2.20 \
         write=ok synctmp=ok rename=ok syncdir=ok tmp-gone=1 checkpoint=30 \
         remove=ok remove-again=0 sync-missing=0 \
         rmdir-held=6 rmdir-said=1 drop=ok rmdir=ok root-gone=1",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `Environment`, both halves — and the argument vector the entry point hands over.
#[test]
fn the_environment_effect_works() {
    if skip() {
        return;
    }
    let out = run_with(&["env", "alpha", "beta"], &[("BURI_RT_TEST", "set")], "");
    assert_eq!(
        stdout(&out).trim_end(),
        "var=set missing=none args=3:env,alpha,beta",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `Clock` and `Random`. Neither has a fixed answer, so what is asserted is the
/// range each one promises.
#[test]
fn the_clock_and_random_effects_work() {
    if skip() {
        return;
    }
    let out = run(&["clock-rand"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "now-after-2020=1 slept=1 int-in-range=1000 float-in-range=1000 varies=1",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `Entropy`. Its answer is the one thing in this file that cannot be written
/// down — that is what the effect is *for* — so what is pinned is everything
/// around it: the empty request, the length, that the buffer was written at
/// all, that two draws differ, and that a request past 65536 octets is filled
/// to its end rather than to whatever one call of the platform's generator
/// would give.
#[test]
fn the_entropy_effect_answers_octets_nobody_wrote() {
    if skip() {
        return;
    }
    let out = run(&["entropy"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "empty=0 len=64 differ=1 nonzero=1 big=70000 tail=1",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// `Stdin`, both forms: lines to end of input, and exactly `n` octets.
#[test]
fn the_standard_input_effect_works() {
    if skip() {
        return;
    }
    let out = run_with(&["stdin-lines"], &[], "alpha\nbeta\n");
    assert_eq!(
        stdout(&out).trim_end(),
        "line=alpha line=beta end",
        "stderr:\n{}",
        stderr(&out)
    );

    let out = run_with(&["stdin-bytes"], &[], "abcdef");
    assert_eq!(stdout(&out).trim_end(), "got=4:abcd then=2:ef then=none");

    let out = run_with(&["stdin-lines"], &[], "");
    assert_eq!(stdout(&out).trim_end(), "end");
}

/// `Process::exitWith` flushes and does not return.
#[test]
fn the_process_effect_exits() {
    if skip() {
        return;
    }
    let out = run(&["exit"]);
    assert_eq!(stdout(&out), "buffered, and flushed by the exit\n");
    assert_eq!(out.status.code(), Some(7));
}

/// `Network::fetch` against a socket this test owns.
///
/// A real HTTP server rather than a mock: the point of the client is that it
/// speaks the protocol to something that did not come out of the same file.
///
/// **`http://`, and it is unchanged by TLS landing** — which is the assertion
/// this test now carries as well as its own. `http.rs` wraps the socket for
/// `https://` and changes nothing else, so the request line, the four headers
/// the client writes for itself, the caller's own header, the `Content-Length`
/// an octet body earns and the dechunked response below are the same bytes they
/// were before there was a TLS client at all.
#[test]
fn the_network_effect_fetches() {
    if skip() {
        return;
    }
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Before the server's clock starts, so the driver's first launch is not on it.
    crate::shared::admitted(driver());

    let server = std::thread::spawn(move || {
        // Every wait this thread does is bounded, because the test joins it: a
        // driver that never connects, or that connects and stops talking, has
        // to become a failing assertion here rather than a suite that runs
        // until CI kills it. `cli/runtime/tls.rs`'s own server was the same
        // shape and was the hang that made the point.
        let patience = std::time::Duration::from_secs(60);
        let deadline = std::time::Instant::now() + patience;
        listener.set_nonblocking(true).unwrap();
        let mut sock = loop {
            match listener.accept() {
                Ok((sock, _)) => break sock,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the driver did not connect within {patience:?}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(e) => panic!("the probe listener could not accept: {e}"),
            }
        };
        sock.set_nonblocking(false).unwrap();
        sock.set_read_timeout(Some(patience)).unwrap();
        sock.set_write_timeout(Some(patience)).unwrap();
        let mut request = Vec::new();
        let mut buf = [0_u8; 1024];
        // Read until the headers are complete *and* the four-octet body the
        // driver sends after them has arrived.
        loop {
            let n = sock.read(&mut buf).unwrap();
            request.extend_from_slice(&buf[..n]);
            let end = request.windows(4).position(|w| w == b"\r\n\r\n");
            if n == 0 || end.is_some_and(|at| request.len() >= at + 4 + 4) {
                break;
            }
        }
        let response = concat!(
            "HTTP/1.1 201 Created\r\n",
            "Content-Type: text/plain\r\n",
            "Transfer-Encoding: chunked\r\n",
            "\r\n",
            // Two chunks, so the client's dechunker is what assembled the body.
            "5\r\nhello\r\n",
            "4\r\n you\r\n",
            "0\r\n\r\n",
        );
        sock.write_all(response.as_bytes()).unwrap();
        sock.flush().unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });

    let out = run(&["net", &format!("http://127.0.0.1:{port}/probe")]);
    let request = server.join().unwrap();
    // `.Get` is variant 0 and the driver sends the index; `GET` is written in
    // `http.rs`'s `METHODS` and nowhere else, so this line is the assertion
    // that the index reached the request line.
    assert!(
        request.starts_with("GET /probe HTTP/1.1\r\n"),
        "request was:\n{request}"
    );
    assert!(
        request.contains(&format!("Host: 127.0.0.1:{port}\r\n")),
        "request was:\n{request}"
    );
    // The caller's own header, and the `Content-Length` its octet body earns.
    assert!(
        request.contains("x-probe: buri\r\n"),
        "request was:\n{request}"
    );
    assert!(
        request.contains("Content-Length: 4\r\n"),
        "request was:\n{request}"
    );
    assert!(request.ends_with("\u{1f44b}"), "request was:\n{request}");
    // Two header fields come back, lowercased, and the body is the two chunks
    // joined — the response's three fields, all three read back.
    assert_eq!(
        stdout(&out).trim_end(),
        "status=201 headers=2 body=hello you content-type=text/plain \
         transfer-encoding=chunked",
        "stderr:\n{}",
        stderr(&out)
    );
    assert!(out.status.success());
}

/// What `https://` does through the C ABI, in both of the runtime's feature
/// states, and the refusal that is not about TLS at all.
///
/// The *contents* of the TLS story — a real handshake against a real server, a
/// certificate refused for an unknown issuer, one refused for the wrong name —
/// are in the runtime crate's own tests, because a TLS server has to come from
/// somewhere and the only `rustls` in this repository is inside the archive.
/// `-p buri-rt-tests` is what runs them. What
/// *this* test is for is the seam: that the scheme is no longer refused by name
/// on a `net` toolchain, and that it is refused with the right sentence on one
/// without.
///
/// The probe is a **closed port on the loopback interface**, so it is offline
/// and it is deterministic: with TLS compiled in, `https://` gets as far as the
/// socket and answers `Refused`; without it, the scheme never reaches a socket
/// at all.
#[test]
fn the_network_effect_answers_https_according_to_its_features() {
    if skip() {
        return;
    }
    let closed = crate::shared::RefusedPort::hold();
    let out = run(&["net", &format!("https://127.0.0.1:{}/probe", closed.port)]);
    if net() {
        assert_eq!(
            stdout(&out).trim_end(),
            "err=1 message=",
            "`https://` reached the socket and found nothing there, which is `Refused`; \
             stderr:\n{}",
            stderr(&out)
        );
    } else {
        assert_eq!(
            stdout(&out).trim_end(),
            "err=3 message=https is not supported by this toolchain's native runtime: it was \
             built without the runtime's `net` feature, so it carries no TLS code. `Network.fetch` \
             speaks cleartext http only"
        );
    }

    let out = run(&["net", "not-a-url"]);
    assert_eq!(
        stdout(&out).trim_end(),
        "err=2 message=not an absolute http URL: not-a-url"
    );
}

/// **The `net-h3` flag round-trips**, across the C ABI and back.
///
/// There are two independent paths from "which features did Cargo build this
/// archive with" to an answer, and this is the assertion that they agree:
///
/// * the **archive's**, which is `#[cfg(feature = "net-h3")]` folded into
///   `net.rs`'s `LINKED` constant and exported as `buri_rt_net_h3_available`,
///   read here by linking the archive and calling it; and
/// * the **toolchain's**, which is `cli/build.rs` writing `net-h3` into
///   `libburi_rt.a.features` and `runtime_native::h3()` reading that line back.
///
/// Neither can see the other. A build script that wrote the wrong feature line,
/// a `--features` flag that did not reach the nested `cargo`, or a stale
/// `OUT_DIR` pairing one build's bytes with another's answer all show up here
/// as a disagreement, and nowhere else.
///
/// The same holds for `net` beside it, which is why both are checked: `net-h3`
/// contains `net` as a substring, so a features file read by anything other
/// than whole lines would report an h3-only archive as a networking one and
/// this is where that would surface.
#[test]
fn the_networking_features_agree_across_the_abi() {
    if skip() {
        return;
    }
    let out = run(&["net-features"]);
    let line = stdout(&out);
    let line = line.trim_end();
    let bit = |name: &str| -> i64 {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix(name))
            .unwrap_or_else(|| panic!("the driver printed no `{name}` field: {line}"))
            .parse()
            .unwrap_or_else(|e| panic!("`{name}` is not a number in {line}: {e}"))
    };
    assert_eq!(
        bit("net=") == 1,
        net(),
        "the archive and its feature file disagree about `net`"
    );
    assert_eq!(
        bit("h3=") == 1,
        h3(),
        "the archive and its feature file disagree about `net-h3`"
    );
    // The capability mask is the same fact a third way: bit 4 is `net-h3`, and
    // it is above the four `net` ones so that neither can be read as the other.
    let caps = bit("caps=");
    assert_eq!(
        caps & (1 << 4) != 0,
        h3(),
        "the capability mask disagrees with the h3 door"
    );
    assert_eq!(
        caps != 0,
        net(),
        "the capability mask disagrees with the `net` door"
    );
    // And the implication the manifest states: `net-h3 = ["net", "dep:quinn"]`.
    assert!(
        !h3() || net(),
        "this archive claims QUIC without a networking stack under it"
    );
    assert!(out.status.success());
}

// ---------------------------------------------------------------------------
// B9: the three machine-stack switches
// ---------------------------------------------------------------------------

/// The three hand-written blocks, by the `StencilTarget` each belongs to.
///
/// `include_str!` rather than a read at run time: the test is a statement
/// about the files this toolchain was **built** from, and a path read at run
/// time would pass against a working tree the archive does not contain.
const SWITCH_BLOCKS: [(&str, &str, &str); 3] = [
    (
        "macos-arm64",
        "arm64-apple-darwin",
        include_str!("../../runtime/switch_macos_arm64.s"),
    ),
    (
        "linux-arm64",
        "aarch64-unknown-linux-musl",
        include_str!("../../runtime/switch_linux_arm64.s"),
    ),
    (
        "linux-x86_64",
        "x86_64-unknown-linux-musl",
        include_str!("../../runtime/switch_linux_x86_64.s"),
    ),
];

/// **Every switch block assembles for the machine it is written for**, and the
/// object says which machine that was.
///
/// `cli/build.rs` builds the runtime archive for the **host triple alone**, so
/// two of the three blocks in `cli/runtime/` are never compiled by anything
/// this repository runs — which is exactly the shape of a file that rots. The
/// stencil library has the same problem and answers it the same way, by
/// building all three targets from one host with `cc --target=`; this is that
/// assertion for the switch.
///
/// Three things per block, and the second is the one that would catch a
/// copy-and-paste: it assembles, the object it produces is **for the right
/// machine** (read out of the container's own header rather than trusted), and
/// both of its symbols are in it under the spelling that platform uses.
///
/// A host whose `cc` cannot target one of the triples skips *that* triple with
/// a line on standard error, exactly as `sources::can_build` does — a Nix
/// cross-wrapper and a bare Linux box are both real, and neither is a reason
/// to fail a test about three files.
#[test]
fn the_three_switch_blocks_assemble_for_their_targets() {
    let dir = workspace().join("switch");
    std::fs::create_dir_all(&dir).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let mut built = 0;

    for (slug, triple, source) in SWITCH_BLOCKS {
        let src = dir.join(format!("{slug}.s"));
        let obj = dir.join(format!("{slug}.o"));
        std::fs::write(&src, source).unwrap();
        let _ = std::fs::remove_file(&obj);

        let out = Command::new(&cc)
            .args(["-c", "-x", "assembler"])
            .arg(format!("--target={triple}"))
            .arg("-o")
            .arg(&obj)
            .arg(&src)
            .capped_output()
            .unwrap_or_else(|e| panic!("could not run {cc}: {e}"));
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            // A clang with no back end for this triple is a missing tool;
            // anything else is the block.
            let unsupported = stderr.contains("unknown target")
                || stderr.contains("unsupported")
                || stderr.contains("No available targets");
            if unsupported {
                crate::ci::missing("switch", &format!("this cc cannot target {triple}"));
            }
            panic!("{slug} did not assemble for {triple}:\n{stderr}");
        }

        let bytes = std::fs::read(&obj).unwrap();
        assert!(!bytes.is_empty(), "{slug} assembled to an empty object");
        assert_eq!(
            container_machine(&bytes),
            Some(slug_machine(slug)),
            "{slug} produced an object for the wrong machine",
        );
        // The symbol table is plain text in both containers, and the spelling
        // is the platform's: Darwin puts a leading underscore on a C symbol
        // and ELF does not.
        let text = String::from_utf8_lossy(&bytes);
        let lead = if slug == "macos-arm64" { "_" } else { "" };
        for name in [
            "buri_rt_task_switch",
            "buri_rt_task_launch",
            "buri_rt_task_main",
        ] {
            assert!(
                text.contains(&format!("{lead}{name}")),
                "{slug}'s object does not name {lead}{name}",
            );
        }
        built += 1;
    }

    assert!(
        built > 0,
        "not one of the three switch blocks could be assembled on this host"
    );
}

/// What machine an object file says it is for: `(container, machine)`.
///
/// Read out of the two headers by hand, which is nine lines and no dependency.
/// ELF: `e_machine` at byte 18, little-endian. Mach-O 64: `cputype` at byte 4.
fn container_machine(bytes: &[u8]) -> Option<(&'static str, u32)> {
    if bytes.len() < 20 {
        return None;
    }
    if &bytes[..4] == b"\x7fELF" {
        return Some(("elf", u32::from(u16::from_le_bytes([bytes[18], bytes[19]]))));
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if magic == 0xfeed_facf {
        return Some((
            "macho",
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        ));
    }
    None
}

/// The `(container, machine)` each block must produce.
fn slug_machine(slug: &str) -> (&'static str, u32) {
    match slug {
        // `CPU_TYPE_ARM64` = `CPU_TYPE_ARM | CPU_ARCH_ABI64`.
        "macos-arm64" => ("macho", 0x0100_000c),
        // `EM_AARCH64`.
        "linux-arm64" => ("elf", 183),
        // `EM_X86_64`.
        "linux-x86_64" => ("elf", 62),
        other => panic!("no machine for {other}"),
    }
}

/// **The two AArch64 blocks are one body.**
///
/// They are the same instructions under two object formats, and the whole of
/// the difference is meant to be the leading underscore and ELF's `.type` /
/// `.size` / `.note.GNU-stack` directives. A fix applied to one and not the
/// other is the failure this catches, and it is the one a reader of two nearly
/// identical files will not notice.
///
/// Compared as *instructions*: every line that is not blank, not a comment and
/// not a directive, with a Darwin label's underscore removed.
#[test]
fn the_two_aarch64_switch_blocks_are_one_body() {
    fn instructions(source: &str, lead: &str) -> Vec<String> {
        source
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with('.'))
            .map(|l| {
                let l = l.trim();
                match l.strip_prefix(lead) {
                    Some(rest) if !lead.is_empty() && l.ends_with(':') => rest.to_string(),
                    _ => l.replace(&format!(" {lead}buri_rt"), " buri_rt"),
                }
            })
            .collect()
    }
    let darwin = instructions(SWITCH_BLOCKS[0].2, "_");
    let linux = instructions(SWITCH_BLOCKS[1].2, "");
    assert!(!darwin.is_empty(), "the darwin block has no instructions");
    assert_eq!(
        darwin, linux,
        "the two AArch64 switch blocks have drifted apart"
    );
}

// ---------------------------------------------------------------------------
// Thread-locals in frames that can switch threads
// ---------------------------------------------------------------------------

/// **No function that can switch a task to another thread reads a
/// thread-local itself.**
///
/// A task parks on one thread and resumes on another, mid-function. The
/// compiler takes a thread-local's address from the thread pointer once per
/// function and may keep it across any call, the switch included. So a frame
/// that reads one inline and then switches can go on using the old thread's:
/// popping a block off another thread's free list, or entering another thread's
/// reactor. The rule, in `cli/runtime/rt.rs` at `running`, is that such reads
/// go through a call that is not inlined.
///
/// The check is on the archive as built, because only the compiler's output
/// says what was inlined where. No function that can reach the switch through
/// direct calls may carry a thread-local relocation. A thread's own loop is
/// exempt: its frame is on the thread's stack and never moves.
#[test]
fn no_frame_that_can_switch_threads_reads_a_thread_local() {
    use std::collections::{HashMap, HashSet};
    if skip() {
        return;
    }
    let present = Command::new("llvm-objdump")
        .arg("--version")
        .capped_output()
        .is_ok_and(|o| o.status.success());
    if !present {
        crate::ci::missing("runtime_native", "`llvm-objdump` is not on PATH");
        return;
    }
    let archive = crate::shared::runtime_archive();
    let out = Command::new("llvm-objdump")
        .args(["-d", "-r", "--no-show-raw-insn"])
        .arg(archive)
        .capped_output()
        .unwrap();
    assert!(
        out.status.success(),
        "llvm-objdump failed on {}:\n{}",
        archive.display(),
        stderr(&out)
    );
    let text = stdout(&out);

    // A relocation's target, named as the function it lands in is.
    fn target(symbol: &str) -> String {
        let s = symbol
            .trim_start_matches(".text.unlikely.")
            .trim_start_matches(".text.");
        let end = s.find(['+', '-']).unwrap_or(s.len());
        s[..end].to_string()
    }
    let mut calls: HashMap<String, HashSet<String>> = HashMap::new();
    let mut reads: HashMap<String, String> = HashMap::new();
    let mut current = String::new();
    // The instruction a relocation line belongs to: x86-64 calls a function
    // outside the object through the GOT, `call *(%rip)` with a GOTPCREL
    // relocation, the same kind a plain load of an address carries.
    let mut instruction = String::new();
    for line in text.lines() {
        if let Some((_, name)) = line.strip_suffix(">:").and_then(|l| l.split_once(" <")) {
            current = name.to_string();
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(_), Some(kind), Some(symbol)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if !kind.starts_with("R_") && !kind.contains("_RELOC_") {
            instruction = kind.to_string();
            continue;
        }
        let through_got = kind.contains("GOTPCREL")
            && (instruction.starts_with("call") || instruction.starts_with("jmp"));
        if ["TLS", "TLV", "TPOFF"].iter().any(|k| kind.contains(k)) {
            reads
                .entry(current.clone())
                .or_insert_with(|| target(symbol));
        } else if through_got
            || ["CALL26", "JUMP26", "BRANCH", "PLT32"]
                .iter()
                .any(|k| kind.contains(k))
        {
            let callee = target(symbol);
            if callee != current {
                calls.entry(current.clone()).or_default().insert(callee);
            }
        }
    }

    let switch = |name: &str| name.trim_start_matches('_') == "buri_rt_task_switch";
    let mut reach: HashSet<String> = HashSet::new();
    loop {
        let more: Vec<String> = calls
            .iter()
            .filter(|(f, callees)| {
                !reach.contains(*f) && callees.iter().any(|c| switch(c) || reach.contains(c))
            })
            .map(|(f, _)| f.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        reach.extend(more);
    }
    // Without these the check has read nothing, and would pass on nothing.
    for known in ["buri_rt_tasks_scope_claim", "buri_rt_host_tasks_parallel"] {
        assert!(
            reach.iter().any(|f| f.trim_start_matches('_') == known),
            "`{known}` can switch threads, but the disassembly of {} shows no path from it to \
             `buri_rt_task_switch`",
            archive.display()
        );
    }
    assert!(
        !reads.is_empty(),
        "the disassembly of {} shows no thread-local read anywhere",
        archive.display()
    );

    let mut offenders: Vec<String> = reach
        .iter()
        .filter(|f| !f.contains("thread_loop"))
        .filter_map(|f| reads.get(f).map(|local| format!("{f}\n    reads {local}")))
        .collect();
    offenders.sort();
    assert!(
        offenders.is_empty(),
        "these functions can switch a task to another thread and read a thread-local inline; \
         read it through a call that is not inlined instead (cli/runtime/rt.rs, at `running`):\n{}",
        offenders.join("\n")
    );
}

// ---------------------------------------------------------------------------
// The network, the painter and the sealing checks in crates of their own
// ---------------------------------------------------------------------------

/// **A program that never networks, paints or seals links none of them.**
///
/// The linker loads an archive member only for a symbol something it already
/// loaded needs. Every program loads the runtime's core, `lib.rs`'s crate, so
/// what that member needs, and what those members need in turn, is what every
/// link reads. That closure must hold neither the network's own crate,
/// `archive.rs`'s, nor TLS, HTTP/2, WebSockets or QUIC
/// (`design/PERFORMANCE.md` §6.142). Nor may it hold the painter,
/// `painter.rs`'s crate, or layout, shaping and rasterizing (§6.143), nor the
/// sealing and signature checks, `sealer.rs`'s crate, or `ring` (§6.144).
///
/// The closure is worked out from the archive's symbol table, so it is a count
/// of what the linker is handed and not a timing.
#[test]
fn a_program_that_never_networks_paints_or_seals_links_none_of_them() {
    use std::collections::{HashMap, HashSet};
    if skip() {
        return;
    }
    let archive = crate::shared::runtime_archive();
    // `--no-llvm-bc`: `std`'s members carry bitcode from rustc's LLVM, which
    // can be newer than the one `llvm-nm` reads, and the symbol table is all
    // this needs.
    let Ok(out) = Command::new("llvm-nm")
        .args(["--no-llvm-bc", "-A"])
        .arg(archive)
        .capped_output()
    else {
        crate::ci::missing("runtime_native", "`llvm-nm` is not on PATH");
        return;
    };
    assert!(
        out.status.success(),
        "llvm-nm failed on {}:\n{}",
        archive.display(),
        stderr(&out)
    );
    let text = stdout(&out);

    // `<archive>:<member>: <address> <kind> <name>`, the address blank for an
    // undefined symbol.
    let mut defines: HashMap<String, String> = HashMap::new();
    let mut needs: HashMap<String, Vec<String>> = HashMap::new();
    for line in text.lines() {
        let Some((place, symbol)) = line.split_once(": ") else {
            continue;
        };
        let Some((_, member)) = place.rsplit_once(':') else {
            continue;
        };
        let mut words = symbol.split_whitespace().rev();
        let (Some(name), Some(kind)) = (words.next(), words.next()) else {
            continue;
        };
        if kind == "U" {
            needs
                .entry(member.to_string())
                .or_default()
                .push(name.to_string());
        } else if kind.chars().all(|c| c.is_ascii_uppercase()) {
            defines
                .entry(name.to_string())
                .or_insert_with(|| member.to_string());
        }
    }
    // A Rust member is `buri_rt.<crate>-<hash>.<crate>...`, and the network's
    // own crate is the archive's root, `buri_rt.buri_rt.<hash>...`.
    let crate_of = |member: &str| -> String {
        let rest = member.strip_prefix("buri_rt.").unwrap_or(member);
        let name = rest.split(['.', '-']).next().unwrap_or(rest);
        name.to_string()
    };
    let loaded = |root: &str| -> HashSet<String> {
        let mut seen = HashSet::from([root.to_string()]);
        let mut queue = vec![root.to_string()];
        while let Some(member) = queue.pop() {
            for name in needs.get(&member).into_iter().flatten() {
                if let Some(definer) = defines.get(name) {
                    if seen.insert(definer.clone()) {
                        queue.push(definer.clone());
                    }
                }
            }
        }
        seen
    };
    let member = |krate: &str| -> String {
        needs
            .keys()
            .find(|m| crate_of(m) == krate)
            .unwrap_or_else(|| panic!("{} has no member for `{krate}`", archive.display()))
            .clone()
    };

    let optional = [
        "buri_rt",
        "rustls",
        "rustls_graviola",
        "graviola",
        "hyper",
        "h2",
        "tungstenite",
        "quinn",
        "buri_rt_paint",
        "taffy",
        "cosmic_text",
        "swash",
        "tiny_skia",
        "buri_rt_crypto",
        "ring",
    ];
    let mut reached: Vec<String> = loaded(&member("buri_rt_core"))
        .into_iter()
        .map(|m| crate_of(&m))
        .filter(|krate| optional.contains(&krate.as_str()))
        .collect();
    reached.sort();
    reached.dedup();
    assert!(
        reached.is_empty(),
        "every program links the runtime's core, and the core's member reaches {reached:?} in \
         {}. `lib.rs`'s crate must never name `archive.rs`'s, `painter.rs`'s or `sealer.rs`'s \
         modules",
        archive.display()
    );
    // Without this the check could pass on a table it misread.
    if net() {
        assert!(
            loaded(&member("buri_rt"))
                .iter()
                .any(|m| crate_of(m) == "rustls"),
            "the network's own member reaches no `rustls` in {}, so this check reads nothing",
            archive.display()
        );
    }
    if declares("paint") {
        assert!(
            loaded(&member("buri_rt_paint"))
                .iter()
                .any(|m| crate_of(m) == "tiny_skia"),
            "the painter's member reaches no `tiny_skia` in {}, so this check reads nothing",
            archive.display()
        );
    }
    if declares("crypto") {
        assert!(
            loaded(&member("buri_rt_crypto"))
                .iter()
                .any(|m| crate_of(m) == "ring"),
            "the sealing checks' member reaches no `ring` in {}, so this check reads nothing",
            archive.display()
        );
    }
}
