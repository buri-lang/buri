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
    family: &'static str,
    name: String,
    fn_def: String,
    /// Optional extra verification-only declarations (e.g., `refinement` blocks).
    verify_extra: String,
    /// Runtime check body called from `main` with `vals: [Int]` of boundary + random inputs.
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
            family: "arith",
            name,
            fn_def,
            verify_extra: String::new(),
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
            family: "inv",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family C: Direct struct `transition`.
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
            family: "trans",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family D: Container-wrapped `transition` (`Option<Mono>`, `Result<Mono, Str>`, `(Mono, Int)`).
    let reqs_d = [
        "m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000",
        "m.v >= -1000 && m.v <= 1000 && d >= -1000 && d <= 1000",
        "true",
    ];
    let container_specs: [(&str, &str, &str); 6] = [
        (
            "Option<Mono>",
            "if (d >= 0) { .Some(Mono { v: m.v + d }) } else { .None }",
            "match (ret) { .Some(r) => r.v >= a, .None => true }",
        ),
        (
            "Option<Mono>",
            ".Some(Mono { v: m.v - d })",
            "match (ret) { .Some(r) => r.v >= a, .None => true }",
        ),
        (
            "Result<Mono, Str>",
            "if (d >= 0) { .Ok(Mono { v: m.v + d }) } else { .Err(\"neg\") }",
            "match (ret) { .Ok(r) => r.v >= a, .Err(_) => true }",
        ),
        (
            "Result<Mono, Str>",
            ".Ok(Mono { v: m.v - d })",
            "match (ret) { .Ok(r) => r.v >= a, .Err(_) => true }",
        ),
        ("(Mono, Int)", "(Mono { v: m.v + d }, d)", "ret.0.v >= a"),
        ("(Mono, Int)", "(Mono { v: m.v - d }, d)", "ret.0.v >= a"),
    ];
    for i in 0..16 {
        let req = *rng.pick(&reqs_d);
        let (ret_ty, body, check_expr) = *rng.pick(&container_specs);
        let name = format!("container_{i}");
        let req_rt = req.replace("m.v", "a");
        let fn_def = format!(
            "export fn {name}(m: Mono, d: Int): {ret_ty}\n    requires ({req})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, d) => {{
                if (!acc2) {{ false }} else if ({req_rt}) {{
                    let ret = {name}(Mono {{ v: a }}, d);
                    {check_expr}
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
            family: "container",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family E: Measured recursion (`recurses` / `terminates`) + interprocedural helper calls.
    let rec_specs: [(&str, &str, &str, &str, &str); 6] = [
        (
            "0 <= n && n <= 20",
            "n decreases",
            "n == 0",
            "if (n == 0) { 0 } else { {name}(n - 1) }",
            "ret == 0",
        ),
        (
            "0 <= n && n <= 20",
            "n decreases",
            "n <= 1",
            "if (n <= 1) { n } else { {name}(n - 2) }",
            "ret >= 0 && ret <= 1",
        ),
        (
            "0 <= n && n <= 20",
            "n decreases",
            "n == 0",
            "if (n == 0) { 0 } else { let _ = helper_inc(n); {name}(n - 1) }",
            "ret == 0",
        ),
        (
            "n <= 20",
            "n decreases",
            "n == 0",
            "if (n == 0) { 0 } else { {name}(n - 1) }",
            "ret == 0",
        ),
        (
            "0 <= n && n <= 20",
            "n decreases",
            "n == 0",
            "if (n == 0) { 0 } else { {name}(n) }",
            "ret == 0",
        ),
        (
            "0 <= n && n <= 20",
            "n decreases",
            "n == 0",
            "if (n == 0) { helper_inc(0) } else { {name}(n - 1) }",
            "ret == 1",
        ),
    ];
    for i in 0..12 {
        let (req, rec_clause, term_clause, body_tmpl, ens_rt) = *rng.pick(&rec_specs);
        let name = format!("rec_{i}");
        let body = body_tmpl.replace("{name}", &name);
        let fn_def = format!(
            "export fn {name}(n: Int): Int\n    requires ({req})\n    recurses ({rec_clause})\n    terminates ({term_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let ok = vals.fold(fn(acc, n) => {{
        if (!acc) {{ false }} else if ({req} && n >= -5 && n <= 20) {{
            let ret = {name}(n);
            {ens_rt}
        }} else {{
            true
        }}
    }}, true);
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "rec",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family F: `refinement` (`project`, `init`, `step`, `internal`) checked against runtime execution.
    let ref_specs: [(&str, &str, &str, &str, &str); 4] = [
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k < 1000",
            "Stack { count: s.count + k, tag: s.tag }",
            "s.count + k",
            "s.count + k",
            "Stack { count: s.count, tag: if (s.tag == 0) { 1 } else { 0 } }",
        ),
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k < 1000",
            "Stack { count: s.count + k, tag: s.tag }",
            "s.count + k + 1",
            "s.count + k + 1",
            "Stack { count: s.count, tag: s.tag }",
        ),
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k <= s.count",
            "Stack { count: s.count - k, tag: s.tag }",
            "s.count - k",
            "s.count - k",
            "Stack { count: s.count, tag: if (s.tag == 0) { 1 } else { 0 } }",
        ),
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k < 1000",
            "Stack { count: s.count + k, tag: s.tag }",
            "s.count + k",
            "s.count + k",
            "Stack { count: s.count + 1, tag: s.tag }",
        ),
    ];
    for i in 0..12 {
        let (req, step_body, spec_expr, rt_spec, internal_body) = *rng.pick(&ref_specs);
        let name = format!("ref_{i}");
        let req_rt = req.replace("s.count", "a");
        let rt_spec_check = rt_spec.replace("s.count", "a");
        let fn_def = format!(
            r#"export fn {name}_init(): Stack {{
    Stack {{ count: 0, tag: 0 }}
}}

export fn {name}_step(s: Stack, k: Int): Stack
    requires ({req})
{{
    {step_body}
}}

export fn {name}_flip(s: Stack): Stack {{
    {internal_body}
}}
"#
        );
        let verify_extra = format!(
            r#"refinement {name}_ref {{
    project(s: Stack): Int {{ s.count }}
    init empty(): {name}_init() => 0;
    step advance(s: Stack, k: Int) requires ({req}): {name}_step(s, k) => {spec_expr};
    internal toggle(s: Stack): {name}_flip(s);
}}
"#
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let init_ok = {name}_init().count == 0;
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            let s = Stack {{ count: a, tag: 0 }};
            let flip_ok = {name}_flip(s).count == s.count;
            if (!flip_ok) {{ false }} else {{
                vals.fold(fn(acc2, k) => {{
                    if (!acc2) {{ false }} else if ({req_rt}) {{
                        let next = {name}_step(s, k);
                        next.count == ({rt_spec_check})
                    }} else {{
                        true
                    }}
                }}, true)
            }}
        }}
    }}, init_ok);
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "refinement",
            name,
            fn_def,
            verify_extra,
            harness_call,
        });
    }

    // Family G: List `.at(...)` bounds & indexing.
    let list_specs: [(&str, &str, &str, &str); 6] = [
        ("0 <= i && i < xs.length()", "true", "xs.at(i)", "true"),
        (
            "0 <= i && i + 1 < xs.length()",
            "true",
            "xs.at(i + 1)",
            "true",
        ),
        ("xs.length() > 0", "true", "xs.at(xs.length() - 1)", "true"),
        (
            "true",
            "true",
            "if (0 <= i && i < xs.length()) { xs.at(i) } else { 0 }",
            "true",
        ),
        ("0 <= i && i <= xs.length()", "true", "xs.at(i)", "true"),
        ("true", "true", "xs.at(i)", "true"),
    ];
    for i in 0..12 {
        let (req, ens_clause, body, ens_rt) = *rng.pick(&list_specs);
        let name = format!("list_{i}");
        let fn_def = format!(
            "export fn {name}(xs: [Int], i: Int): Int\n    requires ({req})\n    ensures ({ens_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}(vals: [Int]): Result<(), Str> {{
    let samples = [[], [42], [-10, 0, 10], [1, 2, 3, 4, 5]];
    let ok = samples.fold(fn(acc, xs) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, i) => {{
                if (!acc2) {{ false }} else if ({req}) {{
                    let _ret = {name}(xs, i);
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
            family: "list",
            name,
            fn_def,
            verify_extra: String::new(),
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

export struct Stack {
    export count: Int,
    export tag: Int,
}

export fn helper_inc(x: Int): Int
    requires (0 <= x && x <= 1000)
    ensures (return == old(x) + 1)
{
    x + 1
}
"#;

    // 1. Run `buri verify --force` on each generated program independently.
    let verifier_scratch = Scratch::new("verify");
    verifier_scratch.write("lib/m/BUILD.buri", "library {}\n");

    let mut verified_cases: Vec<&GeneratedCase> = Vec::new();
    for case in &cases {
        verifier_scratch.write(
            "lib/m/lib.buri",
            &format!("{preamble}\n{}\n{}", case.fn_def, case.verify_extra),
        );
        let out = verifier_scratch.buri(&["verify", "--force", "//lib/m"]);
        if out.status.success() {
            verified_cases.push(case);
        }
    }

    for family in [
        "arith",
        "inv",
        "trans",
        "container",
        "rec",
        "refinement",
        "list",
    ] {
        let count = verified_cases.iter().filter(|c| c.family == family).count();
        assert!(
            count >= 1,
            "differential generator should produce at least 1 verified case in family `{family}` (got 0)"
        );
    }
    assert!(
        verified_cases.len() >= 25,
        "differential generator should produce at least 25 verified cases (got {} of {})",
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
        5,
        7,
        -7,
        20,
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
