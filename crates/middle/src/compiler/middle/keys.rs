//! Each function instance's **key**: a hash of everything the native passes
//! after [`derive`](super::derive), `rc` and `lower` read to make its code,
//! taken before any of them runs.
//!
//! Two programs over the same `Tables` that give a function the same key make
//! the same code of it, and give it the same `rc` answers. So a build that
//! has already made a codegen unit, in another program, skips the rest of the
//! native middle end for its members as well as lowering them
//! ([`super::native_except`]). `build::actions` keeps what it made, by key,
//! with the program's `Tables`.
//!
//! A function's code and answers are a function of:
//!
//! - the function itself: every field of its `monomorphize::Func` as
//!   [`derive`](super::derive) leaves it, its body to the last literal, type
//!   and span. No pass after that reads another function's body, and what one
//!   mints goes in the unit of the function it ran on.
//! - the key of every function it names, because `rc`'s answers are fixpoints
//!   over the call graph, and lowering a call reads the callee's signature.
//!   A `Continue` into another function counts both ways, because the jump
//!   moves the target's answers too. Functions that name each other share one
//!   hash of the whole cycle.
//! - whether its aborts name their places, file by file, and whether the
//!   program's values cross tasks
//! - whether anything in the program uses it as a value, because then it
//!   doesn't lend its answer (`rc::infer_lent`)
//! - `Tables`, which the memo is scoped to
//!
//! A type is hashed by its interned identity ([`Ty::identity`]), a name by
//! the address of its interned text, and an id into `Tables` by its index,
//! which is why a key means nothing against other tables, or in another
//! process.

use crate::compiler::middle::ir;
use crate::compiler::middle::monomorphize::{Func, FuncKind, Program};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    ArrayRest, Expr, ExprKind, Local, NumberLit, PatKind, Pattern, Stmt, TemplatePart,
};
use crate::compiler::semantics::types::{FuncIdx, Ty};
use crate::diagnostics::Span;
use std::hash::Hash as _;

/// A streaming 128-bit hash: two 64-bit lanes, each a folded multiply.
///
/// Not cryptographic, and it needn't be: nobody chooses the inputs to collide,
/// and a chance collision is about 2^-64 per pair of units.
struct Hasher {
    a: u64,
    b: u64,
    /// A span of each file the hashed spans are in, a file at a time.
    files: Vec<Span>,
    /// Every function the hashed nodes name, and every one they jump into.
    named: Vec<FuncIdx>,
    jumps: Vec<FuncIdx>,
    /// Every function the hashed nodes use as a value.
    valued: Vec<FuncIdx>,
}

const K0: u64 = 0x9e37_79b9_7f4a_7c15;
const K1: u64 = 0xbf58_476d_1ce4_e5b9;
const K2: u64 = 0x94d0_49bb_1331_11eb;
const K3: u64 = 0x2545_f491_4f6c_dd1d;

/// The high and low halves of `x * y`, folded together.
fn fold(x: u64, y: u64) -> u64 {
    let p = u128::from(x).wrapping_mul(u128::from(y));
    (p as u64) ^ ((p >> 64) as u64)
}

impl Hasher {
    fn new() -> Hasher {
        Hasher {
            a: K0,
            b: K1,
            files: Vec::new(),
            named: Vec::new(),
            jumps: Vec::new(),
            valued: Vec::new(),
        }
    }

    fn word(&mut self, w: u64) {
        self.a = fold(self.a ^ w, K2);
        self.b = fold(self.b ^ w.rotate_left(32), K3);
    }

    /// Two words at the cost of one: each lane takes one word and multiplies
    /// by the other.
    ///
    /// Only for words that are never the constant they are xored with: a
    /// multiplier of zero would forget the lane. `x` is a small tag or a file
    /// number and `y` a type's identity or a span's offsets, all far below
    /// `K2` and `K3`.
    fn pair(&mut self, x: u64, y: u64) {
        self.a = fold(self.a ^ x, K2 ^ y);
        self.b = fold(self.b ^ y, K3 ^ x);
    }

    /// What every node starts with: which kind it is, its type and its span.
    fn head(&mut self, tag: u64, t: Ty, s: Span) {
        self.file(s);
        self.pair(tag, t.identity() as u64);
        self.pair(
            u64::from(s.file.0),
            u64::from(s.start) | (u64::from(s.end) << 32),
        );
    }

    fn ty(&mut self, t: Ty) {
        self.word(t.identity() as u64);
    }

    fn tys(&mut self, ts: &[Ty]) {
        self.word(ts.len() as u64);
        ts.iter().for_each(|t| self.ty(*t));
    }

    /// A span in two words rather than the derived three.
    fn span(&mut self, s: Span) {
        self.file(s);
        self.word(u64::from(s.file.0));
        self.word(u64::from(s.start) | (u64::from(s.end) << 32));
    }

    /// Notes the file `s` is in.
    fn file(&mut self, s: Span) {
        if self.files.last().is_none_or(|last| last.file != s.file) {
            self.files.push(s);
        }
    }

    fn str(&mut self, s: &str) {
        std::hash::Hasher::write(self, s.as_bytes());
    }

    fn u128(&mut self, k: u128) {
        self.word(k as u64);
        self.word((k >> 64) as u64);
    }

    fn finish128(&self) -> u128 {
        let a = fold(self.a ^ self.b, K1);
        let b = fold(self.b ^ a, K0);
        (u128::from(a) << 64) | u128::from(b)
    }
}

/// The number `std::mem::discriminant` hashes for `v`'s variant.
fn tag<T>(v: &T) -> u64 {
    let mut t = Tag(0);
    std::mem::discriminant(v).hash(&mut t);
    t.0
}

/// Catches the one integer a discriminant hashes as.
struct Tag(u64);

impl std::hash::Hasher for Tag {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 << 8) | u64::from(*b);
        }
    }

    fn write_isize(&mut self, n: isize) {
        self.0 = n as u64;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// For the leaves that already say how they hash: a span, a primitive, a name.
impl std::hash::Hasher for Hasher {
    fn write(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u64);
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.word(u64::from_le_bytes(*w));
        }
        let mut w = [0; 8];
        for (to, from) in w.iter_mut().zip(rest) {
            *to = *from;
        }
        self.word(u64::from_le_bytes(w));
    }

    fn write_u8(&mut self, n: u8) {
        self.word(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.word(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.word(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.word(n as u64);
    }

    fn finish(&self) -> u64 {
        self.a
    }
}

/// Each function's key, and every function the program uses as a value.
///
/// Each body is hashed once, naming the functions it names by their symbols,
/// and then each key is that hash with the keys of the functions it depends
/// on, callees first.
pub fn functions(program: &Program) -> (Dense<FuncIdx, u128>, Vec<FuncIdx>) {
    let seed = seed(program);
    // How a body names a function: by its symbol, which is the function's in
    // every program that has it.
    let names: Dense<FuncIdx, u64> = program.funcs.map(|f| {
        let mut h = Hasher::new();
        h.str(&f.symbol);
        h.finish128() as u64
    });
    let entries: Vec<(FuncIdx, &Func)> = program.funcs.entries().collect();
    let own: Dense<FuncIdx, Own> =
        crate::parallel::map_items(&entries, |_, &(i, f)| func(&names, seed, program, i, f))
            .into_iter()
            .collect();
    let mut deps: Dense<FuncIdx, Vec<FuncIdx>> = program.funcs.map(|_| Vec::new());
    // Whether anything in the program uses a function as a value, which its
    // callers' code reads rather than its own: `rc::infer_lent` lets no such
    // function lend.
    let mut valued: Dense<FuncIdx, bool> = program.funcs.map(|_| false);
    for (i, own) in own.entries() {
        own.valued.iter().for_each(|&g| *valued.get_mut(g) = true);
        deps.get_mut(i).extend(&own.named);
        for &target in &own.jumps {
            deps.get_mut(target).push(i);
        }
    }
    // In an order every program that has these functions agrees on.
    for row in deps.iter_mut() {
        row.sort_unstable_by_key(|g| (*names.get(*g), g.index()));
        row.dedup();
    }
    let order = super::strongly_connected(&deps);
    let mut keys: Dense<FuncIdx, u128> = program.funcs.map(|_| 0);
    let mut cycle: Dense<FuncIdx, bool> = program.funcs.map(|_| false);
    let mut partial: Vec<u128> = Vec::new();
    for scc in order.iter() {
        if let &[only] = scc {
            if !deps.get(only).contains(&only) {
                let mut h = Hasher::new();
                h.u128(own.get(only).hash);
                h.word(u64::from(*valued.get(only)));
                for &g in deps.get(only) {
                    h.u128(*keys.get(g));
                }
                *keys.get_mut(only) = h.finish128();
                continue;
            }
        }
        // A member names the others by symbol, which the cycle's own hash
        // covers, so the cycle is hashed whole, against the keys of what it
        // reaches outside itself, and each member keyed by the cycle and its
        // own symbol.
        scc.iter().for_each(|&i| *cycle.get_mut(i) = true);
        partial.clear();
        for &i in scc {
            let mut h = Hasher::new();
            h.u128(own.get(i).hash);
            h.word(u64::from(*valued.get(i)));
            for &g in deps.get(i).iter().filter(|g| !*cycle.get(**g)) {
                h.word(*names.get(g));
                h.u128(*keys.get(g));
            }
            partial.push(h.finish128());
        }
        partial.sort_unstable();
        let mut h = Hasher::new();
        h.word(partial.len() as u64);
        partial.iter().for_each(|&k| h.u128(k));
        let whole = h.finish128();
        for &i in scc {
            let mut h = Hasher::new();
            h.u128(whole);
            h.word(*names.get(i));
            *keys.get_mut(i) = h.finish128();
            *cycle.get_mut(i) = false;
        }
    }
    let valued = valued
        .entries()
        .filter(|(_, v)| **v)
        .map(|(i, _)| i)
        .collect();
    (keys, valued)
}

/// Each unit's key, in the order of `units`, from its members' [`functions`]
/// keys: its name and each member's key, in order.
pub fn units(program: &Program, keys: &Dense<FuncIdx, u128>, units: &[ir::Unit]) -> Vec<u128> {
    let seed = seed(program);
    units
        .iter()
        .map(|unit| {
            let mut h = Hasher::new();
            h.word(seed);
            h.str(&unit.name);
            h.word(unit.funcs.len() as u64);
            unit.funcs.iter().for_each(|&i| h.u128(*keys.get(i)));
            h.finish128()
        })
        .collect()
}

/// What every key in a program starts from: whether its aborts name their
/// places at all — a test's program and a binary's can share tables, and only
/// a binary's names them — and whether its values cross tasks, which every
/// unit's code reads.
fn seed(program: &Program) -> u64 {
    let crosses = program
        .funcs
        .iter()
        .any(|f| matches!(&f.kind, FuncKind::Intrinsic(key) if super::rc::crosses_tasks(key)));
    let mut base = u64::from(program.sites.is_empty())
        | (u64::from(crosses) << 1)
        | (u64::from(program.verified.active) << 2);
    if program.verified.active {
        // Mix the verified span counts so changes in verified elisions
        // invalidate codegen keys cleanly.
        base ^= (program.verified.unchecked_at.len() as u64).wrapping_mul(K0);
        base ^= (program.verified.safe_divs.len() as u64).wrapping_mul(K1);
        base ^= (program.verified.no_overflow.len() as u64).wrapping_mul(K2);
        base ^= (program.verified.dead_arms.len() as u64).wrapping_mul(K3);
    }
    base
}

/// One function's own hash, and the functions its key depends on.
struct Own {
    hash: u128,
    /// Every function it names.
    named: Vec<FuncIdx>,
    /// Every other function it jumps into, which its jump changes too.
    jumps: Vec<FuncIdx>,
    /// Every function it uses as a value.
    valued: Vec<FuncIdx>,
}

/// One function, all of it, naming others by symbol.
fn func(s: &Names, seed: u64, program: &Program, i: FuncIdx, f: &Func) -> Own {
    let Func {
        symbol,
        debug_name,
        params,
        locals,
        kind,
        ret,
        desc,
        env,
        span,
    } = f;
    let _ = symbol;
    let mut h = Hasher::new();
    h.word(seed);
    h.word(*s.get(i));
    h.str(debug_name);
    h.word(params.len() as u64);
    params.iter().for_each(|p| h.word(p.index() as u64));
    h.ty(*ret);
    h.word(u64::from(*env));
    // `lower` drops the descriptor (its module docs say why), and its index
    // is the program's, so only whether there is one is hashed.
    h.word(u64::from(desc.is_some()));
    h.span(*span);
    match kind {
        FuncKind::Body(body) => {
            h.word(1);
            h.word(locals.len() as u64);
            locals.iter().for_each(|l| local(&mut h, l));
            expr(&mut h, s, body);
        }
        // Lowered from its parameters alone. Two programs can leave a
        // function they don't build with different locals.
        FuncKind::Unbuilt | FuncKind::Dropped | FuncKind::Intrinsic(_) => {
            h.word(match kind {
                FuncKind::Unbuilt => 0,
                FuncKind::Dropped => 3,
                _ => 2,
            });
            if let FuncKind::Intrinsic(key) = kind {
                h.str(key);
            }
            params.iter().for_each(|p| local(&mut h, locals.get(*p)));
        }
    }
    // Which of the files it reads from name their places.
    let mut files = std::mem::take(&mut h.files);
    files.sort_unstable_by_key(|s| s.file.0);
    files.dedup_by_key(|s| s.file.0);
    for f in files {
        h.pair(u64::from(f.file.0), u64::from(program.sites.holds(f)));
    }
    Own {
        hash: h.finish128(),
        named: std::mem::take(&mut h.named),
        jumps: std::mem::take(&mut h.jumps),
        valued: std::mem::take(&mut h.valued),
    }
}

/// Each function's symbol, hashed.
type Names = Dense<FuncIdx, u64>;

fn local(h: &mut Hasher, l: &Local) {
    h.file(l.span);
    h.pair(name(l.name), l.ty.identity() as u64);
    h.pair(
        u64::from(l.span.file.0),
        u64::from(l.span.start) | (u64::from(l.span.end) << 32),
    );
}

/// A name by its interned text's address, which is the name's identity in
/// this process, and the memo lasts no longer.
fn name(n: Name) -> u64 {
    n.as_str().as_ptr() as u64
}

fn callee(h: &mut Hasher, s: &Names, f: FuncIdx) {
    h.word(*s.get(f));
    h.named.push(f);
}

fn exprs(h: &mut Hasher, s: &Names, es: &[Expr]) {
    h.word(es.len() as u64);
    es.iter().for_each(|e| expr(h, s, e));
}

fn expr(h: &mut Hasher, s: &Names, e: &Expr) {
    h.head(tag(&e.kind), e.ty, e.span);
    match &e.kind {
        ExprKind::Int(m, negative) => {
            m.hash(h);
            h.word(u64::from(*negative));
        }
        ExprKind::Float(x) => h.word(x.to_bits()),
        ExprKind::Str(text) => h.word(name(*text)),
        ExprKind::Char(c) => h.word(u64::from(*c)),
        ExprKind::Bool(b) => h.word(u64::from(*b)),
        ExprKind::Unit | ExprKind::Error => {}
        ExprKind::Local(l) => h.word(l.index() as u64),
        ExprKind::Const(c) => h.word(c.index() as u64),
        ExprKind::FnRef(c) => {
            h.word(c.id.index() as u64);
            h.tys(&c.targs);
        }
        ExprKind::FuncRef(f) => {
            callee(h, s, *f);
            h.valued.push(*f);
        }
        ExprKind::CallValue { callee: c, args } => {
            expr(h, s, c);
            exprs(h, s, args);
        }
        ExprKind::CallFn { func, args } => {
            h.word(func.id.index() as u64);
            h.tys(&func.targs);
            exprs(h, s, args);
        }
        ExprKind::CallFunc { func, args } => {
            callee(h, s, *func);
            exprs(h, s, args);
        }
        ExprKind::CallTrait {
            trait_id,
            method,
            recv,
            targs,
            args,
        } => {
            h.word(trait_id.index() as u64);
            h.word(method.index() as u64);
            h.ty(*recv);
            h.tys(targs);
            exprs(h, s, args);
        }
        ExprKind::StructLit { con, targs, fields } => {
            h.word(con.index() as u64);
            h.tys(targs);
            exprs(h, s, fields);
        }
        ExprKind::StructUpdate { con, base, updates } => {
            h.word(con.index() as u64);
            expr(h, s, base);
            h.word(updates.len() as u64);
            for (field, value) in updates {
                h.word(field.index() as u64);
                expr(h, s, value);
            }
        }
        ExprKind::EnumLit {
            con,
            targs,
            variant,
            args,
        } => {
            h.word(con.index() as u64);
            h.tys(targs);
            h.word(variant.index() as u64);
            exprs(h, s, args);
        }
        ExprKind::Tuple(es) | ExprKind::Loop { entries: es } => exprs(h, s, es),
        ExprKind::Array { elem, elems } => {
            h.ty(*elem);
            exprs(h, s, elems);
        }
        ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } => {
            expr(h, s, base);
            h.word(index.index() as u64);
        }
        ExprKind::Index { base, index, elem } => {
            expr(h, s, base);
            expr(h, s, index);
            h.ty(*elem);
        }
        ExprKind::Block { stmts, tail } => {
            h.word(stmts.len() as u64);
            for stmt in stmts {
                match stmt {
                    Stmt::Let {
                        pattern,
                        value,
                        span,
                    } => {
                        h.word(0);
                        pat(h, pattern);
                        expr(h, s, value);
                        h.span(*span);
                    }
                    Stmt::Expr(e) => {
                        h.word(1);
                        expr(h, s, e);
                    }
                }
            }
            optional(h, s, tail.as_deref());
        }
        ExprKind::If { cond, then, else_ } => {
            expr(h, s, cond);
            expr(h, s, then);
            expr(h, s, else_);
        }
        ExprKind::Match { scrutinee, arms } => {
            expr(h, s, scrutinee);
            h.word(arms.len() as u64);
            for arm in arms {
                pat(h, &arm.pattern);
                optional(h, s, arm.guard.as_ref());
                expr(h, s, &arm.body);
                h.span(arm.span);
            }
        }
        ExprKind::Lambda {
            params,
            body,
            captures,
        } => {
            h.word(params.len() as u64);
            params.iter().for_each(|p| h.word(p.index() as u64));
            expr(h, s, body);
            h.word(captures.len() as u64);
            captures.iter().for_each(|c| h.word(c.index() as u64));
        }
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            expr(h, s, lhs);
            expr(h, s, rhs);
        }
        ExprKind::Try { base, kind } => {
            expr(h, s, base);
            h.word(*kind as u64);
        }
        ExprKind::Forall(q) => {
            h.word(q.var.index() as u64);
            if let Some(c) = &q.cond {
                h.word(1);
                expr(h, s, c);
            } else {
                h.word(0);
            }
            expr(h, s, &q.body);
        }
        ExprKind::Continue { func, entry, args } => {
            match func {
                Some(f) => {
                    h.word(1);
                    callee(h, s, *f);
                    h.jumps.push(*f);
                }
                None => h.word(0),
            }
            h.word(*entry as u64);
            exprs(h, s, args);
        }
        ExprKind::Closure { func, env } => {
            callee(h, s, *func);
            h.valued.push(*func);
            exprs(h, s, env);
        }
        ExprKind::Prim { op, prim, args } => {
            h.word(*op as u64);
            prim.hash(h);
            exprs(h, s, args.as_slice());
        }
        ExprKind::Unary { op, prim, arg } => {
            h.word(*op as u64);
            prim.hash(h);
            expr(h, s, arg);
        }
        ExprKind::Template { parts } => {
            h.word(parts.len() as u64);
            for part in parts {
                match part {
                    TemplatePart::Text(text) => {
                        h.word(0);
                        h.word(name(*text));
                    }
                    TemplatePart::Hole(value) => {
                        h.word(1);
                        expr(h, s, value);
                    }
                    TemplatePart::Shown { prim, value } => {
                        h.word(2);
                        prim.hash(h);
                        expr(h, s, value);
                    }
                }
            }
        }
        ExprKind::CtxLit { bindings, ctx } => {
            h.word(bindings.len() as u64);
            for (t, value) in bindings {
                h.word(t.index() as u64);
                expr(h, s, value);
            }
            h.word(ctx.index() as u64);
        }
        ExprKind::CtxGet {
            base,
            trait_id,
            field,
        } => {
            expr(h, s, base);
            h.word(trait_id.index() as u64);
            h.word(field.index() as u64);
        }
        ExprKind::CtxCall { decl, ctor } => {
            h.word(decl.index() as u64);
            h.word(ctor.index() as u64);
        }
        ExprKind::Intrinsic {
            name: key,
            targs,
            args,
        } => {
            h.word(name(*key));
            h.tys(targs);
            exprs(h, s, args);
        }
    }
}

fn optional(h: &mut Hasher, s: &Names, e: Option<&Expr>) {
    match e {
        Some(e) => {
            h.word(1);
            expr(h, s, e);
        }
        None => h.word(0),
    }
}

fn pats(h: &mut Hasher, ps: &[Pattern]) {
    h.word(ps.len() as u64);
    ps.iter().for_each(|p| pat(h, p));
}

fn pat(h: &mut Hasher, p: &Pattern) {
    h.head(tag(&p.kind), p.ty, p.span);
    match &p.kind {
        PatKind::Wild | PatKind::Unit | PatKind::Error => {}
        PatKind::Bind { local, sub } => {
            h.word(local.index() as u64);
            match sub {
                Some(sub) => {
                    h.word(1);
                    pat(h, sub);
                }
                None => h.word(0),
            }
        }
        PatKind::Int(m, negative) => {
            m.hash(h);
            h.word(u64::from(*negative));
        }
        PatKind::Float(x) => h.word(x.to_bits()),
        PatKind::Number { prim, value } => {
            prim.hash(h);
            match value {
                NumberLit::Int(m, negative) => {
                    h.word(0);
                    m.hash(h);
                    h.word(u64::from(*negative));
                }
                NumberLit::Float(x) => {
                    h.word(1);
                    h.word(x.to_bits());
                }
            }
        }
        PatKind::Str(text) => h.word(name(*text)),
        PatKind::Char(c) => h.word(u64::from(*c)),
        PatKind::Bool(b) => h.word(u64::from(*b)),
        PatKind::Tuple(ps) | PatKind::Or(ps) => pats(h, ps),
        PatKind::Struct { con, fields } => {
            h.word(con.index() as u64);
            h.word(fields.len() as u64);
            for f in fields {
                h.word(f.index.index() as u64);
                pat(h, &f.pattern);
            }
        }
        PatKind::Variant {
            con,
            variant,
            fields,
        } => {
            h.word(con.index() as u64);
            h.word(variant.index() as u64);
            h.word(fields.len() as u64);
            for f in fields {
                h.word(f.index.index() as u64);
                pat(h, &f.pattern);
            }
        }
        PatKind::Array { elem, elems, rest } => {
            h.ty(*elem);
            pats(h, elems);
            match rest {
                ArrayRest::None => h.word(0),
                ArrayRest::Ignored => h.word(1),
                ArrayRest::Bound(l) => {
                    h.word(2);
                    h.word(l.index() as u64);
                }
            }
        }
    }
}
