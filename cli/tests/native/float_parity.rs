//! Does a native `show(x)` of a `Float` print what a JavaScript one prints?
//!
//! The two backends must agree byte for byte, and this is the row where
//! agreement is hardest to get and easiest to lose. On JavaScript, `show` of a
//! `Float` is `$f64` (`runtime.js:84-90`), whose default arm is `String(n)` —
//! which is ECMA-262 §6.1.6.1.20, `Number::toString`, and that is a *property*
//! ("`k` as small as possible; among those, the closest to `x`; ties to even")
//! rather than an algorithm. `cli/runtime/fmt.rs` implements the property, and
//! this file is the evidence that it did.
//!
//! # What it does
//!
//! 1. Compiles a C driver against the embedded `libburi_rt.a`. The driver reads
//!    patterns as hexadecimal, one per line, `d` and 64 bits for an `F64` or
//!    `f` and 32 for an `F32`, and prints `<line> <show of it>`.
//! 2. Generates the corpus **here**, in Rust, so the two sides are reading the
//!    same bytes and not two independent ideas of "a corner case".
//! 3. Runs the same patterns through the JavaScript engine the rest of the
//!    suite uses, rendering each with `$f64`'s own source, and compares.
//!
//! The corpus is 3 807 072 doubles and 1 051 023 singles:
//!
//! | Part | Count | Why |
//! |---|---|---|
//! | Named corners | ~40 | The four presentation cases and both boundaries of each, `1e20`/`1e21`, `1e-6`/`1e-7`, `±0`, both infinities, `NaN` |
//! | Subnormals | 79 998 | Both ends of the pattern space, including `5e-324` |
//! | Powers of ten | 629 | `1e-320` through `1e308`, where the presentation rule switches |
//! | Every `f32`, strided | 2 106 231 | A whole domain swept, widened to `f64` |
//! | Xorshift patterns | 1 500 000 | Uniform over the *bit pattern*, so the exponent range is covered rather than the value range |
//! | Small decimals | 120 000 | `n`, `n/10`, `n/1000` for `n` in `±20 000`: the values a program actually prints |
//! | `F32`s, strided | 1 049 345 | The whole `f32` domain again, shown as an `F32`: its own shortest digits |
//! | `F32` powers of two | 1 662 | Each with both neighbours, where the gap below is half the gap above |
//!
//! Zero disagreements.
//!
//! # Why this is a module of its own
//!
//! It needs a JavaScript engine, which the backend suites beside it do not, and it
//! takes seconds rather than milliseconds. Both are reasons to be skippable on
//! their own terms rather than to make the fast suite slow, and a module is a
//! name prefix: `cargo test --test native -- --skip float_parity` leaves the
//! rest of the domain fast, and `--test native float_parity` runs only this.
use crate::hang::Capped;
use buri::compiler::backend::runtime_native::AVAILABLE;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The driver: the ABI contract's `BuriStr` and one call per line of input.
///
/// Deliberately spelled as a C struct rather than as three loads at hand-written
/// offsets, because that struct *is* `cli/runtime/value.rs`'s `#[repr(C)]` one —
/// a disagreement about it is the kind of thing this file exists to catch.
const DRIVER: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct { unsigned char *base; const unsigned char *ptr; uint64_t len; } BuriStr;
#define STR_LEN_MASK 0x7fffffffffffffffULL

void buri_rt_show_f64(double x, BuriStr *out);
void buri_rt_show_f32(double x, BuriStr *out);
void buri_rt_argv_init(int argc, char **argv);
void buri_rt_flush(void);
void buri_rt_decref(unsigned char *p, void (*drop_glue)(unsigned char *));

/* Files rather than pipes, in both directions. A four-million-line corpus does
 * not fit in a pipe buffer, and a parent that writes the whole of it before
 * reading any of the answer deadlocks against a child doing the same — which is
 * a hang rather than a failure, and the worst way for a test to go wrong. */
int main(int argc, char **argv) {
    buri_rt_argv_init(argc, argv);
    if (argc < 3) return 2;
    FILE *in = fopen(argv[1], "r");
    FILE *out = fopen(argv[2], "w");
    if (!in || !out) return 3;
    char line[64];
    while (fgets(line, sizeof line, in)) {
        uint64_t bits = 0;
        if (sscanf(line + 1, "%llx", (unsigned long long *)&bits) != 1) continue;
        BuriStr s;
        if (line[0] == 'f') {
            uint32_t narrow = (uint32_t)bits;
            float x;
            memcpy(&x, &narrow, sizeof x);
            /* An `F32` crosses a call widened, as compiled code passes it. */
            buri_rt_show_f32((double)x, &s);
            fprintf(out, "f%08x ", narrow);
        } else {
            double x;
            memcpy(&x, &bits, sizeof x);
            buri_rt_show_f64(x, &s);
            fprintf(out, "d%016llx ", (unsigned long long)bits);
        }
        fwrite(s.ptr, 1, (size_t)(s.len & STR_LEN_MASK), out);
        fputc('\n', out);
        /* The rendering is this driver's to give back (§2 rule 2), and the
         * suite may run it under `BURI_RT_HEAP_CHECK`, which counts every
         * block nobody released. */
        buri_rt_decref(s.base, 0);
    }
    fclose(in);
    fclose(out);
    buri_rt_flush();
    return 0;
}
"#;

/// `$f64` and `$f32`, lifted out of `backend/js/runtime.js` verbatim.
///
/// Copied rather than imported: the runtime is emitted into a generated program
/// and is not a module a script can `require`. The copy is checked against the
/// original by [`the_javascript_side_is_the_runtimes_own`], so it cannot drift
/// into being a second opinion.
const CHECKER: &str = r#"
const fs = require("fs");
const buf = new ArrayBuffer(8);
const dv = new DataView(buf);

function $f64(n) {
  if (Number.isNaN(n)) return "NaN";
  if (n === Infinity) return "inf";
  if (n === -Infinity) return "-inf";
  if (Number.isInteger(n) && Math.abs(n) < 1e21) return (Object.is(n, -0) ? "-0" : n) + ".0";
  return String(n);
}

function $f32(n) {
  if (n === 0 || !Number.isFinite(n)) return $f64(n);
  const a = Math.abs(n);
  let found = Number(a.toExponential(8));
  for (let p = 1; p < 9; p++) {
    const s = a.toExponential(p - 1);
    const near = Number(s);
    if (Math.fround(near) === a) {
      found = near;
      break;
    }
    const e = s.indexOf("e");
    const m = Number(s.slice(0, e).replace(".", "")) + (near < a ? 1 : -1);
    const far = Number(m + "e" + (Number(s.slice(e + 1)) - (p - 1)));
    if (Math.fround(far) === a) {
      found = far;
      break;
    }
  }
  return $f64(n < 0 ? -found : found);
}

const lines = fs.readFileSync(process.argv[2], "utf8").split("\n");
let checked = 0;
let bad = 0;
for (const line of lines) {
  if (!line) continue;
  const at = line.indexOf(" ");
  const hex = line.slice(0, at);
  const got = line.slice(at + 1);
  let want;
  if (hex[0] === "f") {
    dv.setUint32(0, Number("0x" + hex.slice(1)));
    want = $f32(dv.getFloat32(0));
  } else {
    dv.setBigUint64(0, BigInt("0x" + hex.slice(1)));
    want = $f64(dv.getFloat64(0));
  }
  checked++;
  if (want !== got) {
    bad++;
    if (bad <= 10) console.log("MISMATCH " + hex + " js=" + want + " native=" + got);
  }
}
console.log("checked " + checked + " mismatches " + bad);
"#;

/// A directory this *process* owns.
///
/// The process id is in the name, and it has to be: two overlapping
/// `cargo test` runs — routine while several agents are building the same tree
/// — otherwise share `float-parity/floats`, and the second overwrites the
/// binary the first is executing. On macOS that is not an error, it is a child
/// that never returns, and a full-suite run that never completes. The same
/// pattern `--check-reproducible` uses, for the same reason.
/// A scratch tree of this process's, one subtree per caller.
///
/// Per *test*, not only per process: the parity sweep ends by deleting its
/// tree, and under a parallel harness the runtime-unit test is compiling into
/// a sibling at that moment. A shared root made that a race — the sweep's
/// `remove_dir_all` took the directory out from under a live `rustc` — so each
/// test names its own subtree and deletes only what it owns.
fn workspace(name: &str) -> PathBuf {
    crate::sweep::once();
    crate::sweep::claim("float-parity", name);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("float-parity-{}", std::process::id()))
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The JavaScript engine the rest of the suite runs, or `None`.
fn engine() -> Option<&'static str> {
    ["bun", "node"].into_iter().find(|candidate| {
        Command::new(candidate)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .capped_status()
            .is_ok_and(|s| s.success())
    })
}

fn supported() -> bool {
    if !AVAILABLE {
        return !crate::ci::missing(
            "float parity",
            "no runtime archive was built for this host, so there is nothing to render a float \
             with",
        );
    }
    true
}

/// Every `F32` bit pattern the corpus covers, in a fixed order.
fn singles() -> Vec<u32> {
    let mut bits: Vec<u32> = [
        0.1f32,
        0.2,
        0.3,
        1.0 / 3.0,
        16_777_216.0,
        16_777_217.0,
        1e-45,
        1e-40,
    ]
    .iter()
    .chain(&[f32::MAX, f32::MIN, f32::MIN_POSITIVE, f32::EPSILON, -0.0])
    .chain(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY])
    .map(|v| v.to_bits())
    .collect();
    // A power of two has a gap below it half the gap above, so its shortest
    // spelling is found on the wide side; each with both neighbours.
    for k in 0..=276u32 {
        let at = if k < 23 { 1 << k } else { (k - 22) << 23 };
        for b in [at - 1, at, at + 1] {
            bits.push(b);
            bits.push(b | 0x8000_0000);
        }
    }
    let mut b: u32 = 0;
    loop {
        bits.push(b);
        match b.checked_add(4093) {
            Some(next) => b = next,
            None => break,
        }
    }
    bits
}

/// Every bit pattern the corpus covers, in a fixed order.
///
/// Deterministic on purpose: a parity test whose corpus moves between runs
/// reports a failure nobody can reproduce. The generator is a plain xorshift
/// with a written-down seed for the same reason.
fn corpus() -> Vec<u64> {
    let mut bits: Vec<u64> = Vec::with_capacity(4_200_000);
    let named: &[f64] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1,
        0.2,
        0.3,
        1.0 / 3.0,
        2.0 / 3.0,
        4.35,
        1.5,
        2.5,
        0.5,
        100.0,
        // The `k <= n <= 21` boundary, from both sides.
        1e20,
        1e21,
        1e22,
        123_456_789_012_345_678_901.0,
        1_234_567_890_123_456_789_012.0,
        // The `-6 < n` boundary, from both sides.
        1e-6,
        1e-7,
        0.000_001,
        0.000_000_1,
        1e100,
        1e-100,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        // The largest subnormal, as its bit pattern — a decimal literal for it
        // is longer than a double holds, and rounds to the smallest *normal*
        // one line above.
        f64::from_bits(0x000f_ffff_ffff_ffff),
        // And the smallest, at both signs.
        5e-324,
        -5e-324,
        // 2^53 and the first integer a double cannot represent.
        9_007_199_254_740_992.0,
        9_007_199_254_740_993.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for v in named {
        bits.push(v.to_bits());
    }
    // The subnormals at both ends of the pattern space, and their negatives.
    for i in 1u64..40_000 {
        bits.push(i);
        bits.push(u64::MAX - i);
    }
    for p in -320i32..=308 {
        bits.push(10f64.powi(p).to_bits());
    }
    // The whole `f32` domain widened, strided by a prime so the sweep is not
    // aligned to any exponent boundary.
    let mut b: u32 = 0;
    loop {
        bits.push(f64::from(f32::from_bits(b)).to_bits());
        match b.checked_add(2039) {
            Some(next) => b = next,
            None => break,
        }
    }
    // Uniform over the *pattern*, which is uniform over the exponent — the
    // opposite of uniform over the value, and the one that reaches `1e-300`.
    let mut s: u64 = 0x243F_6A88_85A3_08D3;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..1_500_000 {
        bits.push(next());
    }
    // And the values a program actually prints.
    for i in -20_000i64..20_000 {
        let v = i as f64;
        bits.push(v.to_bits());
        bits.push((v / 10.0).to_bits());
        bits.push((v / 1000.0).to_bits());
    }
    bits
}

/// The corpus, rendered natively, checked against JavaScript.
#[test]
// COMPILED OUT, not ignored, on a host no runtime is built for. An `ignore`
// here reported one skipped test per such host for as long as the host
// existed, and a skipped test is a line in a summary that nobody ever acts on;
// a `cfg` says the same thing by the test not being there. macOS and Linux are
// every host `cli/build.rs` writes an archive for, and every host this
// workflow runs on, so nothing that CI could reach is removed by this.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn a_native_float_renders_as_javascript_renders_it() {
    if !supported() {
        return;
    }
    let Some(engine) = engine() else {
        crate::ci::missing(
            "float parity",
            "no JavaScript engine (`bun` or `node`) is on PATH",
        );
        return;
    };
    let dir = workspace("parity");
    let archive = crate::shared::runtime_archive();
    let source = dir.join("floats.c");
    let binary = dir.join("floats");
    std::fs::write(&source, DRIVER).unwrap();

    // `build/link.rs`'s own driver and trailing arguments
    // (`shared::product_cc`), because the archive on the far side of this link
    // is the product's — a musl one on Linux — and a harness that answered the
    // libc question differently would not link at all.
    let mut cc = crate::shared::product_cc();
    cc.arg("-std=c11")
        .arg("-O1")
        .arg("-o")
        .arg(&binary)
        .arg(&source)
        .arg(archive);
    cc.args(crate::shared::product_link_args());
    let built = cc.capped_output().unwrap();
    assert!(
        built.status.success(),
        "the driver did not build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    crate::sweep::kept::settle(&binary);

    let bits = corpus();
    let narrow = singles();
    let mut input = String::with_capacity(bits.len().saturating_mul(18));
    for b in &bits {
        input.push_str(&format!("d{b:016x}\n"));
    }
    for b in &narrow {
        input.push_str(&format!("f{b:08x}\n"));
    }
    let corpus_path = dir.join("corpus.txt");
    let rendered = dir.join("rendered.txt");
    std::fs::write(&corpus_path, &input).unwrap();

    let out = Command::new(&binary)
        .arg(&corpus_path)
        .arg(&rendered)
        .capped_output()
        .unwrap();
    assert!(
        out.status.success(),
        "the driver failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let checker = dir.join("check.js");
    std::fs::write(&checker, CHECKER).unwrap();

    let checked = Command::new(engine)
        .arg(&checker)
        .arg(&rendered)
        .capped_output()
        .unwrap();
    let report = String::from_utf8_lossy(&checked.stdout).to_string();
    assert!(
        checked.status.success(),
        "the checker failed: {}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let last = report.lines().last().unwrap_or_default();
    assert!(
        last.ends_with("mismatches 0"),
        "native and JavaScript float rendering disagree:\n{report}"
    );
    // A corpus that silently became empty would "pass", and so would a driver
    // that rendered half of it. The count is asserted against the corpus's own
    // length, which is the same reason `conformance_suite_passes` counts its
    // assertions.
    let count: usize = last
        .split_whitespace()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert_eq!(
        count,
        bits.len() + narrow.len(),
        "the driver did not render every value"
    );
    eprintln!("float parity: {count} values, 0 mismatches");
    // The corpus and its rendering are about seventy megabytes together, and
    // the directory is this process's, so nothing else can be reading them.
    let _ = std::fs::remove_dir_all(&dir);
}

/// The copy of `$f64` and `$f32` this file checks against is the runtime's own.
///
/// Not a formality: the whole test is worthless if the JavaScript side drifts
/// into being a second implementation of the thing under test. Each clause is
/// looked for in `backend/js/runtime.js` itself.
#[test]
fn the_javascript_side_is_the_runtimes_own() {
    let js = include_str!("../../../crates/js/src/compiler/backend/js/runtime.js");
    for clause in [
        r#"if (Number.isNaN(n)) return "NaN";"#,
        r#"if (n === Infinity) return "inf";"#,
        r#"if (n === -Infinity) return "-inf";"#,
        r#"if (Number.isInteger(n) && Math.abs(n) < 1e21) return (Object.is(n, -0) ? "-0" : n) + ".0";"#,
        "return String(n);",
    ] {
        assert!(js.contains(clause), "`$f64` no longer contains `{clause}`");
        assert!(
            CHECKER.contains(clause),
            "this file's copy no longer contains `{clause}`"
        );
    }
    let start = js
        .find("function $f32(n) {")
        .expect("`$f32` is in the runtime");
    let body = &js[start..];
    let body = &body[..body.find("\n}\n").expect("`$f32` ends") + 2];
    for clause in body.lines() {
        assert!(
            CHECKER.contains(clause),
            "this file's copy of `$f32` no longer contains `{clause}`"
        );
    }
}

/// The runtime's own unit tests, run with no features.
///
/// `buri-rt-tests` runs them with the default features; this is the runtime
/// with none, which `cli/runtime` has `cfg`s for. The binary is built once per
/// distinct input ([`runtime_test_binary`]) and its tests run every time.
///
/// It is here rather than in `native/runtime.rs` because that file's whole
/// argument is that what matters is the *C ABI*, and this is the opposite
/// claim: the algorithms inside — the ECMA-262 presentation rule, the UTF-16
/// hash, the JavaScript whitespace set — are worth testing in Rust, where a
/// failure names the line.
#[test]
// Compiled out rather than ignored, for the reason the corpus test above
// states: `cli/runtime` is written for macOS and Linux and a third host has no
// question to answer here, so it gets no test rather than a skipped one.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_runtimes_own_unit_tests_pass() {
    let binary = runtime_test_binary();
    let out = Command::new(&binary).capped_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "the runtime's own tests failed:\n{text}"
    );
    let summary = text
        .lines()
        .find(|l| l.starts_with("test result"))
        .unwrap_or_default();
    // Zero tests would pass silently, and this file's whole point is that a
    // test nothing runs is not a test.
    //
    // The **count**, parsed, and not `text.contains("0 passed")` — which is
    // what this was and which is true of "30 passed" as well as of "0 passed".
    // It passed for as long as the runtime had between one and nine tests and
    // then between eleven and twenty-nine, and the tenth and the thirtieth
    // each broke it; a substring is not a number.
    let passed: usize = summary
        .split_whitespace()
        .zip(summary.split_whitespace().skip(1))
        .find(|(_, word)| *word == "passed;")
        .and_then(|(count, _)| count.parse().ok())
        .unwrap_or(0);
    assert!(passed > 0, "the runtime ran no tests:\n{text}");
    eprintln!("runtime unit tests: {summary}");
}

/// The flags of the runtime's `rustc --test` build, beyond the output path.
const RUNTIME_TEST_FLAGS: [&str; 7] = [
    "--test",
    "--edition",
    "2024",
    "-C",
    "opt-level=1",
    // As in `[profile.test]`: the in-crate ThinLTO pass was a quarter of the CPU.
    "-C",
    "lto=off",
];

/// The runtime built with no features as a test binary, once per distinct
/// input ([`shared_build`], or `kept::built_once` without a home).
///
/// The key covers everything the build reads: every file under `cli/runtime`
/// (the modules, the assembly and the fonts it embeds), the flags, and the
/// `rustc -vV` of the compiler. The same inputs give the same binary, so a run
/// whose inputs an earlier run built skips the 20-odd CPU-seconds of the build
/// and runs that binary's tests.
fn runtime_test_binary() -> PathBuf {
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = Command::new(&rustc).arg("-vV").capped_output().unwrap();
    assert!(version.status.success(), "`{rustc} -vV` failed");
    let mut key = version.stdout;
    for flag in RUNTIME_TEST_FLAGS {
        key.extend_from_slice(flag.as_bytes());
        key.push(0);
    }
    let mut files = Vec::new();
    let mut dirs = vec![runtime.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for file in &files {
        let bytes = std::fs::read(file).unwrap();
        key.extend_from_slice(
            file.strip_prefix(&runtime)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes(),
        );
        key.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        key.extend_from_slice(&bytes);
    }
    let digest = buri::build::sha256::hash_bytes(&key);
    let key = format!("runtime-unit-tests-{}", digest.get(..16).unwrap_or(&digest));
    crate::sweep::once();
    let build = |binary: &Path| {
        let built = Command::new(&rustc)
            .args(RUNTIME_TEST_FLAGS)
            .arg("-o")
            .arg(binary)
            .arg(runtime.join("lib.rs"))
            .capped_output()
            .unwrap();
        assert!(
            built.status.success(),
            "the runtime did not build as a test binary:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
    };
    shared_build(&key, &build)
        .unwrap_or_else(|| crate::sweep::kept::built_once(&key, "runtime-tests", build))
}

/// The binary for `key` in `~/.buri/toolchain-build/runtime/`, the store
/// `cli/build.rs` keeps its runtime archives in, built there when missing.
///
/// Every target directory on the machine shares that store, and CI keeps it
/// from one run to the next, so the runtime builds once per input rather than
/// once per target directory. `None` without a writable home.
fn shared_build(key: &str, build: &dyn Fn(&Path)) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let root = PathBuf::from(std::env::var_os("HOME")?).join(".buri/toolchain-build/runtime");
    std::fs::create_dir_all(&root).ok()?;
    let lock = std::fs::File::create(root.join(format!("{key}.lock"))).ok()?;
    lock.lock().ok()?;
    let entry = root.join(key);
    let binary = entry.join("runtime-tests");
    let digest = |path: &Path| {
        std::fs::read(path)
            .ok()
            .map(|bytes| buri::build::sha256::hash_bytes(&bytes))
    };
    let kept = std::fs::read_to_string(entry.join("sha256")).ok();
    if kept.is_none() || kept != digest(&binary) {
        std::fs::create_dir_all(&entry).ok()?;
        let partial = entry.join(format!(".runtime-tests.{}", std::process::id()));
        build(&partial);
        std::fs::rename(&partial, &binary).ok()?;
        std::fs::write(entry.join("sha256"), digest(&binary)?).ok()?;
    }
    // CI carries the store as an artifact, which drops the executable bit.
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).ok()?;
    // Kept fresh for `cli/build.rs`'s prune, and for CI to keep.
    std::fs::write(entry.join("used"), b"").ok()?;
    Some(binary)
}
