//! The crossing table, written out: the conversion a value takes on its way
//! to a repository platform's `js` file, and on its way back.
//!
//! What crosses and how is [`crate::compiler::semantics::crossing`]'s answer,
//! which the checker has already held every signature to. This turns each
//! answer into an expression over the backend's value representation
//! (`runtime.js`'s header): a struct is an array of its fields, `None` is
//! `undefined`, `()` is `0`, and a `Result` is `[0, value]` or `[1, error]`.

use crate::compiler::backend::js::generate::Gen;
use crate::compiler::backend::js::javascript::{BinOp, Expr, Stmt, UnOp, VarKind, F64};
use crate::compiler::middle::monomorphize::{Func, Program};
use crate::compiler::semantics::crossing::{classify, Crossing, Known, SameKind};
use crate::compiler::semantics::types::{Tables, Ty};
use buri_kernel::cert::IntKind;

/// Whether a call to `f`, the method a platform's `js` file implements under
/// `key`, answers at once: the file writes it without `async`, and its answer
/// converts without waiting. A `Request` or a `Response` anywhere in the
/// answer is read as a stream, which waits however the method was written,
/// so such a method is awaited like an `async` one, and so is the promise it
/// may hand back.
///
/// `park`'s column and the method's body both read this, so the body is
/// printed `async` exactly when it awaits.
pub fn answers_at_once(program: &Program, tables: &Tables, key: &str, f: &Func) -> bool {
    program.hosted.synchronous.contains(key)
        && !classify(tables, known(program), &f.ret, true).is_ok_and(|c| c.waits())
}

fn known(program: &Program) -> Known {
    Known {
        request: program.hosted.request,
        response: program.hosted.response,
    }
}

/// The name of the arrow parameter a conversion at this depth binds. Each
/// nested conversion binds its own, so an inner one never shadows the outer
/// one it reads.
fn bound(depth: usize) -> String {
    format!("$x{depth}")
}

/// `(p => body)(e)`, or `await (async p => body)(e)` where the body waits.
/// When `e` is already a pure atomic value and the body does not wait, pass
/// `e` directly without wrapping in an arrow IIFE.
fn applied(e: Expr, depth: usize, waits: bool, body: impl FnOnce(Expr) -> Expr) -> Expr {
    if !waits
        && matches!(
            e,
            Expr::Ident(_)
                | Expr::Num(_)
                | Expr::BigInt(_)
                | Expr::Str(_)
                | Expr::Bool(_)
                | Expr::Null
                | Expr::Undefined
        )
    {
        return body(e);
    }
    let p = bound(depth);
    let arrow = Expr::Arrow {
        params: vec![p.clone()],
        body: Box::new(body(Expr::ident(p))),
        is_async: waits,
    };
    let call = Expr::call(arrow, vec![e]);
    if waits {
        Expr::Await(Box::new(call))
    } else {
        call
    }
}

/// The runtime validation helper for a primitive with the same JS
/// representation arriving from JavaScript.
fn from_js_same_helper(kind: SameKind) -> &'static str {
    match kind {
        SameKind::Bool => "$crossBool",
        SameKind::Str => "$crossStr",
        SameKind::F32 => "$crossF32",
        SameKind::F64 => "$crossF64",
    }
}

/// The runtime validation helper for an integer arriving from JavaScript.
fn from_js_int_helper(kind: IntKind) -> &'static str {
    match kind {
        IntKind::I8 => "$crossI8",
        IntKind::I16 => "$crossI16",
        IntKind::I32 => "$crossI32",
        IntKind::I64 => "$crossI64",
        IntKind::I128 => "$crossI128",
        IntKind::U8 => "$crossU8",
        IntKind::U16 => "$crossU16",
        IntKind::U32 => "$crossU32",
        IntKind::U64 => "$crossU64",
        IntKind::U128 => "$crossU128",
    }
}

/// A Buri value, as the `js` file receives it.
pub fn to_js(c: &Crossing, e: Expr, depth: usize) -> Expr {
    match c {
        Crossing::Same(_) | Crossing::BigInt(_) => e,
        Crossing::Widened(_) => Expr::call(Expr::ident("BigInt"), vec![e]),
        Crossing::Bytes => Expr::call(Expr::member(Expr::ident("Uint8Array"), "from"), vec![e]),
        Crossing::List(inner) => {
            if inner.is_same() {
                return Expr::call(Expr::member(e, "slice"), Vec::new());
            }
            let p = bound(depth);
            let each = to_js(inner, Expr::ident(p.clone()), depth.saturating_add(1));
            let arrow = Expr::Arrow {
                params: vec![p],
                body: Box::new(each),
                is_async: false,
            };
            Expr::call(Expr::member(e, "map"), vec![arrow])
        }
        Crossing::Tuple(items) => applied(e, depth, false, |t| {
            Expr::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        to_js(
                            c,
                            Expr::index(t.clone(), Expr::Num(F64(i as f64))),
                            depth.saturating_add(1),
                        )
                    })
                    .collect(),
            )
        }),
        Crossing::Optional(inner) => applied(e, depth, false, |v| Expr::Cond {
            test: Box::new(Expr::bin(BinOp::StrictEq, v.clone(), Expr::Undefined)),
            cons: Box::new(Expr::Undefined),
            alt: Box::new(to_js(inner, v, depth.saturating_add(1))),
        }),
        // Evaluated for its effect: under a `Result` it is `$crossThrow`'s call,
        // which throws an `.Err`.
        Crossing::Unit => Expr::Unary {
            op: UnOp::Void,
            operand: Box::new(e),
        },
        Crossing::Result(inner) => to_js(
            inner,
            Expr::call(Expr::ident("$crossThrow"), vec![e]),
            depth,
        ),
        Crossing::Record(fields) => applied(e, depth, false, |r| {
            Expr::Object(
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, (name, c))| {
                        let field = Expr::index(r.clone(), Expr::Num(F64(i as f64)));
                        (name.clone(), to_js(c, field, depth.saturating_add(1)))
                    })
                    .collect(),
            )
        }),
        Crossing::Request => Expr::call(Expr::ident("$crossRequestOut"), vec![e]),
        Crossing::Response => Expr::call(Expr::ident("$crossResponseOut"), vec![e]),
    }
}

/// A value the `js` file handed back, as a Buri value. `Result` is answered
/// by [`answer_from_js`], since it crosses only as a whole answer.
pub fn from_js(c: &Crossing, e: Expr, depth: usize) -> Expr {
    let next = depth.saturating_add(1);
    match c {
        Crossing::Same(kind) => Expr::call(Expr::ident(from_js_same_helper(*kind)), vec![e]),
        Crossing::BigInt(kind) | Crossing::Widened(kind) => {
            Expr::call(Expr::ident(from_js_int_helper(*kind)), vec![e])
        }
        Crossing::Bytes => Expr::call(Expr::ident("$crossBytes"), vec![e]),
        Crossing::List(inner) => {
            let p = bound(depth);
            let waits = inner.waits();
            let each = from_js(inner, Expr::ident(p.clone()), next);
            let arrow = Expr::Arrow {
                params: vec![p],
                body: Box::new(each),
                is_async: waits,
            };
            let mapped = Expr::call(Expr::ident("$crossList"), vec![e, arrow]);
            if waits {
                let all = Expr::call(Expr::member(Expr::ident("Promise"), "all"), vec![mapped]);
                Expr::Await(Box::new(all))
            } else {
                mapped
            }
        }
        Crossing::Tuple(items) => {
            let checked = Expr::call(
                Expr::ident("$crossTuple"),
                vec![e, Expr::Num(F64(items.len() as f64))],
            );
            applied(checked, depth, c.waits(), |t| {
                Expr::Array(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            from_js(c, Expr::index(t.clone(), Expr::Num(F64(i as f64))), next)
                        })
                        .collect(),
                )
            })
        }
        Crossing::Optional(inner) => applied(e, depth, c.waits(), |v| {
            let absent = Expr::bin(
                BinOp::Or,
                Expr::bin(BinOp::StrictEq, v.clone(), Expr::Undefined),
                Expr::bin(BinOp::StrictEq, v.clone(), Expr::Null),
            );
            Expr::Cond {
                test: Box::new(absent),
                cons: Box::new(Expr::Undefined),
                alt: Box::new(from_js(inner, v, next)),
            }
        }),
        // Evaluated for its effect, since `e` may be the call itself.
        Crossing::Unit => Expr::Seq(vec![e, Expr::Num(F64(0.0))]),
        Crossing::Result(inner) => from_js(inner, e, depth),
        Crossing::Record(fields) => {
            let checked = Expr::call(Expr::ident("$crossObj"), vec![e]);
            applied(checked, depth, c.waits(), |r| {
                Expr::Array(
                    fields
                        .iter()
                        .map(|(name, c)| from_js(c, Expr::member(r.clone(), name), next))
                        .collect(),
                )
            })
        }
        Crossing::Request => Expr::Await(Box::new(Expr::call(
            Expr::ident("$crossRequestIn"),
            vec![e],
        ))),
        Crossing::Response => Expr::Await(Box::new(Expr::call(
            Expr::ident("$crossResponseIn"),
            vec![e],
        ))),
    }
}

/// What a `js` file's method answered, as a Buri value: `call` is the
/// unawaited call. A `Result` answer is `.Ok` of the value, or `.Err` of the
/// message of whatever the method threw.
pub fn answer_from_js(c: &Crossing, call: Expr) -> Expr {
    match c {
        Crossing::Result(inner) => {
            let value = from_js(inner, Expr::Await(Box::new(call)), 0);
            let thunk = Expr::Arrow {
                params: Vec::new(),
                body: Box::new(value),
                is_async: true,
            };
            Expr::Await(Box::new(Expr::call(
                Expr::ident("$crossCatch"),
                vec![thunk],
            )))
        }
        other => from_js(other, Expr::Await(Box::new(call)), 0),
    }
}

/// [`answer_from_js`] for a method the file writes without `async`: nothing is
/// awaited, and `$crossSync` refuses an answer that is a promise anyway, naming
/// the method, since the caller can't wait for it.
pub fn answer_from_sync_js(c: &Crossing, call: Expr, method: &str) -> Expr {
    let checked = |e: Expr| {
        Expr::call(
            Expr::ident("$crossSync"),
            vec![Expr::Str(method.to_string()), e],
        )
    };
    match c {
        Crossing::Result(inner) => {
            let call = Expr::Arrow {
                params: Vec::new(),
                body: Box::new(call),
                is_async: false,
            };
            let convert = Expr::Arrow {
                params: vec![String::from("$v")],
                body: Box::new(from_js(inner, checked(Expr::ident("$v")), 0)),
                is_async: false,
            };
            Expr::call(Expr::ident("$crossCatchSync"), vec![call, convert])
        }
        other => from_js(other, checked(call), 0),
    }
}

/// The binding an artifact hands a `js` file its entries in. The bundle the
/// build writes reads it, so it keeps its name through minification.
pub const HOSTED_PROGRAM: &str = "$buri$program";

/// The function a method a `js` file implements is looked up through,
/// answering the file's exports. The bundle defines it, after the artifact.
pub const HOST_LOOKUP: &str = "$buri$host";

/// The binding an artifact hands a `js` file the reactive graph in, as the
/// file imports it from `buri:ui`: `signal(value)` answers a fresh signal's
/// id, and `write(id, value)` replaces its value. The value is the program's
/// own, so a `Str` is a JavaScript string.
pub const HOSTED_UI: &str = "$buri$ui";

/// [`HOSTED_UI`]'s definition: the backend's own `Ui` implementation, tracking
/// signals created by JS so `write` cannot overwrite Buri-owned signals.
pub const HOSTED_UI_DEFINITION: &str = "const $buri$ui=(()=>{const ids=new Set();return{\
     signal:(v)=>{const id=$host_HostUi_signal(null,v);ids.add(id);return id},\
     write:(id,v)=>{if(!ids.has(id))throw new Error(\"buri:ui write: signal not owned by JS host\");\
     $host_HostUi_write(null,id,v)}}})();";

impl Gen<'_> {
    /// How a value of this type crosses. The checker refused every type that
    /// cannot, so a refusal here is a value that is already the same on both
    /// sides.
    fn crossing(&self, ty: &Ty, answer: bool) -> Crossing {
        classify(self.tables, known(self.program), ty, answer).unwrap_or(Crossing::Unit)
    }

    /// The body of a method a platform's `js` file implements: the export
    /// named after its struct, called with its arguments crossed, its answer
    /// awaited and crossed back.
    ///
    /// `self` is a production struct with no fields, so it crosses as `{}`.
    pub(crate) fn js_implemented(&mut self, key: &str, args: &[Expr], f: &Func) -> Option<Expr> {
        let (owner, method) = key.rsplit_once('.')?;
        let (_, strukt) = owner.rsplit_once('.')?;
        let mut crossed = Vec::with_capacity(args.len());
        for (i, (arg, param)) in args.iter().zip(&f.params).enumerate() {
            if i == 0 {
                crossed.push(Expr::Object(Vec::new()));
                continue;
            }
            let ty = f.locals.get(*param).ty;
            crossed.push(to_js(&self.crossing(&ty, false), arg.clone(), 0));
        }
        let implementation = Expr::member(Expr::call(Expr::ident(HOST_LOOKUP), Vec::new()), strukt);
        let call = Expr::call(Expr::member(implementation, method), crossed);
        let answer = self.crossing(&f.ret, true);
        if answers_at_once(self.program, self.tables, key, f) {
            return Some(answer_from_sync_js(
                &answer,
                call,
                &format!("{strukt}.{method}"),
            ));
        }
        Some(answer_from_js(&answer, call))
    }

    /// `const $buri$program = { fetch: async (...) => ..., scheduled: async (...) => ... }`:
    /// the entries the `js` file imports from `buri:program`. Each entry's
    /// arguments arrive from JavaScript and its answer leaves for it, both by
    /// the crossing table.
    pub(crate) fn hosted_exports(&mut self, entries: &[(&str, &str, &Func)]) -> Stmt {
        let props: Vec<(String, Expr)> = entries
            .iter()
            .map(|&(name, symbol, f)| {
                let params: Vec<String> = (0..f.params.len()).map(|i| format!("$a{i}")).collect();
                let args: Vec<Expr> = f
                    .params
                    .iter()
                    .zip(&params)
                    .map(|(p, name)| {
                        let ty = f.locals.get(*p).ty;
                        from_js(&self.crossing(&ty, false), Expr::ident(name.clone()), 0)
                    })
                    .collect();
                let answer = Expr::Await(Box::new(Expr::call(Expr::ident(symbol), args)));
                // What the entry printed goes out when it answers, as a program
                // that starts itself flushes on its way out.
                let body = vec![
                    Stmt::Var {
                        kind: VarKind::Const,
                        name: String::from("$r"),
                        init: Some(answer),
                    },
                    Stmt::Raw(String::from("$host.flush();")),
                    Stmt::Return(Some(to_js(
                        &self.crossing(&f.ret, true),
                        Expr::ident("$r"),
                        0,
                    ))),
                ];
                let entry = Expr::ArrowBlock {
                    params,
                    body,
                    is_async: true,
                };
                (name.to_string(), entry)
            })
            .collect();
        Stmt::Var {
            kind: VarKind::Const,
            name: String::from(HOSTED_PROGRAM),
            init: Some(Expr::Object(props)),
        }
    }
}
