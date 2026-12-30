#![no_main]

use arbitrary::Arbitrary;
use buri::compiler::driver;
use buri::compiler::modules::Role;
use buri::compiler::verify;
use buri::compiler::verify::cache::VerifyCache;
use buri::compiler::verify::lean_export;
use buri::compiler::verify::report::ObligationStatus;
use buri::diagnostics::{Diagnostics, FileId, SourceMap};
use libfuzzer_sys::fuzz_target;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

static CACHE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Arbitrary, Debug)]
struct FuzzProgram {
    include_spot_struct: bool,
    violate_spot_invariant: bool,
    include_modeq_struct: bool,
    violate_modeq_congruence: bool,
    include_two_case_enum: bool,
    include_three_case_enum: bool,
    include_rec_enum: bool,
    include_unsigned_fn: bool,
    violate_unsigned_ensures: bool,
    include_literals: bool,
    include_utf8_literals: bool,
    include_list_ops: bool,
    violate_list_ops: bool,
    check_cache_mutation: bool,
    refinement_mode: RefinementMode,
    ensures_mode: EnsuresMode,
    x0: i8,
    y0: i8,
    ret0: i8,
    u0: u8,
    v0: u8,
    uret0: u8,
    ops: Vec<Op>,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum RefinementMode {
    None,
    ValidInt,
    ViolatedInt,
    ValidLiterals,
    ViolatedLiterals,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum EnsuresMode {
    Tautology,
    ConcreteExactValid,
    ConcreteExactViolated,
    ConcreteBoundViolated,
    ShortCircuitViolated,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Op {
    Add(i8),
    Sub(i8),
    Mul(i8),
    SDiv(i8),
    SRem(i8),
    BitAnd(i8),
    BitOr(i8),
    BitXor(i8),
    IfElse {
        threshold: i8,
        then_k: i8,
        else_k: i8,
    },
    TupleDestruct(i8),
    TwoCaseMatch(u8),
    ThreeCaseMatch(u8),
    RecEnumMatch(u8),
    SpotField(i8),
}

fn clamp_i64(v: i8) -> i64 {
    i64::from(v).clamp(-40, 40)
}

fn nonzero_divisor(raw: i8) -> i64 {
    let d = i64::from(raw).clamp(-7, 7);
    if d == 0 {
        3
    } else {
        d
    }
}

struct RenderedProgram {
    source: String,
    has_concrete_violation: bool,
}

fn render_program(p: &FuzzProgram) -> RenderedProgram {
    let mut src = String::new();
    let mut has_concrete_violation = false;

    let x0 = clamp_i64(p.x0);
    let y0_raw = clamp_i64(p.y0);
    let y0 = if y0_raw == 0 { 1 } else { y0_raw };
    let ret0 = clamp_i64(p.ret0);

    // 1. Struct with derived Equal and keyword field `at`
    let has_spot = p.include_spot_struct
        || p.ops
            .iter()
            .take(6)
            .any(|op| matches!(op, Op::SpotField(_)));
    if has_spot {
        src.push_str("export struct Spot {\n");
        src.push_str("    export at: Int,\n");
        src.push_str("    export tag: Int,\n");
        if p.violate_spot_invariant {
            src.push_str("    invariant (self.at >= 0),\n");
        }
        src.push_str("}\n");
        src.push_str("derive Equal for Spot;\n\n");

        src.push_str(
            "export fn derivedSpotEq(a: Spot, b: Spot): Int\n    requires (a == b)\n    ensures (return == b.at)\n{\n    a.at\n}\n\n",
        );

        if p.violate_spot_invariant {
            src.push_str("export fn badSpot(): Spot {\n    Spot { at: -1, tag: 0 }\n}\n\n");
            has_concrete_violation = true;
        }
    }

    // 2. Struct with custom impl Equal and keyword field `meta`
    if p.include_modeq_struct {
        src.push_str("export struct ModEq {\n");
        src.push_str("    export value: Int,\n");
        src.push_str("    export meta: Int,\n");
        src.push_str("}\n");
        src.push_str("impl Equal for ModEq {\n");
        src.push_str("    fn equal(self, other: Self): Bool {\n");
        src.push_str("        self.value == other.value\n");
        src.push_str("    }\n");
        src.push_str("}\n\n");

        if p.violate_modeq_congruence {
            src.push_str(
                "export fn customModEqUnsound(a: ModEq, b: ModEq): Int\n    requires (a == b)\n    ensures (return == b.meta)\n{\n    a.meta\n}\n\n",
            );
            has_concrete_violation = true;
        }
    }

    // 3. 2-case and 3-case enums
    let has_two = p.include_two_case_enum
        || p.ops
            .iter()
            .take(6)
            .any(|op| matches!(op, Op::TwoCaseMatch(_)));
    if has_two {
        src.push_str("export enum TwoCase {\n    Left(Int),\n    Right(Int),\n}\n");
        src.push_str("derive Equal for TwoCase;\n\n");
    }

    let has_three = p.include_three_case_enum
        || p.ops
            .iter()
            .take(6)
            .any(|op| matches!(op, Op::ThreeCaseMatch(_)));
    if has_three {
        src.push_str("export enum ThreeCase {\n    Zero,\n    One(Int),\n    Pair(Int, Int),\n}\n");
        src.push_str("derive Equal for ThreeCase;\n\n");
    }

    let has_rec_enum = p.include_rec_enum
        || p.ops
            .iter()
            .take(6)
            .any(|op| matches!(op, Op::RecEnumMatch(_)));
    if has_rec_enum {
        src.push_str("export enum RecPair {\n    Empty,\n    P { a: Int, b: Int },\n}\n");
        src.push_str("derive Equal for RecPair;\n\n");
    }

    // 4. Str, Char, Float literals (including non-ASCII UTF-8 with `.length()`)
    if p.include_literals {
        src.push_str("export fn litStr(): Str { \"buri\" }\n");
        src.push_str("export fn litChar(): Char { 'b' }\n");
        src.push_str("export fn litFloat(): Float { 3.5 }\n\n");
    }
    if p.include_utf8_literals {
        src.push_str(
            "export fn utf8StrLens(): Int\n    ensures (return >= 0)\n{\n    \"é\".length() + \"🚀\".length()\n}\n\n",
        );
    }
    if p.include_list_ops {
        if p.violate_list_ops {
            src.push_str(
                "export fn listIndexGet(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n    ensures (return < 0)\n{\n    let a = match (xs[i]) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    let b = match (xs.get(i)) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    a + b\n}\n\n",
            );
            has_concrete_violation = true;
        } else {
            src.push_str(
                "export fn listIndexGet(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n    ensures (return >= 0)\n{\n    let a = match (xs[i]) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    let b = match (xs.get(i)) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    a + b\n}\n\n",
            );
        }
    }

    // 5. Unsigned U64 arithmetic & bitwise ops
    if p.include_unsigned_fn {
        let u0 = u64::from(p.u0 % 60);
        let v0 = u64::from((p.v0 % 12) + 1);
        let uret0 = u64::from(p.uret0 % 30);
        let expected_u = (u0 / v0) + (u0 % v0) + ((u0 & uret0) | (u0 ^ v0));
        if p.violate_unsigned_ensures {
            let _ = writeln!(
                src,
                "export fn unsignedCalc(u: U64, v: U64, ret: U64): U64\n    requires (u == {u0} && v == {v0} && ret == {uret0})\n    ensures (return == {})\n{{\n    (u / v) + (u % v) + ((u & ret) | (u ^ v))\n}}\n",
                expected_u + 1
            );
            has_concrete_violation = true;
        } else {
            let _ = writeln!(
                src,
                "export fn unsignedCalc(u: U64, v: U64, ret: U64): U64\n    requires (v > 0)\n    ensures (return == return)\n{{\n    (u / v) + (u % v) + ((u & ret) | (u ^ v))\n}}\n",
            );
        }
    }

    // 6. Core pure arithmetic / control-flow / pattern-matching function with `ret` parameter
    let mut body = String::new();
    let mut cur_var = String::from("acc0");
    let mut cur_val: i64 = x0;
    body.push_str("    let acc0: Int = x;\n");

    for (idx, op) in p.ops.iter().take(6).enumerate() {
        let next_var = format!("acc{}", idx + 1);
        match *op {
            Op::Add(k) => {
                let k = clamp_i64(k);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} + ({k});");
                cur_val = cur_val.saturating_add(k);
            }
            Op::Sub(k) => {
                let k = clamp_i64(k);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} - ({k});");
                cur_val = cur_val.saturating_sub(k);
            }
            Op::Mul(k) => {
                let f = i64::from(k).clamp(-3, 3);
                let _ = writeln!(body, "    let {next_var}: Int = ({cur_var} % 64) * ({f});");
                cur_val = (cur_val % 64) * f;
            }
            Op::SDiv(d) => {
                let d = nonzero_divisor(d);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} / ({d});");
                cur_val /= d;
            }
            Op::SRem(d) => {
                let d = nonzero_divisor(d);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} % ({d});");
                cur_val %= d;
            }
            Op::BitAnd(m) => {
                let m = clamp_i64(m);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} & ({m});");
                cur_val &= m;
            }
            Op::BitOr(m) => {
                let m = clamp_i64(m);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} | ({m});");
                cur_val |= m;
            }
            Op::BitXor(m) => {
                let m = clamp_i64(m);
                let _ = writeln!(body, "    let {next_var}: Int = {cur_var} ^ ({m});");
                cur_val ^= m;
            }
            Op::IfElse {
                threshold,
                then_k,
                else_k,
            } => {
                let t = clamp_i64(threshold);
                let tk = clamp_i64(then_k);
                let ek = clamp_i64(else_k);
                let _ = writeln!(
                    body,
                    "    let {next_var}: Int = if ({cur_var} > ({t}) && (ret >= -100 || y != 0)) {{ {cur_var} + ({tk}) }} else {{ {cur_var} + ({ek}) }};"
                );
                if cur_val > t && (ret0 >= -100 || y0 != 0) {
                    cur_val += tk;
                } else {
                    cur_val += ek;
                }
            }
            Op::TupleDestruct(k) => {
                let k = clamp_i64(k);
                let _ = writeln!(
                    body,
                    "    let (ta{idx}, tb{idx}) = ({cur_var} + ({k}), ret - {cur_var});"
                );
                let _ = writeln!(body, "    let {next_var}: Int = ta{idx} + tb{idx};");
                cur_val = (cur_val + k) + (ret0 - cur_val);
            }
            Op::TwoCaseMatch(tag) => {
                let ev = format!("tc{idx}");
                if tag % 2 == 0 {
                    let _ = writeln!(body, "    let {ev}: TwoCase = .Left({cur_var});");
                    cur_val += 1;
                } else {
                    let _ = writeln!(body, "    let {ev}: TwoCase = .Right({cur_var});");
                    cur_val -= 1;
                }
                let _ = writeln!(
                    body,
                    "    let {next_var}: Int = match ({ev}) {{\n        .Left(v) => v + 1,\n        .Right(v) => v - 1,\n    }};"
                );
            }
            Op::ThreeCaseMatch(tag) => {
                let ev = format!("th{idx}");
                match tag % 3 {
                    0 => {
                        let _ = writeln!(body, "    let {ev}: ThreeCase = .Zero;");
                        cur_val = 0;
                    }
                    1 => {
                        let _ = writeln!(body, "    let {ev}: ThreeCase = .One({cur_var});");
                        cur_val += 2;
                    }
                    _ => {
                        let _ = writeln!(body, "    let {ev}: ThreeCase = .Pair({cur_var}, ret);");
                        cur_val += ret0;
                    }
                }
                let _ = writeln!(
                    body,
                    "    let {next_var}: Int = match ({ev}) {{\n        .Zero => 0,\n        .One(v) => v + 2,\n        .Pair(a, b) => a + b,\n    }};"
                );
            }
            Op::RecEnumMatch(tag) => {
                let ev = format!("rp{idx}");
                match tag % 3 {
                    0 => {
                        let _ = writeln!(body, "    let {ev}: RecPair = .Empty;");
                        cur_val = 0;
                        let _ = writeln!(
                            body,
                            "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, a }} => a + b,\n    }};"
                        );
                    }
                    1 => {
                        let _ = writeln!(
                            body,
                            "    let {ev}: RecPair = .P {{ a: {cur_var}, b: ret }};"
                        );
                        cur_val += ret0;
                        let _ = writeln!(
                            body,
                            "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, a }} => a + b,\n    }};"
                        );
                    }
                    _ => {
                        let _ = writeln!(
                            body,
                            "    let {ev}: RecPair = .P {{ a: {cur_var}, b: {cur_var} }};"
                        );
                        cur_val += 3;
                        let _ = writeln!(
                            body,
                            "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, .. }} => b + 3,\n    }};"
                        );
                    }
                }
            }
            Op::SpotField(k) => {
                let k = clamp_i64(k);
                let sv = format!("sp{idx}");
                // Keep `at` non-negative when Spot has an invariant so Spot construction itself is valid.
                if p.violate_spot_invariant {
                    let _ = writeln!(
                        body,
                        "    let {sv} = Spot {{ at: if ({cur_var} >= 0) {{ {cur_var} }} else {{ 0 - {cur_var} }}, tag: {k} }};"
                    );
                    cur_val = cur_val.abs();
                } else {
                    let _ = writeln!(body, "    let {sv} = Spot {{ at: {cur_var}, tag: {k} }};");
                }
                let _ = writeln!(body, "    let {next_var}: Int = {sv}.at;");
            }
        }
        cur_var = next_var;
    }

    let (req_clause, ens_clause, violates_eval) = match p.ensures_mode {
        EnsuresMode::Tautology => (
            "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
            "(return == return)".to_string(),
            false,
        ),
        EnsuresMode::ConcreteExactValid => (
            format!("(x == ({x0}) && y == ({y0}) && ret == ({ret0}))"),
            format!("(return == ({cur_val}))"),
            false,
        ),
        EnsuresMode::ConcreteExactViolated => (
            format!("(x == ({x0}) && y == ({y0}) && ret == ({ret0}))"),
            format!("(return == ({}))", cur_val + 1),
            true,
        ),
        EnsuresMode::ConcreteBoundViolated => (
            "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
            format!("(return < ({cur_val}))"),
            true,
        ),
        EnsuresMode::ShortCircuitViolated => (
            "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
            format!(
                "(!(x == ({x0}) && y == ({y0}) && ret == ({ret0})) || return == ({}))",
                cur_val - 1
            ),
            true,
        ),
    };
    if violates_eval {
        has_concrete_violation = true;
    }

    let _ = writeln!(
        src,
        "export fn evalTarget(x: Int, y: Int, ret: Int): Int\n    requires {req_clause}\n    ensures eval_ok {ens_clause}\n{{\n{body}    {cur_var}\n}}\n"
    );

    // 7. Refinement block (valid or intentionally violatable)
    match p.refinement_mode {
        RefinementMode::None => {}
        RefinementMode::ValidInt => {
            src.push_str(
                "export struct RefBox { export val: Int }\nexport fn refInc(b: RefBox): RefBox { RefBox { val: b.val + 1 } }\nrefinement IntRef {\n    project(b: RefBox): Int { b.val }\n    init zero(): RefBox { val: 0 } => 0;\n    step inc(b: RefBox): refInc(b) => project(b) + 1;\n}\n",
            );
        }
        RefinementMode::ViolatedInt => {
            src.push_str(
                "export struct RefBox { export val: Int }\nexport fn refInc(b: RefBox): RefBox { RefBox { val: b.val + 1 } }\nrefinement BadIntRef {\n    project(b: RefBox): Int { b.val }\n    init badZero(): RefBox { val: 0 } => 1;\n}\n",
            );
            has_concrete_violation = true;
        }
        RefinementMode::ValidLiterals => {
            src.push_str(
                "refinement LitRef {\n    project(s: Str): Str { s }\n    init sameStr(): \"ok\" => \"ok\";\n}\n",
            );
        }
        RefinementMode::ViolatedLiterals => {
            src.push_str(
                "refinement BadLitRef {\n    project(c: Char): Char { c }\n    init diffChar(): 'a' => 'b';\n}\n",
            );
            has_concrete_violation = true;
        }
    }

    RenderedProgram {
        source: src,
        has_concrete_violation,
    }
}

fn check_lean_export_invariants(exported: &lean_export::ExportedLeanPackage) {
    assert!(
        !exported.lakefile_toml.trim().is_empty(),
        "lakefile.toml must be non-empty"
    );
    assert!(
        !exported.buri_std_lean.trim().is_empty(),
        "BuriStd.lean must be non-empty"
    );
    assert!(
        !exported.generated_lean.trim().is_empty(),
        "Generated.lean must be non-empty"
    );
    assert!(
        !exported.audit_lean.trim().is_empty(),
        "Audit.lean must be non-empty"
    );
    assert!(
        !exported.generated_lean.contains("def test#"),
        "Generated.lean must not contain raw unescaped `def test#`"
    );
    assert!(
        !exported.generated_lean.contains("∀,"),
        "Generated.lean must not contain empty universal quantifier `∀,`"
    );
}

// Structured differential fuzz target for the verifier + cache + Lean exporter:
// generates well-typed Buri programs via `arbitrary::Arbitrary` and checks:
// 1. Frontend parse + typecheck never panics and accepts generated programs.
// 2. Native verifier (`verify_files_with_cache`) fresh vs cached produces
//    byte-for-byte identical `VerificationReport` JSON and satisfies
//    `report.all_diagnostics_represented(&diags.items)`.
// 3. Soundness against concrete witness inputs: programs with a known
//    concrete contract/invariant/refinement violation are NEVER accepted with
//    0 errors and all obligations `Proved`.
// 4. Lean exporter (`export_package`) never panics and returns either valid
//    non-empty Lean modules or explicit non-empty `LeanExportError`s.
fuzz_target!(|program: FuzzProgram| {
    let rendered = render_program(&program);
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", &rendered.source, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "generator produced ill-typed Buri program:\n{}\nerrors: {:?}",
        rendered.source,
        analysis.diagnostics.items,
    );

    let files: Vec<FileId> = analysis
        .loaded
        .modules
        .iter()
        .filter(|m| !matches!(m.role, Role::Std | Role::Platform))
        .map(|m| m.file)
        .collect();

    let n = CACHE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let cache_dir =
        std::env::temp_dir().join(format!("buri-fuzz-verify-diff-{}-{n}", std::process::id()));
    let cache = VerifyCache::new(cache_dir.clone(), "fuzz-verify-diff".to_string());

    let resolve_span = |span: buri::diagnostics::Span| {
        let file = map.get(span.file);
        let (line, col) = file.line_col(span.start);
        (file.name.clone(), line, col)
    };

    let mut fresh_diags = Diagnostics::new();
    let fresh_vp =
        verify::verify_files_with_cache(&analysis.checked, &files, Some(&cache), &mut fresh_diags);
    let fresh_json = fresh_vp.report.to_json(resolve_span);

    let mut cached_diags = Diagnostics::new();
    let cached_vp =
        verify::verify_files_with_cache(&analysis.checked, &files, Some(&cache), &mut cached_diags);
    let cached_json = cached_vp.report.to_json(resolve_span);

    // Cache-mutation parity: edit `derive Equal for Spot;` to a custom `impl Equal`
    // and verify the warm cache agrees with a fresh uncached run.
    if program.check_cache_mutation && rendered.source.contains("derive Equal for Spot;") {
        let mutated_src = rendered.source.replacen(
            "derive Equal for Spot;",
            "impl Equal for Spot {\n    fn equal(self, other: Self): Bool {\n        self.tag == other.tag\n    }\n}",
            1,
        );
        let mut mut_map = SourceMap::new();
        let mut_analysis = driver::analyze_snippet(&mut mut_map, "main", &mutated_src, Role::Entry);
        assert!(
            !mut_analysis.diagnostics.has_errors(),
            "cache-mutation program was ill-typed:\n{mutated_src}\nerrors: {:?}",
            mut_analysis.diagnostics.items,
        );
        let mut_files: Vec<FileId> = mut_analysis
            .loaded
            .modules
            .iter()
            .filter(|m| !matches!(m.role, Role::Std | Role::Platform))
            .map(|m| m.file)
            .collect();
        let mut_resolve_span = |span: buri::diagnostics::Span| {
            let file = mut_map.get(span.file);
            let (line, col) = file.line_col(span.start);
            (file.name.clone(), line, col)
        };
        let mut mut_cached_diags = Diagnostics::new();
        let mut_cached_vp = verify::verify_files_with_cache(
            &mut_analysis.checked,
            &mut_files,
            Some(&cache),
            &mut mut_cached_diags,
        );
        let mut_cached_json = mut_cached_vp.report.to_json(mut_resolve_span);

        let mut mut_fresh_diags = Diagnostics::new();
        let mut_fresh_vp = verify::verify_files_with_cache(
            &mut_analysis.checked,
            &mut_files,
            None,
            &mut mut_fresh_diags,
        );
        let mut_fresh_json = mut_fresh_vp.report.to_json(mut_resolve_span);

        assert_eq!(
            mut_fresh_json, mut_cached_json,
            "cache-mutation parity diverged between fresh and warm cache:\n--- mutated ---\n{mutated_src}\n--- fresh ---\n{mut_fresh_json}\n--- cached ---\n{mut_cached_json}"
        );
        assert_eq!(
            mut_fresh_diags.has_errors(),
            mut_cached_diags.has_errors(),
            "cache-mutation error status diverged:\n{mutated_src}"
        );
    }

    let _ = std::fs::remove_dir_all(&cache_dir);

    assert_eq!(
        fresh_json, cached_json,
        "cached VerificationReport JSON diverged from fresh run:\n--- source ---\n{}\n--- fresh ---\n{fresh_json}\n--- cached ---\n{cached_json}",
        rendered.source,
    );
    assert_eq!(
        fresh_diags.has_errors(),
        cached_diags.has_errors(),
        "cached error status diverged from fresh run:\n{}",
        rendered.source,
    );
    assert!(
        fresh_vp
            .report
            .all_diagnostics_represented(&fresh_diags.items),
        "fresh VerificationReport failed all_diagnostics_represented:\n--- source ---\n{}\n--- diags ---\n{:?}\n--- report ---\n{fresh_json}",
        rendered.source,
        fresh_diags.items,
    );
    assert!(
        cached_vp
            .report
            .all_diagnostics_represented(&cached_diags.items),
        "cached VerificationReport failed all_diagnostics_represented:\n--- source ---\n{}\n--- diags ---\n{:?}\n--- report ---\n{cached_json}",
        rendered.source,
        cached_diags.items,
    );

    if rendered.has_concrete_violation {
        let all_proved = fresh_vp
            .report
            .obligations
            .iter()
            .all(|o| o.status == ObligationStatus::Proved);
        assert!(
            fresh_diags.has_errors() && !all_proved,
            "SOUNDNESS BUG: native verifier accepted a program with a concrete witness violation!\n--- source ---\n{}\n--- report ---\n{fresh_json}",
            rendered.source,
        );
    }

    match lean_export::export_package(&analysis.checked, "fuzz_pkg", &files, &[], &[]) {
        Ok(exported) => check_lean_export_invariants(&exported),
        Err(errs) => {
            assert!(
                !errs.is_empty(),
                "export_package returned Err with empty error list"
            );
            for err in &errs {
                assert!(
                    !err.message.trim().is_empty(),
                    "LeanExportError had empty message"
                );
            }
        }
    }
});
