//! The IR as text, for tests to compare and search.
//!
//! The build never renders the IR: unit keys come from `build::unit_key`. A
//! callee is named by its symbol and a type by its name, so the text is a
//! function of the program and two lowerings of one source print alike.

use std::fmt::Write as _;

use crate::compiler::middle::ir::{self, *};
use crate::compiler::semantics::types::FuncIdx;

/// The whole program, a function after another.
pub(super) fn program(p: &ir::Program) -> String {
    let mut text = String::new();
    for func in &p.funcs {
        p.render_func_into(func, &mut text);
    }
    text
}

pub(super) trait Text {
    fn render_func(&self, func: &Func) -> String;
    fn render_func_into(&self, func: &Func, out: &mut String);
    fn types_into(&self, ts: &[Type], out: &mut String);
    fn ty_into(&self, t: Type, out: &mut String);
    fn sym_into(&self, func: FuncIdx, out: &mut String);
    fn inst_into(&self, inst: &Inst, out: &mut String);
}

impl Text for ir::Program {
    fn render_func(&self, func: &Func) -> String {
        let mut out = String::new();
        self.render_func_into(func, &mut out);
        out
    }

    fn render_func_into(&self, func: &Func, out: &mut String) {
        out.push_str("; ");
        out.push_str(&func.debug_name);
        out.push_str(" [unit ");
        out.push_str(self.unit_name(func.unit));
        out.push_str("]\nfn ");
        out.push_str(&func.symbol);
        out.push('(');
        self.types_into(&func.sig.params, out);
        out.push(')');
        out.push_str(" -> ");
        self.ty_into(func.sig.ret, out);
        let code = match &func.body {
            Body::Runtime(r) => {
                out.push_str(" = runtime ");
                quoted(out, self.runtime(r.key));
                out.push('\n');
                return;
            }
            Body::Code(c) => c,
        };
        out.push_str(" {\n");
        for (i, b) in code.blocks().iter().enumerate() {
            // The parameter list is printed even when it is empty, so that a
            // block header and the edges naming it have the same shape.
            out.push_str("  b");
            num(out, i as u64);
            out.push('(');
            for (k, p) in b.params.iter().enumerate() {
                if k > 0 {
                    out.push_str(", ");
                }
                value(out, *p);
                out.push_str(": ");
                self.ty_into(code.ty_of(*p), out);
            }
            out.push_str("):\n");
            for inst in &b.insts {
                out.push_str("    ");
                self.inst_into(inst, out);
                out.push('\n');
            }
            out.push_str("    ");
            term_into(&b.term, out);
            out.push('\n');
        }
        out.push_str("}\n");
    }

    fn types_into(&self, ts: &[Type], out: &mut String) {
        for (k, t) in ts.iter().enumerate() {
            if k > 0 {
                out.push_str(", ");
            }
            self.ty_into(*t, out);
        }
    }

    fn ty_into(&self, t: Type, out: &mut String) {
        out.push_str(match t {
            Type::I1 => "i1",
            Type::I8 => "i8",
            Type::I16 => "i16",
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::I128 => "i128",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::Ptr => "ptr",
            Type::Unit => "unit",
            Type::Agg(agg) => &self.type_info(agg.id()).name,
        });
    }

    /// The symbol a callee is rendered by.
    fn sym_into(&self, func: FuncIdx, out: &mut String) {
        out.push_str(&self.funcs.get(func).symbol);
    }

    fn inst_into(&self, inst: &Inst, out: &mut String) {
        // `vN = `, the head every instruction with one result starts with.
        let dest = |out: &mut String, d: &ValueId| {
            value(out, *d);
            out.push_str(" = ");
        };
        match inst {
            Inst::Const { dest: d, value: c } => {
                dest(out, d);
                out.push_str("const ");
                constant_into(c, out);
            }
            Inst::Unary {
                dest: d,
                op,
                prim,
                arg,
                ..
            } => {
                dest(out, d);
                out.push_str(un_op(*op));
                out.push('.');
                out.push_str(prim.prim().name());
                out.push(' ');
                value(out, *arg);
            }
            Inst::Binary {
                dest: d,
                op,
                prim,
                lhs,
                rhs,
                ..
            } => {
                dest(out, d);
                out.push_str(op.name());
                out.push('.');
                out.push_str(prim.name());
                out.push(' ');
                pair(out, *lhs, *rhs);
            }
            Inst::MakeStruct {
                dest: d, fields, ..
            } => {
                dest(out, d);
                out.push_str("make ");
                wrapped(out, fields);
            }
            Inst::MakeEnum {
                dest: d,
                variant,
                fields,
                ..
            } => {
                dest(out, d);
                out.push_str("make #");
                num(out, variant.index() as u64);
                out.push(' ');
                wrapped(out, fields);
            }
            Inst::MakeArray { dest: d, elems, .. } => {
                dest(out, d);
                out.push_str("array ");
                wrapped(out, elems);
            }
            Inst::MakeClosure { dest: d, func, env } => {
                dest(out, d);
                out.push_str("closure fn ");
                self.sym_into(*func, out);
                out.push_str(", ");
                match env {
                    Some(e) => value(out, e.value),
                    None => out.push_str("null"),
                }
            }
            Inst::GetField {
                dest: d,
                agg,
                field,
                ..
            } => {
                dest(out, d);
                out.push_str("field.");
                num(out, field.index() as u64);
                out.push(' ');
                value(out, *agg);
            }
            Inst::GetPayload {
                dest: d,
                agg,
                variant,
                field,
                ..
            } => {
                dest(out, d);
                out.push_str("payload.#");
                num(out, variant.index() as u64);
                out.push('.');
                num(out, field.index() as u64);
                out.push(' ');
                value(out, *agg);
            }
            Inst::Unbox {
                dest: d,
                agg,
                variant,
                field,
                ..
            } => {
                dest(out, d);
                out.push_str("unbox.#");
                num(out, variant.index() as u64);
                out.push('.');
                num(out, field.index() as u64);
                out.push(' ');
                value(out, *agg);
            }
            Inst::GetTag { dest: d, agg, .. } => {
                dest(out, d);
                out.push_str("tag ");
                value(out, *agg);
            }
            Inst::ArrayLen { dest: d, array } => {
                dest(out, d);
                out.push_str("len ");
                value(out, *array);
            }
            Inst::ArrayGet {
                dest: d,
                array,
                index,
                ..
            } => {
                dest(out, d);
                out.push_str("elem ");
                pair(out, *array, *index);
            }
            Inst::ArraySlice {
                dest: d,
                array,
                from,
                owned,
                ..
            } => {
                dest(out, d);
                out.push_str(if *owned { "slice.owned " } else { "slice " });
                pair(out, *array, *from);
            }
            Inst::ArrayAlloc { dest: d, len, .. } => {
                dest(out, d);
                out.push_str("alloc ");
                value(out, *len);
            }
            Inst::ArraySet {
                array,
                index,
                value: v,
                ..
            } => {
                out.push_str("set ");
                pair(out, *array, *index);
                out.push_str(", ");
                value(out, *v);
            }
            Inst::ArrayPrefix {
                dest: d,
                array,
                len,
                ..
            } => {
                dest(out, d);
                out.push_str("prefix ");
                pair(out, *array, *len);
            }
            Inst::Call {
                dest: d,
                func,
                args,
            } => {
                dest(out, d);
                out.push_str("call fn ");
                self.sym_into(*func, out);
                wrapped(out, args);
            }
            Inst::CallIndirect {
                dest: d,
                callee,
                args,
            } => {
                dest(out, d);
                out.push_str("call_indirect ");
                value(out, *callee);
                wrapped(out, args);
            }
            Inst::CallIntrinsic {
                dest: d, key, args, ..
            } => {
                dest(out, d);
                out.push_str("intrinsic ");
                quoted(out, self.intrinsic(*key));
                wrapped(out, args);
            }
            Inst::Parallel(p) => {
                dest(out, &p.dest);
                let _ = write!(out, "parallel {:?}", p.tasks.key());
                wrapped(out, &[p.sched, p.ctx, p.items, p.step]);
            }
            Inst::Handover(h) => {
                dest(out, &h.dest);
                let _ = write!(out, "handover {:?}", h.kept.row().key());
                wrapped(out, &h.operands().collect::<Vec<_>>());
            }
            Inst::ShowPrim {
                dest: d,
                prim,
                value: v,
                slot,
            } => {
                dest(out, d);
                out.push_str("show.");
                out.push_str(prim.name());
                out.push(' ');
                value(out, *v);
                if let Some(k) = slot {
                    let _ = write!(out, " in {k}");
                }
            }
            Inst::IncRef { value: v } => {
                out.push_str("incref ");
                value(out, *v);
            }
            Inst::DecRef { value: v } => {
                out.push_str("decref ");
                value(out, *v);
            }
            Inst::Abort { message } => {
                out.push_str("abort ");
                quoted(out, message);
            }
        }
    }
}

fn num(out: &mut String, n: u64) {
    let _ = write!(out, "{n}");
}

/// `s` as `{s:?}` spells it, without going through `fmt` for the text that
/// needs no escape: printable ASCII but a quote or a backslash, which is what
/// almost every key and string in a program is.
fn quoted(out: &mut String, s: &str) {
    if s.bytes()
        .all(|b| (b' '..=b'~').contains(&b) && b != b'"' && b != b'\\')
    {
        out.push('"');
        out.push_str(s);
        out.push('"');
    } else {
        let _ = write!(out, "{s:?}");
    }
}

fn value(out: &mut String, v: ValueId) {
    out.push('v');
    num(out, v.index() as u64);
}

/// `va, vb`.
fn pair(out: &mut String, a: ValueId, b: ValueId) {
    value(out, a);
    out.push_str(", ");
    value(out, b);
}

/// `va, vb, vc`, or nothing for none.
fn values(out: &mut String, vs: &[ValueId]) {
    for (k, v) in vs.iter().enumerate() {
        if k > 0 {
            out.push_str(", ");
        }
        value(out, *v);
    }
}

/// `(va, vb)`.
fn wrapped(out: &mut String, vs: &[ValueId]) {
    out.push('(');
    values(out, vs);
    out.push(')');
}

fn target_into(t: &Target, out: &mut String) {
    out.push('b');
    num(out, t.block.index() as u64);
    wrapped(out, &t.args);
}

fn term_into(t: &Term, out: &mut String) {
    match t {
        Term::Jump(to) => {
            out.push_str("jump ");
            target_into(to, out);
        }
        Term::Branch { cond, then, else_ } => {
            out.push_str("branch ");
            value(out, *cond);
            out.push_str(", ");
            target_into(then, out);
            out.push_str(", ");
            target_into(else_, out);
        }
        Term::Switch { on, cases, default } => {
            out.push_str("switch ");
            value(out, *on);
            out.push_str(", [");
            for (k, (key, t)) in cases.iter().enumerate() {
                if k > 0 {
                    out.push_str(", ");
                }
                num(out, *key);
                out.push_str(" -> ");
                target_into(t, out);
            }
            out.push(']');
            if let Some(t) = default {
                out.push_str(", default ");
                target_into(t, out);
            }
        }
        // Every function answers one value.
        Term::Return(v) => {
            out.push_str("return ");
            value(out, *v);
        }
        Term::Unreachable => out.push_str("unreachable"),
    }
}

fn constant_into(c: &Const, out: &mut String) {
    match c {
        Const::Unit => out.push_str("()"),
        Const::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Const::Int { bits, negative } => {
            if *negative {
                out.push('-');
            }
            let bits = bits.get();
            match u64::try_from(bits) {
                Ok(small) => num(out, small),
                Err(_) => {
                    let _ = write!(out, "{bits}");
                }
            }
        }
        Const::Float(v) => {
            let _ = write!(out, "{v:?}");
        }
        Const::Str(s) => quoted(out, s),
        Const::Char(c) => {
            let _ = write!(out, "{c:?}");
        }
        Const::Null => out.push_str("null"),
        Const::Undef => out.push_str("undef"),
    }
}

fn un_op(op: UnOp) -> &'static str {
    match op {
        UnOp::Neg => "neg",
        UnOp::Not => "not",
        UnOp::BitNot => "bitnot",
        UnOp::FromBool => "frombool",
    }
}

/// The shortcut must spell every string exactly as `{:?}` does.
#[test]
fn a_quoted_string_is_spelled_as_debug_spells_it() {
    for s in [
        "",
        "list.get",
        "a b~",
        "say \"hi\"",
        "back\\slash",
        "tab\there",
        "nl\n",
        "\u{7f}",
        "é",
        "\u{301}e",
        "it's",
    ] {
        let mut out = String::new();
        quoted(&mut out, s);
        assert_eq!(out, format!("{s:?}"));
    }
}
