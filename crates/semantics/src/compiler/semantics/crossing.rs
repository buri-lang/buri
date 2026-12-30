//! The JavaScript backend's crossing table: what a Buri value is on the other
//! side of a repository platform's `js` file.
//!
//! Two places cross. An entry with a `js` file is handed to that file as a
//! JavaScript function, so its parameters arrive from JavaScript and its answer
//! leaves for it. A method a platform's `platform.buri` declares without a body
//! is the file's to implement, so the other way round.
//!
//! | Buri                    | JavaScript                     |
//! | ----------------------- | ------------------------------ |
//! | `Str`, `Bool`, `F64`    | `string`, `boolean`, `number`  |
//! | `Int`, other integers   | `bigint`                       |
//! | `[U8]`                  | `Uint8Array`                   |
//! | `[T]`, a tuple          | `Array`                        |
//! | `Option<T>`, `()`       | the value, or `undefined`      |
//! | `Result<T, Str>`        | the value, or a thrown `Error` |
//! | a struct                | a plain object of its fields   |
//! | `Request`, `Response`   | the Fetch standard's           |
//!
//! `Option<Option<T>>` and `Option<()>` don't cross: `None` and `Some` would
//! both be `undefined`.
//!
//! The checker refuses anything else as `type-not-crossable`, and the backend
//! reads the same answer to write the conversion, so the two cannot disagree
//! about what crosses.

use crate::compiler::semantics::types::{substitute, Prim, Tables, Ty, TyConId, TyDef, TyKind};

/// Primitive types whose JavaScript representation matches Buri's (`boolean`,
/// `string`, `number`) so `to_js` needs no conversion, while `from_js` still
/// validates type (and precision for `F32`) at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameKind {
    Bool,
    Str,
    F32,
    F64,
}

/// How one value crosses.
#[derive(Clone, Debug, PartialEq)]
pub enum Crossing {
    /// The same representation on both sides (`Bool`, `Str`, `F32`, `F64`):
    /// passes out unchanged and validates type/precision on entry from
    /// JavaScript.
    Same(SameKind),
    /// An integer already held as a `bigint` on both sides (`I64`, `U64`,
    /// `I128`, `U128`): passes out unchanged and validates type + width on
    /// entry from JavaScript.
    BigInt(buri_kernel::cert::IntKind),
    /// An integer held as a `number` in Buri and a `bigint` on the other side
    /// (`I8`, `I16`, `I32`, `U8`, `U16`, `U32`).
    Widened(buri_kernel::cert::IntKind),
    /// `[U8]`, an array of numbers here and a `Uint8Array` there.
    Bytes,
    List(Box<Crossing>),
    Tuple(Vec<Crossing>),
    /// `Option<T>`: the value, or `undefined`.
    Optional(Box<Crossing>),
    /// `()`, which is `undefined` on the other side.
    Unit,
    /// `Result<T, Str>`, only as a whole answer: the value, or a thrown
    /// `Error` whose message is the `Str`.
    Result(Box<Crossing>),
    /// A struct: a plain object with one property per field, in order.
    Record(Vec<(String, Crossing)>),
    /// `platform/effect`'s `Request`, the Fetch standard's on the other side.
    Request,
    /// `platform/effect`'s `Response`, the same.
    Response,
}

impl Crossing {
    /// Whether the value is an immutable JavaScript primitive (`Bool`, `Str`,
    /// `F32`, `F64`) with the same representation on both sides, so no
    /// conversion or copy is needed when leaving Buri for JavaScript.
    pub fn is_same(&self) -> bool {
        matches!(self, Crossing::Same(_))
    }

    /// Whether converting a value from JavaScript waits: a `Request` or a
    /// `Response` is read as a stream.
    pub fn waits(&self) -> bool {
        match self {
            Crossing::Request | Crossing::Response => true,
            Crossing::List(e) | Crossing::Optional(e) | Crossing::Result(e) => e.waits(),
            Crossing::Tuple(items) => items.iter().any(Crossing::waits),
            Crossing::Record(fields) => fields.iter().any(|(_, c)| c.waits()),
            _ => false,
        }
    }
}

/// The two nominal types the table names by identity.
#[derive(Clone, Copy, Debug, Default)]
pub struct Known {
    pub request: Option<TyConId>,
    pub response: Option<TyConId>,
}

/// How `ty` crosses, or the part of it that cannot.
///
/// `answer` is whether `ty` is a whole answer — an entry's or a method's
/// result — which is the one place `Result<T, Str>` crosses.
pub fn classify(tables: &Tables, known: Known, ty: &Ty, answer: bool) -> Result<Crossing, Ty> {
    classify_in(tables, known, ty, answer, &mut Vec::new())
}

fn classify_in(
    tables: &Tables,
    known: Known,
    ty: &Ty,
    answer: bool,
    open: &mut Vec<TyConId>,
) -> Result<Crossing, Ty> {
    match ty.kind() {
        TyKind::Unit => Ok(Crossing::Unit),
        // Already reported where it was written.
        TyKind::Error => Ok(Crossing::Unit),
        TyKind::Tuple(items) => items
            .iter()
            .map(|t| classify_in(tables, known, t, false, open))
            .collect::<Result<Vec<_>, _>>()
            .map(Crossing::Tuple),
        TyKind::Array(elem) => {
            if tables.as_prim(elem) == Some(Prim::U8) {
                return Ok(Crossing::Bytes);
            }
            Ok(Crossing::List(Box::new(classify_in(
                tables, known, elem, false, open,
            )?)))
        }
        TyKind::Con(id, args) => {
            let con = *id;
            if Some(con) == known.request {
                return Ok(Crossing::Request);
            }
            if Some(con) == known.response {
                return Ok(Crossing::Response);
            }
            if let Some(p) = tables.as_prim(ty) {
                let kernel_prim = match p {
                    Prim::Bool => buri_kernel::cert::PrimType::Boolean,
                    Prim::I8 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::I8),
                    Prim::I16 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::I16),
                    Prim::I32 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::I32),
                    Prim::I64 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::I64),
                    Prim::I128 => {
                        buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::I128)
                    }
                    Prim::U8 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::U8),
                    Prim::U16 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::U16),
                    Prim::U32 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::U32),
                    Prim::U64 => buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::U64),
                    Prim::U128 => {
                        buri_kernel::cert::PrimType::Int(buri_kernel::cert::IntKind::U128)
                    }
                    Prim::F32 => buri_kernel::cert::PrimType::F32,
                    Prim::F64 => buri_kernel::cert::PrimType::F64,
                    Prim::Char => buri_kernel::cert::PrimType::Char,
                    Prim::Str => buri_kernel::cert::PrimType::Str,
                    Prim::Template => buri_kernel::cert::PrimType::Template,
                };
                return match (
                    buri_kernel::crossing::classify_prim(kernel_prim),
                    kernel_prim,
                ) {
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Same),
                        buri_kernel::cert::PrimType::Int(k),
                    ) => Ok(Crossing::BigInt(k)),
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Same),
                        buri_kernel::cert::PrimType::Boolean,
                    ) => Ok(Crossing::Same(SameKind::Bool)),
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Same),
                        buri_kernel::cert::PrimType::Str,
                    ) => Ok(Crossing::Same(SameKind::Str)),
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Same),
                        buri_kernel::cert::PrimType::F32,
                    ) => Ok(Crossing::Same(SameKind::F32)),
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Same),
                        buri_kernel::cert::PrimType::F64,
                    ) => Ok(Crossing::Same(SameKind::F64)),
                    (
                        Some(buri_kernel::crossing::PrimCrossing::Widened),
                        buri_kernel::cert::PrimType::Int(k),
                    ) => Ok(Crossing::Widened(k)),
                    _ => Err(*ty),
                };
            }
            if let Some(payload) = tables.option_payload(ty) {
                // `Some(None)` would be `undefined` too, and so would `Some(())`.
                if !buri_kernel::crossing::option_payload_allowed(
                    tables.is_option_ty(payload),
                    *payload == Ty::UNIT,
                ) {
                    return Err(*ty);
                }
                let inner = classify_in(tables, known, payload, false, open)?;
                return Ok(Crossing::Optional(Box::new(inner)));
            }
            if is_result(tables, con) {
                let str_ty = tables.prim(Prim::Str);
                return match args {
                    [ok, err]
                        if buri_kernel::crossing::result_crossing_allowed(
                            answer,
                            *err == str_ty,
                        ) =>
                    {
                        Ok(Crossing::Result(Box::new(classify_in(
                            tables, known, ok, false, open,
                        )?)))
                    }
                    _ => Err(*ty),
                };
            }
            let tycon = tables.tycon(con);
            match &tycon.def {
                TyDef::Struct { fields, .. } => {
                    // A type that holds itself would cross for ever.
                    if open.contains(&con) {
                        return Err(*ty);
                    }
                    // `derive Flags` structs lower to packed bitmasks rather
                    // than field arrays; structs with `ghost` or private
                    // fields cannot be safely forged/validated across JS; and
                    // phantom type parameters could carry unchecked invariants
                    // or uninhabited witnesses.
                    if tables.flags_word(con).is_some()
                        || fields.iter().any(|f| f.ghost || !f.exported)
                        || has_phantom_ty_param(tycon.generics.len(), fields)
                    {
                        return Err(*ty);
                    }
                    open.push(con);
                    let mut out = Vec::new();
                    for f in fields {
                        let field_ty = substitute(&f.ty, args, None);
                        match classify_in(tables, known, &field_ty, false, open) {
                            Ok(c) => out.push((f.name.clone(), c)),
                            Err(bad) => {
                                open.pop();
                                return Err(bad);
                            }
                        }
                    }
                    open.pop();
                    Ok(Crossing::Record(out))
                }
                _ => Err(*ty),
            }
        }
        TyKind::Var(_) | TyKind::Param(_) | TyKind::Fn(..) | TyKind::Ctx(..) | TyKind::SelfTy => {
            Err(*ty)
        }
    }
}

/// Whether a struct declares any generic type parameter that never appears in
/// its field types (a phantom type parameter).
fn has_phantom_ty_param(
    arity: usize,
    fields: &crate::compiler::semantics::types::FieldList,
) -> bool {
    if arity == 0 {
        return false;
    }
    let mut used = std::collections::HashSet::new();
    for f in fields {
        mark_used_ty_params(&f.ty, &mut used);
    }
    (0..arity as u32).any(|i| !used.contains(&i))
}

fn mark_used_ty_params(ty: &Ty, used: &mut std::collections::HashSet<u32>) {
    match ty.kind() {
        TyKind::Param(idx) => {
            used.insert(*idx);
        }
        TyKind::Con(_, args) | TyKind::Ctx(_, args) => {
            for a in *args {
                mark_used_ty_params(a, used);
            }
        }
        TyKind::Array(elem) => mark_used_ty_params(elem, used),
        TyKind::Tuple(items) => {
            for t in *items {
                mark_used_ty_params(t, used);
            }
        }
        TyKind::Fn(params, ret) => {
            for p in *params {
                mark_used_ty_params(p, used);
            }
            mark_used_ty_params(ret, used);
        }
        TyKind::Unit | TyKind::Var(_) | TyKind::SelfTy | TyKind::Error => {}
    }
}

/// Whether a type constructor is the prelude's `Result`, by shape as well as
/// by name, as [`Tables::is_option`] tells `Option`.
pub fn is_result(tables: &Tables, con: TyConId) -> bool {
    let t = tables.tycon(con);
    t.name == "Result"
        && t.generics.len() == 2
        && matches!(&t.def, TyDef::Enum { variants }
            if matches!(variants.as_slice(), [ok, err]
                if ok.name == "Ok" && ok.fields.len() == 1 && err.name == "Err" && err.fields.len() == 1))
}
