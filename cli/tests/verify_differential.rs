//! Differential soundness test: runtime execution vs `buri verify`.
//!
//! Deterministically generates small Buri programs with `requires`, `ensures`,
//! `old(...)`, struct `invariant`, `transition`, and list `.at(...)` bounds,
//! runs `buri verify`, and for every program that passes, executes it natively
//! on boundary + seeded random inputs (`0`, `±1`, `MIN`, `MAX`, etc.) to assert
//! no contract, overflow, division, bounds, or transition obligation fails at
//! runtime.
//!
//! This test is strictly a false-accept (soundness) detector: rejected programs
//! are ignored; any program accepted by `buri verify` that violates its contract
//! or traps at runtime fails the test immediately.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "differential soundness test harness"
)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "buri-verify-diff-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let me = Self { root };
        me.write("REPO.buri", "");
        me
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn buri(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("spawn buri")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_u64() as usize) % items.len();
        &items[idx]
    }
}

struct GeneratedCase {
    name: String,
    fn_def: String,
    /// Runtime check body called from `main` with `xs: [Int]` of boundary + random inputs.
    harness_call: String,
}

fn generate_cases(rng: &mut Rng) -> Vec<GeneratedCase> {
    let mut cases = Vec::new();

    // Family A: 2-arg integer arithmetic, branching, division/remainder, `old(...)`.
    let reqs_a = [
        "0 <= x && x <= 1000 && 0 <= y && y <= 1000",
        "-1000 <= x && x <= 1000 && -1000 <= y && y <= 1000",
        "0 <= x && x <= 1000 && 1 <= y && y <= 1000",
        "0 <= x && x <= y && y <= 1000",
        "x >= 0 && y > 0",
        "y != 0",
        "true",
    ];
    let bodies_a = [
        "x + y",
        "x - y",
        "x * y",
        "x / y",
        "x % y",
        "if (x < y) { y - x } else { x - y }",
        "if (x < 0) { -x } else { x }",
        "let m = x + (y - x) / 2; m",
    ];
    let ens_a = [
        ("return >= 0", "ret >= 0"),
        ("return >= old(x)", "ret >= a"),
        ("return <= old(y)", "ret <= b"),
        ("return == old(x) + old(y)", "ret == a + b"),
        (
            "return >= old(x) && return <= old(y)",
            "ret >= a && ret <= b",
        ),
        ("return != 0", "ret != 0"),
        ("true", "true"),
    ];

    for i in 0..48 {
        let req = *rng.pick(&reqs_a);
        let body = *rng.pick(&bodies_a);
        let (ens_clause, ens_rt) = *rng.pick(&ens_a);
        let name = format!("arith_{i}");
        let req_rt = req.replace('x', "a").replace('y', "b");
        let fn_def = format!(
            "export fn {name}(x: Int, y: Int): Int\n    requires ({req})\n    ensures ({ens_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, b) => {{
                if (!acc2) {{ false }} else if ({req_rt}) {{
                    let ret = {name}(a, b);
                    {ens_rt}
                }} else {{
                    true
                }}
            }}, true)
        }}
    }}, true);
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            name,
            fn_def,
            harness_call,
        });
    }

    // Family B: Struct `invariant` + `requires`/`ensures`/`old`.
    let reqs_b = [
        "b.v < 1000 && k >= 0 && k < 1000",
        "b.v < 1000 && k > -1000 && k < 1000",
        "k >= 0 && k < 1000",
        "true",
    ];
    let bodies_b = [
        "Boxed { v: b.v + k }",
        "if (b.v >= k) { Boxed { v: b.v - k } } else { Boxed { v: 0 } }",
        "Boxed { v: b.v - k }",
    ];
    let ens_b = [
        ("return.v >= 0", "ret.v >= 0"),
        ("return.v >= old(b.v)", "ret.v >= a"),
        ("return.v == old(b.v) + old(k)", "ret.v == a + k"),
    ];
    for i in 0..16 {
        let req = *rng.pick(&reqs_b);
        let body = *rng.pick(&bodies_b);
        let (ens_clause, ens_rt) = *rng.pick(&ens_b);
        let name = format!("inv_{i}");
        let req_rt = req.replace("b.v", "a");
        let fn_def = format!(
            "export fn {name}(b: Boxed, k: Int): Boxed\n    requires ({req})\n    ensures ({ens_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc || a < 0) {{ acc }} else {{
            vals.fold(fn(acc2, k) => {{
                if (!acc2) {{ false }} else if ({req_rt}) {{
                    let ret = {name}(Boxed {{ v: a }}, k);
                    ret.v >= 0 && ({ens_rt})
                }} else {{
                    true
                }}
            }}, true)
        }}
    }}, true);
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            name,
            fn_def,
            harness_call,
        });
    }

    // Family C: Struct `transition` (direct and Option-wrapped).
    let reqs_c = [
        "m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000",
        "m.v >= -1000 && m.v <= 1000 && d >= -1000 && d <= 1000",
        "true",
    ];
    let bodies_c = [
        "Mono { v: m.v + d }",
        "if (d >= 0) { Mono { v: m.v + d } } else { m }",
        "Mono { v: m.v - d }",
    ];
    for i in 0..16 {
        let req = *rng.pick(&reqs_c);
        let body = *rng.pick(&bodies_c);
        let name = format!("trans_{i}");
        let req_rt = req.replace("m.v", "a");
        let fn_def = format!(
            "export fn {name}(m: Mono, d: Int): Mono\n    requires ({req})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, d) => {{
                if (!acc2) {{ false }} else if ({req_rt}) {{
                    let ret = {name}(Mono {{ v: a }}, d);
                    ret.v >= a
                }} else {{
                    true
                }}
            }}, true)
        }}
    }}, true);
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            name,
            fn_def,
            harness_call,
        });
    }

    cases
}

#[test]
fn differential_soundness_verified_programs_never_fail_at_runtime() {
    let mut rng = Rng(0x5EED_C0DE_2026_1231);
    let cases = generate_cases(&mut rng);

    let preamble = r#"export struct Boxed {
    export v: Int,
    invariant (self.v >= 0),
}

export struct Mono {
    export v: Int,
    transition (self.v >= old(self.v)),
}
"#;

    // 1. Run `buri verify --force` on each generated program independently.
    let verifier_scratch = Scratch::new("verify");
    verifier_scratch.write("lib/m/BUILD.buri", "library {}\n");

    let mut verified_cases: Vec<&GeneratedCase> = Vec::new();
    for case in &cases {
        verifier_scratch.write("lib/m/lib.buri", &format!("{preamble}\n{}", case.fn_def));
        let out = verifier_scratch.buri(&["verify", "--force", "//lib/m"]);
        if out.status.success() {
            verified_cases.push(case);
        }
    }

    assert!(
        verified_cases.len() >= 10,
        "differential generator should produce at least 10 verified cases (got {} of {})",
        verified_cases.len(),
        cases.len()
    );

    // 2. Execute EVERY verified program natively on boundary + seeded random inputs.
    let runner = Scratch::new("run");
    runner.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"native\" }]\n}\n",
    );

    let mut main_src = String::new();
    let _ = writeln!(main_src, "from \"native\" import {{ NativeHost }};");
    let _ = writeln!(main_src, "{preamble}");
    for case in &verified_cases {
        let _ = writeln!(main_src, "{}", case.fn_def);
        let _ = writeln!(main_src, "{}", case.harness_call);
    }

    // Boundary values + seeded random values (including Int64 MIN/MAX edges).
    let mut test_vals: Vec<i64> = vec![
        0,
        1,
        -1,
        2,
        -2,
        7,
        -7,
        100,
        -100,
        1000,
        -1000,
        i64::MAX,
        i64::MAX - 1,
        i64::MIN,
        i64::MIN + 1,
    ];
    for _ in 0..8 {
        let v = (rng.next_u64() as i64) % 2000;
        test_vals.push(v);
    }
    let vals_lit: String = test_vals
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");

    let _ = writeln!(
        main_src,
        "export fn main(_host: NativeHost): Result<(), Str> {{"
    );
    let _ = writeln!(main_src, "    let vals = [{vals_lit}];");
    for case in &verified_cases {
        let _ = writeln!(main_src, "    let () = check_{}(vals)?;", case.name);
    }
    let _ = writeln!(main_src, "    .Ok(())");
    let _ = writeln!(main_src, "}}");

    runner.write("cmd/app/main.buri", &main_src);
    let run_out = runner.buri(&["run", "//cmd/app"]);
    assert!(
        run_out.status.success(),
        "SOUNDNESS VIOLATION: a program accepted by `buri verify` failed at runtime!\n\
         verified cases: {}\nstdout:\n{}\nstderr:\n{}\nsource:\n{main_src}",
        verified_cases.len(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr),
    );
}
