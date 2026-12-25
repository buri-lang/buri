#![no_main]

use arbitrary::Arbitrary;
use buri::build::actions;
use buri::build::buildfile::Platform;
use buri::compiler::backend::{self, Options, Profile, Target};
use buri::compiler::driver;
use buri::compiler::middle::{self, lower, monomorphize};
use buri::compiler::modules::Role;
use buri::diagnostics::{Diagnostics, SourceMap};
use libfuzzer_sys::fuzz_target;
use std::fmt::Write;

#[derive(Arbitrary, Debug)]
struct FuzzProgram {
    include_struct: bool,
    include_enum: bool,
    omit_let_annotations: bool,
    omit_lambda_annotations: bool,
    use_closure: bool,
    use_match_guard: bool,
    use_recursion: bool,
    seed_a: i16,
    seed_b: i16,
    ops: Vec<Op>,
}

#[derive(Arbitrary, Debug)]
enum Op {
    Add(i8),
    Sub(i8),
    Mul(i8),
    Branch {
        threshold: i8,
        then_v: i8,
        else_v: i8,
    },
    StrConcat(bool),
    ListPush(i8),
    TupleSwap,
    StructUpdate(i8),
    EnumMatch(u8),
    LambdaApply(i8),
}

fn render_program(p: &FuzzProgram) -> String {
    let mut src = String::new();
    src.push_str("from \"core/io\" import * as io;\n");
    src.push_str("from \"core/str\" import * as str;\n");
    src.push_str("from \"node\" import { NodeHost };\n");
    src.push_str("from \"platform/effect\" import { Allocator, Stdout };\n\n");

    if p.include_struct {
        src.push_str("struct Pair {\n    left: Int,\n    tag: Str,\n}\n\n");
        src.push_str("derive Equal, Show for Pair;\n\n");
    }
    if p.include_enum {
        src.push_str(
            "enum Choice {\n    Empty,\n    Num(Int),\n    Text(Str),\n    Both(Int, Str),\n}\n\n",
        );
        src.push_str("derive Equal, Show for Choice;\n\n");
    }

    if p.use_recursion {
        src.push_str(
            "fn countdown(fuel: Int, acc: Int): Int {\n    if (fuel <= 0) {\n        acc\n    } else {\n        countdown(fuel - 1, acc + fuel)\n    }\n}\n\n",
        );
    }

    src.push_str("fn wrap<T>(value: T): (T, Int) {\n    (value, 1)\n}\n\n");

    src.push_str("fn compute<C: Allocator>(ctx: C, a: Int, b: Int): Str {\n");
    let int_ann = if p.omit_let_annotations { "" } else { ": Int" };
    let str_ann = if p.omit_let_annotations { "" } else { ": Str" };
    let _ = writeln!(src, "    let acc0{int_ann} = a + b;");
    let _ = writeln!(
        src,
        "    let label0{str_ann} = str.format(ctx, \"s${{a}}\");"
    );
    if p.include_struct {
        src.push_str("    let pair0 = Pair { left: acc0, tag: label0 };\n");
    }
    if p.use_closure {
        if p.omit_lambda_annotations {
            src.push_str("    let bump = fn(delta) => acc0 + delta;\n");
        } else {
            src.push_str("    let bump: fn(Int) => Int = fn(delta: Int): Int => acc0 + delta;\n");
        }
    }

    let mut cur_int = String::from("acc0");
    let mut cur_str = String::from("label0");
    let mut cur_list = String::from("[a, b]");
    let mut cur_pair = String::from("pair0");

    for (idx, op) in p.ops.iter().take(12).enumerate() {
        let next_int = format!("acc{}", idx + 1);
        let next_str = format!("label{}", idx + 1);
        match op {
            Op::Add(k) => {
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = {cur_int} + {};",
                    i64::from(*k)
                );
                cur_int = next_int;
            }
            Op::Sub(k) => {
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = {cur_int} - {};",
                    i64::from(*k)
                );
                cur_int = next_int;
            }
            Op::Mul(k) => {
                let factor = i64::from(*k).clamp(-4, 4);
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = ({cur_int} % 1000) * {factor};"
                );
                cur_int = next_int;
            }
            Op::Branch {
                threshold,
                then_v,
                else_v,
            } => {
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = if ({cur_int} > {}) {{ {cur_int} + {} }} else {{ {cur_int} + {} }};",
                    i64::from(*threshold),
                    i64::from(*then_v),
                    i64::from(*else_v),
                );
                cur_int = next_int;
            }
            Op::StrConcat(rev) => {
                if *rev {
                    let _ = writeln!(
                        src,
                        "    let {next_str}{str_ann} = str.format(ctx, \"p:${{{cur_str}}}\");"
                    );
                } else {
                    let _ = writeln!(src, "    let {next_str}{str_ann} = str.format(ctx, \"${{{cur_str}}}:${{{cur_int}}}\");");
                }
                cur_str = next_str;
            }
            Op::ListPush(k) => {
                let next_list = format!("xs{}", idx + 1);
                let _ = writeln!(
                    src,
                    "    let {next_list} = {cur_list}.push(ctx, {cur_int} + {});",
                    i64::from(*k)
                );
                let _ = writeln!(src, "    let {next_int}{int_ann} = {next_list}.length();");
                cur_list = next_list;
                cur_int = next_int;
            }
            Op::TupleSwap => {
                let _ = writeln!(
                    src,
                    "    let (w_val, w_one) = wrap(({cur_int}, {cur_str}));"
                );
                let _ = writeln!(src, "    let {next_int}{int_ann} = w_val.0 + w_one;");
                let _ = writeln!(src, "    let {next_str}{str_ann} = w_val.1;");
                cur_int = next_int;
                cur_str = next_str;
            }
            Op::StructUpdate(k) if p.include_struct => {
                let next_pair = format!("pair{}", idx + 1);
                let _ = writeln!(
                    src,
                    "    let {next_pair} = Pair {{ ..{cur_pair}, left: {cur_pair}.left + {} }};",
                    i64::from(*k)
                );
                let _ = writeln!(src, "    let {next_int}{int_ann} = {next_pair}.left;");
                cur_pair = next_pair;
                cur_int = next_int;
            }
            Op::EnumMatch(tag) if p.include_enum => {
                let choice = format!("ch{}", idx + 1);
                match tag % 4 {
                    0 => {
                        let _ = writeln!(src, "    let {choice}: Choice = .Empty;");
                    }
                    1 => {
                        let _ = writeln!(src, "    let {choice}: Choice = .Num({cur_int});");
                    }
                    2 => {
                        let _ = writeln!(src, "    let {choice}: Choice = .Text({cur_str});");
                    }
                    _ => {
                        let _ = writeln!(
                            src,
                            "    let {choice}: Choice = .Both({cur_int}, {cur_str});"
                        );
                    }
                }
                let guard = if p.use_match_guard { " if n > 0" } else { "" };
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = match ({choice}) {{\n        .Empty => 0,\n        .Num(n){guard} => n + 1,\n        .Num(n) => n - 1,\n        .Text(s) => s.length(),\n        .Both(n, s) => n + s.length(),\n    }};"
                );
                cur_int = next_int;
            }
            Op::LambdaApply(k) if p.use_closure => {
                let _ = writeln!(
                    src,
                    "    let {next_int}{int_ann} = bump({});",
                    i64::from(*k)
                );
                cur_int = next_int;
            }
            _ => {}
        }
    }

    if p.use_recursion {
        let _ = writeln!(src, "    let rec_res = countdown(4, {cur_int});");
        let _ = writeln!(
            src,
            "    str.format(ctx, \"${{rec_res}}:${{{cur_str}}}:${{{cur_list}.length()}}\")"
        );
    } else {
        let _ = writeln!(
            src,
            "    str.format(ctx, \"${{{cur_int}}}:${{{cur_str}}}:${{{cur_list}.length()}}\")"
        );
    }
    src.push_str("}\n\n");

    src.push_str("export fn main(host: NodeHost): Result<(), Str> {\n");
    src.push_str("    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n");
    let _ = writeln!(
        src,
        "    let out = compute(ctx, {}, {});",
        i64::from(p.seed_a),
        i64::from(p.seed_b)
    );
    src.push_str("    io.println(ctx, out).mapErr(fn(_e) => \"stdout\")\n");
    src.push_str("}\n");
    src
}

// Structured coverage-guided fuzz target: generates syntactically valid Buri
// programs via `arbitrary::Arbitrary` and drives the entire compiler pipeline
// (front-end + `semantics::cert` + monomorphize + `middle::cert` + JS emit +
// native SSA IR lowering + `ir::verify` + `verify_rc_borrows`).
fuzz_target!(|program: FuzzProgram| {
    let input = render_program(&program);
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", &input, Role::Entry);
    if analysis.diagnostics.has_errors() {
        return;
    }
    let Some(entry) = analysis.started("main", "main") else {
        return;
    };
    let paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();

    let mut js_diags = Diagnostics::new();
    let mut js_prog = monomorphize::run(
        &analysis.checked,
        paths.clone(),
        &mut js_diags,
        monomorphize::Roots::Main(&entry),
    );
    if !js_diags.has_errors() {
        actions::prepare_for_js(&mut js_prog);
        let target = Target {
            platform: Platform::Js,
            arch: None,
        };
        let opts = Options {
            profile: Profile::Debug,
            target,
        };
        if let Ok(mut js_backend) = backend::select(target, Profile::Debug) {
            let _ = js_backend.emit(&js_prog, &analysis.checked.tables, &opts);
        }
    }

    let mut native_diags = Diagnostics::new();
    let mut native_prog = monomorphize::run(
        &analysis.checked,
        paths,
        &mut native_diags,
        monomorphize::Roots::Main(&entry),
    );
    if !native_diags.has_errors() {
        let planned = middle::native(&mut native_prog);
        let plan = planned.plan(&native_prog, &|_| true);
        let _ir = lower::run_with(
            &native_prog,
            &analysis.checked.tables,
            &plan,
            lower::units(&native_prog),
        );
    }
});
