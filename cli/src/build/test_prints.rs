//! Each test's **print**: a hash of the code its test block runs.
//!
//! Two test binaries that give a test the same print run the same code for
//! it, so a verdict the test earned in one is its verdict in the other
//! (`commands/test.rs`'s cases). An edit runs again only the tests whose
//! print it moves.
//!
//! # What a print covers
//!
//! Every function the test's root reaches, and every comparison the runtime
//! calls (`ir::Program::cell_equal`). Buri has no dynamic dispatch, so after
//! monomorphization every call is direct, and a function names another only
//! through `ir::Inst::Call` and `ir::Inst::MakeClosure`: walking those from
//! the root reaches every body the test can run. Each function counts by its
//! [`FuncPrint`]: the bytes its unit's `codegen` key hashes for it, which hold
//! every field of the function but its span, with each function and type it
//! names spelled out, and the layout of each type it names, closed over the
//! types those reach, so a changed field or variant moves it. On top of
//! those, a print holds what the program decides as a whole: whether its
//! values cross tasks, whether it fans out, and which comparisons the runtime
//! calls.
//!
//! The output, the mode, the backend, the toolchain and the linker are in
//! the print too.
//!
//! # When there is none
//!
//! A unit lowered by another program comes with the prints that program
//! took. A function whose print is missing, or a callee no unit holds, leaves
//! the test without a print, and a test without one always runs.

use crate::compiler::middle::ir;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::FuncIdx;

/// Each function's symbol, hashed: how a print names a function. Taken once
/// per program, as a function is named many times.
pub(super) type Symbols = Dense<FuncIdx, u128>;

/// `program`'s [`Symbols`].
pub(super) fn symbols(program: &ir::Program) -> Symbols {
    (program.funcs.iter())
        .map(|f| wide(f.symbol.as_bytes()))
        .collect()
}

/// A streaming 128-bit hash: two 64-bit lanes, each a folded multiply.
///
/// Not cryptographic, and it needn't be: nobody chooses a program's code to
/// make two tests' prints collide, and a chance collision is about 2^-64 per
/// pair. Stable across processes and machines, because prints are kept.
pub(super) struct Wide {
    a: u64,
    b: u64,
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

impl Wide {
    pub(super) fn new() -> Wide {
        Wide { a: K0, b: K1 }
    }

    pub(super) fn word(&mut self, w: u64) {
        self.a = fold(self.a ^ w, K2);
        self.b = fold(self.b ^ w.rotate_left(32), K3);
    }

    pub(super) fn u128(&mut self, w: u128) {
        self.word(w as u64);
        self.word((w >> 64) as u64);
    }

    /// `bytes` and their length, so two runs of bytes never read as one.
    ///
    /// Sixteen bytes at a time, a word to each lane, as most of a print's
    /// work is here.
    pub(super) fn bytes(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u64);
        let (pairs, rest) = bytes.as_chunks::<16>();
        for pair in pairs {
            let pair = u128::from_le_bytes(*pair);
            self.a = fold(self.a ^ pair as u64, K2);
            self.b = fold(self.b ^ (pair >> 64) as u64, K3);
        }
        let (words, rest) = rest.as_chunks::<8>();
        for w in words {
            self.word(u64::from_le_bytes(*w));
        }
        // The leftover bytes, little-endian, as a whole word of them would be.
        let last = (rest.iter().rev()).fold(0, |word, &b| word << 8 | u64::from(b));
        self.word(last);
    }

    pub(super) fn finish(&self) -> u128 {
        let a = fold(self.a ^ self.b, K1);
        let b = fold(self.b ^ a, K0);
        (u128::from(a) << 64) | u128::from(b)
    }
}

/// `bytes`' [`Wide`] hash.
pub(super) fn wide(bytes: &[u8]) -> u128 {
    let mut h = Wide::new();
    h.bytes(bytes);
    h.finish()
}

/// One function's part of a print: its symbol's hash, the hash of its code,
/// and the symbols of the functions it names, hashed. Symbols rather than
/// `FuncIdx`es, because a unit's prints are kept for the programs after the
/// one that lowered it, which number their functions their own way.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct FuncPrint {
    pub(super) symbol: u128,
    pub(super) code: u128,
    pub(super) names: Box<[u128]>,
}

/// The [`FuncPrint`] of the function at `at`, from the bytes its unit's key
/// wrote for it, from `start` on, and the names those bytes hold, in order.
///
/// The bytes name a function or a type in full the first time the unit names
/// it and by number after that, so how a function's bytes spell a name hangs
/// on the functions before it in the unit. So the print hashes `own`, the
/// function's own bytes: each run of bytes between names after its length,
/// each function it names as its symbol's hash, and each type as its place
/// among the types the function names, which this appends to `types` in the
/// order it first names them, each once. Their prints follow the code
/// ([`FuncPrint::with_types`]).
pub(super) fn func_print(
    symbols: &Symbols,
    at: FuncIdx,
    bytes: &[u8],
    start: usize,
    refs: &[super::unit_key::Ref],
    own: &mut Vec<u8>,
    types: &mut Vec<ir::TypeId>,
) -> FuncPrint {
    use super::unit_key::Name;
    let first = types.len();
    let mut names = Vec::new();
    own.clear();
    let run = |own: &mut Vec<u8>, part: &[u8]| {
        own.extend_from_slice(&(part.len() as u64).to_le_bytes());
        own.extend_from_slice(part);
    };
    let mut from = start;
    for r in refs {
        run(own, bytes.get(from..r.start).unwrap_or_default());
        from = r.end;
        match r.name {
            Name::Func(f) => {
                let symbol = *symbols.get(f);
                own.push(0);
                own.extend_from_slice(&symbol.to_le_bytes());
                if f != at {
                    names.push(symbol);
                }
            }
            Name::Type(id) => {
                let named = types.get(first..).unwrap_or_default();
                let place = (named.iter().position(|&t| t == id)).unwrap_or(named.len());
                if place == named.len() {
                    types.push(id);
                }
                own.push(1);
                own.extend_from_slice(&(place as u64).to_le_bytes());
            }
        }
    }
    run(own, bytes.get(from..).unwrap_or_default());
    names.sort_unstable();
    names.dedup();
    FuncPrint {
        symbol: *symbols.get(at),
        code: wide(own),
        names: names.into(),
    }
}

impl FuncPrint {
    /// The print with `types`, the [`type_print`] of each type the function
    /// names, in the order it first names them, folded into its code.
    pub(super) fn with_types(mut self, types: impl Iterator<Item = u128>) -> FuncPrint {
        let mut code = Wide::new();
        code.u128(self.code);
        types.for_each(|t| code.u128(t));
        self.code = code.finish();
        self
    }
}

/// A type's print: its name, and `layout`, the digest of its layout closed
/// over the types it reaches.
pub(super) fn type_print(name: &str, layout: &[u8]) -> u128 {
    let mut h = Wide::new();
    h.bytes(name.as_bytes());
    h.bytes(layout);
    h.finish()
}

/// What every print of one program shares: whether its values cross tasks,
/// whether it fans out, and the comparisons the runtime calls.
pub(super) fn program_part(program: &ir::Program, symbols: &Symbols, fans_out: bool) -> u128 {
    let mut h = Wide::new();
    h.word(u64::from(program.crosses_tasks));
    h.word(u64::from(fans_out));
    let mut equals: Vec<u128> = (program.cell_equal.values())
        .map(|&f| *symbols.get(f))
        .collect();
    equals.sort_unstable();
    h.word(equals.len() as u64);
    for e in equals {
        h.u128(e);
    }
    h.finish()
}

/// Each of `roots`' print, in root order, or `None` for a test whose code
/// isn't all known. `units` is each unit's functions' prints, in unit order;
/// `None` for a unit lowered without them.
pub(super) fn tests(
    program: &ir::Program,
    symbols: &Symbols,
    roots: &[ir::Root],
    units: &[Option<&[FuncPrint]>],
    shared: u128,
) -> Vec<Option<u128>> {
    // Each function's print by its symbol. A function in a unit without
    // them is missing, as one no unit holds is.
    let all = units.iter().flatten().flat_map(|prints| prints.iter());
    let mut by_symbol: crate::hash::Map<u128, &FuncPrint> =
        crate::hash::Map::with_capacity_and_hasher(symbols.len(), Default::default());
    by_symbol.extend(all.map(|p| (p.symbol, p)));
    let equals: Vec<u128> = (program.cell_equal.values())
        .map(|&f| *symbols.get(f))
        .collect();
    // One walk's buffers, kept for the next.
    let mut seen = crate::hash::Set::default();
    let mut waiting = Vec::new();
    roots
        .iter()
        .map(|&root| {
            seen.clear();
            waiting.clear();
            waiting.push(*symbols.get(root.func()));
            waiting.extend_from_slice(&equals);
            reached(&mut seen, &mut waiting, &by_symbol, shared)
        })
        .collect()
}

/// The print of everything reachable from `waiting` that `seen` doesn't
/// hold, or `None` where a reached function's code isn't known.
///
/// A sum of the reached functions' hashes, with how many there are, so the
/// order the walk takes doesn't matter.
fn reached(
    seen: &mut crate::hash::Set<u128>,
    waiting: &mut Vec<u128>,
    by_symbol: &crate::hash::Map<u128, &FuncPrint>,
    shared: u128,
) -> Option<u128> {
    let mut code: u128 = 0;
    while let Some(symbol) = waiting.pop() {
        if !seen.insert(symbol) {
            continue;
        }
        let print = by_symbol.get(&symbol)?;
        code = code.wrapping_add(print.code);
        waiting.extend(print.names.iter().copied());
    }
    let mut h = Wide::new();
    h.u128(shared);
    h.word(seen.len() as u64);
    h.u128(code);
    Some(h.finish())
}

/// A test's case: its `print`, with its `module` and `name`, which its
/// passing verdict is kept for (`commands/test.rs`).
pub(crate) fn case(module: &str, name: &str, print: u128) -> u128 {
    let mut h = Wide::new();
    h.bytes(module.as_bytes());
    h.bytes(name.as_bytes());
    h.u128(print);
    h.finish()
}
