//! Each test's **print**: a hash of the code its test block runs.
//!
//! Two test binaries that give a test the same print run the same code for
//! it, so a verdict the test earned in one is its verdict in the other
//! (`commands/test.rs`'s cases). An edit runs again only the tests whose
//! print it moves.
//!
//! # What a print covers
//!
//! Every function the test's root reaches. Buri has no dynamic dispatch, so
//! after monomorphization every call is direct, and a function names another
//! only through `ir::Inst::Call` and `ir::Inst::MakeClosure`, or through a
//! comparison the runtime calls for a value it hands over
//! (`ir::Program::cell_equal`): walking those from the root reaches every
//! body the test can run. Each function counts by its [`FuncPrint`]: the
//! bytes its unit's `codegen` key hashes for its code, which hold every field
//! of the function but its span, its name and its unit, with each function
//! and type it names spelled out, and the layout of each type it names,
//! closed over the types those reach, so a changed field or variant moves it.
//!
//! A print holds nothing the binary decides as a whole, such as which units
//! there are, or whether its values cross tasks: those follow which suites
//! were built together, and they change how the code counts references, not
//! what a test does.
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
///
/// A symbol that depends on what else the binary holds is named by what
/// doesn't, so an edit to another suite leaves a print where it was:
///
/// - A test's symbol, `test$<i>`, numbers it among the tests of its binary,
///   which holds whichever suites were built with it. A test and each
///   function minted from it, `test$<i>$…`, are named by the test's module
///   and title instead.
/// - A derived function, `$derive$<op>$<type>$<shape>…`, is named after
///   whichever type with its shape the program reached first. It is named
///   by its operation and shape alone, unless another derived function of
///   the program would then have its name.
pub(super) fn symbols(program: &ir::Program) -> Symbols {
    let titles: crate::hash::Map<&str, &str> = (program.funcs.iter())
        .filter(|f| test_number(&f.symbol).is_some_and(|(_, rest)| rest.is_empty()))
        .map(|f| (f.symbol.as_str(), f.debug_name.as_str()))
        .collect();
    let mut shapes: crate::hash::Map<(&str, &str), usize> = crate::hash::Map::default();
    for f in program.funcs.iter() {
        if let Some(shape) = derived(&f.symbol) {
            let n = shapes.entry(shape).or_default();
            *n = n.saturating_add(1);
        }
    }
    (program.funcs.iter())
        .map(|f| {
            let titled =
                test_number(&f.symbol).and_then(|(test, rest)| Some((*titles.get(test)?, rest)));
            if let Some((title, rest)) = titled {
                let mut h = Wide::new();
                h.bytes(b"test");
                h.bytes(title.as_bytes());
                h.bytes(rest.as_bytes());
                return h.finish();
            }
            match derived(&f.symbol).filter(|shape| shapes.get(shape) == Some(&1)) {
                Some((op, rest)) => {
                    let mut h = Wide::new();
                    h.bytes(b"derive");
                    h.bytes(op.as_bytes());
                    h.bytes(rest.as_bytes());
                    h.finish()
                }
                None => wide(f.symbol.as_bytes()),
            }
        })
        .collect()
}

/// A derived function's operation, and what follows the type its symbol
/// names: `("eq", "<shape>…")` for `$derive$eq$<type>$<shape>…`.
fn derived(symbol: &str) -> Option<(&str, &str)> {
    let (op, rest) = symbol.strip_prefix("$derive$")?.split_once('$')?;
    let (_, rest) = rest.split_once('$')?;
    Some((op, rest))
}

/// `symbol` split after its `test$<i>`, where it is a test's or one minted
/// from a test's.
fn test_number(symbol: &str) -> Option<(&str, &str)> {
    let digits = symbol.strip_prefix("test$")?;
    let n = digits.bytes().take_while(u8::is_ascii_digit).count();
    let at = n.checked_add("test$".len()).filter(|_| n > 0)?;
    let (test, rest) = symbol.split_at_checked(at)?;
    (rest.is_empty() || rest.starts_with('$')).then_some((test, rest))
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
/// and where the symbols of the functions it names end among its unit's
/// [`UnitPrints::names`], after the previous function's. Symbols rather than
/// `FuncIdx`es, because a unit's prints are kept for the programs after the
/// one that lowered it, which number their functions their own way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct FuncPrint {
    pub(super) symbol: u128,
    pub(super) code: u128,
    pub(super) end: u32,
}

/// A unit's prints, a function at a time, and the names they hold, one
/// function's after another.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(super) struct UnitPrints {
    pub(super) funcs: Vec<FuncPrint>,
    pub(super) names: Vec<u128>,
}

impl FuncPrint {
    /// The print with `types`, the [`type_print`] of each type the function
    /// names, in the order it first names them, folded into its code.
    pub(super) fn with_types(&mut self, types: impl Iterator<Item = u128>) {
        let mut code = Wide::new();
        code.u128(self.code);
        types.for_each(|t| code.u128(t));
        self.code = code.finish();
    }
}

/// What [`UnitPrints::push`] reuses from one function to the next.
#[derive(Default)]
pub(super) struct Scratch {
    code: Vec<u8>,
}

impl UnitPrints {
    /// Adds the print of the function at `at`, from the bytes its unit's key
    /// wrote for it, from `start` on, and the functions those bytes name, in
    /// order.
    ///
    /// The bytes name a function in full the first time the unit names it and
    /// by number after that, so how a function's bytes spell a callee hangs on
    /// the functions before it in the unit. So the print hashes the function's
    /// own bytes with each function it names as its symbol's hash. Its types
    /// it spells alike wherever it is ([`super::unit_key`]), and their prints
    /// follow the code ([`FuncPrint::with_types`]). `compares` are the
    /// comparisons the runtime may call for the values the function hands it,
    /// which it names too.
    pub(super) fn push(
        &mut self,
        scratch: &mut Scratch,
        symbols: &Symbols,
        at: FuncIdx,
        bytes: &[u8],
        (start, refs): (usize, &[super::unit_key::Ref]),
        compares: impl Iterator<Item = u128>,
    ) {
        let code = &mut scratch.code;
        code.clear();
        let mut from = start;
        // Each function as a fixed width where the bytes held its name, which
        // reads back one way, as the bytes did.
        for r in refs {
            code.extend_from_slice(bytes.get(from..r.start).unwrap_or_default());
            from = r.end;
            let symbol = *symbols.get(r.func);
            code.extend_from_slice(&symbol.to_le_bytes());
            if r.func != at {
                self.names.push(symbol);
            }
        }
        code.extend_from_slice(bytes.get(from..).unwrap_or_default());
        self.names.extend(compares);
        self.funcs.push(FuncPrint {
            symbol: *symbols.get(at),
            code: wide(code),
            end: u32::try_from(self.names.len()).unwrap_or(u32::MAX),
        });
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

/// Each of `roots`' print, in root order, or `None` for a test whose code
/// isn't all known. `units` is each unit's prints, in unit order; `None` for
/// a unit lowered without them.
///
/// Each print's names are looked up once, as places among the prints, so a
/// walk from each root reads only those.
pub(super) fn tests(
    symbols: &Symbols,
    roots: &[ir::Root],
    units: &[Option<&UnitPrints>],
    shared: u128,
) -> Vec<Option<u128>> {
    // Each function's print by its symbol. A function in a unit without
    // them is missing, as one no unit holds is.
    let count = units.iter().flatten().map(|u| u.funcs.len()).sum();
    let mut prints: Vec<u128> = Vec::with_capacity(count);
    let mut place: crate::hash::Map<u128, u32> =
        crate::hash::Map::with_capacity_and_hasher(count, Default::default());
    for p in units.iter().flatten().flat_map(|u| &u.funcs) {
        place.insert(p.symbol, prints.len() as u32);
        prints.push(p.code);
    }
    let find = |symbol: &u128| place.get(symbol).copied().unwrap_or(MISSING);
    // Each print's callees' places: `named[ends[i - 1]..ends[i]]`.
    let mut named = Vec::new();
    let mut ends = Vec::with_capacity(count);
    for unit in units.iter().flatten() {
        let mut from = 0;
        for p in &unit.funcs {
            let to = p.end as usize;
            named.extend(
                unit.names
                    .get(from..to)
                    .unwrap_or_default()
                    .iter()
                    .map(find),
            );
            ends.push(named.len());
            from = to;
        }
    }
    let graph = Graph {
        prints: &prints,
        named: &named,
        ends: &ends,
    };
    // One walk's buffers, kept for the next: the walk that last saw each
    // print, and the prints waiting.
    let mut seen = vec![0u32; prints.len()];
    let mut waiting = Vec::new();
    (roots.iter().zip(1u32..))
        .map(|(root, walk)| {
            waiting.clear();
            waiting.push(find(symbols.get(root.func())));
            graph.reached(walk, &mut seen, &mut waiting, shared)
        })
        .collect()
}

/// Where a name's print would be, for one no unit holds.
const MISSING: u32 = u32::MAX;

/// The prints, and the places of the prints each names.
struct Graph<'a> {
    prints: &'a [u128],
    named: &'a [u32],
    ends: &'a [usize],
}

impl Graph<'_> {
    /// The print of everything reachable from `waiting`, or `None` where a
    /// reached function's code isn't known. `seen` holds `walk` at each print
    /// this walk has reached.
    ///
    /// A sum of the reached functions' hashes, with how many there are, so the
    /// order the walk takes doesn't matter.
    fn reached(
        &self,
        walk: u32,
        seen: &mut [u32],
        waiting: &mut Vec<u32>,
        shared: u128,
    ) -> Option<u128> {
        let mut code: u128 = 0;
        let mut count: u64 = 0;
        while let Some(at) = waiting.pop() {
            let mark = seen.get_mut(at as usize)?;
            if *mark == walk {
                continue;
            }
            *mark = walk;
            count = count.wrapping_add(1);
            let i = at as usize;
            code = code.wrapping_add(*self.prints.get(i)?);
            let from = i
                .checked_sub(1)
                .map_or(0, |j| *self.ends.get(j).unwrap_or(&0));
            waiting.extend_from_slice(self.named.get(from..*self.ends.get(i)?)?);
        }
        let mut h = Wide::new();
        h.u128(shared);
        h.word(count);
        h.u128(code);
        Some(h.finish())
    }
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
