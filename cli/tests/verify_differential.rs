//! Differential soundness test: runtime execution vs `buri verify`.
//!
//! Deterministically generates small Buri programs across the full surface that
//! `crates/verify` models:
//! - Family A (`arith`): `Int` arithmetic, branching, division/remainder, `old(...)`
//! - Family B (`inv`): direct struct `invariant`
//! - Family C (`trans`): direct struct `transition`
//! - Family D (`container`): container-wrapped `transition` & `invariant`
//!   (`Option`, `Result`, tuples, lists, nested structs, multi-param `Mono`)
//! - Family E (`rec`): measured recursion (`decreases`, `increases`, mutual
//!   recursion, helper calls, recursion through `match`/`?`/`&&`)
//! - Family F (`refinement`): all 5 refinement shapes (`init =>`, `init ensures`,
//!   `step =>`, `step ensures`, `internal` with & without `decreases`)
//! - Family G (`list`): `length`, `at`, `isEmpty`, `get`, `push`, `pushFront`,
//!   `concat`, `reverse`, `take`, `drop`, `slice`
//! - Family H (`widths`): `I8`, `I16`, `I32`, `U8`, `U16`, `U32`, `U64`
//! - Family I (`logic_bits`): short-circuit `&&`/`||`, `!`, bitwise `&`/`|`/`^`/`~`,
//!   and `Float` `==`/`!=` (including `NaN` / `-0.0`)
//! - Family J (`patterns`): `match` (literal, tuple, struct, variant, array + `..rest`,
//!   `|` or-patterns, `if` guards) and `let` destructuring
//! - Family K (`try_early`): early-exit `?` on `Option` and `Result` (including transitions)
//! - Family L (`stdlib_ops`): `Str`, `Set`, `Map`, `Option`, `Result`, `Path`
//! - Family M (`forall`): `forall` over `Int`, guarded lists, and invariant structs
//! - Family N (`consts_eq_flags`): module `const`, structural `==`/`!=`, `derive Flags`
//! - Family O (`traits`): `trait` + `impl` direct and generic calls
//! - Family P (`closures`): `Lambda` captures and `FunctionReference` higher-order calls
//! - Separate test (`differential_soundness_cross_module`): multi-module imports
//!
//! For every program accepted by `buri verify --force`, compiles and executes it
//! natively on boundary + seeded random inputs to assert no contract, overflow,
//! division, bounds, invariant, or transition obligation fails at runtime.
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
    /// Runtime check function `check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str>`.
    harness_call: String,
}

fn add_core_families(rng: &mut Rng, cases: &mut Vec<GeneratedCase>) {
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

    for i in 0..32 {
        let req = *rng.pick(&reqs_a);
        let body = *rng.pick(&bodies_a);
        let (ens_clause, ens_rt) = *rng.pick(&ens_a);
        let name = format!("arith_{i}");
        let req_rt = req.replace('x', "a").replace('y', "b");
        let fn_def = format!(
            "export fn {name}(x: Int, y: Int): Int\n    requires ({req})\n    ensures ({ens_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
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
    for i in 0..12 {
        let req = *rng.pick(&reqs_b);
        let body = *rng.pick(&bodies_b);
        let (ens_clause, ens_rt) = *rng.pick(&ens_b);
        let name = format!("inv_{i}");
        let req_rt = req.replace("b.v", "a");
        let fn_def = format!(
            "export fn {name}(b: Boxed, k: Int): Boxed\n    requires ({req})\n    ensures ({ens_clause})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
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
    for i in 0..10 {
        let req = *rng.pick(&reqs_c);
        let body = *rng.pick(&bodies_c);
        let name = format!("trans_{i}");
        let req_rt = req.replace("m.v", "a");
        let fn_def = format!(
            "export fn {name}(m: Mono, d: Int): Mono\n    requires ({req})\n{{\n    {body}\n}}\n"
        );
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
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

    // Family D: Container-wrapped `transition` & `invariant` (`Option`, `Result`, tuples,
    // lists, nested struct `WrapMono`, multi-param `Mono`).
    let container_specs: [(&str, &str, &str, &str); 10] = [
        (
            "export fn {name}(m: Mono, d: Int): Option<Mono>\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    if (d >= 0) {{ .Some(Mono {{ v: m.v + d }}) }} else {{ .None }}\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "match (ret) { .Some(r) => r.v >= a, .None => true }",
        ),
        (
            "export fn {name}(m: Mono, d: Int): Option<Mono>\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    .Some(Mono {{ v: m.v - d }})\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "match (ret) { .Some(r) => r.v >= a, .None => true }",
        ),
        (
            "export fn {name}(m: Mono, d: Int): Result<Mono, Str>\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    if (d >= 0) {{ .Ok(Mono {{ v: m.v + d }}) }} else {{ .Err(\"neg\") }}\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "match (ret) { .Ok(r) => r.v >= a, .Err(_) => true }",
        ),
        (
            "export fn {name}(m: Mono, d: Int): (Mono, Int)\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    (Mono {{ v: m.v + d }}, d)\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "ret.0.v >= a",
        ),
        (
            "export fn {name}(m: Mono, d: Int): [Mono]\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    [Mono {{ v: m.v + d }}]\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "ret.length() == 1 && ret.at(0).v >= a",
        ),
        (
            "export fn {name}(m: Mono, d: Int): WrapMono\n    requires (m.v >= -1000 && m.v <= 1000 && d >= 0 && d <= 1000)\n{{\n    WrapMono {{ inner: Mono {{ v: m.v + d }} }}\n}}\n",
            "a >= -1000 && a <= 1000 && d >= 0 && d <= 1000",
            "let ret = {name}(Mono { v: a }, d);",
            "ret.inner.v >= a",
        ),
        (
            "export fn {name}(b: Boxed, k: Int): Option<Boxed>\n    requires (b.v < 1000 && k >= 0 && k < 1000)\n{{\n    .Some(Boxed {{ v: b.v + k }})\n}}\n",
            "a >= 0 && a < 1000 && d >= 0 && d < 1000",
            "let ret = {name}(Boxed { v: a }, d);",
            "match (ret) { .Some(r) => r.v >= 0, .None => true }",
        ),
        (
            "export fn {name}(b: Boxed, k: Int): [Boxed]\n    requires (b.v < 1000 && k >= 0 && k < 1000)\n{{\n    [Boxed {{ v: b.v + k }}, b]\n}}\n",
            "a >= 0 && a < 1000 && d >= 0 && d < 1000",
            "let ret = {name}(Boxed { v: a }, d);",
            "ret.length() == 2 && ret.at(0).v >= 0 && ret.at(1).v >= 0",
        ),
        (
            "export fn {name}(x: Mono, y: Mono): Mono\n    requires (x.v >= -1000 && x.v <= 1000 && y.v >= -1000 && y.v <= 1000)\n{{\n    if (x.v >= y.v) {{ x }} else {{ y }}\n}}\n",
            "a >= -1000 && a <= 1000 && d >= -1000 && d <= 1000",
            "let ret = {name}(Mono { v: a }, Mono { v: d });",
            "ret.v >= a && ret.v >= d",
        ),
        (
            "export fn {name}(x: Mono, y: Mono): Mono\n    requires (x.v >= -1000 && x.v <= 1000 && y.v >= -1000 && y.v <= 1000)\n{{\n    x\n}}\n",
            "a >= -1000 && a <= 1000 && d >= -1000 && d <= 1000",
            "let ret = {name}(Mono { v: a }, Mono { v: d });",
            "ret.v >= a || ret.v >= d",
        ),
    ];
    for (i, (fn_tmpl, req_rt, call_tmpl, check_expr)) in container_specs.iter().enumerate() {
        let name = format!("container_{i}");
        let fn_def = fn_tmpl
            .replace("{name}", &name)
            .replace("{{", "{")
            .replace("}}", "}");
        let call_stmt = call_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, d) => {{
                if (!acc2) {{ false }} else if ({req_rt}) {{
                    {call_stmt}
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

    // Family E: Measured recursion (`decreases`, `increases`, mutual recursion,
    // helper calls, recursion through `match`/`?`/`&&`).
    let rec_specs: [(&str, &str, &str); 9] = [
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { 0 } else { {name}(n - 1) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret == 0",
        ),
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n <= 1)\n{\n    if (n <= 1) { n } else { {name}(n - 2) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret >= 0 && ret <= 1",
        ),
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 10)\n    recurses (n increases)\n    terminates (n >= 10)\n{\n    if (n >= 10) { n } else { {name}(n + 1) }\n}\n",
            "0 <= n && n <= 10",
            "let ret = {name}(n); ret == 10",
        ),
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { helper_inc(0) } else { let _ = helper_inc(n); {name}(n - 1) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret == 1",
        ),
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    match (n) {\n        0 => 0,\n        _ => {name}(n - 1),\n    }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret == 0",
        ),
        (
            "export fn {name}(n: Int): Option<Int>\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { .Some(0) } else { let v = {name}(n - 1)?; .Some(v) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); match (ret) { .Some(v) => v == 0, .None => false }",
        ),
        (
            "export fn {name}(n: Int): Bool\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    n == 0 || (n > 0 && {name}(n - 1))\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret",
        ),
        (
            "fn {name}_odd(n: Int): Bool\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { false } else { {name}(n - 1) }\n}\nexport fn {name}(n: Int): Bool\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { true } else { {name}_odd(n - 1) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret == (n % 2 == 0)",
        ),
        (
            "export fn {name}(n: Int): Int\n    requires (0 <= n && n <= 20)\n    recurses (n decreases)\n    terminates (n == 0)\n{\n    if (n == 0) { 0 } else { {name}(n) }\n}\n",
            "0 <= n && n <= 20",
            "let ret = {name}(n); ret == 0",
        ),
    ];
    for (i, (fn_tmpl, req_rt, check_tmpl)) in rec_specs.iter().enumerate() {
        let name = format!("rec_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = vals.fold(fn(acc, n) => {{
        if (!acc) {{ false }} else if ({req_rt}) {{
            {check_body}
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

    // Family F: All 5 `refinement` shapes (`init =>`, `init ensures`, `step =>`,
    // `step ensures`, `internal` with & without `decreases`).
    let ref_specs: [(&str, &str, &str, &str, &str); 4] = [
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k < 1000",
            "Stack { count: s.count + k, tag: s.tag }",
            "s.count + k",
            "s.count + k",
            "Stack { count: s.count, tag: if (s.tag > 0) { s.tag - 1 } else { 0 } }",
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
            "Stack { count: s.count, tag: if (s.tag > 0) { s.tag - 1 } else { 0 } }",
        ),
        (
            "s.count >= 0 && s.count < 1000 && k >= 0 && k < 1000",
            "Stack { count: s.count + k, tag: s.tag }",
            "s.count + k",
            "s.count + k",
            "Stack { count: s.count + 1, tag: s.tag }",
        ),
    ];
    for (i, (req, step_body, spec_expr, rt_spec, internal_body)) in ref_specs.iter().enumerate() {
        let name = format!("ref_{i}");
        let req_rt = req.replace("s.count", "a");
        let rt_spec_check = rt_spec.replace("s.count", "a");
        let fn_def = format!(
            r#"export fn {name}_init(): Stack
    ensures (return.count == 0)
{{
    Stack {{ count: 0, tag: 0 }}
}}

export fn {name}_step(s: Stack, k: Int): Stack
    requires ({req})
{{
    {step_body}
}}

export fn {name}_drain(s: Stack): Stack
    requires (s.tag > 0)
{{
    {internal_body}
}}
"#
        );
        let verify_extra = format!(
            r#"refinement {name}_ref {{
    project(s: Stack): Int {{ s.count }}
    init empty(): {name}_init() => 0;
    init emptyEns() ensures (true);
    step advance(s: Stack, k: Int) requires ({req}): {name}_step(s, k) => {spec_expr};
    step advanceEns(s: Stack, k: Int) requires ({req}) ensures (s.count >= 0);
    internal drainNoDec(s: Stack) requires (s.tag > 0): {name}_drain(s);
    internal drainDec(s: Stack) requires (s.tag > 0) decreases (s.tag): {name}_drain(s);
}}
"#
        );
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let init_ok = {name}_init().count == 0;
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            let s = Stack {{ count: a, tag: 2 }};
            let drained = {name}_drain(s);
            let drain_ok = drained.count == s.count && drained.tag < s.tag;
            if (!drain_ok) {{ false }} else {{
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

    // Family G: List operations (`length`, `at`, `isEmpty`, `get`, `push`, `pushFront`,
    // `concat`, `reverse`, `take`, `drop`, `slice`).
    let list_specs: [(&str, &str, &str); 10] = [
        (
            "export fn {name}(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n{\n    xs.at(i)\n}\n",
            "0 <= i && i < xs.length()",
            "let _ = {name}(xs, i); true",
        ),
        (
            "export fn {name}(xs: [Int]): Bool\n    ensures (true)\n{\n    xs.isEmpty()\n}\n",
            "true",
            "{name}(xs) == (xs.length() == 0)",
        ),
        (
            "export fn {name}(xs: [Int], i: Int): Bool\n    requires (0 <= i && i < xs.length())\n    ensures (true)\n{\n    xs.get(i).isSome()\n}\n",
            "0 <= i && i < xs.length()",
            "{name}(xs, i)",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int], v: Int): Int\n    requires (xs.length() < 1000)\n    ensures (return >= 0)\n{\n    xs.push(ctx, v).length()\n}\n",
            "xs.length() < 1000",
            "{name}(c2, xs, i) == xs.length() + 1",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int], v: Int): Int\n    requires (xs.length() < 1000)\n    ensures (return >= 0)\n{\n    xs.pushFront(ctx, v).length()\n}\n",
            "xs.length() < 1000",
            "{name}(c2, xs, i) == xs.length() + 1",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int]): Int\n    requires (xs.length() < 1000)\n    ensures (return >= 0)\n{\n    xs.concat(ctx, xs).length()\n}\n",
            "xs.length() < 1000",
            "{name}(c2, xs) == xs.length() + xs.length()",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int]): Int\n    ensures (return >= 0)\n{\n    xs.reverse(ctx).length()\n}\n",
            "true",
            "{name}(c2, xs) == xs.length()",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int], k: Int): Int\n    requires (0 <= k && k <= xs.length())\n    ensures (return >= 0)\n{\n    xs.take(ctx, k).length()\n}\n",
            "0 <= i && i <= xs.length()",
            "{name}(c2, xs, i) == i",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int], k: Int): Int\n    requires (0 <= k && k <= xs.length())\n    ensures (return >= 0)\n{\n    xs.drop(ctx, k).length()\n}\n",
            "0 <= i && i <= xs.length()",
            "{name}(c2, xs, i) == xs.length() - i",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, xs: [Int], k: Int): Int\n    requires (0 <= k && k <= xs.length())\n    ensures (return >= 0)\n{\n    xs.slice(ctx, 0, k).length()\n}\n",
            "0 <= i && i <= xs.length()",
            "{name}(c2, xs, i) == i",
        ),
    ];
    for (i, (fn_tmpl, req_rt, check_tmpl)) in list_specs.iter().enumerate() {
        let name = format!("list_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_expr = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let samples = [[], [42], [-10, 0, 10], [1, 2, 3, 4, 5]];
    let ok = samples.foldCtx(ctx, fn(c1, acc, xs) => {{
        if (!acc) {{ false }} else {{
            vals.foldCtx(c1, fn(c2, acc2, i) => {{
                let _ = c2;
                if (!acc2) {{ false }} else if ({req_rt}) {{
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
            family: "list",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }
}

fn add_widths_and_logic_families(cases: &mut Vec<GeneratedCase>) {
    // Family H: Fixed-width signed & unsigned integers (`I8`, `I16`, `I32`, `U8`, `U16`, `U32`, `U64`).
    let width_specs: [(&str, &str); 9] = [
        (
            "export fn {name}(x: I8, y: I8): I8\n    requires (-50 <= x && x <= 50 && -50 <= y && y <= 50)\n    ensures (return == old(x) + old(y))\n{\n    x + y\n}\n",
            "let xs: [I8] = [-50, -1, 0, 1, 50]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && ({name}(a, b) == a + b), true), true)",
        ),
        (
            "export fn {name}(x: I8): I8\n    requires (x > -128)\n{\n    -x\n}\n",
            "let xs: [I8] = [-127, -1, 0, 1, 127]; xs.fold(fn(acc, a) => acc && ({name}(a) == -a), true)",
        ),
        (
            "export fn {name}(x: I8): I8\n    requires (true)\n{\n    -x\n}\n",
            "let xs: [I8] = [-128, -1, 0, 1, 127]; xs.fold(fn(acc, a) => acc && ({name}(a) == -a), true)",
        ),
        (
            "export fn {name}(x: I16, y: I16): I16\n    requires (-1000 <= x && x <= 1000 && 1 <= y && y <= 1000)\n{\n    x / y\n}\n",
            "let xs: [I16] = [-1000, -1, 0, 1, 1000]; let ys: [I16] = [1, 2, 7, 1000]; xs.fold(fn(acc, a) => acc && ys.fold(fn(acc2, b) => acc2 && ({name}(a, b) == a / b), true), true)",
        ),
        (
            "export fn {name}(x: I32, y: I32): I32\n    requires (0 <= x && x <= 100000 && 0 <= y && y <= 100000)\n    ensures (return >= old(x))\n{\n    x + y\n}\n",
            "let xs: [I32] = [0, 1, 100, 100000]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && ({name}(a, b) >= a), true), true)",
        ),
        (
            "export fn {name}(x: U8, y: U8): U8\n    requires (x <= 100 && y <= 100)\n    ensures (return >= old(x))\n{\n    x + y\n}\n",
            "let xs: [U8] = [0, 1, 50, 100]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && ({name}(a, b) >= a), true), true)",
        ),
        (
            "export fn {name}(x: U16, y: U16): U16\n    requires (y <= x)\n    ensures (return <= old(x))\n{\n    x - y\n}\n",
            "let xs: [U16] = [0, 1, 255, 65535]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && (if (b <= a) { {name}(a, b) <= a } else { true }), true), true)",
        ),
        (
            "export fn {name}(x: U32, y: U32): U32\n    requires (y > 0)\n    ensures (return < old(y))\n{\n    x % y\n}\n",
            "let xs: [U32] = [0, 1, 7, 100000]; let ys: [U32] = [1, 2, 7, 1000]; xs.fold(fn(acc, a) => acc && ys.fold(fn(acc2, b) => acc2 && ({name}(a, b) < b), true), true)",
        ),
        (
            "export fn {name}(x: U64, y: U64): U64\n    requires (x <= 10000 && y <= 10000)\n    ensures (return == old(x) + old(y))\n{\n    x + y\n}\n",
            "let xs: [U64] = [0, 1, 500, 10000]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && ({name}(a, b) == a + b), true), true)",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in width_specs.iter().enumerate() {
        let name = format!("width_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, _vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "widths",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family I: Short-circuit `&&`/`||`, `!`, bitwise `&`/`|`/`^`/`~`, and `Float` `==`/`!=`.
    let logic_specs: [(&str, &str); 6] = [
        (
            "export fn {name}(x: Int, y: Int): Bool\n    requires (0 <= x && x <= 1000 && 0 <= y && y <= 1000)\n{\n    y != 0 && x / y >= 0\n}\n",
            "vals.fold(fn(acc, a) => acc && vals.fold(fn(acc2, b) => acc2 && (if (0 <= a && a <= 1000 && 0 <= b && b <= 1000) { {name}(a, b) == (b != 0) } else { true }), true), true)",
        ),
        (
            "export fn {name}(x: Int, y: Int): Bool\n    requires (0 <= x && x <= 1000 && 0 <= y && y <= 1000)\n    ensures (return)\n{\n    y == 0 || x / y >= 0\n}\n",
            "vals.fold(fn(acc, a) => acc && vals.fold(fn(acc2, b) => acc2 && (if (0 <= a && a <= 1000 && 0 <= b && b <= 1000) { {name}(a, b) } else { true }), true), true)",
        ),
        (
            "export fn {name}(a: Bool, b: Bool): Bool\n    ensures (return == (!a || b))\n{\n    !(a && !b)\n}\n",
            "let bs = [false, true]; bs.fold(fn(acc, a) => acc && bs.fold(fn(acc2, b) => acc2 && ({name}(a, b) == (!a || b)), true), true)",
        ),
        (
            "export fn {name}(x: U8, y: U8): U8\n    ensures (true)\n{\n    let a = x & y;\n    let b = x | y;\n    let c = a ^ b;\n    ~c\n}\n",
            "let xs: [U8] = [0, 1, 15, 170, 255]; xs.fold(fn(acc, a) => acc && xs.fold(fn(acc2, b) => acc2 && ({name}(a, b) == ~((a & b) ^ (a | b))), true), true)",
        ),
        (
            "export fn {name}(x: Float): Bool\n    ensures (return == (x == x))\n{\n    x == x\n}\n",
            "let nan = 0.0 / 0.0; let fs: [Float] = [0.0, -0.0, 1.5, -1.5, nan]; fs.fold(fn(acc, f) => acc && ({name}(f) == (f == f)), true)",
        ),
        (
            "export fn {name}(x: Float): Bool\n    ensures (return)\n{\n    x == x\n}\n",
            "let nan = 0.0 / 0.0; {name}(nan)",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in logic_specs.iter().enumerate() {
        let name = format!("logic_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "logic_bits",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family J: `match` (literal, tuple, struct, enum variant, array + `..rest`,
    // `|` or-patterns, `if` guards) and `let` destructuring.
    let pat_specs: [(&str, &str); 6] = [
        (
            "export fn {name}(x: Int): Int\n    ensures (return >= 0)\n{\n    match (x) {\n        0 | 1 | 2 => x,\n        v if v > 0 => v,\n        _ => 0,\n    }\n}\n",
            "vals.fold(fn(acc, x) => acc && ({name}(x) >= 0), true)",
        ),
        (
            "export fn {name}(p: (Boxed, Int)): Int\n    ensures (return >= 0)\n{\n    let (Boxed { v: a }, b) = p;\n    if (b >= 0 && a < 1000 && b < 1000) { a + b } else { a }\n}\n",
            "vals.fold(fn(acc, a) => if (!acc || a < 0) { acc } else { vals.fold(fn(acc2, b) => acc2 && ({name}((Boxed { v: a }, b)) >= 0), true) }, true)",
        ),
        (
            "export fn {name}(s: Shape): Int\n    ensures (return >= 0)\n{\n    match (s) {\n        .Zero => 0,\n        .One(v) if v >= 0 => v,\n        .One(_) => 0,\n        .Pair(a, b) if a >= 0 && b >= 0 && a < 1000 && b < 1000 => a + b,\n        .Pair(_, _) => 0,\n    }\n}\n",
            "let ss: [Shape] = [.Zero, .One(-5), .One(0), .One(7), .Pair(3, 4), .Pair(-1, 2)]; ss.fold(fn(acc, s) => acc && ({name}(s) >= 0), true)",
        ),
        (
            "export fn {name}(xs: [Int]): Int\n    ensures (return >= 0)\n{\n    match (xs) {\n        [] => 0,\n        [h, ..rest] if h >= 0 && rest.length() < 1000 && h < 1000 => h + rest.length(),\n        [_, ..rest] => rest.length(),\n    }\n}\n",
            "let samples = [[], [-1], [0], [5, 1, 2], [-3, 4, 5]]; samples.fold(fn(acc, xs) => acc && ({name}(xs) >= 0), true)",
        ),
        (
            "export fn {name}(x: Option<Int>): Int\n    ensures (return >= 0)\n{\n    match (x) {\n        .Some(0) => 0,\n        .Some(v) if v > 0 => v,\n        .Some(_) | .None => 0,\n    }\n}\n",
            "let opts: [Option<Int>] = [.None, .Some(-5), .Some(0), .Some(9)]; opts.fold(fn(acc, o) => acc && ({name}(o) >= 0), true)",
        ),
        (
            "export fn {name}(x: Option<Int>): Int\n    ensures (return == 0)\n{\n    match (x) {\n        .Some(0) => 0,\n        .Some(_) => 42,\n        .None => 0,\n    }\n}\n",
            "{name}(.Some(1)) == 0",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in pat_specs.iter().enumerate() {
        let name = format!("pat_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "patterns",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family K: Early-exit `?` on `Option` and `Result` (including `transition` structs).
    let try_specs: [(&str, &str); 5] = [
        (
            "export fn {name}(x: Option<Int>): Option<Int>\n    ensures (match (return) { .Some(v) => v >= 0, .None => true })\n{\n    let v = x?;\n    if (v >= 0) { .Some(v) } else { .None }\n}\n",
            "let opts: [Option<Int>] = [.None, .Some(-5), .Some(0), .Some(9)]; opts.fold(fn(acc, o) => acc && match ({name}(o)) { .Some(v) => v >= 0, .None => true }, true)",
        ),
        (
            "export fn {name}(r: Result<Int, Str>): Result<Int, Str>\n    ensures (match (return) { .Ok(v) => v >= 0, .Err(_) => true })\n{\n    let v = r?;\n    if (v >= 0) { .Ok(v) } else { .Err(\"neg\") }\n}\n",
            "let rs: [Result<Int, Str>] = [.Err(\"e\"), .Ok(-5), .Ok(0), .Ok(9)]; rs.fold(fn(acc, r) => acc && match ({name}(r)) { .Ok(v) => v >= 0, .Err(_) => true }, true)",
        ),
        (
            "export fn {name}(m: Mono, step: Option<Int>): Option<Mono>\n    requires (m.v >= -1000 && m.v <= 1000)\n{\n    let d = step?;\n    if (d >= 0 && d <= 1000) { .Some(Mono { v: m.v + d }) } else { .None }\n}\n",
            "let opts: [Option<Int>] = [.None, .Some(-3), .Some(0), .Some(5)]; opts.fold(fn(acc, o) => acc && match ({name}(Mono { v: 10 }, o)) { .Some(r) => r.v >= 10, .None => true }, true)",
        ),
        (
            "export fn {name}(m: Mono, step: Result<Int, Str>): Result<Mono, Str>\n    requires (m.v >= -1000 && m.v <= 1000)\n{\n    let d = step?;\n    if (d >= 0 && d <= 1000) { .Ok(Mono { v: m.v + d }) } else { .Err(\"bad\") }\n}\n",
            "let rs: [Result<Int, Str>] = [.Err(\"e\"), .Ok(-3), .Ok(0), .Ok(5)]; rs.fold(fn(acc, r) => acc && match ({name}(Mono { v: 10 }, r)) { .Ok(res) => res.v >= 10, .Err(_) => true }, true)",
        ),
        (
            "export fn {name}(x: Option<Int>): Option<Int>\n    ensures (match (return) { .Some(v) => v > 0, .None => false })\n{\n    let v = x?;\n    .Some(v)\n}\n",
            "match ({name}(.None)) { .Some(v) => v > 0, .None => false }",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in try_specs.iter().enumerate() {
        let name = format!("try_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, _vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "try_early",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }
}

fn add_stdlib_and_abstraction_families(cases: &mut Vec<GeneratedCase>) {
    // Family L: Modeled stdlib operations (`Str`, `Set`, `Map`, `Option`, `Result`, `Path`).
    let stdlib_specs: [(&str, &str); 9] = [
        (
            "export fn {name}(s: Str): Int\n    ensures (return >= 0)\n{\n    if (s.isEmpty()) { 0 } else { s.length() }\n}\n",
            "let ss = [\"\", \"a\", \"hello\"]; ss.fold(fn(acc, s) => acc && ({name}(s) >= 0), true)",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, k: Int): Int\n    ensures (return >= 0)\n{\n    let s0 = set.empty<Int>();\n    let s1 = s0.insert(ctx, k);\n    let len = s1.length();\n    if (len >= 0 && !s1.isEmpty() && s1.has(k)) { len } else { 0 }\n}\n",
            "vals.foldCtx(ctx, fn(c, acc, k) => acc && ({name}(c, k) >= 0), true)",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, a: Int, b: Int): Bool\n    ensures (true)\n{\n    let s1 = set.empty<Int>().insert(ctx, a);\n    let s2 = set.empty<Int>().insert(ctx, b);\n    let u = s1.union(ctx, s2);\n    let i = u.intersect(ctx, s1);\n    let d = s1.difference(ctx, s1);\n    let r = s1.remove(ctx, a);\n    u.has(a) && u.has(b) && i.has(a) && !d.has(a) && !r.has(a)\n}\n",
            "{name}(ctx, 1, 2) && {name}(ctx, 5, 5)",
        ),
        (
            "export fn {name}<C: Allocator>(ctx: C, k: Int, v: Int): Bool\n    ensures (true)\n{\n    let m0 = map.empty<Int, Int>();\n    let m1 = m0.insert(ctx, k, v);\n    let m2 = m1.remove(ctx, k);\n    m0.isEmpty() && !m1.isEmpty() && m1.has(k) && m1.get(k).isSome() && !m2.has(k) && m1.length() >= 1\n}\n",
            "vals.foldCtx(ctx, fn(c, acc, k) => acc && {name}(c, k, k), true)",
        ),
        (
            "export fn {name}(o: Option<Int>): Int\n    ensures (return >= 0)\n{\n    let v = o.withDefault(0);\n    if (v >= 0) { v } else { 0 }\n}\n",
            "let opts: [Option<Int>] = [.None, .Some(-3), .Some(0), .Some(7)]; opts.fold(fn(acc, o) => acc && ({name}(o) >= 0), true)",
        ),
        (
            "export fn {name}(o: Option<Int>): Bool\n    ensures (true)\n{\n    o.isSome() || o.isNone()\n}\n",
            "{name}(.None) && {name}(.Some(3))",
        ),
        (
            "export fn {name}(r: Result<Int, Str>): Bool\n    ensures (true)\n{\n    r.isOk() || r.isErr()\n}\n",
            "{name}(.Ok(1)) && {name}(.Err(\"x\"))",
        ),
        (
            "export fn {name}(p: Path): Bool\n    ensures (true)\n{\n    let parent = p.parent();\n    parent.isSome() || parent.isNone()\n}\n",
            "{name}(path.of(ctx, \"a/b/c\")) && {name}(path.of(ctx, \"/\"))",
        ),
        (
            "export fn {name}(o: Option<Int>): Bool\n    ensures (return)\n{\n    o.isSome()\n}\n",
            "{name}(.None)",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in stdlib_specs.iter().enumerate() {
        let name = format!("stdlib_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let _ = vals;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "stdlib_ops",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family M: Quantifiers (`forall` over `Int`, guarded list `forall`, invariant struct `forall`).
    let forall_specs: [(&str, &str); 4] = [
        (
            "export fn {name}(a: Int): Int\n    requires (a >= 0 && a <= 100)\n    ensures (forall (k: Int) (k >= 0 && k <= 100 => k + return >= 0))\n{\n    a\n}\n",
            "let r = {name}(5); vals.fold(fn(acc, k) => acc && (if (k >= 0 && k <= 100) { k + r >= 0 } else { true }), true)",
        ),
        (
            "export fn {name}(xs: [Int]): Int\n    requires (xs.length() > 0)\n    requires (forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))\n    ensures (return >= 0)\n{\n    xs.at(0)\n}\n",
            "let samples = [[0], [1, 2, 3], [42, 0]]; samples.fold(fn(acc, xs) => acc && ({name}(xs) >= 0), true)",
        ),
        (
            "export fn {name}(x: Int): Int\n    requires (x >= 0)\n    ensures (forall (b: Boxed) (b.v >= 0))\n{\n    x\n}\n",
            "let _ = {name}(1); let bs = [Boxed { v: 0 }, Boxed { v: 10 }]; bs.fold(fn(acc, b) => acc && (b.v >= 0), true)",
        ),
        (
            "export fn {name}(xs: [Int]): Int\n    requires (xs.length() > 0)\n    requires (forall (k: Int) (k > 100 => xs.at(k) >= 0))\n    ensures (return >= 0)\n{\n    xs.at(0)\n}\n",
            "{name}([-5]) >= 0",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in forall_specs.iter().enumerate() {
        let name = format!("forall_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let _ = vals;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "forall",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family N: Module-level `const`, structural equality `==`/`!=`, and `derive Flags`.
    let const_eq_specs: [(&str, &str); 5] = [
        (
            "export fn {name}(x: Int): Int\n    requires (x == LIMIT)\n    ensures (return == LIMIT)\n{\n    x\n}\n",
            "{name}(LIMIT) == LIMIT",
        ),
        (
            "export fn {name}(a: Boxed, b: Boxed): Bool\n    requires (a.v == b.v)\n    ensures (true)\n{\n    a == b\n}\n",
            "{name}(Boxed { v: 0 }, Boxed { v: 0 }) && {name}(Boxed { v: 7 }, Boxed { v: 7 })",
        ),
        (
            "export fn {name}(a: Boxed, b: Boxed): Bool\n    requires (a.v != b.v)\n    ensures (true)\n{\n    a != b\n}\n",
            "{name}(Boxed { v: 0 }, Boxed { v: 1 })",
        ),
        (
            "export fn {name}(m: Mode): Bool\n    ensures (true)\n{\n    m == m\n}\n",
            "let ms = [Mode { a: false, b: false }, Mode { a: true, b: false }, Mode { a: true, b: true }]; ms.fold(fn(acc, m) => acc && {name}(m), true)",
        ),
        (
            "export fn {name}(a: Boxed, b: Boxed): Bool\n    ensures (return)\n{\n    a == b\n}\n",
            "{name}(Boxed { v: 0 }, Boxed { v: 1 })",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in const_eq_specs.iter().enumerate() {
        let name = format!("consteq_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let _ = vals;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "consts_eq_flags",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family O: `trait` + `impl` (direct and generic calls).
    let trait_specs: [(&str, &str); 3] = [
        (
            "export fn {name}(b: Boxed): Int\n    ensures (return >= 0)\n{\n    let s = b.score();\n    if (s >= 0) { s } else { 0 }\n}\n",
            "let bs = [Boxed { v: 0 }, Boxed { v: 5 }]; bs.fold(fn(acc, b) => acc && ({name}(b) >= 0), true)",
        ),
        (
            "export fn {name}<T: Score>(x: T): Int\n    ensures (return >= 0)\n{\n    let s = x.score();\n    if (s >= 0) { s } else { 0 }\n}\n",
            "{name}(Boxed { v: 0 }) >= 0 && {name}(Boxed { v: 9 }) >= 0",
        ),
        (
            "export fn {name}<T: Score>(x: T): Int\n    ensures (return > 0)\n{\n    x.score()\n}\n",
            "{name}(Boxed { v: 0 }) > 0",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in trait_specs.iter().enumerate() {
        let name = format!("trait_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, _vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "traits",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }

    // Family P: Closures (`Lambda`) and function references (`FunctionReference`).
    let closure_specs: [(&str, &str); 4] = [
        (
            "export fn {name}(b: Boxed): fn() => Boxed {\n    fn(): Boxed => Boxed { v: b.v }\n}\n",
            "let f = {name}(Boxed { v: 5 }); f().v == 5",
        ),
        (
            "export fn {name}(x: Int): Int\n    requires (0 <= x && x <= 1000)\n    ensures (return >= 0)\n{\n    let f = fn(y: Int): Int => if (y >= 0) { y } else { 0 };\n    let r = f(x);\n    if (r >= 0) { r } else { 0 }\n}\n",
            "vals.fold(fn(acc, x) => acc && (if (0 <= x && x <= 1000) { {name}(x) >= 0 } else { true }), true)",
        ),
        (
            "export fn {name}(x: Int): Int\n    requires (0 <= x && x <= 1000)\n    ensures (return >= 0)\n{\n    let r = apply_fn(id_int, x);\n    if (r >= 0) { r } else { 0 }\n}\n",
            "vals.fold(fn(acc, x) => acc && (if (0 <= x && x <= 1000) { {name}(x) >= 0 } else { true }), true)",
        ),
        (
            "export fn {name}(): fn() => Boxed {\n    fn(): Boxed => Boxed { v: -1 }\n}\n",
            "let f = {name}(); f().v >= 0",
        ),
    ];
    for (i, (fn_tmpl, check_tmpl)) in closure_specs.iter().enumerate() {
        let name = format!("closure_{i}");
        let fn_def = fn_tmpl.replace("{name}", &name);
        let check_body = check_tmpl.replace("{name}", &name);
        let harness_call = format!(
            r#"fn check_{name}<C: Allocator>(ctx: C, vals: [Int]): Result<(), Str> {{
    let _ = ctx;
    let _ = vals;
    let ok = {{ {check_body} }};
    if (ok) {{ .Ok(()) }} else {{ .Err("{name}") }}
}}
"#
        );
        cases.push(GeneratedCase {
            family: "closures",
            name,
            fn_def,
            verify_extra: String::new(),
            harness_call,
        });
    }
}

fn generate_cases(rng: &mut Rng) -> Vec<GeneratedCase> {
    let mut cases = Vec::new();
    add_core_families(rng, &mut cases);
    add_widths_and_logic_families(&mut cases);
    add_stdlib_and_abstraction_families(&mut cases);
    cases
}

#[test]
fn differential_soundness_verified_programs_never_fail_at_runtime() {
    let mut rng = Rng(0x5EED_C0DE_2026_1231);
    let cases = generate_cases(&mut rng);

    let preamble = r#"from "core/flags" import { Flags };
from "core/map" import * as map;
from "core/map" import { Map };
from "core/path" import * as path;
from "core/path" import { Path };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

let LIMIT: Int = 100;

export struct Boxed {
    export v: Int,
    invariant (self.v >= 0),
}
derive Equal for Boxed;

export struct Mono {
    export v: Int,
    transition (self.v >= old(self.v)),
}

export struct WrapMono {
    export inner: Mono,
}

export struct Stack {
    export count: Int,
    export tag: Int,
}

export enum Shape {
    Zero,
    One(Int),
    Pair(Int, Int),
}

export struct Mode {
    export a: Bool,
    export b: Bool,
}
derive Equal, Flags for Mode;

export trait Score {
    fn score(self): Int;
}

impl Score for Boxed {
    fn score(self): Int {
        self.v
    }
}

export fn id_int(x: Int): Int {
    x
}

export fn apply_fn(f: fn(Int) => Int, x: Int): Int {
    f(x)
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
    let mut first_err_by_family: std::collections::BTreeMap<&'static str, String> =
        std::collections::BTreeMap::new();
    for case in &cases {
        verifier_scratch.write(
            "lib/m/lib.buri",
            &format!("{preamble}\n{}\n{}", case.fn_def, case.verify_extra),
        );
        let out = verifier_scratch.buri(&["verify", "--force", "//lib/m"]);
        if out.status.success() {
            verified_cases.push(case);
        } else {
            first_err_by_family.entry(case.family).or_insert_with(|| {
                format!(
                    "{}: {}\n{}",
                    case.name,
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )
            });
        }
    }

    let mut missing_families = Vec::new();
    for family in [
        "arith",
        "inv",
        "trans",
        "container",
        "rec",
        "refinement",
        "list",
        "widths",
        "logic_bits",
        "patterns",
        "try_early",
        "stdlib_ops",
        "forall",
        "consts_eq_flags",
        "traits",
        "closures",
    ] {
        let count = verified_cases.iter().filter(|c| c.family == family).count();
        if count == 0 {
            let sample = first_err_by_family
                .get(family)
                .map(String::as_str)
                .unwrap_or("(no error captured)");
            missing_families.push(format!("family `{family}` got 0 verified cases:\n{sample}"));
        }
    }
    assert!(
        missing_families.is_empty(),
        "differential generator had families with 0 verified cases:\n{}",
        missing_families.join("\n---\n")
    );
    assert!(
        verified_cases.len() >= 60,
        "differential generator should produce at least 60 verified cases (got {} of {})",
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
        "export fn main(host: NativeHost): Result<(), Str> {{"
    );
    let _ = writeln!(
        main_src,
        "    let ctx = context {{ Allocator: host.alloc }};"
    );
    let _ = writeln!(main_src, "    let vals = [{vals_lit}];");
    for case in &verified_cases {
        let _ = writeln!(main_src, "    let () = check_{}(ctx, vals)?;", case.name);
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

#[test]
fn differential_soundness_cross_module() {
    // Area 18: Cross-module `invariant`, `transition`, `requires`, `ensures`, and `const`.
    let base_src = r#"export let BASE_LIMIT: Int = 500;

export struct Counter {
    export v: Int,
    invariant (self.v >= 0),
    transition (self.v >= old(self.v)),
}

export fn step_up(c: Counter, d: Int): Counter
    requires (c.v <= 500 && d >= 0 && d <= 500)
    ensures (return.v == old(c.v) + old(d))
{
    Counter { v: c.v + d }
}
"#;

    let consumer_specs: [(&str, &str, &str); 5] = [
        (
            "xmod_ok_step",
            "export fn xmod_ok_step(c: Counter, d: Int): Counter\n    requires (c.v <= 500 && d >= 0 && d <= 500)\n    ensures (return.v >= old(c.v))\n{\n    step_up(c, d)\n}\n",
            "let r = xmod_ok_step(Counter { v: a }, d); r.v >= a",
        ),
        (
            "xmod_ok_opt",
            "export fn xmod_ok_opt(c: Counter, d: Int): Option<Counter>\n    requires (c.v <= 500 && d >= 0 && d <= 500)\n{\n    .Some(step_up(c, d))\n}\n",
            "match (xmod_ok_opt(Counter { v: a }, d)) { .Some(r) => r.v >= a, .None => true }",
        ),
        (
            "xmod_ok_const",
            "export fn xmod_ok_const(x: Int): Int\n    requires (x == BASE_LIMIT)\n    ensures (return == BASE_LIMIT)\n{\n    x\n}\n",
            "xmod_ok_const(BASE_LIMIT) == BASE_LIMIT",
        ),
        (
            "xmod_bad_dec",
            "export fn xmod_bad_dec(c: Counter, d: Int): Counter\n    requires (c.v <= 500 && d >= 1 && d <= 500)\n{\n    Counter { v: c.v - d }\n}\n",
            "let r = xmod_bad_dec(Counter { v: a }, d); r.v >= a",
        ),
        (
            "xmod_bad_post",
            "export fn xmod_bad_post(c: Counter, d: Int): Counter\n    requires (c.v <= 500 && d >= 0 && d <= 500)\n    ensures (return.v > old(c.v) + old(d))\n{\n    step_up(c, d)\n}\n",
            "let r = xmod_bad_post(Counter { v: a }, d); r.v > a + d",
        ),
    ];

    let s = Scratch::new("cross-module");
    s.write(
        "lib/base/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write("lib/base/lib.buri", base_src);
    s.write(
        "lib/consumer/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n    dependencies: [\"//lib/base\"]\n}\n",
    );

    let mut verified: Vec<(&str, &str, &str)> = Vec::new();
    let mut errs = String::new();
    for &(name, fn_def, check_expr) in &consumer_specs {
        s.write(
            "lib/consumer/lib.buri",
            &format!("from \"//lib/base\" import {{ BASE_LIMIT, Counter, step_up }};\n\n{fn_def}"),
        );
        let out = s.buri(&["verify", "--force", "//lib/consumer"]);
        if out.status.success() {
            verified.push((name, fn_def, check_expr));
        } else {
            let _ = writeln!(
                errs,
                "{name}:\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    assert!(
        verified.len() >= 2,
        "expected at least 2 verified cross-module cases, got {}\n{errs}",
        verified.len()
    );

    let mut all_consumer =
        String::from("from \"//lib/base\" import { BASE_LIMIT, Counter, step_up };\n\n");
    let mut imports = String::new();
    let mut checks = String::new();
    for &(name, fn_def, check_expr) in &verified {
        all_consumer.push_str(fn_def);
        all_consumer.push('\n');
        let _ = write!(imports, "{name}, ");
        let _ = writeln!(
            checks,
            "                if (!acc2) {{ false }} else if (a >= 0 && a <= BASE_LIMIT && d >= 0 && d <= BASE_LIMIT) {{ {check_expr} }} else {{ true }}"
        );
    }
    s.write("lib/consumer/lib.buri", &all_consumer);
    s.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/base\", \"//lib/consumer\"]\n    outputs: [{ platform: \"native\" }]\n}\n",
    );

    let mut main_src = format!(
        r#"from "native" import {{ NativeHost }};
from "//lib/base" import {{ BASE_LIMIT, Counter }};
from "//lib/consumer" import {{ {imports} }};

export fn main(_host: NativeHost): Result<(), Str> {{
    let vals = [0, 1, 7, 100, 500];
    let ok = vals.fold(fn(acc, a) => {{
        if (!acc) {{ false }} else {{
            vals.fold(fn(acc2, d) => {{
"#
    );
    for &(_, _, check_expr) in &verified {
        let _ = writeln!(
            main_src,
            "                let acc2 = if (!acc2) {{ false }} else if (a >= 0 && a <= BASE_LIMIT && d >= 0 && d <= BASE_LIMIT) {{ {check_expr} }} else {{ true }};"
        );
    }
    main_src.push_str(
        r#"                acc2
            }, true)
        }
    }, true);
    if (ok) { .Ok(()) } else { .Err("cross-module soundness failure") }
}
"#,
    );

    s.write("cmd/app/main.buri", &main_src);
    let run_out = s.buri(&["run", "//cmd/app"]);
    assert!(
        run_out.status.success(),
        "SOUNDNESS VIOLATION in cross-module differential test!\nstdout:\n{}\nstderr:\n{}\nsource:\n{main_src}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr),
    );
}

#[test]
fn exhaustive_small_domain_and_mutation_soundness() {
    // 1. Exhaustive small-domain correspondence: every contract verified by `buri verify --force`
    //    must hold at runtime across the full [-4..=4] x [-4..=4] grid for tdiv/rem/match/push.
    let s = Scratch::new("exhaustive-small-domain");
    s.write(
        "lib/m/BUILD.buri",
        "library { visibility: [\"//visibility:public\"] }\n",
    );
    s.write(
        "lib/m/lib.buri",
        r#"from "platform/effect" import { Allocator };

export fn safeTdiv(a: Int, b: Int): Int
    requires (a >= -4 && a <= 4 && b >= -4 && b <= 4 && b != 0)
{ a / b }

export fn safeRem(a: Int, b: Int): Int
    requires (a >= -4 && a <= 4 && b >= -4 && b <= 4 && b != 0)
{ a % b }

export fn nonNegTdiv(a: Int, b: Int): Int
    requires (a >= 0 && a <= 4 && b >= 1 && b <= 4)
    ensures (return >= 0 && return <= a)
{ a / b }

export fn quorumSize(voters: Int): Int
    requires (voters >= 0 && voters <= 10)
    ensures (return >= 1)
{ if (voters / 2 < voters) { voters / 2 + 1 } else { 1 } }

export fn appendOne<C: Allocator>(ctx: C, xs: [Int], v: Int): [Int]
    ensures (return.length() == xs.length() + 1)
    ensures (return.at(xs.length()) == v)
{ xs.push(ctx, v) }
"#,
    );
    let v_out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        v_out.status.success(),
        "small-domain verified library must pass:\n{}",
        String::from_utf8_lossy(&v_out.stderr)
    );
    s.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/m\"]\n    outputs: [{ platform: \"native\" }]\n}\n",
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "native" import { NativeHost };
from "platform/effect" import { Allocator };
from "//lib/m" import { safeTdiv, safeRem, nonNegTdiv, quorumSize, appendOne };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc };
    let dom = [-4, -3, -2, -1, 0, 1, 2, 3, 4];
    let ok = dom.fold(fn(acc, a) => {
        if (!acc) { false } else {
            dom.fold(fn(acc2, b) => {
                if (!acc2) { false } else if (b == 0) { true } else {
                    let q = safeTdiv(a, b);
                    let r = safeRem(a, b);
                    let nn_ok = if (a >= 0 && b >= 1) {
                        let d = nonNegTdiv(a, b);
                        d >= 0 && d <= a
                    } else { true };
                    q >= -4 && q <= 4 && r >= -4 && r <= 4 && (q * b + r == a) && nn_ok
                }
            }, true)
        }
    }, true);
    let p1 = appendOne(ctx, [10, 20], 30);
    let push_ok = p1.length() == 3 && p1.at(2) == 30;
    let q_ok = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].fold(fn(acc, v) => acc && quorumSize(v) >= 1, true);
    if (ok && push_ok && q_ok) { .Ok(()) } else { .Err("small-domain correspondence failure") }
}
"#,
    );
    let run_out = s.buri(&["run", "//cmd/app"]);
    assert!(
        run_out.status.success(),
        "exhaustive small-domain runtime check failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    // 2. Mutation soundness: targeted mutations of valid verified programs MUST be rejected.
    let mutations: &[(&str, &str)] = &[
        (
            "mut-off-by-one-post",
            "export fn inc(x: Int): Int requires (x >= 0 && x < 100) ensures (return == x + 1) { x + 2 }",
        ),
        (
            "mut-wrong-push-index",
            r#"from "platform/effect" import { Allocator };
export fn badPush<C: Allocator>(ctx: C, xs: [Int], v: Int): [Int]
    ensures (return.at(xs.length() + 1) == v)
{ xs.push(ctx, v) }"#,
        ),
        (
            "mut-flipped-bool-field-gate",
            r#"export struct State { stopped: Bool }
export fn badGate(s: State): Bool ensures (return == false || !s.stopped) {
    if (s.stopped) { true } else { false }
}"#,
        ),
        (
            "mut-broken-recursion-measure",
            r#"export fn badRec(n: Int): Int
    requires (0 <= n && n <= 10)
    ensures (n <= return && return <= 10)
    decreases (10 - n)
{ if (n < 10) { badRec(n) } else { n } }"#,
        ),
        (
            "mut-refinement-init-invariant",
            r#"export struct Pos { n: Int, invariant (self.n > 0), }
refinement BadRef {
    project(x: Pos): Int { x.n }
    init zero(): Pos { n: 0 } => 0;
}"#,
        ),
        (
            "mut-div-zero-unguarded",
            "export fn badDiv(a: Int, b: Int): Int requires (a >= 0 && a <= 10 && b >= 0 && b <= 10) { a / b }",
        ),
    ];
    for (label, src) in mutations {
        let m = Scratch::new(label);
        m.write("lib/m/BUILD.buri", "library {}\n");
        m.write("lib/m/lib.buri", src);
        let out = m.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "SOUNDNESS VIOLATION: mutation `{label}` was accepted by `buri verify --force`!"
        );
    }
}

#[test]
fn lean_vs_runtime_eval_correspondence() {
    if std::env::var_os("BURI_VERIFY_REAL_LEAN").is_none() {
        eprintln!(
            "lean_vs_runtime_eval_correspondence: deferred to `CI/lean` (requires real Lean 4 / lake)"
        );
        return;
    }

    let s = Scratch::new("lean-runtime-parity");
    s.write(
        "lib/m/BUILD.buri",
        "library { visibility: [\"//visibility:public\"] }\n",
    );
    s.write(
        "lib/m/lib.buri",
        r#"export fn absVal(x: Int): Int
    requires (x >= -100 && x <= 100)
    ensures (return >= 0)
{ if (x < 0) { -x } else { x } }

export fn quorumSize(voters: Int): Int
    requires (voters >= 0 && voters <= 100)
    ensures (return >= 1)
{ if (voters / 2 < voters) { voters / 2 + 1 } else { 1 } }
"#,
    );
    let lean_out = s.buri(&["verify", "--force", "--lean", "//lib/m"]);
    assert!(
        lean_out.status.success(),
        "Lean export/verification failed:\n{}",
        String::from_utf8_lossy(&lean_out.stderr)
    );

    // Run native Buri binary to collect runtime outputs.
    s.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/m\"]\n    outputs: [{ platform: \"native\" }]\n}\n",
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "native" import { NativeHost };
from "//lib/m" import { absVal, quorumSize };

export fn main(_host: NativeHost): Result<(), Str> {
    let ok = absVal(-7) == 7
        && absVal(0) == 0
        && absVal(7) == 7
        && quorumSize(0) == 1
        && quorumSize(1) == 1
        && quorumSize(2) == 2
        && quorumSize(3) == 2
        && quorumSize(5) == 3;
    if (ok) { .Ok(()) } else { .Err("native eval mismatch") }
}
"#,
    );
    let native_out = s.buri(&["run", "//cmd/app"]);
    assert!(
        native_out.status.success(),
        "native eval failed:\n{}",
        String::from_utf8_lossy(&native_out.stderr)
    );

    // Assert Lean 4 `#eval` on exported `BuriModel.lean` agrees with every native value.
    let lean_dir = s.root.join(".buri").join("cache").join("verify-lean");
    std::fs::write(
        lean_dir.join("Parity.lean"),
        r#"import BuriModel
open BuriModel
example : buri_absVal (-7) = 7 := rfl
example : buri_absVal 0 = 0 := rfl
example : buri_absVal 7 = 7 := rfl
example : buri_quorumSize 0 = 1 := rfl
example : buri_quorumSize 1 = 1 := rfl
example : buri_quorumSize 2 = 2 := rfl
example : buri_quorumSize 3 = 2 := rfl
example : buri_quorumSize 5 = 3 := rfl
"#,
    )
    .unwrap();
    let lake_out = Command::new("lake")
        .args(["env", "lean", "Parity.lean"])
        .current_dir(&lean_dir)
        .output()
        .expect("run lake env lean Parity.lean");
    assert!(
        lake_out.status.success(),
        "Lean-vs-runtime parity failed!\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&lake_out.stdout),
        String::from_utf8_lossy(&lake_out.stderr)
    );
}
