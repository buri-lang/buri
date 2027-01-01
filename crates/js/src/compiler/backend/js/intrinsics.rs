//! The bodies of the operations the standard library declares without one.
//!
//! Most are a call into the runtime: the key `list.map` becomes `$list_map`.
//! The exceptions are the numeric methods of `core/number`, which are mechanical
//! enough to emit inline — there is one conversion per source-and-target pair
//! (SPEC 6.2.1), and generating `Number(x)` beats calling a runtime function
//! that does the same.

use crate::compiler::backend::js::generate::{as_int_n, as_uint_n, Gen};
use crate::compiler::backend::js::javascript::{BinOp, Expr, F64};
use crate::compiler::middle::monomorphize::Func;
use crate::compiler::semantics::builtins::conversion_is_exact;
use crate::compiler::semantics::types::Prim;

impl<'a> Gen<'a> {
    /// The body of one intrinsic instantiation.
    ///
    /// `waits` is whether the call this body answers is awaited, rather than
    /// whatever the emitter is in the middle of, because a combinator's answer
    /// depends on the **step it was handed** and an inlined intrinsic is
    /// emitted from its caller's body. A combinator whose step parks there
    /// runs the runtime's awaiting twin.
    ///
    /// It may take `args`, but only on a branch that answers `Some`.
    pub(crate) fn intrinsic(
        &mut self,
        waits: bool,
        key: &str,
        args: &mut Vec<Expr>,
        f: &Func,
    ) -> Option<Expr> {
        // A cell whose type reaches a hand-written `Equal` is written with it,
        // rather than with `$eq`'s comparison by shape.
        if crate::compiler::middle::monomorphize::CELL_WRITE_KEYS.contains(&key) {
            let value = f.params.get(2).map(|p| f.locals.get(*p).ty);
            if let Some(eq) = value.and_then(|t| self.program.cell_equal.get(&t)) {
                let (id, v) = (args.get(1)?.clone(), args.get(2)?.clone());
                let eq = Expr::ident(self.program.funcs.get(*eq).symbol.clone());
                return Some(Expr::call(Expr::ident("$ui_write"), vec![id, v, eq]));
            }
        }
        if self.program.hosted.js_implemented.contains(key) {
            return self.js_implemented(key, args, f);
        }
        if let Some(rest) = key.strip_prefix("number.") {
            return match rest.split_once('.') {
                None => self.numeric_free(rest, f),
                Some((ty, name)) => self.numeric(ty, name, args),
            };
        }
        // `json.decode` is asked for a type rather than handed one, so what it
        // compiles to is the descriptor walk over `T` and the document. The
        // context is the allocator, which the JavaScript runtime does not
        // need, so it is dropped here rather than passed and ignored.
        if key == "json.decode" {
            let d = f.desc?;
            return Some(Expr::call(
                Expr::ident("$json_decode"),
                vec![
                    args.get(1)?.clone(),
                    Expr::ident(crate::compiler::backend::js::generate::descriptor_name(d)),
                ],
            ));
        }
        // `$str_charAt` reads its position with `Number`, so `BigInt(x)` can
        // go in as `x`: the Unicode tables read every digit that way.
        //
        // A shift or rotate reads its count the same way, so a widened count
        // goes in as it was, and a literal count as a `number`: converting a
        // `BigInt` is a call into the engine, and hashing rotates by literals.
        let mut unwidened;
        let args = if key == "str.charAt" {
            unwidened = args.iter().map(unwiden).collect::<Vec<_>>();
            &mut unwidened
        } else if key.starts_with("bits.shift") || key.starts_with("bits.rotate") {
            unwidened = args
                .iter()
                .enumerate()
                .map(|(i, a)| if i == 1 { count(a) } else { a.clone() })
                .collect::<Vec<_>>();
            &mut unwidened
        } else {
            args
        };
        // Everything else is a runtime function of the same name — or, where
        // this instantiation's **step waits**, of the same name with `Await`
        // after it.
        //
        // The suffix is the whole of the convention, and the runtime is what
        // decides it applies: `$list_mapCtx` runs its step and moves on,
        // `$list_mapCtxAwait` awaits it, and a key with no twin has only the
        // one body however it was called. Which of the two this is comes from
        // `park::parkability`'s column — the same column that puts the
        // `await` at the call site and prints this wrapper `async` — so the
        // two ends of the call cannot disagree.
        //
        // Each suffix is tried in place on one buffer and taken back off when
        // the runtime has no such twin.
        let mut name = String::with_capacity(key.len().saturating_add(10));
        for (i, part) in key.split('.').enumerate() {
            name.push(if i == 0 { '$' } else { '_' });
            name.push_str(part);
        }
        let plain = name.len();
        if waits {
            name.push_str("Await");
            if !self.runtime_has(&name) {
                name.truncate(plain);
            }
        }
        // An answer `Option<T>` whose `T` is not an `Option` too needs no
        // `$some` around it, and a runtime function that would otherwise check
        // every element has a `Flat` twin that does not.
        let unflat = name.len();
        name.push_str("Flat");
        if !(self.runtime_has(&name)
            && self
                .tables
                .option_payload(&f.ret)
                .is_some_and(|t| !self.tables.is_option_ty(t)))
        {
            name.truncate(unflat);
        }
        // The arguments are moved rather than copied: this branch always
        // answers, so a caller never needs them back.
        if self.runtime_has(&name) {
            let mut all = std::mem::take(args);
            if let Some(d) = f.desc {
                all.push(Expr::ident(
                    crate::compiler::backend::js::generate::descriptor_name(d),
                ));
            }
            return Some(Expr::call(Expr::ident(name), all));
        }
        // The four structural operations are defined for every primitive, and
        // the runtime implements them once rather than per type.
        match key.rsplit('.').next() {
            Some("equal") => {
                let (x, y) = (args.first()?, args.get(1)?);
                Some(Expr::bin(BinOp::StrictEq, x.clone(), y.clone()))
            }
            Some("compare") => Some(
                compare_inline(args.first()?, args.get(1)?)
                    .unwrap_or_else(|| Expr::call(Expr::ident("$cmp"), args.to_vec())),
            ),
            Some("hash") => Some(Expr::call(
                Expr::ident("$hash"),
                vec![args.first()?.clone()],
            )),
            Some("show") => Some(Expr::call(Expr::ident("$str"), vec![args.first()?.clone()])),
            // `Str` and `Char` are both JavaScript strings, and a `Char` is a
            // one-character one, so both are a JSON string.
            Some("toJson") => {
                let helper = if key.split('.').next() == Some("bool") {
                    "$json_bool"
                } else {
                    "$json_str"
                };
                Some(Expr::call(Expr::ident(helper), vec![args.first()?.clone()]))
            }
            _ => None,
        }
    }

    /// `Bounded`'s methods take no `self`, so `number.minValue<U8>()` reaches
    /// them through the return type.
    fn numeric_free(&mut self, name: &str, f: &Func) -> Option<Expr> {
        let p = self.prim_of(&f.ret)?;
        // Every built-in integer type satisfies `Bounded`, `Checked` and
        // `Wrapping`; the float types satisfy `Bounded` only (SPEC 6.2.2).
        if p.is_float() {
            return Some(match (name, p) {
                ("minValue", Prim::F32) => Expr::Num(F64(-(f32::MAX as f64))),
                ("maxValue", Prim::F32) => Expr::Num(F64(f32::MAX as f64)),
                ("minValue", _) => Expr::Num(F64(f64::MIN)),
                ("maxValue", _) => Expr::Num(F64(f64::MAX)),
                _ => return None,
            });
        }
        let (lo, hi) = p.int_range()?;
        match name {
            "minValue" => Some(int_const(p, lo)),
            "maxValue" => Some(upper_const(p, hi)),
            _ => None,
        }
    }

    fn numeric(&mut self, ty: &str, name: &str, args: &[Expr]) -> Option<Expr> {
        let from = Prim::all().iter().copied().find(|p| p.name() == ty)?;
        // Copied where an arm reads it, so an arm that takes two copies once.
        let a = || args.first().cloned();

        // --- Conversions ---------------------------------------------------
        if name == "toChar" {
            return Some(Expr::call(Expr::ident("$toChar"), vec![a()?]));
        }
        if let Some(target) = name.strip_prefix("wrapTo") {
            let to = Prim::all().iter().copied().find(|p| p.name() == target)?;
            return Some(self.wrap_conversion(a()?, from, to));
        }
        if let Some(target) = name.strip_prefix("to") {
            if let Some(to) = Prim::all().iter().copied().find(|p| p.name() == target) {
                return Some(self.conversion(a()?, from, to));
            }
        }

        // Every one of these is declared with two parameters, so a call with
        // fewer is a missing intrinsic rather than a crash.
        let two = || Some((args.first()?.clone(), args.get(1)?.clone()));
        match name {
            // `abs` of a signed minimum is outside the type and aborts.
            "abs" => {
                let v = a()?;
                let abs = if from.is_bigint() {
                    Expr::call(Expr::ident("$absBig"), vec![v])
                } else {
                    Expr::call(Expr::member(Expr::ident("Math"), "abs"), vec![v])
                };
                Some(if from.is_integer() {
                    Expr::in_range(abs, from, None)
                } else {
                    abs
                })
            }
            "signum" => {
                let v = a()?;
                // The answer is the argument's own type, so its three values
                // are written in the argument's own representation.
                let zero = int_const(from, 0);
                let one = int_const(from, 1);
                let minus_one = int_const(from, -1);
                Some(Expr::cond(
                    Expr::bin(BinOp::Lt, v.clone(), zero.clone()),
                    minus_one,
                    Expr::cond(Expr::bin(BinOp::Gt, v, zero.clone()), one, zero),
                ))
            }
            "equal" => {
                let (x, y) = two()?;
                Some(if from.is_float() {
                    crate::compiler::backend::js::generate::float_eq(x, y)
                } else {
                    Expr::bin(BinOp::StrictEq, x, y)
                })
            }
            // A float's order puts NaN last, which `<` and `>` alone cannot
            // say.
            "compare" if from.is_float() => {
                let (x, y) = two()?;
                Some(Expr::call(Expr::ident("$fcmp"), vec![x, y]))
            }
            "compare" => {
                let (x, y) = two()?;
                Some(
                    compare_inline(&x, &y)
                        .unwrap_or_else(|| Expr::call(Expr::ident("$cmp"), vec![x, y])),
                )
            }
            "hash" => Some(Expr::call(Expr::ident("$hash"), vec![a()?])),
            // A JSON number keeps its text, which is the number's `show`.
            "toJson" => {
                let v = a()?;
                let text = if from == Prim::F32 {
                    Expr::call(Expr::ident("$f32"), vec![v])
                } else if from.is_float() {
                    Expr::call(Expr::ident("$f64"), vec![v])
                } else {
                    Expr::call(Expr::ident("String"), vec![v])
                };
                Some(Expr::call(Expr::ident("$json_num"), vec![text]))
            }
            "show" => {
                let v = a()?;
                // `number.<T>.show` is a number's: `Bool`, `Char` and `Str`
                // show through their own keys. An integer is a `number` or a
                // `BigInt`, and `String` renders both in decimal with no
                // suffix; `$str` would render the first as a float.
                Some(if from == Prim::F32 {
                    Expr::call(Expr::ident("$f32"), vec![v])
                } else if from.is_float() {
                    Expr::call(Expr::ident("$f64"), vec![v])
                } else {
                    Expr::call(Expr::ident("String"), vec![v])
                })
            }
            "negate" => {
                let neg = crate::compiler::semantics::typed::UnaryOp::Neg;
                Some(self.prim_unary_pub(neg, from, a()?))
            }
            "add" | "subtract" | "multiply" | "divide" | "remainder" => {
                let op = match name {
                    "add" => crate::compiler::semantics::typed::PrimOp::Add,
                    "subtract" => crate::compiler::semantics::typed::PrimOp::Sub,
                    "multiply" => crate::compiler::semantics::typed::PrimOp::Mul,
                    "divide" => crate::compiler::semantics::typed::PrimOp::Div,
                    _ => crate::compiler::semantics::typed::PrimOp::Rem,
                };
                let (x, y) = two()?;
                Some(self.prim_op_pub(op, from, [x, y]))
            }
            // The default `+` leaves overflow undefined; these are the
            // alternatives, spelled out where they are used. The bound is the
            // type's own range on every backend, so a `.Some` is always a value
            // the answer really is and `.None` always means overflow.
            "checkedAdd" | "checkedSubtract" | "checkedMultiply" | "checkedDivide" => {
                let (x, y) = two()?;
                let (lo, hi) = from.int_range()?;
                let bound = if from.is_bigint() {
                    "$checkedInBig"
                } else {
                    "$checkedIn"
                };
                let op = match name {
                    "checkedAdd" => BinOp::Add,
                    "checkedSubtract" => BinOp::Sub,
                    "checkedMultiply" => BinOp::Mul,
                    _ => BinOp::Div,
                };
                let raw = if op == BinOp::Div {
                    let zero = int_const(from, 0);
                    // A checked division by zero is `.None`, not an abort.
                    let div = if from.is_bigint() {
                        Expr::bin(BinOp::Div, x.clone(), y.clone())
                    } else {
                        Expr::call(
                            Expr::member(Expr::ident("Math"), "trunc"),
                            vec![Expr::bin(BinOp::Div, x.clone(), y.clone())],
                        )
                    };
                    return Some(Expr::cond(
                        Expr::bin(BinOp::StrictEq, y, zero),
                        // `None` is absence itself.
                        Expr::Undefined,
                        Expr::call(
                            Expr::ident(bound),
                            vec![div, int_const(from, lo), upper_const(from, hi)],
                        ),
                    ));
                } else {
                    Expr::bin(op, x, y)
                };
                Some(Expr::call(
                    Expr::ident(bound),
                    vec![raw, int_const(from, lo), upper_const(from, hi)],
                ))
            }
            // A remainder is smaller than what it came from, so the only way
            // out is a zero divisor — `checkedDivide`'s shape without the
            // `MIN / -1` case, which as a remainder is `0` and in range.
            "checkedRemainder" => {
                let (x, y) = two()?;
                let (lo, hi) = from.int_range()?;
                let bound = if from.is_bigint() {
                    "$checkedInBig"
                } else {
                    "$checkedIn"
                };
                let zero = int_const(from, 0);
                Some(Expr::cond(
                    Expr::bin(BinOp::StrictEq, y.clone(), zero),
                    Expr::Undefined,
                    Expr::call(
                        Expr::ident(bound),
                        vec![
                            Expr::bin(BinOp::Rem, x, y),
                            int_const(from, lo),
                            upper_const(from, hi),
                        ],
                    ),
                ))
            }
            // `0 - x` rather than `-x`, so negating zero is `0` and not `-0`.
            "checkedNegate" => {
                let v = a()?;
                let (lo, hi) = from.int_range()?;
                let bound = if from.is_bigint() {
                    "$checkedInBig"
                } else {
                    "$checkedIn"
                };
                Some(Expr::call(
                    Expr::ident(bound),
                    vec![
                        Expr::bin(BinOp::Sub, int_const(from, 0), v),
                        int_const(from, lo),
                        upper_const(from, hi),
                    ],
                ))
            }
            // A loop, so it is the runtime's rather than an expression: the
            // bound is tested after every multiplication, which is the same
            // promise `checkedMultiply` makes at each step.
            "checkedPower" => {
                let (x, e) = two()?;
                let (lo, hi) = from.int_range()?;
                Some(Expr::call(
                    Expr::ident("$checkedPow"),
                    vec![
                        x,
                        e,
                        int_const(from, lo),
                        upper_const(from, hi),
                        Expr::Bool(from.is_bigint()),
                    ],
                ))
            }
            // `Wrapping` is the surface a program uses when it wants the bit
            // pattern — a checksum, a hash, a wire format — so the answer has
            // to be the low bits of the *exact* result rather than the low bits
            // of a double that was rounded on the way.
            //
            // At a `BigInt` width the operation is already exact and the wrap
            // is one `asIntN`. Below it the operands and the answer are exact
            // doubles but the intermediate need not be — `U32.wrappingMultiply(
            // 0xffffffff, 0xffffffff)` is 1, its exact product rounds to an
            // even double, and the wrap of that was 0 — so a product that can
            // leave 2^53 is computed in `BigInt` and wrapped there.
            "wrappingAdd" | "wrappingSubtract" | "wrappingMultiply" => {
                let (x, y) = two()?;
                let (op, selector) = match name {
                    "wrappingAdd" => (BinOp::Add, 0.0),
                    "wrappingSubtract" => (BinOp::Sub, 1.0),
                    _ => (BinOp::Mul, 2.0),
                };
                if from.is_bigint() {
                    return Some(self.wrap_bits(Expr::bin(op, x, y), from, from));
                }
                let bits = u64::from(from.bits());
                let widest = if op == BinOp::Mul {
                    bits.saturating_mul(2)
                } else {
                    bits + 1
                };
                if widest <= 53 {
                    return Some(self.wrap_bits(Expr::bin(op, x, y), from, from));
                }
                Some(Expr::call(
                    Expr::ident("$wrapOp"),
                    vec![
                        Expr::Num(F64(selector)),
                        x,
                        y,
                        Expr::Num(F64(bits as f64)),
                        Expr::Bool(from.is_signed()),
                    ],
                ))
            }
            "saturatingAdd" | "saturatingSubtract" | "saturatingMultiply" => {
                let (x, y) = two()?;
                let op = match name {
                    "saturatingAdd" => BinOp::Add,
                    "saturatingSubtract" => BinOp::Sub,
                    _ => BinOp::Mul,
                };
                let (lo, hi) = from.int_range()?;
                Some(Expr::call(
                    Expr::ident("$sat"),
                    vec![
                        Expr::bin(op, x, y),
                        int_const(from, lo),
                        upper_const(from, hi),
                    ],
                ))
            }
            // `minValue` and `maxValue` take no receiver, so a program reaches
            // them through `number.minValue<T>()`: `numeric_free`.
            _ => None,
        }
    }

    /// `x.toT()`: exact conversions are a representation change and nothing
    /// more; the rest return `Result<T, RangeError>`.
    fn conversion(&mut self, v: Expr, from: Prim, to: Prim) -> Expr {
        if from == to {
            return v;
        }
        // A narrow integer is a `number`, so `-x` or `0 * -1` can leave `-0`,
        // which no integer is. `+ 0` drops that sign before a float shows it.
        let v = if from.is_integer() && !from.is_bigint() && to.is_float() {
            Expr::bin(BinOp::Add, v, Expr::Num(F64(0.0)))
        } else {
            v
        };
        if conversion_is_exact(from, to) {
            return represent(v, from, to);
        }
        // A float target has no integer range; `F64 -> F32` fails only when
        // the value does not survive as a finite binary32.
        let Some((lo, hi)) = to.int_range() else {
            return Expr::call(
                Expr::ident("$convF32"),
                vec![v, Expr::Str(to.name().to_string())],
            );
        };
        Expr::call(
            Expr::ident("$convChecked"),
            vec![
                v,
                int_const(to, lo),
                upper_const(to, hi),
                Expr::Str(to.name().to_string()),
                Expr::Bool(from.is_float()),
                Expr::Bool(to.is_bigint()),
            ],
        )
    }

    /// `x.wrapToT()`: modular for integers, rounding for floats.
    fn wrap_conversion(&mut self, v: Expr, from: Prim, to: Prim) -> Expr {
        if to.is_float() {
            // "wraps (integers) or rounds (floats)" — rounding to binary32 is
            // what `Math.fround` is.
            return represent(v, from, to);
        }
        let value = if from.is_float() {
            Expr::call(Expr::ident("$ftrunc"), vec![v])
        } else {
            v
        };
        self.wrap_bits(value, from, to)
    }

    /// Taking the low bits of a value. At a `BigInt` target that is the
    /// operator itself; elsewhere the runtime builds one, because a double
    /// cannot hold the intermediate.
    fn wrap_bits(&mut self, value: Expr, from: Prim, to: Prim) -> Expr {
        if to.is_bigint() {
            let wide = if from.is_bigint() {
                value
            } else {
                Expr::call(Expr::ident("BigInt"), vec![value])
            };
            return if to.is_signed() {
                as_int_n(to.bits(), wide)
            } else {
                as_uint_n(to.bits(), wide)
            };
        }
        if !from.is_bigint() {
            return match to {
                Prim::U32 => Expr::bin(BinOp::UShr, value, Expr::Num(F64(0.0))),
                Prim::I32 => Expr::bin(BinOp::BitOr, value, Expr::Num(F64(0.0))),
                Prim::U8 => Expr::bin(BinOp::BitAnd, value, Expr::Num(F64(255.0))),
                Prim::U16 => Expr::bin(BinOp::BitAnd, value, Expr::Num(F64(65535.0))),
                Prim::I8 => Expr::bin(
                    BinOp::Shr,
                    Expr::bin(BinOp::Shl, value, Expr::Num(F64(24.0))),
                    Expr::Num(F64(24.0)),
                ),
                Prim::I16 => Expr::bin(
                    BinOp::Shr,
                    Expr::bin(BinOp::Shl, value, Expr::Num(F64(16.0))),
                    Expr::Num(F64(16.0)),
                ),
                _ => Expr::call(
                    Expr::ident("$wrapTo"),
                    vec![
                        value,
                        Expr::Num(F64(f64::from(to.bits()))),
                        Expr::Bool(to.is_signed()),
                    ],
                ),
            };
        }
        Expr::call(
            Expr::ident("$wrapTo"),
            vec![
                value,
                Expr::Num(F64(f64::from(to.bits()))),
                Expr::Bool(to.is_signed()),
            ],
        )
    }
}

/// `x` for `BigInt(x)`, and anything else as it is.
fn unwiden(e: &Expr) -> Expr {
    let inner = match e {
        Expr::Call { callee, args } => match (callee.as_ref(), args.as_slice()) {
            (Expr::Ident(name), [x]) if name == "BigInt" => x,
            _ => e,
        },
        _ => e,
    };
    inner.clone()
}

/// A shift or rotate count as a `number` where it is one already or is a
/// literal small enough to be exact; anything else as it is.
fn count(e: &Expr) -> Expr {
    match unwiden(e) {
        Expr::BigInt(d) => match d.parse::<i32>() {
            Ok(v) => Expr::Num(F64(f64::from(v))),
            Err(_) => Expr::BigInt(d),
        },
        other => other,
    }
}

/// The same value, written the way the target type is written. A widening is
/// exact and changes nothing else; what changes is whether the value is a
/// `number` or a `BigInt`, and only one of the two directions of that is ever
/// lossy — `Number(bigint)` rounds, which is what `toF64` promises (SPEC
/// 6.2.1).
fn represent(v: Expr, from: Prim, to: Prim) -> Expr {
    if to == Prim::F32 {
        if from.is_bigint() {
            return Expr::call(Expr::ident("$bigToF32"), vec![v]);
        }
        let widened = represent(v, from, Prim::F64);
        return Expr::call(Expr::member(Expr::ident("Math"), "fround"), vec![widened]);
    }
    match (from.is_bigint(), to.is_bigint()) {
        (false, true) => Expr::call(Expr::ident("BigInt"), vec![v]),
        (true, false) => Expr::call(Expr::ident("Number"), vec![v]),
        (false, false) if matches!(from, Prim::I8 | Prim::I16 | Prim::I32) && to == Prim::F64 => {
            // Normalize JavaScript `-0` on narrow signed ints to IEEE-754 `+0.0`
            // so `toF64()` / `toF32()` agrees bit-for-bit with native `sitofp`.
            Expr::bin(BinOp::Add, v, Expr::Num(F64(0.0)))
        }
        _ => v,
    }
}

/// A constant in the representation its type has: a `number` at the narrow
/// widths, a `BigInt` at the wide ones. Every bound this file writes down goes
/// through here, so a comparison never mixes the two by accident.
fn int_const(p: Prim, v: i128) -> Expr {
    if p.is_bigint() {
        Expr::BigInt(v.to_string())
    } else {
        Expr::Num(F64(v as f64))
    }
}

/// The upper bound, which for `U128` does not fit in an `i128` — casting it
/// there turns `maxValue` and every `Checked`/`Saturating` bound into `-1`.
fn upper_const(p: Prim, v: u128) -> Expr {
    if p.is_bigint() {
        Expr::BigInt(v.to_string())
    } else {
        Expr::Num(F64(v as f64))
    }
}

/// `compare` at a primitive: three comparisons instead of a call into a walker
/// that begins by asking whether either side is `None` and whether either is
/// an array — neither of which a primitive ever is.
///
/// `Order`'s variants carry nothing, so it is a bare number: 0 Less, 1 Equal,
/// 2 Greater, which is what `$cmp` answers too. The comparisons agree with it
/// at the awkward values by construction: `NaN` is unordered, so both tests
/// fail and the answer is Equal, and `-0.0 < 0.0` is false both ways.
///
/// The ternary reads each operand twice, which is free only because both are
/// a name or a literal: this is the body of the wrapper, over its parameters,
/// and the expansion is too large for `inline_intrinsic` to paste anywhere.
fn compare_inline(a: &Expr, b: &Expr) -> Option<Expr> {
    // Never for text. A `Str` and a `Char` are both JavaScript strings, and `<`
    // on one is UTF-16 code-unit order rather than the scalar order the
    // language specifies — so `'\u{1F600}'.compare('\u{E000}')` folded here
    // would answer `Less` where `$str_compare` answers `Greater`. `$cmp` routes
    // text through `$str_compare`; this shortcut is for the numbers and the
    // booleans, where `<` is already the answer.
    if matches!(a, Expr::Str(_)) || matches!(b, Expr::Str(_)) {
        return None;
    }
    Some(Expr::cond(
        Expr::bin(BinOp::Lt, a.clone(), b.clone()),
        Expr::Num(F64(0.0)),
        Expr::cond(
            Expr::bin(BinOp::Gt, a.clone(), b.clone()),
            Expr::Num(F64(2.0)),
            Expr::Num(F64(1.0)),
        ),
    ))
}
