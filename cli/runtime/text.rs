//! `core/str`, natively: the whole of the surface `str.buri` declares without a
//! body, minus the ones the backends open-code — which is now `str.length` and
//! `str.format` alone, because [`buri_rt_str_concat`] is here for the
//! copy-and-patch backend to call.
//!
//! The arbiter of every answer here is `backend/js/runtime.js`'s `$str_*`
//! (lines 666-849) and the conformance suite that pins it, not this file's own
//! idea of what a string operation should do. Three consequences worth stating
//! before the code, because each one would otherwise look like a mistake:
//!
//! * **Indices are Unicode scalars, offsets are bytes.** `str.length`,
//!   `charAt`, `slice`, `indexOf` and the two `pad`s all speak in scalar counts
//!   (`str.buri:18`), while a `BuriStr` is a byte range. Every entry below that
//!   takes an index converts, and the ASCII flag is what makes that free on the
//!   input that matters: set, and a scalar index *is* a byte offset. Clear, and
//!   `scalars.rs` answers a long view from a kept index and walks a short one.
//! * **A pure operation returns a view.** `slice`, `trim`, `trimStart`,
//!   `trimEnd` and `splitOnce` are declared without an `Allocator` bound, which is
//!   `core/str`'s way of saying they do not copy. So they answer a `BuriStr`
//!   pointing into the *caller's* allocation, and they incref its base before
//!   doing so — which is `lib.rs` §3's "a result is owned" applied to a value
//!   whose block it shares rather than owns. A literal has a null base and the
//!   incref is a no-op, so a literal still touches no allocator.
//! * **Comparison is by scalar value; hashing is in UTF-16.** The two are not
//!   the same choice and do not have to be. An *order* is something a caller
//!   reads and reasons about, so it is the one the type indexes in — scalar
//!   value, which for valid UTF-8 is byte order, so `buri_rt_str_compare`
//!   compares bytes and `$str_compare` spells the same order out rather than
//!   using JavaScript's UTF-16 `<`. A *hash* is only ever compared with another
//!   hash of the same run, so its unit is free, and `$hashInto` mixes
//!   `charCodeAt(i)` because that is what JavaScript can do cheaply;
//!   `buri_rt_hash_str` transcodes to match it. Both backends must give
//!   identical answers, and both of these do.
//!
//! # The ABI, in one paragraph
//!
//! `lib.rs` §2 applies without exception: a `Str` parameter is three scalars
//! (`base`, `ptr`, `len`), an aggregate result is written through an
//! out-pointer, and a sum-typed result returns [`BURI_OK`] or an error index and
//! writes its payload through out-pointers. An `Option` is the sum with one
//! error variant, so *absent* is `0` and *present* is [`BURI_OK`]; that is the
//! whole of the convention, and both backends read it the same way.
//!
//! A `base` parameter is taken even where the body never reads it, so that the
//! signature is `Arg::Str` three times over and can be checked against the IR
//! mechanically rather than per entry.
//!
//! A `len` parameter is the stored word, with the ASCII flag still in bit 63:
//! [`view`] masks it off to get the byte count, and the entries that convert
//! scalar indices read it first, because it is what makes their conversion
//! free. [`buri_rt_str_concat`] reads it too and says why at its own
//! definition.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is byte offsets and counts inside one string or a search over \
              it, bounded by its length"
)]

use crate::list::{copy_small, move_small};
use crate::memory::{
    BURI_RT_GROWTH_FLOOR, buri_rt_alloc, buri_rt_decref, buri_rt_incref, buri_rt_unique_cap,
};
use crate::value::{BURI_RT_STR_ASCII, BURI_RT_STR_LEN_MASK, BuriList, BuriStr};
use crate::{BURI_OK, scalars};
use std::mem::MaybeUninit;

/// The discriminant an `Option`-returning entry answers when the value is
/// absent. `.None` is `Option`'s second variant (`option.buri:9-12`), so its
/// index in declaration order is `1` — but `lib.rs` §2 rule 3 numbers the
/// *error* arms from zero and calls the success arm [`BURI_OK`], and an
/// `Option` has exactly one error arm.
pub const BURI_ABSENT: i32 = 0;

/// Rebuild a borrowed `Str` argument.
///
/// # Safety
/// `ptr` must point at `len & BURI_RT_STR_LEN_MASK` readable bytes, or be null
/// with a zero length.
unsafe fn view<'a>(ptr: *const u8, len: u64) -> &'a [u8] {
    let n = (len & BURI_RT_STR_LEN_MASK) as usize;
    if ptr.is_null() || n == 0 {
        return &[];
    }
    // SAFETY: the caller promises `n` readable bytes at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, n) }
}

/// A view of `bytes[from..to]` sharing `base`'s block, with the count taken.
///
/// The ASCII flag survives a slice of an ASCII string and is *not* recomputed
/// for a slice of a non-ASCII one: rescanning on every slice would cost exactly
/// what slicing exists to avoid.
///
/// # Safety
/// `base` is null or a live payload pointer; `ptr + from .. ptr + to` is inside
/// the same allocation.
unsafe fn slice_of(base: *mut u8, ptr: *const u8, len: u64, from: usize, to: usize) -> BuriStr {
    let n = (len & BURI_RT_STR_LEN_MASK) as usize;
    let from = from.min(n);
    let to = to.clamp(from, n);
    if to == from || ptr.is_null() {
        return BuriStr::empty();
    }
    // SAFETY: `base` is the block this view lives in, and a view handed out is
    // owned by its receiver (`lib.rs` §3).
    unsafe { buri_rt_incref(base) };
    BuriStr {
        base,
        // SAFETY: `from <= n`, so the offset is inside the allocation.
        ptr: unsafe { ptr.add(from) },
        len: (to.saturating_sub(from)) as u64 | (len & BURI_RT_STR_ASCII),
    }
}

/// The number of Unicode scalars in `bytes`.
fn scalar_len(bytes: &[u8], ascii: bool) -> usize {
    if ascii {
        bytes.len()
    } else {
        bytes.iter().filter(|b| (**b & 0xC0) != 0x80).count()
    }
}

/// The scalar that starts at byte `at`, or `None` at or past the end.
///
/// The width comes from the lead byte; a sequence that does not decode, which
/// a `Str` built by this runtime never holds, reads as U+FFFD, as
/// `from_utf8_lossy` would have read it.
fn scalar_at(bytes: &[u8], at: usize) -> Option<char> {
    let lead = *bytes.get(at)?;
    let width = match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    };
    let end = at.saturating_add(width).min(bytes.len());
    let run = bytes.get(at..end).unwrap_or(&[]);
    Some(
        std::str::from_utf8(run)
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}'),
    )
}

/// The first byte offset at which `needle` occurs in `haystack`.
///
/// The empty needle occurs at 0, which is what `String.prototype.indexOf` says.
///
/// Inline into every caller: out of line, its call and saved registers cost
/// more than a short search does.
#[inline(always)]
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let Some((&first, rest)) = needle.split_first() else {
        return Some(0);
    };
    if needle.len() > haystack.len() {
        return None;
    }
    // Only a start can hold the needle's first byte, so the scan jumps from
    // one of those to the next and compares the rest only there.
    let starts = haystack
        .get(..=haystack.len() - needle.len())
        .unwrap_or(&[]);
    let mut at = 0;
    while let Some(found) = memchr(first, starts.get(at..).unwrap_or(&[])) {
        let start = at + found;
        if haystack
            .get(start + 1..start + needle.len())
            .is_some_and(|h| same(h, rest))
        {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

/// Whether `a` holds `b`'s bytes, for an `a` as long as `b`. A needle's tail
/// is short, and comparing it here costs less than the call slice equality
/// makes.
#[inline(always)]
fn same(a: &[u8], b: &[u8]) -> bool {
    if b.len() > 16 {
        return same_long(a, b);
    }
    a.iter().zip(b).all(|(x, y)| x == y)
}

/// [`same`] for a long tail, out of line so a search keeps its registers.
#[inline(never)]
fn same_long(a: &[u8], b: &[u8]) -> bool {
    a == b
}

/// The first offset of `byte` in `bytes`, eight bytes at a time.
fn memchr(byte: u8, bytes: &[u8]) -> Option<usize> {
    const LOW: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let pattern = LOW.wrapping_mul(u64::from(byte));
    let (words, rest) = bytes.as_chunks::<8>();
    let mut at = 0;
    for word in words {
        // A zero byte in `x` is a match; this sets its high bit, and the
        // lowest set bit is exact (a borrow only runs upward from it).
        let x = u64::from_le_bytes(*word) ^ pattern;
        let hit = x.wrapping_sub(LOW) & !x & HIGH;
        if hit != 0 {
            return Some(at + (hit.trailing_zeros() / 8) as usize);
        }
        at += 8;
    }
    rest.iter().position(|&b| b == byte).map(|i| at + i)
}

/// Visit every Unicode scalar of `bytes`, substituting U+FFFD for each invalid
/// UTF-8 subsequence (matching `String::from_utf8_lossy(bytes).chars()` without
/// allocating a `String`).
fn for_each_lossy_char(bytes: &[u8], mut visit: impl FnMut(char, usize)) {
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            visit(c, c.len_utf8());
        }
        if !chunk.invalid().is_empty() {
            visit('\u{FFFD}', chunk.invalid().len());
        }
    }
}

unsafe extern "C" {
    fn realloc(ptr: *mut core::ffi::c_void, size: usize) -> *mut core::ffi::c_void;
    fn free(ptr: *mut core::ffi::c_void);
}

/// Heap-backed list of `(usize, usize)` split ranges, allocated via `realloc`
/// to avoid pulling `alloc::vec::Vec` panic machinery into small binaries.
struct RawPieces {
    ptr: *mut (usize, usize),
    len: usize,
    cap: usize,
}

impl RawPieces {
    const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn as_slice(&self) -> &[(usize, usize)] {
        if self.ptr.is_null() || self.len == 0 {
            return &[];
        }
        // SAFETY: `self.ptr` holds `self.len` initialised entries.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    fn reserve(&mut self, want: usize) {
        if want <= self.cap {
            return;
        }
        let next = self.cap.saturating_mul(2).max(want).max(32);
        let bytes = next.saturating_mul(size_of::<(usize, usize)>());
        // SAFETY: `self.ptr` is null or came from `realloc`, and `bytes > 0`.
        let grown = unsafe { realloc(self.ptr.cast(), bytes) }.cast::<(usize, usize)>();
        if grown.is_null() {
            crate::abort::buri_rt_abort_oom(bytes as u64);
        }
        if crate::allocator::valgrind::freshening() {
            crate::allocator::valgrind::fresh(grown.cast(), bytes);
        }
        self.ptr = grown;
        self.cap = next;
    }

    fn push(&mut self, piece: (usize, usize)) {
        if self.len == self.cap {
            self.reserve(self.len.saturating_add(1));
        }
        // SAFETY: `self.len < self.cap` after `reserve`.
        unsafe { self.ptr.add(self.len).write(piece) };
        self.len += 1;
    }
}

impl Drop for RawPieces {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` came from `realloc`.
            unsafe { free(self.ptr.cast()) };
            self.ptr = std::ptr::null_mut();
            self.len = 0;
            self.cap = 0;
        }
    }
}

/// The ranges a split cut, on the stack until there are more than sixteen.
///
/// The stack slots start uninitialised: zeroing all sixteen cost more than a
/// three-piece split wrote.
struct Pieces {
    inline: [MaybeUninit<(usize, usize)>; 16],
    n: usize,
    spilled: RawPieces,
}

impl Pieces {
    fn new() -> Pieces {
        Pieces {
            inline: [MaybeUninit::uninit(); 16],
            n: 0,
            spilled: RawPieces::new(),
        }
    }

    /// Inline, so a split keeps its pieces' count in a register; past the
    /// sixteenth piece it goes to [`Pieces::spill`].
    #[inline(always)]
    fn push(&mut self, piece: (usize, usize)) {
        if let Some(slot) = self.inline.get_mut(self.n) {
            slot.write(piece);
            self.n += 1;
            return;
        }
        self.spill(piece);
    }

    /// [`Pieces::push`] once the stack slots are full.
    #[cold]
    #[inline(never)]
    fn spill(&mut self, piece: (usize, usize)) {
        if self.spilled.is_empty() {
            let n = self.n.min(self.inline.len());
            self.spilled.reserve(n.saturating_add(1));
            for slot in self.inline.get(..n).unwrap_or(&[]) {
                // SAFETY: `push` wrote every slot below `n`.
                self.spilled.push(unsafe { slot.assume_init() });
            }
        }
        self.spilled.push(piece);
    }

    /// The first `n` slots, which `push` wrote.
    fn written(&self) -> &[(usize, usize)] {
        let n = self.n.min(self.inline.len());
        // SAFETY: `push` wrote every slot below `n`, and `MaybeUninit<T>` has
        // `T`'s layout.
        unsafe { std::slice::from_raw_parts(self.inline.as_ptr().cast(), n) }
    }

    fn as_slice(&self) -> &[(usize, usize)] {
        if self.spilled.is_empty() {
            self.written()
        } else {
            self.spilled.as_slice()
        }
    }
}

/// JavaScript's `WhiteSpace` and `LineTerminator`, which is what `String.trim`
/// removes — and which is *not* Unicode `White_Space`.
///
/// ECMA-262 §12.2: the two sets differ in both directions. U+FEFF (ZWNBSP) is
/// JavaScript whitespace and is not `White_Space`; U+0085 (NEL) is
/// `White_Space` and is not JavaScript whitespace. Using Rust's
/// `char::is_whitespace` would therefore trim a different string in two places,
/// and "a different string in two places" is exactly the class of divergence
/// between the backends that must not exist.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | '\u{20}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// The ASCII bytes `String.trim` removes, tab to carriage return and space,
/// as bits of a word indexed by the byte: one compare and one shift test a
/// byte, where a range test and an equality test took two compares.
const ASCII_SPACES: u64 = 0x1_0000_3E00;

/// Whether `b` is one of [`ASCII_SPACES`].
#[inline(always)]
fn ascii_space(b: u8) -> bool {
    b < 64 && (ASCII_SPACES >> b) & 1 != 0
}

/// `bytes` less the ASCII spaces at the ends asked for, walked a byte at a
/// time from each end; the text between the two ends is never read.
#[inline(always)]
fn ascii_trimmed(bytes: &[u8], start: bool, end: bool) -> &[u8] {
    let mut rest = bytes;
    if start {
        while let [first, tail @ ..] = rest
            && ascii_space(*first)
        {
            rest = tail;
        }
    }
    if end {
        while let [init @ .., last] = rest
            && ascii_space(*last)
        {
            rest = init;
        }
    }
    rest
}

/// Whether a trimmed end of `rest` is a non-ASCII byte, which may begin a
/// space that only decoding finds.
#[inline(always)]
fn decode_needed(rest: &[u8], start: bool, end: bool) -> bool {
    let non_ascii = |b: Option<&u8>| b.is_some_and(|b| !b.is_ascii());
    (start && non_ascii(rest.first())) || (end && non_ascii(rest.last()))
}

/// The byte range left after trimming, as `(start, end)`.
///
/// The ASCII spaces at each end go first ([`ascii_trimmed`]), as most text's
/// spaces are ASCII, and an end is decoded only from a first byte that is
/// not.
fn trim_range(bytes: &[u8], start: bool, end: bool) -> (usize, usize) {
    let rest = ascii_trimmed(bytes, start, end);
    let mut from = (rest.as_ptr() as usize).wrapping_sub(bytes.as_ptr() as usize);
    let mut to = from + rest.len();
    if start && rest.first().is_some_and(|b| !b.is_ascii()) {
        for chunk in rest.utf8_chunks() {
            let mut stopped = false;
            for c in chunk.valid().chars() {
                if !is_js_space(c) {
                    stopped = true;
                    break;
                }
                from = from.saturating_add(c.len_utf8());
            }
            // Any invalid UTF-8 sequence decodes to U+FFFD, which is not a space.
            if stopped || !chunk.invalid().is_empty() {
                break;
            }
        }
    }
    if end && to > from && bytes.get(to - 1).is_some_and(|b| !b.is_ascii()) {
        while to > from {
            let mut back = to - 1;
            while back > from && bytes.get(back).is_some_and(|b| (*b & 0xC0) == 0x80) {
                back -= 1;
            }
            let Some(tail) = bytes
                .get(back..to)
                .and_then(|s| std::str::from_utf8(s).ok())
            else {
                break;
            };
            let Some(c) = tail.chars().next() else {
                break;
            };
            if c.len_utf8() != to - back || !is_js_space(c) {
                break;
            }
            to = back;
        }
    }
    (from, to.max(from))
}

/// A `[Str]` whose elements are **views** into one shared block.
///
/// One allocation for the spine; every element takes a count on `base`, because
/// the generated `release` glue for a `[Str]` decrefs each element
/// independently.
///
/// # Safety
/// Every range in `pieces` must be inside the allocation `base` owns, at `ptr`.
unsafe fn list_of_views(
    base: *mut u8,
    ptr: *const u8,
    ascii: u64,
    pieces: &[(usize, usize)],
) -> BuriList {
    let stride = size_of::<BuriStr>();
    if pieces.is_empty() {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let block = buri_rt_alloc((pieces.len().saturating_mul(stride)) as u64);
    let mut views = 0u64;
    let mut at = block.cast::<BuriStr>();
    for &(from, to) in pieces {
        let n = to.saturating_sub(from);
        let element = if n == 0 || ptr.is_null() {
            BuriStr::empty()
        } else {
            views += 1;
            // SAFETY: the caller promises the range is inside `base`'s block.
            BuriStr {
                base,
                ptr: unsafe { ptr.add(from) },
                len: n as u64 | ascii,
            }
        };
        // SAFETY: the spine block just allocated has one element for each
        // piece, so `at` stays inside it.
        unsafe {
            at.write(element);
            at = at.add(1);
        }
    }
    // One reference per non-empty view, taken in one update.
    // SAFETY: `base` is the live block every view points into.
    unsafe { crate::memory::incref_by(base, views) };
    BuriList {
        ptr: block,
        len: pieces.len() as u64,
    }
}

/// The high bit of each byte of `word` that is `byte`, and no other bit set.
///
/// Exact, unlike [`memchr`]'s mask, whose borrow may mark a byte above a match:
/// a split takes every match in a word from this, not only the first.
#[inline(always)]
fn byte_hits(word: &[u8; 8], byte: u8) -> u64 {
    const LOW7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let x = u64::from_le_bytes(*word) ^ 0x0101_0101_0101_0101u64.wrapping_mul(u64::from(byte));
    !(((x & LOW7).wrapping_add(LOW7)) | x | LOW7)
}

/// `s.split(sep)` for a separator of one byte, straight into the list's block.
///
/// One pass counts the separators, so the block is allocated at its size, and
/// a second writes each piece as it finds it. [`list_of_views`] after a
/// [`Pieces`] pass did the same work through a buffer on the stack and a
/// second loop over it.
///
/// # Safety
/// `s` is the `len` bytes at `ptr`, inside the block `base` owns.
#[inline(always)]
unsafe fn split_byte(base: *mut u8, ptr: *const u8, s: &[u8], ascii: u64, byte: u8) -> BuriList {
    let (words, rest) = s.as_chunks::<8>();
    let mut seps = rest.iter().filter(|&&b| b == byte).count();
    for word in words {
        seps += byte_hits(word, byte).count_ones() as usize;
    }
    let n = seps + 1;
    let block = buri_rt_alloc((n * size_of::<BuriStr>()) as u64);
    let mut at = block.cast::<BuriStr>();
    let mut views = 0u64;
    let mut from = 0usize;
    // Writes the piece `from..to` at `at`, and steps past it.
    let mut put = |from: usize, to: usize| {
        let element = if to > from {
            views += 1;
            BuriStr {
                base,
                // SAFETY: `from < to <= s.len()`, inside `ptr`'s bytes.
                ptr: unsafe { ptr.add(from) },
                len: (to - from) as u64 | ascii,
            }
        } else {
            BuriStr::empty()
        };
        // SAFETY: this pass finds the same separators the count above found,
        // with the same tests, so it writes exactly `n` pieces into a block of
        // `n`.
        unsafe {
            at.write(element);
            at = at.add(1);
        }
    };
    let mut offset = 0usize;
    for word in words {
        let mut hits = byte_hits(word, byte);
        while hits != 0 {
            let to = offset + (hits.trailing_zeros() / 8) as usize;
            put(from, to);
            from = to + 1;
            hits &= hits - 1;
        }
        offset += 8;
    }
    for (i, &b) in rest.iter().enumerate() {
        if b == byte {
            put(from, offset + i);
            from = offset + i + 1;
        }
    }
    put(from, s.len());
    // One reference per non-empty view, taken in one update.
    // SAFETY: `base` is the live block every view points into.
    unsafe { crate::memory::incref_by(base, views) };
    BuriList {
        ptr: block,
        len: n as u64,
    }
}

// ---------------------------------------------------------------------------
// Pure: no allocation, and every `Str` result is a view
// ---------------------------------------------------------------------------

/// `str.charAt(self, index) -> Option<Char>`.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_char_at(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    index: i64,
    out: *mut u32,
) -> i32 {
    if index < 0 {
        return BURI_ABSENT;
    }
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII != 0;
    // SAFETY: `base` is the block `bytes` is a view into.
    let at = unsafe { scalars::byte_offset(base, bytes, ascii, index as usize) };
    let Some(c) = scalar_at(bytes, at) else {
        return BURI_ABSENT;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(c as u32) };
    BURI_OK
}

/// `str.slice(self, start, end) -> Str`, in scalar indices, clamped at both
/// ends — `$str_slice` (`runtime.js:706-713`).
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_slice(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    start: i64,
    end: i64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII != 0;
    let lo = start.max(0) as usize;
    let hi = end.max(0) as usize;
    // SAFETY: `base` is the block `bytes` is a view into.
    let [from, to] = unsafe { scalars::byte_offsets(base, bytes, ascii, [lo, hi.max(lo)]) };
    // SAFETY: `from` and `to` are byte offsets this function derived from
    // `bytes`, so they are inside the block `base` owns.
    unsafe { out.write(slice_of(base, ptr, len, from, to)) }
}

/// `str.trim(self) -> Str`.
///
/// # Safety
/// As [`buri_rt_str_slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_trim(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) {
    // SAFETY: forwarded.
    unsafe { trim_into(base, ptr, len, true, true, out) }
}

/// `str.trimStart(self) -> Str`.
///
/// # Safety
/// As [`buri_rt_str_slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_trim_start(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) {
    // SAFETY: forwarded.
    unsafe { trim_into(base, ptr, len, true, false, out) }
}

/// `str.trimEnd(self) -> Str`.
///
/// # Safety
/// As [`buri_rt_str_slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_trim_end(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) {
    // SAFETY: forwarded.
    unsafe { trim_into(base, ptr, len, false, true, out) }
}

/// # Safety
/// As [`buri_rt_str_slice`].
unsafe fn trim_into(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    start: bool,
    end: bool,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let rest = ascii_trimmed(unsafe { view(ptr, len) }, start, end);
    if decode_needed(rest, start, end) {
        // SAFETY: forwarded.
        return unsafe { trim_decoded(base, ptr, len, start, end, out) };
    }
    let view = if rest.is_empty() {
        BuriStr::empty()
    } else {
        // SAFETY: `base` is the block this view lives in, and a view handed
        // out is owned by its receiver (`lib.rs` §3). Taken through
        // `incref_by`, whose heap check and atomic count are out of line.
        unsafe { crate::memory::incref_by(base, 1) };
        BuriStr {
            base,
            ptr: rest.as_ptr(),
            len: rest.len() as u64 | (len & BURI_RT_STR_ASCII),
        }
    };
    // SAFETY: the caller promises `out` is writable.
    unsafe { out.write(view) }
}

/// [`trim_into`] where an end has to be decoded: out of line and cold, and
/// called last, so the ASCII path saves no registers for it.
///
/// # Safety
/// As [`buri_rt_str_slice`].
#[cold]
#[inline(never)]
unsafe fn trim_decoded(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    start: bool,
    end: bool,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    let (from, to) = trim_range(bytes, start, end);
    // SAFETY: the offsets came from `bytes`, so they are inside `base`'s block.
    unsafe { out.write(slice_of(base, ptr, len, from, to)) }
}

/// `str.startsWith(self, prefix) -> Bool`.
///
/// # Safety
/// Both ranges are readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_starts_with(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
) -> u8 {
    // SAFETY: the caller promises both ranges.
    let (s, p) = unsafe { (view(ptr, len), view(pptr, plen)) };
    u8::from(s.starts_with(p))
}

/// `str.endsWith(self, suffix) -> Bool`.
///
/// # Safety
/// As [`buri_rt_str_starts_with`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_ends_with(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    _sbase: *mut u8,
    sptr: *const u8,
    slen: u64,
) -> u8 {
    // SAFETY: the caller promises both ranges.
    let (s, p) = unsafe { (view(ptr, len), view(sptr, slen)) };
    u8::from(s.ends_with(p))
}

/// `str.contains(self, needle) -> Bool`.
///
/// # Safety
/// As [`buri_rt_str_starts_with`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_contains(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    _nbase: *mut u8,
    nptr: *const u8,
    nlen: u64,
) -> u8 {
    // SAFETY: the caller promises both ranges.
    let (s, n) = unsafe { (view(ptr, len), view(nptr, nlen)) };
    u8::from(find(s, n).is_some())
}

/// `str.indexOf(self, needle) -> Option<Int>`, in **scalar** indices.
///
/// `$str_indexOf` counts the prefix rather than reporting the byte offset, and
/// so does this.
///
/// # Safety
/// Both ranges are readable; `out` is writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_index_of(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    _nbase: *mut u8,
    nptr: *const u8,
    nlen: u64,
    out: *mut i64,
) -> i32 {
    // SAFETY: the caller promises both ranges.
    let (s, n) = unsafe { (view(ptr, len), view(nptr, nlen)) };
    let Some(at) = find(s, n) else {
        return BURI_ABSENT;
    };
    if len & BURI_RT_STR_ASCII == 0 {
        // SAFETY: forwarded.
        return unsafe { index_of_scalars(base, s, at, out) };
    }
    // An ASCII byte offset is its scalar index.
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(at as i64) };
    BURI_OK
}

/// [`buri_rt_str_index_of`]'s answer for a non-ASCII `s`, out of line so an
/// ASCII search saves no registers for the count.
///
/// # Safety
/// `s` is a view into `base`'s block, and `out` is writable and aligned.
#[inline(never)]
unsafe fn index_of_scalars(base: *mut u8, s: &[u8], at: usize, out: *mut i64) -> i32 {
    // SAFETY: forwarded.
    unsafe { out.write(scalars::scalars_before(base, s, false, at) as i64) };
    BURI_OK
}

/// `str.splitOnce(self, separator) -> Option<(Str, Str)>` — two views.
///
/// # Safety
/// Both ranges are readable; `out` is writable and aligned for **two**
/// consecutive [`BuriStr`]s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_split_once(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    _sbase: *mut u8,
    sptr: *const u8,
    slen: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises both ranges.
    let (s, sep) = unsafe { (view(ptr, len), view(sptr, slen)) };
    let Some(at) = find(s, sep) else {
        return BURI_ABSENT;
    };
    let after = at.saturating_add(sep.len());
    // SAFETY: both ranges are inside `base`'s block, and `out` covers two.
    unsafe {
        out.write(slice_of(base, ptr, len, 0, at));
        out.add(1).write(slice_of(base, ptr, len, after, s.len()));
    }
    BURI_OK
}

/// `str.compare(self, other) -> Order`, as the tag `0 | 1 | 2`.
///
/// **Unicode scalar value order**, which for a valid string is exactly UTF-8
/// byte order — so this is a byte comparison ([`byte_order`]) and a length
/// tie-break, with nothing decoded. It is what `str::cmp` answers in Rust, `<` answers in Go and `<`
/// answers in Python, and it is what `str.length()` and `charAt` already count in.
///
/// It used to be UTF-16 code-unit order, transcoding on the fly so that the
/// answer would match JavaScript's `<`. That parity was real and the order was
/// not defensible: it put every astral character *below* every character in
/// U+E000..U+FFFF, disagreeing with the unit the type indexes in and with
/// every non-JavaScript neighbour, and nothing said so. `$str_compare` now
/// spells this order out instead, so the two backends still agree and the
/// order they agree on is the one a caller can guess.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_compare(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    _obase: *mut u8,
    optr: *const u8,
    olen: u64,
) -> i32 {
    let la = (len & BURI_RT_STR_LEN_MASK) as usize;
    let lb = (olen & BURI_RT_STR_LEN_MASK) as usize;
    // Two views of the same bytes are equal without reading them, as in
    // `buri_rt_str_equal`. An ordered map's lookup with the key it stored
    // asks this at every node that holds the key.
    if ptr == optr && la == lb {
        return 1;
    }
    // SAFETY: the caller promises both ranges, and the prefix is inside each.
    match unsafe { prefix_order(ptr, optr, la.min(lb)) }.then(la.cmp(&lb)) {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => 1,
        std::cmp::Ordering::Greater => 2,
    }
}

/// `Equal` on `Str`, as bytes. Identical strings have identical UTF-8, so this
/// needs no decoding.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_equal(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    _obase: *mut u8,
    optr: *const u8,
    olen: u64,
) -> u8 {
    // SAFETY: the caller promises both ranges.
    let (a, b) = unsafe { (view(ptr, len), view(optr, olen)) };
    // Two views of the same bytes are equal without reading them.
    u8::from(a.len() == b.len() && (a.as_ptr() == b.as_ptr() || byte_order(a, b).is_eq()))
}

/// What `<[u8]>::cmp` answers, eight bytes to a comparison.
///
/// The slice comparison calls `memcmp`, and musl's is a C loop over one byte
/// at a time, so a short key cost a call and a loop for a few bytes: in the
/// runtime benchmark, 78 instructions a comparison, most of them in `memcmp`.
/// Here each eight bytes are one big-endian word, whose order is the bytes'
/// order, and the few left over are one more.
fn byte_order(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let n = a.len().min(b.len());
    // SAFETY: each slice covers the shorter one's length.
    unsafe { prefix_order(a.as_ptr(), b.as_ptr(), n) }.then(a.len().cmp(&b.len()))
}

/// The order of the `n` bytes at `a` against the `n` at `b`, read as
/// big-endian words, whose order is the bytes' order. Raw pointers rather
/// than slices, because a slice's bounds checks were a third of a short
/// comparison.
///
/// # Safety
/// `a` and `b` each cover `n` readable bytes.
unsafe fn prefix_order(a: *const u8, b: *const u8, n: usize) -> std::cmp::Ordering {
    // SAFETY (all three): each caller below reads inside both ranges.
    let word = |p: *const u8| u64::from_be(unsafe { p.cast::<u64>().read_unaligned() });
    let quad = |p: *const u8| u64::from(u32::from_be(unsafe { p.cast::<u32>().read_unaligned() }));
    let byte = |p: *const u8| u64::from(unsafe { *p });
    let mut at = 0;
    while at + 8 <= n {
        // SAFETY: the eight bytes from `at` are inside both ranges.
        let (x, y) = unsafe { (word(a.add(at)), word(b.add(at))) };
        if x != y {
            return x.cmp(&y);
        }
        at += 8;
    }
    if at == n {
        return std::cmp::Ordering::Equal;
    }
    // The bytes left as one number each, whose order is theirs. It may repeat
    // bytes, or take in bytes before the ones left, which the two sides have
    // in common.
    // SAFETY: `0 < n`, and every read is inside `[0, n)`.
    let last = |s: *const u8| unsafe {
        if n >= 8 {
            word(s.add(n - 8))
        } else if n >= 4 {
            quad(s) << 32 | quad(s.add(n - 4))
        } else {
            byte(s) << 16 | byte(s.add(n / 2)) << 8 | byte(s.add(n - 1))
        }
    };
    last(a).cmp(&last(b))
}

/// `str.toInt(self) -> Option<Int>` — `$str_toInt`.
///
/// Two refusals: the text must be `[+-]?\d+` after trimming, `\d` is ASCII, and
/// the value must be an `I64`. There used to be a third — the value also had to
/// be a *safe* integer, because `Int` was a double on JavaScript and this
/// backend was made to refuse what that one could not represent. `Int` is a
/// `BigInt` there now (buri-lang/buri#8), so both parse the same range: the
/// type's own.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_to_int(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut i64,
) -> i32 {
    // SAFETY: the caller promises `len` readable bytes.
    let raw = unsafe { view(ptr, len) };
    let read = ascii_int(raw).unwrap_or_else(|| {
        let (from, to) = trim_range(raw, true, true);
        raw.get(from..to).and_then(int_of)
    });
    let Some(v) = read else {
        return BURI_ABSENT;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(v) };
    BURI_OK
}

/// [`buri_rt_str_to_int`] read from the bytes alone, which stops at the first
/// byte that can't be part of a number: `None` where the first byte past the
/// ASCII spaces at either end isn't ASCII, because only there could a space
/// that isn't ASCII be trimmed. Anywhere else a byte that isn't ASCII isn't a
/// digit, and the text is no number however it decodes.
fn ascii_int(bytes: &[u8]) -> Option<Option<i64>> {
    let space = |b: &u8| matches!(b, b'\t'..=b'\r' | b' ');
    let from = bytes.iter().position(|b| !space(b)).unwrap_or(bytes.len());
    let to = bytes
        .iter()
        .rposition(|b| !space(b))
        .map_or(from, |at| at + 1);
    // `to` is never under `from`: the last byte that isn't a space is at or
    // past the first.
    let t = bytes.get(from..to).unwrap_or_default();
    if t.first().is_some_and(|b| !b.is_ascii()) || t.last().is_some_and(|b| !b.is_ascii()) {
        return None;
    }
    Some(int_of(t))
}

/// The number trimmed text `t` is: an optional sign and ASCII digits whose
/// number fits in an `i64`.
fn int_of(t: &[u8]) -> Option<i64> {
    let digits = t
        .strip_prefix(b"+")
        .or_else(|| t.strip_prefix(b"-"))
        .unwrap_or(t);
    if digits.is_empty() {
        return None;
    }
    // Eighteen digits can't overflow an `i64`, so they are checked and summed
    // in one pass.
    if digits.len() <= 18 {
        let mut n = 0_i64;
        for d in digits {
            let d = d.wrapping_sub(b'0');
            if d > 9 {
                return None;
            }
            n = n * 10 + i64::from(d);
        }
        return Some(if t.first() == Some(&b'-') { -n } else { n });
    }
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Rust's own parser takes the rest: it accepts the same optional sign and
    // refuses anything outside `i64`, which is the whole of the range.
    std::str::from_utf8(t).ok()?.parse::<i64>().ok()
}

/// `str.toFloat(self) -> Option<Float>` — `$str_toFloat`
/// (`runtime.js:775-779`).
///
/// The grammar is the JavaScript regex, and it is narrower than either
/// language's float literal: no `Infinity`, no `NaN`, no hexadecimal, and no
/// bare exponent. Rust's `f64` parser and `Number()` are both correctly rounded,
/// so the accepted texts get the same double from each.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for an `f64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_to_float(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut f64,
) -> i32 {
    // SAFETY: the caller promises `len` readable bytes.
    let raw = unsafe { view(ptr, len) };
    let (from, to) = trim_range(raw, true, true);
    let Some(t) = raw.get(from..to).and_then(|b| std::str::from_utf8(b).ok()) else {
        return BURI_ABSENT;
    };
    if !is_js_float_literal(t) {
        return BURI_ABSENT;
    }
    let Ok(v) = t.parse::<f64>() else {
        return BURI_ABSENT;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(v) };
    BURI_OK
}

/// `core/json`'s `wholeI64(text) -> Option<I64>` — `$json_wholeI64`.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_json_whole_i64(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut i64,
) -> i32 {
    // SAFETY: the caller promises `len` readable bytes.
    let read = whole(unsafe { view(ptr, len) }).and_then(|n| i64::try_from(n).ok());
    let Some(v) = read else {
        return BURI_ABSENT;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(v) };
    BURI_OK
}

/// `core/json`'s `wholeU64(text) -> Option<U64>` — `$json_wholeU64`.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_json_whole_u64(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: the caller promises `len` readable bytes.
    let read = whole(unsafe { view(ptr, len) }).and_then(|n| u64::try_from(n).ok());
    let Some(v) = read else {
        return BURI_ABSENT;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(v) };
    BURI_OK
}

/// The whole number a JSON number's text names, exactly: `1.50e1` is 15 and
/// `9007199254740993` is itself. `None` where the text is no JSON number,
/// names a fraction, or names a number past 2^64, which no integer type holds.
/// `runtime.js`'s `$jsonWhole` reads the same texts.
fn whole(t: &[u8]) -> Option<i128> {
    let (negative, t) = match t.strip_prefix(b"-") {
        Some(rest) => (true, rest),
        None => (false, t),
    };
    let int_len = t
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(t.len());
    let (int, rest) = t.split_at(int_len);
    if int.is_empty() || (int.len() > 1 && int.first() == Some(&b'0')) {
        return None;
    }
    let (frac, rest) = match rest.strip_prefix(b".") {
        Some(r) => {
            let n = r
                .iter()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(r.len());
            if n == 0 {
                return None;
            }
            r.split_at(n)
        }
        None => (&[][..], rest),
    };
    let exp: i64 = match rest {
        [] => 0,
        [b'e' | b'E', e @ ..] => {
            let (minus, digits) = match e {
                [b'-', d @ ..] => (true, d),
                [b'+', d @ ..] => (false, d),
                d => (false, d),
            };
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return None;
            }
            // Past a few dozen, every exponent says the same: zero, a fraction
            // or too big.
            let mut n: i64 = 0;
            for d in digits {
                n = n
                    .saturating_mul(10)
                    .saturating_add(i64::from(d.wrapping_sub(b'0')))
                    .min(1_000_000);
            }
            if minus { n.saturating_neg() } else { n }
        }
        _ => return None,
    };
    let mut digits = [0u8; 21];
    let mut len = 0usize;
    let mut trailing_zeros = 0i64;
    for d in int.iter().chain(frac).copied().skip_while(|d| *d == b'0') {
        if d == b'0' {
            trailing_zeros = trailing_zeros.saturating_add(1);
            continue;
        }
        while trailing_zeros > 0 {
            let slot = digits.get_mut(len)?;
            *slot = b'0';
            len += 1;
            trailing_zeros -= 1;
        }
        let slot = digits.get_mut(len)?;
        *slot = d;
        len += 1;
    }
    if len == 0 {
        return Some(0);
    }
    let exp = exp
        .checked_sub(i64::try_from(frac.len()).ok()?)?
        .checked_add(trailing_zeros)?;
    let width = i64::try_from(len).ok()?.checked_add(exp)?;
    if exp < 0 || width > 20 {
        return None;
    }
    let mut n: i128 = 0;
    for d in digits
        .get(..len)
        .unwrap_or(&[])
        .iter()
        .copied()
        .chain(std::iter::repeat_n(b'0', usize::try_from(exp).ok()?))
    {
        n = n
            .checked_mul(10)?
            .checked_add(i128::from(d.wrapping_sub(b'0')))?;
    }
    Some(if negative { n.checked_neg()? } else { n })
}

/// `^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$`, as a hand-rolled scan.
fn is_js_float_literal(t: &str) -> bool {
    let bytes = t.as_bytes();
    let mut at = 0usize;
    let digits = |bytes: &[u8], at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at = at.saturating_add(1);
        }
        *at > start
    };
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        at = 1;
    }
    // `\d+\.?\d*` or `\.\d+`.
    if bytes.get(at) == Some(&b'.') {
        at = at.saturating_add(1);
        if !digits(bytes, &mut at) {
            return false;
        }
    } else {
        if !digits(bytes, &mut at) {
            return false;
        }
        if bytes.get(at) == Some(&b'.') {
            at = at.saturating_add(1);
            digits(bytes, &mut at);
        }
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at = at.saturating_add(1);
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at = at.saturating_add(1);
        }
        if !digits(bytes, &mut at) {
            return false;
        }
    }
    at == bytes.len()
}

// ---------------------------------------------------------------------------
// `Allocator`-bounded, and in-place reuse
// ---------------------------------------------------------------------------

/// `str.concat(self, ctx, other) -> Str`, with in-place growth.
///
/// The one entry in this file whose result is sometimes **not** a fresh block,
/// and the counterpart of [`crate::list::buri_rt_list_concat`]'s `append_dest`
/// for the other counted payload the language has.
///
/// # Why this is a runtime entry when the other backends open-code it
///
/// The LLVM backend emits the three paths below as instructions
/// (`llvm/emit.rs`'s `concat`), because a `ccc` call would cost more than the
/// sequence saves in a release build. The copy-and-patch backend has no way to
/// emit them cheaply — a header load, two compares, three arms and a `memmove`
/// are a dozen stencils and a block layout, against one `crt` stencil for a
/// call — and a backend that always allocated where the other appends is a
/// divergence in `core/alloc`'s observable `count` and `total`, not merely a
/// missing optimisation. So the paths live here once and that backend calls
/// them, which is the shape `[T]` append already has.
///
/// # The three paths
///
///  1. **In place.** The left operand's block is uniquely owned and has room
///     for the result past the start of the view. The right operand's bytes go
///     at `ptr + len`, and the answer is the same `base` and `ptr` with a
///     longer length, holding the count the caller handed over. Nothing is allocated
///     and the left operand's own bytes are not copied.
///  2. **Grown.** Uniquely owned but out of room: `max(n * 2, GROWTH_FLOOR)`
///     bytes rather than exactly `n`, so the next concatenation in a chain
///     takes path 1 and a fold that concatenates allocates O(log n) times.
///     A large block grows in place where it can
///     ([`buri_rt_str_concat_grown`]).
///  3. **Exact.** Shared, immortal, or a literal: exactly `n` bytes. A shared
///     string is not the one being built, so it gets no speculative capacity.
///
/// [`buri_rt_unique_cap`]'s doc comment is the argument for why path 1 is
/// unobservable, and there is no separate one to make here.
///
/// The left operand is **taken**: the caller hands over a count of `a_base`
/// (`middle::rc`'s `TAKEN_NATIVELY`). Path 1 answers it, and paths 2, 3 and
/// the empty result release it once its bytes are copied out. Lent instead, a
/// caller done with the string released it after a path 1 that had retained
/// it, a pair on every step of a loop that builds a string.
///
/// The capacity test allows for a view that starts inside its block, so what
/// has to fit is `(ptr - base) + n`. The copy is `copy` rather than
/// `copy_nonoverlapping`: where the right operand is a second view into this
/// same block the two ranges can touch, and the weaker instruction removes the
/// case from the argument instead of adding a test to it.
///
/// The lengths arrive **raw** — with the ASCII flag still in bit 63 — rather
/// than masked the way every other entry here takes one. The flag is an input
/// to this operation and not a tag to be stripped: a concatenation is all-ASCII
/// exactly when both halves are, so the answer's flag is the `and` of the two.
/// `stencil/rtcall.rs`'s `str_concat` is the one caller and passes the words
/// unmasked for that reason.
///
/// # Safety
/// Each `(ptr, len)` pair is readable for its masked byte length; `a_base` is
/// null or the live payload pointer of the block `a_ptr` points into; `out` is
/// writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_concat(
    a_base: *mut u8,
    a_ptr: *const u8,
    a_len: u64,
    _b_base: *mut u8,
    b_ptr: *const u8,
    b_len: u64,
    out: *mut BuriStr,
) {
    let la = (a_len & BURI_RT_STR_LEN_MASK) as usize;
    let lb = (b_len & BURI_RT_STR_LEN_MASK) as usize;
    let n = la.saturating_add(lb);
    let ascii = a_len & b_len & BURI_RT_STR_ASCII;
    if n == 0 {
        // SAFETY: the caller promises a writable, aligned destination, and
        // hands over `a`'s count.
        unsafe {
            out.write(BuriStr::empty());
            buri_rt_decref(a_base, None);
        }
        return;
    }
    // Path 1 where it calls nothing: no index to forget and a copy short
    // enough to be inline. Everything else is `concat_slow`, out of line, so
    // that this path saves no registers for the calls the others make.
    //
    // SAFETY: the caller promises `a_base` is null or a live payload pointer.
    if let Some(cap) = unsafe { buri_rt_unique_cap(a_base) }
        && fits(a_base, a_ptr, n, cap)
        && lb <= 64
        && !scalars::indexed(a_base)
    {
        // SAFETY: as in `concat_slow`'s path 1. The count the caller handed
        // over is the result's.
        unsafe {
            move_small(b_ptr, a_ptr.cast_mut().add(la), lb);
            out.write(BuriStr {
                base: a_base,
                ptr: a_ptr,
                len: n as u64 | ascii,
            });
        }
        return;
    }
    // SAFETY: forwarded.
    unsafe { concat_slow(a_base, a_ptr, la, b_ptr, lb, ascii, None, out) }
}

/// `str.concatRoom`: [`buri_rt_str_concat`] at a template's first join, where
/// `rest` is the byte count of the parts still to be joined after it, raw: a
/// single part's length word as it lies, so its ASCII flag is masked off here.
///
/// Path 1 is the same. Paths 2 and 3 allocate exactly `la + lb + rest` bytes
/// instead of doubling or of `la + lb`, so every later join of the template
/// takes path 1 and the finished string sits in a block of exactly its own
/// size. `"item-${i}-${j}"` allocated twice, at its first and second joins,
/// and allocates once now.
///
/// The right operand's base is not passed, as [`buri_rt_str_concat`] never
/// reads it, so the out-pointer is still the last of seven words. The lengths
/// arrive raw for the reason that function gives.
///
/// # Safety
/// As [`buri_rt_str_concat`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_concat_room(
    a_base: *mut u8,
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
    rest: u64,
    out: *mut BuriStr,
) {
    let la = (a_len & BURI_RT_STR_LEN_MASK) as usize;
    let lb = (b_len & BURI_RT_STR_LEN_MASK) as usize;
    let n = la.saturating_add(lb);
    let ascii = a_len & b_len & BURI_RT_STR_ASCII;
    if n == 0 {
        // Nothing to hold yet, and the next join allocates what it needs.
        // SAFETY: the caller promises a writable, aligned destination, and
        // hands over `a`'s count.
        unsafe {
            out.write(BuriStr::empty());
            buri_rt_decref(a_base, None);
        }
        return;
    }
    let room = (n as u64).saturating_add(rest & BURI_RT_STR_LEN_MASK);
    // SAFETY: forwarded.
    unsafe { concat_slow(a_base, a_ptr, la, b_ptr, lb, ascii, Some(room), out) }
}

/// Whether `n` bytes from `a_ptr` fit in `a_base`'s block of `cap` bytes. The
/// view may start inside the block, so the offset of its start is part of
/// what has to fit.
#[inline(always)]
fn fits(a_base: *mut u8, a_ptr: *const u8, n: usize, cap: u64) -> bool {
    let offset = (a_ptr as usize).saturating_sub(a_base as usize);
    offset.saturating_add(n) as u64 <= cap
}

/// [`buri_rt_str_concat`]'s three paths, for a result of `la + lb > 0` bytes
/// whose `ascii` flag is already worked out. A `room` is the exact size paths
/// 2 and 3 allocate, which [`buri_rt_str_concat_room`] passes; it is never
/// below `la + lb`.
///
/// # Safety
/// As [`buri_rt_str_concat`], with the lengths masked.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
unsafe fn concat_slow(
    a_base: *mut u8,
    a_ptr: *const u8,
    la: usize,
    b_ptr: *const u8,
    lb: usize,
    ascii: u64,
    room: Option<u64>,
    out: *mut BuriStr,
) {
    let n = la.saturating_add(lb);
    // SAFETY: the caller promises `a_base` is null or a live payload pointer.
    let unique = unsafe { buri_rt_unique_cap(a_base) };
    if let Some(cap) = unique
        && fits(a_base, a_ptr, n, cap)
    {
        // The write can land on bytes a longer, dead view of this block was
        // indexed over (`scalars.rs`).
        scalars::forget(a_base);
        // SAFETY: the block has room for `offset + n` bytes, so the `lb` bytes
        // at `a_ptr + la` are inside it; the ranges may touch, which is what
        // `copy` allows.
        unsafe {
            move_small(b_ptr, a_ptr.cast_mut().add(la), lb);
            out.write(BuriStr {
                base: a_base,
                ptr: a_ptr,
                len: n as u64 | ascii,
            });
        }
        return;
    }
    // Path 2 where the block was unique, and path 3 where it wasn't.
    let size = match (room, unique) {
        (Some(room), _) => room,
        (None, Some(_)) => {
            // SAFETY: forwarded; the block is unique and out of room.
            let block = unsafe { buri_rt_str_concat_grown(a_base, a_ptr, la, b_ptr, lb) };
            let start = if block == a_base { a_ptr } else { block };
            // SAFETY: the caller promises a writable, aligned destination.
            unsafe {
                out.write(BuriStr {
                    base: block,
                    ptr: start,
                    len: n as u64 | ascii,
                });
            }
            return;
        }
        (None, None) => n as u64,
    };
    // A left operand in a block nobody else let go of is a shared string,
    // copied rather than changed, which `BURI_RT_COUNTS` counts.
    let block = if unique.is_none() && !a_base.is_null() {
        crate::memory::alloc_copy(size, la)
    } else {
        buri_rt_alloc(size)
    };
    // SAFETY: a fresh block of at least `n` bytes, disjoint from both sources,
    // and each source covers its own length.
    unsafe {
        copy_small(a_ptr, block, la);
        copy_small(b_ptr, block.add(la), lb);
        out.write(BuriStr {
            base: block,
            ptr: block,
            len: n as u64 | ascii,
        });
        // The count the caller handed over, now that the bytes are copied.
        buri_rt_decref(a_base, None);
    }
}

/// `str.concat`'s path 2, for a uniquely held left operand whose block has
/// no room for the result. It answers the block the result is in: `a_base`
/// where it grew in place, with the view still at `a_ptr`, or a fresh block
/// with the view copied to its start. Either way the right operand's bytes
/// follow the left's, and the count the caller handed over is the result's.
///
/// The block grows to [`grown`]'s size past the view's start. A block large
/// enough to be mapped grows over its mapping's reserve without moving
/// (`memory.rs`'s `grow_in_place`). One that has to move is asked for as a
/// growing block, so the next doubling can grow in place, and the block it
/// left is given back rather than kept. A doubling chain then neither holds
/// the old and the new block at once nor copies the string built so far.
///
/// `llvm/emit.rs`'s `concat` calls this where its own probe found the block
/// unique and out of room, so both backends make the same blocks.
///
/// # Safety
/// As [`buri_rt_str_concat`], with the lengths masked, `a_base` uniquely
/// held and live, and `(a_ptr - a_base) + la + lb` past its capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_concat_grown(
    a_base: *mut u8,
    a_ptr: *const u8,
    la: usize,
    b_ptr: *const u8,
    lb: usize,
) -> *mut u8 {
    let n = la.saturating_add(lb);
    let offset = (a_ptr as usize).saturating_sub(a_base as usize);
    let size = grown(n as u64);
    // SAFETY: the caller promises a unique, live block whose capacity is
    // below `offset + n`, so below this.
    if unsafe { crate::memory::grow_in_place(a_base, (offset as u64).saturating_add(size), false) }
    {
        // As path 1: the write can land on bytes a longer, dead view of this
        // block was indexed over.
        scalars::forget(a_base);
        // SAFETY: the block now has room for `offset + n` bytes; the ranges
        // may touch, which is what `move_small` allows.
        unsafe { move_small(b_ptr, a_ptr.cast_mut().add(la), lb) };
        return a_base;
    }
    let block = if crate::memory::may_be_mapped(size) {
        // SAFETY: the caller promises a live block, which the string moves
        // out of.
        unsafe { crate::memory::outgrown(a_base) };
        crate::memory::alloc_growing(size).0
    } else {
        buri_rt_alloc(size)
    };
    // SAFETY: a fresh block of at least `n` bytes, disjoint from both sources,
    // and each source covers its own length. The left operand's count goes
    // back once both are copied out, as the right one may be a view of it.
    unsafe {
        copy_small(a_ptr, block, la);
        copy_small(b_ptr, block.add(la), lb);
        buri_rt_decref(a_base, None);
    }
    block
}

/// Path 2's size: doubling with the growth floor.
///
/// `buri_rt_grown_capacity`'s `max(needed, old_cap * 2, floor)` is the `[T]`
/// policy and this is not it — `llvm/emit.rs`'s `concat` doubles the *result*,
/// and the two surviving backends have to allocate the same number of times
/// for `core/alloc`'s counts to agree.
fn grown(needed: u64) -> u64 {
    needed.saturating_mul(2).max(BURI_RT_GROWTH_FLOOR)
}

// ---------------------------------------------------------------------------
// `Allocator`-bounded: every result is a fresh block
// ---------------------------------------------------------------------------

/// `str.split(self, ctx, separator) -> [Str]`.
///
/// The empty separator splits into scalars, which is `$str_split`'s own special
/// case; otherwise the pieces are `String.prototype.split`'s, empties included,
/// and each is a **view** into the receiver.
///
/// # Safety
/// Both ranges are readable; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_split(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    _sbase: *mut u8,
    sptr: *const u8,
    slen: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises both ranges.
    let (s, sep) = unsafe { (view(ptr, len), view(sptr, slen)) };
    let ascii = len & BURI_RT_STR_ASCII;
    if let &[byte] = sep {
        // SAFETY: forwarded.
        return unsafe { out.write(split_byte(base, ptr, s, ascii, byte)) };
    }
    // SAFETY: forwarded.
    unsafe { split_pieces(base, ptr, len, s, sep, out) }
}

/// [`buri_rt_str_split`] on an empty separator or a longer one, out of line so
/// a split on one byte saves no registers for it.
///
/// # Safety
/// As [`buri_rt_str_split`], with `s` the receiver's bytes.
#[inline(never)]
unsafe fn split_pieces(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    s: &[u8],
    sep: &[u8],
    out: *mut BuriList,
) {
    let ascii = len & BURI_RT_STR_ASCII;
    let mut pieces = Pieces::new();
    if sep.is_empty() {
        // Per scalar, which is `$chars`.
        let mut at = 0usize;
        for_each_lossy_char(s, |_c, byte_len| {
            let next = at.saturating_add(byte_len);
            pieces.push((at, next));
            at = next;
        });
    } else {
        let mut at = 0usize;
        while let Some(found) = find(s.get(at..).unwrap_or(&[]), sep) {
            let start = at.saturating_add(found);
            pieces.push((at, start));
            at = start.saturating_add(sep.len());
        }
        pieces.push((at, s.len()));
    }
    // SAFETY: every range came from `s`, so it is inside `base`'s block.
    unsafe { out.write(list_of_views(base, ptr, ascii, pieces.as_slice())) }
}

/// `str.splitAny(self, ctx, separators) -> [Str]` — split on any of the
/// scalars in `separators`, dropping empty pieces (`$str_splitAny`).
///
/// # Safety
/// As [`buri_rt_str_split`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_split_any(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    _sbase: *mut u8,
    sptr: *const u8,
    slen: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises both ranges.
    let (s, seps) = unsafe { (view(ptr, len), view(sptr, slen)) };
    let ascii = len & BURI_RT_STR_ASCII;
    let mut pieces = Pieces::new();
    let mut start = 0usize;
    let mut at = 0usize;
    for_each_lossy_char(s, |c, byte_len| {
        let next = at.saturating_add(byte_len);
        let mut matched = false;
        for_each_lossy_char(seps, |sep_c, _| {
            if sep_c == c {
                matched = true;
            }
        });
        if matched {
            if at > start {
                pieces.push((start, at));
            }
            start = next;
        }
        at = next;
    });
    if at > start {
        pieces.push((start, at));
    }
    // SAFETY: every range came from the receiver's bytes.
    unsafe { out.write(list_of_views(base, ptr, ascii, pieces.as_slice())) }
}

/// `str.lines(self, ctx) -> [Str]` — split on `\n`, empties kept, `\r` left
/// alone, which is what `$str_lines` does.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_lines(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let s = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII;
    // SAFETY: `s` is the receiver's bytes, inside `base`'s block.
    unsafe { out.write(split_byte(base, ptr, s, ascii, b'\n')) }
}

/// `str.words(self, ctx) -> [Str]` — split on JavaScript whitespace (`\s`,
/// matching `character.isSpace` and `$str_words`), dropping empty pieces.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_words(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let s = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII;
    if ascii != 0 || s.is_ascii() {
        let mut count = 0usize;
        let mut in_word = false;
        for &b in s {
            if ascii_space(b) {
                in_word = false;
            } else if !in_word {
                count += 1;
                in_word = true;
            }
        }
        if count == 0 {
            // SAFETY: the caller promises a writable, aligned destination.
            unsafe {
                out.write(BuriList {
                    ptr: std::ptr::null_mut(),
                    len: 0,
                })
            };
            return;
        }
        let stride = size_of::<BuriStr>();
        let block = buri_rt_alloc((count.saturating_mul(stride)) as u64);
        let mut at = block.cast::<BuriStr>();
        let mut i = 0usize;
        let n = s.len();
        while i < n {
            while i < n && s.get(i).is_some_and(|&b| ascii_space(b)) {
                i += 1;
            }
            let start = i;
            while i < n && s.get(i).is_some_and(|&b| !ascii_space(b)) {
                i += 1;
            }
            if i > start {
                // SAFETY: `start..i` is inside `base`'s block, and `block` holds
                // exactly `count` `BuriStr` slots.
                let element = BuriStr {
                    base,
                    ptr: unsafe { ptr.add(start) },
                    len: ((i - start) as u64) | BURI_RT_STR_ASCII,
                };
                // SAFETY: `at` stays within the `count` slots just allocated.
                unsafe {
                    at.write(element);
                    at = at.add(1);
                }
            }
        }
        // SAFETY: `base` is the live block every view points into.
        unsafe { crate::memory::incref_by(base, count as u64) };
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe {
            out.write(BuriList {
                ptr: block,
                len: count as u64,
            })
        };
        return;
    }
    let mut pieces = Pieces::new();
    let mut word_start: Option<usize> = None;
    let mut byte_at = 0usize;
    for chunk in s.utf8_chunks() {
        for c in chunk.valid().chars() {
            let next = byte_at.saturating_add(c.len_utf8());
            if is_js_space(c) {
                if let Some(start) = word_start.take() {
                    pieces.push((start, byte_at));
                }
            } else if word_start.is_none() {
                word_start = Some(byte_at);
            }
            byte_at = next;
        }
        if !chunk.invalid().is_empty() {
            if word_start.is_none() {
                word_start = Some(byte_at);
            }
            byte_at = byte_at.saturating_add(chunk.invalid().len());
        }
    }
    if let Some(start) = word_start {
        pieces.push((start, byte_at));
    }
    // SAFETY: every range came from `s`, inside `base`'s block.
    unsafe { out.write(list_of_views(base, ptr, 0, pieces.as_slice())) }
}

/// `str.replace(self, ctx, needle, replacement) -> Str`.
///
/// An empty needle answers the receiver unchanged — `$str_replace`'s guard,
/// which exists because `"".split("")` would otherwise interleave the
/// replacement between every scalar.
///
/// # Safety
/// All three ranges are readable; `out` is writable and aligned for a
/// [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_replace(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    _nbase: *mut u8,
    nptr: *const u8,
    nlen: u64,
    _rbase: *mut u8,
    rptr: *const u8,
    rlen: u64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises all three ranges.
    let (s, needle, replacement) = unsafe { (view(ptr, len), view(nptr, nlen), view(rptr, rlen)) };
    if needle.is_empty() {
        let n = s.len();
        // SAFETY: the whole receiver is inside `base`'s block.
        unsafe { out.write(slice_of(base, ptr, len, 0, n)) };
        return;
    }
    // The result is built in its own block, of exactly its size: where the
    // replacement is as long as the needle that is the receiver's, and
    // otherwise a first pass counts the needles. Built in a `Vec` and copied
    // out, it held a second copy of the text at its peak.
    let total = if replacement.len() == needle.len() {
        s.len()
    } else {
        let mut found = 0usize;
        let mut at = 0usize;
        while let Some(skip) = find(s.get(at..).unwrap_or(&[]), needle) {
            found += 1;
            at = at.saturating_add(skip).saturating_add(needle.len());
        }
        s.len() - found * needle.len() + found * replacement.len()
    };
    if total == 0 {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(BuriStr::empty()) };
        return;
    }
    let block = buri_rt_alloc(total as u64);
    let mut to = 0usize;
    let mut put = |bytes: &[u8]| {
        // SAFETY: the pieces put add up to `total`, the block's size, and
        // none of them is inside the fresh block.
        unsafe { copy_small(bytes.as_ptr(), block.add(to), bytes.len()) };
        to += bytes.len();
    };
    let mut at = 0usize;
    while let Some(found) = find(s.get(at..).unwrap_or(&[]), needle) {
        let start = at.saturating_add(found);
        put(s.get(at..start).unwrap_or(&[]));
        put(replacement);
        at = start.saturating_add(needle.len());
    }
    put(s.get(at..).unwrap_or(&[]));
    // SAFETY: the block's `total` bytes are all written, and the caller
    // promises a writable, aligned destination.
    unsafe {
        let built = std::slice::from_raw_parts(block, total);
        out.write(BuriStr {
            base: block,
            ptr: block,
            len: total as u64 | crate::value::ascii_flag(built),
        });
    }
}

/// `str.repeat(self, ctx, times) -> Str`. A non-positive count is zero copies,
/// as `Math.max(0, n)` makes it on JavaScript.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_repeat(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    times: i64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let s = unsafe { view(ptr, len) };
    let n = times.max(0) as usize;
    let total = match s.len().checked_mul(n) {
        Some(0) => {
            // SAFETY: the caller promises a writable, aligned destination.
            unsafe { out.write(BuriStr::empty()) };
            return;
        }
        Some(total) => total,
        None => crate::abort::die(&[b"str.repeat: the text would not fit in memory"]),
    };
    // One block of the whole length: the text copied in once, then what is
    // already there copied after itself, doubling each time.
    let base = buri_rt_alloc(total as u64);
    // SAFETY: `base` is a fresh block of `total` bytes, `s` lies outside it,
    // and each step copies from the filled front into the empty rest.
    unsafe {
        copy_small(s.as_ptr(), base, s.len());
        let mut filled = s.len();
        while filled < total {
            let step = filled.min(total - filled);
            copy_small(base, base.add(filled), step);
            filled += step;
        }
        out.write(BuriStr {
            base,
            ptr: base,
            len: total as u64 | (len & BURI_RT_STR_ASCII),
        });
    }
}

/// `str.toUpper(self, ctx) -> Str` — full Unicode case mapping, as
/// `String.prototype.toUpperCase` is.
///
/// # Safety
/// As [`buri_rt_str_repeat`].
/// Map every Unicode scalar of `bytes` through `map` into a freshly allocated
/// [`BuriStr`] without going through `String`.
fn map_case<I: Iterator<Item = char>>(bytes: &[u8], map: impl Fn(char) -> I) -> BuriStr {
    if bytes.is_empty() {
        return BuriStr::empty();
    }
    let mut total = 0usize;
    let mut out_ascii = true;
    for_each_lossy_char(bytes, |c, _| {
        for m in map(c) {
            if !m.is_ascii() {
                out_ascii = false;
            }
            total = total.saturating_add(m.len_utf8());
        }
    });
    if total == 0 {
        return BuriStr::empty();
    }
    let block = buri_rt_alloc(total as u64);
    let mut at = 0usize;
    let mut buf = [0u8; 4];
    for_each_lossy_char(bytes, |c, _| {
        for m in map(c) {
            let enc = m.encode_utf8(&mut buf).as_bytes();
            // SAFETY: `at + enc.len() <= total`, disjoint from stack `buf`.
            unsafe { std::ptr::copy_nonoverlapping(enc.as_ptr(), block.add(at), enc.len()) };
            at += enc.len();
        }
    });
    let flag = if out_ascii { BURI_RT_STR_ASCII } else { 0 };
    BuriStr {
        base: block,
        ptr: block,
        len: (total as u64) | flag,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_to_upper(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII != 0;
    let res = if ascii {
        if bytes.is_empty() {
            BuriStr::empty()
        } else {
            let block = buri_rt_alloc(bytes.len() as u64);
            for (i, &b) in bytes.iter().enumerate() {
                // SAFETY: `i < bytes.len()`, inside `block`.
                unsafe { block.add(i).write(b.to_ascii_uppercase()) };
            }
            BuriStr {
                base: block,
                ptr: block,
                len: (bytes.len() as u64) | BURI_RT_STR_ASCII,
            }
        }
    } else {
        map_case(bytes, char::to_uppercase)
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(res) }
}

/// `str.toLower(self, ctx) -> Str`.
///
/// # Safety
/// As [`buri_rt_str_repeat`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_to_lower(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII != 0;
    let res = if ascii {
        if bytes.is_empty() {
            BuriStr::empty()
        } else {
            let block = buri_rt_alloc(bytes.len() as u64);
            for (i, &b) in bytes.iter().enumerate() {
                // SAFETY: `i < bytes.len()`, inside `block`.
                unsafe { block.add(i).write(b.to_ascii_lowercase()) };
            }
            BuriStr {
                base: block,
                ptr: block,
                len: (bytes.len() as u64) | BURI_RT_STR_ASCII,
            }
        }
    } else {
        map_case(bytes, char::to_lowercase)
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(res) }
}

/// One static byte for every ASCII scalar (`0..128`), so a one-character ASCII
/// [`buri_rt_str_from_chars`] answers an immortal view (`base: null`) with no
/// allocation, just as [`small_int`] does from `fmt`'s digit table.
static ASCII_BYTES: [u8; 128] = *b"\
\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\
\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a\x1b\x1c\x1d\x1e\x1f\
\x20\x21\x22\x23\x24\x25\x26\x27\x28\x29\x2a\x2b\x2c\x2d\x2e\x2f\
\x30\x31\x32\x33\x34\x35\x36\x37\x38\x39\x3a\x3b\x3c\x3d\x3e\x3f\
\x40\x41\x42\x43\x44\x45\x46\x47\x48\x49\x4a\x4b\x4c\x4d\x4e\x4f\
\x50\x51\x52\x53\x54\x55\x56\x57\x58\x59\x5a\x5b\x5c\x5d\x5e\x5f\
\x60\x61\x62\x63\x64\x65\x66\x67\x68\x69\x6a\x6b\x6c\x6d\x6e\x6f\
\x70\x71\x72\x73\x74\x75\x76\x77\x78\x79\x7a\x7b\x7c\x7d\x7e\x7f";

/// `str.chars(self, ctx) -> [Char]` — one `i32` scalar per element, stride 4.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_chars(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { view(ptr, len) };
    if bytes.is_empty() {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe {
            out.write(BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            })
        };
        return;
    }
    if len & BURI_RT_STR_ASCII != 0 {
        let n = bytes.len();
        let block = alloc_str_block((n.saturating_mul(4)) as u64);
        let dst = block.cast::<u32>();
        let src = bytes.as_ptr();
        for i in 0..n {
            // SAFETY: `i < n`, so `src.add(i)` is in `bytes` and `dst.add(i)`
            // is inside the `n * 4`-byte 16-aligned block.
            let b = unsafe { src.add(i).read() };
            if b >= 128 {
                break;
            }
            // SAFETY: `i < n`.
            unsafe { dst.add(i).write(u32::from(b)) };
        }
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe {
            out.write(BuriList {
                ptr: block,
                len: n as u64,
            })
        };
        return;
    }
    // SAFETY: `bytes` is non-empty and `out` is forwarded.
    unsafe { str_chars_utf8(bytes, out) }
}

/// Non-inlined wrapper around `buri_rt_alloc` shared by `buri_rt_str_chars`
/// and `buri_rt_str_from_chars` so the allocator fast path is emitted once.
#[inline(never)]
fn alloc_str_block(bytes: u64) -> *mut u8 {
    buri_rt_alloc(bytes)
}

/// Non-inlined wrapper around `buri_rt_free` for the cold non-ASCII fallback in
/// `buri_rt_str_from_chars`.
///
/// # Safety
/// `ptr` must be a uniquely owned block returned by `buri_rt_alloc`.
#[cold]
#[inline(never)]
unsafe fn free_cold(ptr: *mut u8) {
    // SAFETY: forwarded from caller.
    unsafe { crate::memory::buri_rt_free(ptr) };
}

/// [`buri_rt_str_chars`] for a non-ASCII string: two passes via
/// `for_each_lossy_char` straight into the result block, with no `Vec`.
///
/// # Safety
/// `bytes` is non-empty; `out` is writable and aligned for a [`BuriList`].
#[cold]
#[inline(never)]
unsafe fn str_chars_utf8(bytes: &[u8], out: *mut BuriList) {
    let mut count = 0usize;
    for_each_lossy_char(bytes, |_, _| count += 1);
    let block = alloc_str_block((count.saturating_mul(4)) as u64);
    let mut i = 0usize;
    for_each_lossy_char(bytes, |c, _| {
        // SAFETY: `i * 4` is inside the block just allocated, and the payload
        // is 16-aligned so every `u32` slot is aligned.
        unsafe { block.add(i.saturating_mul(4)).cast::<u32>().write(c as u32) };
        i += 1;
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriList {
            ptr: block,
            len: count as u64,
        });
    }
}

/// Encodes `raw` (or `U+FFFD` if invalid) into `dst` if non-null, returning
/// the UTF-8 byte length (`1..=4`).
///
/// # Safety
/// When `dst` is non-null, it must have room for the encoded UTF-8 bytes.
#[inline(never)]
unsafe fn encode_utf8_scalar(raw: u32, dst: *mut u8) -> usize {
    let c = char::from_u32(raw).unwrap_or(char::REPLACEMENT_CHARACTER) as u32;
    let mut buf = [0u8; 4];
    let len = if c < 0x80 {
        buf[0] = c as u8;
        1
    } else if c < 0x800 {
        buf[0] = 0xC0 | ((c >> 6) as u8);
        buf[1] = 0x80 | ((c & 0x3F) as u8);
        2
    } else if c < 0x10000 {
        buf[0] = 0xE0 | ((c >> 12) as u8);
        buf[1] = 0x80 | (((c >> 6) & 0x3F) as u8);
        buf[2] = 0x80 | ((c & 0x3F) as u8);
        3
    } else {
        buf[0] = 0xF0 | ((c >> 18) as u8);
        buf[1] = 0x80 | (((c >> 12) & 0x3F) as u8);
        buf[2] = 0x80 | (((c >> 6) & 0x3F) as u8);
        buf[3] = 0x80 | ((c & 0x3F) as u8);
        4
    };
    if !dst.is_null() {
        // SAFETY: caller guarantees `dst` has room for `len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), dst, len) };
    }
    len
}

/// `str.fromChars(ctx, cs) -> Str`.
///
/// # Safety
/// `ptr` points at `count` `u32`s, or is null with `count == 0`; `out` is
/// writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_from_chars(ptr: *const u8, count: u64, out: *mut BuriStr) {
    if count == 0 || ptr.is_null() {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(BuriStr::empty()) };
        return;
    }
    let src = ptr.cast::<u32>();
    let n = count as usize;
    if n == 1 {
        // SAFETY: `n == 1` and `!ptr.is_null()`, so `src` points at one
        // readable `u32`.
        let raw = unsafe { src.read() };
        if raw < 128 {
            // SAFETY: `raw < 128` indexes `ASCII_BYTES`; `base` is null so the
            // view is immortal and never freed or mutated in place.
            unsafe {
                out.write(BuriStr {
                    base: std::ptr::null_mut(),
                    ptr: ASCII_BYTES.as_ptr().add(raw as usize),
                    len: 1 | BURI_RT_STR_ASCII,
                });
            }
            return;
        }
    }
    let base = alloc_str_block(n as u64);
    for i in 0..n {
        // SAFETY: the caller promises `count` `u32`s at `ptr`.
        let raw = unsafe { src.add(i).read() };
        if raw >= 128 {
            // SAFETY: `base` was just allocated above and has not escaped.
            unsafe {
                free_cold(base);
                str_from_chars_utf8(src, n, out);
            }
            return;
        }
        // SAFETY: `i < n` and `raw < 128`.
        unsafe { base.add(i).write(raw as u8) };
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriStr {
            base,
            ptr: base,
            len: n as u64 | BURI_RT_STR_ASCII,
        });
    }
}

/// [`buri_rt_str_from_chars`] when at least one scalar is non-ASCII: two passes
/// over `src` directly into the allocated string block, with no intermediate
/// `String`.
///
/// # Safety
/// `src` covers `n` readable `u32`s; `out` is writable and aligned for a
/// [`BuriStr`].
#[cold]
#[inline(never)]
unsafe fn str_from_chars_utf8(src: *const u32, n: usize, out: *mut BuriStr) {
    let mut byte_len = 0usize;
    for i in 0..n {
        // SAFETY: `src` covers `n` `u32`s; null `dst` measures length only.
        byte_len += unsafe { encode_utf8_scalar(src.add(i).read(), std::ptr::null_mut()) };
    }
    let base = alloc_str_block(byte_len as u64);
    let mut at = 0usize;
    for i in 0..n {
        // SAFETY: `base.add(at)` has room matching the first pass.
        at += unsafe { encode_utf8_scalar(src.add(i).read(), base.add(at)) };
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriStr {
            base,
            ptr: base,
            len: byte_len as u64,
        });
    }
}

/// `str.fromInt(ctx, n) -> Str` — decimal, no separators, `$str_fromInt`.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_from_int(n: i64, out: *mut BuriStr) {
    match small_int(n) {
        // SAFETY: the caller promises a writable, aligned destination.
        Some(SmallInt::View(s)) => return unsafe { out.write(s) },
        // SAFETY: forwarded.
        Some(SmallInt::First) => return unsafe { small_int_first(n, out) },
        None => {}
    }
    let len = int_len(n);
    // A miss is a tail call, so a hit saves no registers.
    let Some(base) = crate::memory::alloc_hit(len as u64) else {
        // SAFETY: forwarded.
        return unsafe { str_from_int_missed(n, out) };
    };
    // SAFETY: `base` is a fresh block of `len` bytes; `out` is forwarded.
    unsafe { write_int::<false>(n, len, base, out) }
}

/// A number below 10000 as a view of its digits in `fmt`'s four-digit table,
/// as a literal is a view of static bytes: a null `base`, which takes no
/// count, is never freed, and is never unique, so no append writes into the
/// table. A negative `n` is past the table's end as a `u64`, so one compare
/// sends every other number on.
#[inline(always)]
fn small_int(n: i64) -> Option<SmallInt> {
    if n as u64 >= 10_000 {
        return None;
    }
    Some(match crate::fmt::quad_at(n as usize) {
        Some(quad) => SmallInt::View(view_of(quad, n)),
        None => SmallInt::First,
    })
}

/// What [`small_int`] found for a number below 10000.
enum SmallInt {
    /// The number's view.
    View(BuriStr),
    /// The table isn't filled yet: [`small_int_first`] fills it.
    First,
}

/// `n`'s digits, from its entry `quad`.
#[inline(always)]
fn view_of(quad: *const u8, n: i64) -> BuriStr {
    let len = 1 + usize::from(n >= 10) + usize::from(n >= 100) + usize::from(n >= 1000);
    BuriStr {
        base: std::ptr::null_mut(),
        // The digits end at the entry's end, and `len` of them fit in its four
        // bytes.
        ptr: quad.wrapping_add(4 - len),
        len: len as u64 | BURI_RT_STR_ASCII,
    }
}

/// [`small_int`]'s view the first time, when the table must be filled.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriStr`].
#[cold]
#[inline(never)]
unsafe fn small_int_first(n: i64, out: *mut BuriStr) {
    crate::fmt::fill_quads();
    match small_int(n) {
        // SAFETY: the caller promises a writable, aligned destination.
        Some(SmallInt::View(s)) => unsafe { out.write(s) },
        // Filled, every entry is; a block is the right answer all the same.
        // SAFETY: forwarded.
        _ => unsafe { str_from_int_missed(n, out) },
    }
}

/// How many numbers one template can hold in [`DIGITS`] at once: a template
/// joins at most `lower.rs`'s `CONCAT_CHAIN_MAX` parts.
const DIGIT_SLOTS: usize = 16;

/// The most bytes an `i64` takes in decimal: `-9223372036854775808`.
const DIGITS_MAX: usize = 20;

thread_local! {
    /// [`buri_rt_str_from_int_in`]'s and [`buri_rt_str_from_int_at`]'s
    /// slots. Its type needs no drop, so an
    /// access is a plain thread-local address, with no state to test.
    static DIGITS: std::cell::UnsafeCell<[[u8; DIGITS_MAX]; DIGIT_SLOTS]> =
        const { std::cell::UnsafeCell::new([[0; DIGITS_MAX]; DIGIT_SLOTS]) };
}

/// [`buri_rt_str_from_int`] for a template's join to copy: `n`'s digits in
/// this thread's first digit slot, as a view with a null `base`, which takes
/// no count and is never freed. A number with a block of its own took that
/// block and its free on every rendering, and the join copied it out all the
/// same.
///
/// The first slot has an entry of its own, so a template of one number passes
/// no more than [`buri_rt_str_from_int`] did.
///
/// **Rule:** the view holds `n` only until the next rendering into its slot
/// on this thread. `lower.rs::render` renders a template's numbers into
/// distinct slots after every hole has run, and only that template's joins
/// read them, so nothing renders into a slot between its rendering and those
/// joins.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_from_int_in(n: i64, out: *mut BuriStr) {
    // SAFETY: forwarded.
    unsafe { digits_in(n, 0, out) }
}

/// [`buri_rt_str_from_int_in`] into digit slot `slot`, for a template's
/// second number on. A slot past the last is the last's.
///
/// # Safety
/// As [`buri_rt_str_from_int_in`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_from_int_at(n: i64, slot: u64, out: *mut BuriStr) {
    // SAFETY: forwarded.
    unsafe { digits_in(n, slot, out) }
}

/// The body of [`buri_rt_str_from_int_in`] and [`buri_rt_str_from_int_at`].
///
/// # Safety
/// As [`buri_rt_str_from_int_in`].
#[inline(always)]
unsafe fn digits_in(n: i64, slot: u64, out: *mut BuriStr) {
    match small_int(n) {
        // SAFETY: the caller promises a writable, aligned destination.
        Some(SmallInt::View(s)) => return unsafe { out.write(s) },
        // SAFETY: forwarded.
        Some(SmallInt::First) => return unsafe { small_int_first(n, out) },
        None => {}
    }
    // SAFETY: forwarded.
    unsafe { digits_written(n, slot, out) }
}

/// [`digits_in`] for a number of five digits or more, out of line, so a
/// number below 10000 moves no registers for it.
///
/// # Safety
/// As [`buri_rt_str_from_int_in`].
#[inline(never)]
unsafe fn digits_written(n: i64, slot: u64, out: *mut BuriStr) {
    let at = (slot as usize).min(DIGIT_SLOTS - 1);
    // SAFETY: this thread's own slots; `at` is inside them. The digits end at
    // the slot's end, right-aligned so their start says how many there are,
    // and with the sign they are at most `DIGITS_MAX` bytes, which is a slot.
    // `out` is the caller's.
    unsafe {
        let end = DIGITS.with(|d| d.get().cast::<[u8; DIGITS_MAX]>().add(at + 1).cast::<u8>());
        let mut start = crate::fmt::write_decimal::<true>(n.unsigned_abs(), end);
        if n < 0 {
            start = start.sub(1);
            *start = b'-';
        }
        out.write(BuriStr {
            base: std::ptr::null_mut(),
            ptr: start,
            len: end.offset_from_unsigned(start) as u64 | BURI_RT_STR_ASCII,
        });
    }
}

/// [`buri_rt_str_from_int`] once the cache had no block of its size.
///
/// # Safety
/// As [`buri_rt_str_from_int`].
#[inline(never)]
unsafe fn str_from_int_missed(n: i64, out: *mut BuriStr) {
    let len = int_len(n);
    let base = buri_rt_alloc(len as u64);
    // SAFETY: `base` is a fresh block of `len` bytes; `out` is forwarded.
    unsafe { write_int::<true>(n, len, base, out) }
}

/// The bytes `n` takes in decimal, its sign included.
#[inline(always)]
fn int_len(n: i64) -> usize {
    usize::from(n < 0) + crate::fmt::decimal_len(n.unsigned_abs())
}

/// Write `n` in decimal into `base`'s `len` bytes, and its `Str` to `out`,
/// filling the four-digit table on the way with `FILL` (see
/// [`crate::fmt::write_decimal`]).
///
/// # Safety
/// `base` is a fresh block of `len` bytes, `len` is `int_len(n)`, and `out`
/// is writable and aligned for a [`BuriStr`].
#[inline(always)]
unsafe fn write_int<const FILL: bool>(n: i64, len: usize, base: *mut u8, out: *mut BuriStr) {
    // The digits go straight into the block: no buffer, no copy.
    // SAFETY: `base` is a fresh block of `len` bytes: the sign, if there is
    // one, then the digits, which end at its end. `out` is the caller's
    // writable, aligned destination.
    unsafe {
        crate::fmt::write_decimal::<FILL>(n.unsigned_abs(), base.add(len));
        if n < 0 {
            *base = b'-';
        }
        out.write(BuriStr {
            base,
            ptr: base,
            len: len as u64 | BURI_RT_STR_ASCII,
        });
    }
}

/// `str.padStart(self, ctx, width, fill) -> Str`.
///
/// `fill` is a `Char` and not a `Str` (`str.buri:83`), so `$str_padStart`'s
/// `fill.repeat(n)` adds exactly `n` scalars and the result is `width` scalars
/// wide whenever it grows at all. The deficit is counted in **scalars**, which
/// is why this reads the ASCII flag rather than the byte length.
///
/// # Safety
/// `ptr` covers `len` bytes; `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_pad_start(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    width: i64,
    fill: u32,
    out: *mut BuriStr,
) {
    // SAFETY: forwarded.
    unsafe { pad(base, ptr, len, width, fill, true, out) }
}

/// `str.padEnd(self, ctx, width, fill) -> Str`.
///
/// # Safety
/// As [`buri_rt_str_pad_start`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_pad_end(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    width: i64,
    fill: u32,
    out: *mut BuriStr,
) {
    // SAFETY: forwarded.
    unsafe { pad(base, ptr, len, width, fill, false, out) }
}

/// # Safety
/// As [`buri_rt_str_pad_start`].
unsafe fn pad(
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    width: i64,
    fill: u32,
    at_start: bool,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises `len` readable bytes.
    let s = unsafe { view(ptr, len) };
    let ascii = len & BURI_RT_STR_ASCII != 0;
    let have = scalar_len(s, ascii) as i64;
    let short = width.saturating_sub(have);
    if short <= 0 {
        let n = s.len();
        // SAFETY: the whole receiver is inside `base`'s block.
        unsafe { out.write(slice_of(base, ptr, len, 0, n)) };
        return;
    }
    let c = char::from_u32(fill).unwrap_or(char::REPLACEMENT_CHARACTER);
    let mut buf = [0u8; 4];
    let one = c.encode_utf8(&mut buf).as_bytes();
    let pad_len = one.len().saturating_mul(short as usize);
    let total = pad_len.saturating_add(s.len());
    let block = buri_rt_alloc(total as u64);
    let (pad_at, body_at) = if at_start { (0, pad_len) } else { (s.len(), 0) };
    if !s.is_empty() {
        // SAFETY: `body_at + s.len() <= total`, and `block` is freshly allocated.
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), block.add(body_at), s.len()) };
    }
    if let [byte] = one {
        // SAFETY: `pad_at + pad_len <= total`, inside `block`.
        unsafe { std::ptr::write_bytes(block.add(pad_at), *byte, pad_len) };
    } else {
        for i in 0..(short as usize) {
            let dst = pad_at.saturating_add(i.saturating_mul(one.len()));
            // SAFETY: `dst + one.len() <= pad_at + pad_len <= total`.
            unsafe { std::ptr::copy_nonoverlapping(one.as_ptr(), block.add(dst), one.len()) };
        }
    }
    let out_ascii = (ascii || s.is_ascii()) && c.is_ascii();
    let flag = if out_ascii { BURI_RT_STR_ASCII } else { 0 };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriStr {
            base: block,
            ptr: block,
            len: (total as u64) | flag,
        })
    }
}

/// `list.join(xs, ctx, separator) -> Str`, for a `[Str]`.
///
/// Here rather than in `list.rs` because it is the one `list.*` entry whose
/// element type is fixed: `$list_join` is `xs.join(sep)`, declared on `[Str]`
/// alone, so the stride is a `BuriStr` and no descriptor is needed.
///
/// # Safety
/// `xs` points at `count` [`BuriStr`]s; the separator range is readable; `out`
/// is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_join(
    xs: *const u8,
    count: u64,
    _sbase: *mut u8,
    sptr: *const u8,
    slen: u64,
    out: *mut BuriStr,
) {
    // SAFETY: the caller promises the separator range.
    let sep = unsafe { view(sptr, slen) };
    let elements: &[BuriStr] = if xs.is_null() || count == 0 {
        &[]
    } else {
        // SAFETY: the caller promises `count` elements at `xs`.
        unsafe { std::slice::from_raw_parts(xs.cast::<BuriStr>(), count as usize) }
    };
    // One block of exactly the result's size, rather than a `Vec` that
    // doubles and is then copied out. The result is ASCII where every piece
    // is, separators included.
    let mut total = sep.len().saturating_mul(elements.len().saturating_sub(1));
    let mut ascii = if elements.len() > 1 { slen } else { u64::MAX };
    for element in elements {
        total = total.saturating_add((element.len & BURI_RT_STR_LEN_MASK) as usize);
        ascii &= element.len;
    }
    if total == 0 {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(BuriStr::empty()) };
        return;
    }
    let block = buri_rt_alloc(total as u64);
    let mut to = 0usize;
    for (i, element) in elements.iter().enumerate() {
        // SAFETY: the pieces add up to `total`, the fresh block's size; an
        // element of a live `[Str]` is a live view, outside the block.
        unsafe {
            if i > 0 {
                copy_small(sep.as_ptr(), block.add(to), sep.len());
                to += sep.len();
            }
            let bytes = element.bytes();
            copy_small(bytes.as_ptr(), block.add(to), bytes.len());
            to += bytes.len();
        }
    }
    // A piece not marked ASCII may still be, so then the bytes are asked.
    let ascii = if ascii & BURI_RT_STR_ASCII != 0 {
        BURI_RT_STR_ASCII
    } else {
        // SAFETY: the block's `total` bytes are all written.
        crate::value::ascii_flag(unsafe { std::slice::from_raw_parts(block, total) })
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriStr {
            base: block,
            ptr: block,
            len: total as u64 | ascii,
        });
    }
}

/// `str.hash(self) -> U64` — the seeded form.
///
/// `Hash::hash` takes no accumulator (`order.buri:34`): it *is* `$hash(v)`,
/// which is `$hashInto` from the FNV-1a offset basis. The seeded entry exists
/// so that a call site passes only what the Buri signature has, and the seed
/// stays one constant in one file rather than an immediate both backends
/// spell for themselves.
///
/// # Safety
/// `ptr` covers `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_hash(base: *mut u8, ptr: *const u8, len: u64) -> u64 {
    // SAFETY: forwarded.
    unsafe { crate::hash::buri_rt_hash_str(crate::hash::BURI_RT_HASH_SEED, base, ptr, len) }
}

/// `str.utf8Length(self) -> Int`. A `Str` is its UTF-8, so this is its byte
/// length with the ASCII flag masked off.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_str_utf8_length(_base: *mut u8, _ptr: *const u8, len: u64) -> u64 {
    len & BURI_RT_STR_LEN_MASK
}

/// `str.fromFloat(ctx, x) -> Str`.
///
/// The mangling rule (`lib.rs` §1) names this symbol for the intrinsic key
/// `str.fromFloat`, and the body is [`crate::fmt::show_f64`] — the same
/// rendering a template hole and a derived `Show` get, because `$str_fromFloat`
/// is `$f64` on the JavaScript side too.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_str_from_float(x: f64, out: *mut BuriStr) {
    let mut text = crate::fmt::Buf::new();
    crate::fmt::show_f64_into(x, &mut text);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(BuriStr::copy_from(text.as_bytes())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::ascii_flag;

    fn borrowed(s: &str) -> (*const u8, u64) {
        (s.as_ptr(), s.len() as u64 | ascii_flag(s.as_bytes()))
    }

    #[test]
    fn a_scalar_index_is_not_a_byte_offset() {
        let bytes = "aé漢".as_bytes();
        let at = |i| {
            // SAFETY: a literal's bytes, with no block, which is never indexed.
            unsafe { scalars::byte_offset(std::ptr::null_mut(), bytes, false, i) }
        };
        assert_eq!(at(0), 0);
        assert_eq!(at(1), 1);
        assert_eq!(at(2), 3);
        assert_eq!(at(3), 6);
        // Past the end clamps to the byte length rather than wrapping.
        assert_eq!(at(9), 6);
        assert_eq!(scalar_len(bytes, false), 3);
        assert_eq!(scalar_at(bytes, 1), Some('é'));
        assert_eq!(scalar_at(bytes, 3), Some('漢'));
        assert_eq!(scalar_at(bytes, 6), None);
    }

    #[test]
    fn the_javascript_whitespace_set_is_not_the_unicode_one() {
        // In `White_Space` and not in JavaScript's: NEL.
        assert!('\u{85}'.is_whitespace());
        assert!(!is_js_space('\u{85}'));
        // In JavaScript's and not in `White_Space`: the byte-order mark.
        assert!(!'\u{feff}'.is_whitespace());
        assert!(is_js_space('\u{feff}'));
    }

    #[test]
    fn the_float_grammar_is_the_javascript_one() {
        for ok in ["1", "-1", "+1.5", ".5", "1.", "1e10", "1.5E-3", "0.0"] {
            assert!(is_js_float_literal(ok), "{ok}");
        }
        for bad in [
            "", "Infinity", "NaN", "0x10", "1e", "1e+", ".", "1.2.3", "1 2",
        ] {
            assert!(!is_js_float_literal(bad), "{bad}");
        }
    }

    #[test]
    fn to_int_refuses_what_javascript_refuses() {
        let mut out = 0i64;
        let check = |s: &str, out: &mut i64| {
            let (p, l) = borrowed(s);
            // SAFETY: `p` covers `l` bytes for the life of `s`.
            unsafe { buri_rt_str_to_int(std::ptr::null_mut(), p, l, out) }
        };
        assert_eq!(check(" 42 ", &mut out), BURI_OK);
        assert_eq!(out, 42);
        assert_eq!(check("-7", &mut out), BURI_OK);
        assert_eq!(out, -7);
        assert_eq!(check("4.5", &mut out), BURI_ABSENT);
        assert_eq!(check("", &mut out), BURI_ABSENT);
        assert_eq!(check("+", &mut out), BURI_ABSENT);
        // Every `I64`, and nothing wider.
        assert_eq!(check("9007199254740992", &mut out), BURI_OK);
        assert_eq!(out, 9_007_199_254_740_992);
        assert_eq!(check("9223372036854775807", &mut out), BURI_OK);
        assert_eq!(out, i64::MAX);
        assert_eq!(check("-9223372036854775808", &mut out), BURI_OK);
        assert_eq!(out, i64::MIN);
        assert_eq!(check("9223372036854775808", &mut out), BURI_ABSENT);
        assert_eq!(check("99999999999999999999", &mut out), BURI_ABSENT);
    }

    /// The order this used to answer was UTF-16's, and this test asserted it:
    /// `"\u{fffd}"` above `"\u{10000}"`, with a comment saying byte order would
    /// say the opposite. Byte order is now what the language specifies, so the
    /// expectation is inverted rather than the case dropped — the case is the
    /// only one that discriminates the two orders.
    #[test]
    fn comparison_orders_by_scalar_value() {
        let cmp = |a: &str, b: &str| {
            let (ap, al) = borrowed(a);
            let (bp, bl) = borrowed(b);
            // SAFETY: both ranges are live for the length of the call.
            unsafe {
                buri_rt_str_compare(std::ptr::null_mut(), ap, al, std::ptr::null_mut(), bp, bl)
            }
        };
        // U+FFFD is one code unit and U+10000 is a surrogate pair starting at
        // 0xD800, so UTF-16 puts the astral one first. The scalar values say
        // 0xFFFD < 0x10000, and so does UTF-8.
        assert_eq!(
            cmp("\u{fffd}", "\u{10000}"),
            0,
            "U+FFFD sorts before U+10000"
        );
        assert_eq!(cmp("\u{10000}", "\u{fffd}"), 2);
        // The issue's own case: U+E000 is a private-use character below every
        // astral one.
        assert_eq!(
            cmp("\u{1f600}", "\u{e000}"),
            2,
            "an emoji sorts after U+E000"
        );
        assert_eq!(cmp("\u{e000}", "\u{1f600}"), 0);
        // The ordinary cases are unmoved.
        assert_eq!(cmp("apple", "banana"), 0);
        assert_eq!(cmp("apple", "apple"), 1);
        assert_eq!(cmp("banana", "apple"), 2);
        assert_eq!(cmp("app", "apple"), 0);
        assert_eq!(cmp("", "a"), 0);
    }

    /// Every length up to twenty and every place the first difference can
    /// be, either side of each eight-byte word, with the bytes whose sign
    /// a signed comparison would get wrong.
    #[test]
    fn byte_order_is_the_slice_order() {
        let mut all: Vec<Vec<u8>> = Vec::new();
        for len in 0..=20usize {
            let base: Vec<u8> = (0..len).map(|i| b'a' + (i % 26) as u8).collect();
            for at in 0..len {
                for b in [0x00, b'A', b'z', 0x7f, 0x80, 0xff] {
                    let mut v = base.clone();
                    v[at] = b;
                    all.push(v);
                }
            }
            all.push(base);
        }
        for a in &all {
            for b in &all {
                assert_eq!(byte_order(a, b), a.cmp(b), "{a:?} against {b:?}");
            }
        }
    }

    #[test]
    fn an_empty_needle_is_found_at_the_start() {
        assert_eq!(find(b"abc", b""), Some(0));
        assert_eq!(find(b"", b""), Some(0));
        assert_eq!(find(b"abc", b"c"), Some(2));
        assert_eq!(find(b"abc", b"d"), None);
        assert_eq!(find(b"abcabd", b"abd"), Some(3));
        assert_eq!(find(b"aaaaaaaaaaaaaaaaab", b"ab"), Some(16));
        assert_eq!(find(b"ab", b"abc"), None);
    }

    /// A split's pieces are views, each holding a reference to the block,
    /// taken in one update for the lot.
    #[test]
    fn a_split_takes_one_reference_per_non_empty_piece() {
        let s = BuriStr::copy_from(b"a,b,,c");
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: both ranges are readable and `out` is writable.
        unsafe {
            buri_rt_str_split(
                s.base,
                s.ptr,
                s.len,
                std::ptr::null_mut(),
                b",".as_ptr(),
                1,
                &raw mut out,
            )
        };
        assert_eq!(out.len, 4);
        // SAFETY: `s.base` is live.
        assert_eq!(
            unsafe { crate::memory::buri_rt_rc(s.base) },
            1 + 3,
            "a, b and c; the empty piece holds none"
        );
        for i in 0..out.len as usize {
            // SAFETY: four pieces were written there.
            let piece = unsafe { out.ptr.cast::<BuriStr>().add(i).read() };
            if !piece.base.is_null() {
                // SAFETY: the piece's reference, given back.
                unsafe { crate::memory::buri_rt_decref(piece.base, None) };
            }
        }
        // SAFETY: the spine and the string, each held once.
        unsafe {
            crate::memory::buri_rt_free(out.ptr);
            assert_eq!(crate::memory::buri_rt_rc(s.base), 1);
            crate::memory::buri_rt_free(s.base);
        }
    }

    /// The jumping search answers what trying every offset answers.
    #[test]
    fn the_search_agrees_with_trying_every_offset() {
        let naive = |h: &[u8], n: &[u8]| {
            (0..=h.len().saturating_sub(n.len())).find(|&i| h[i..].starts_with(n))
        };
        let mut s: u64 = 0x1234_5678_9ABC_DEF1;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for _ in 0..200_000 {
            let len = (next() % 40) as usize;
            // Three letters plus a high byte, so matches and near-misses are common.
            let pick = |r: u64| [b'a', b'b', b'c', 0xE2][(r % 4) as usize];
            let h: Vec<u8> = (0..len).map(|_| pick(next())).collect();
            let nlen = 1 + (next() % 4) as usize;
            let n: Vec<u8> = (0..nlen).map(|_| pick(next())).collect();
            let want = if n.len() > h.len() {
                None
            } else {
                naive(&h, &n)
            };
            assert_eq!(find(&h, &n), want, "{h:?} {n:?}");
            assert_eq!(memchr(n[0], &h), h.iter().position(|&b| b == n[0]));
        }
    }

    /// One concatenation per step onto a uniquely-owned string reallocates
    /// O(log n) times, and the bytes are right across every seam.
    ///
    /// The growth policy, asserted where the policy lives. The backend-side
    /// half — that the *call* is emitted at all — is
    /// `cli/tests/native/stencil.rs`.
    #[test]
    fn a_unique_concat_appends_in_place() {
        // The in-place licence is `buri_rt_unique_cap`'s, and it is refused
        // for a marked block — so this case and any case that sets the
        // marking latch must not run at once. `memory::latch` names both
        // sides of that rule.
        let _latch = crate::memory::latch();
        let mut acc = BuriStr::empty();
        let (bp, bl) = borrowed("xy");
        let mut allocations = 0u32;
        for _ in 0..1000 {
            let mut out = BuriStr::empty();
            // SAFETY: `acc` is this test's only reference, which the join
            // takes, and "xy" is live.
            unsafe {
                buri_rt_str_concat(
                    acc.base,
                    acc.ptr,
                    acc.len,
                    std::ptr::null_mut(),
                    bp,
                    bl,
                    &raw mut out,
                );
            }
            if out.base != acc.base {
                allocations += 1;
            }
            acc = out;
        }
        assert_eq!(acc.len & BURI_RT_STR_LEN_MASK, 2000);
        assert_eq!(acc.len & BURI_RT_STR_ASCII, BURI_RT_STR_ASCII);
        // SAFETY: the block holds the two thousand bytes just written.
        assert!(
            unsafe { acc.bytes() }
                .iter()
                .eq(b"xy".iter().cycle().take(2000))
        );
        assert!(
            allocations <= 20,
            "a thousand concatenations allocated {allocations} times"
        );
        // SAFETY: the last reference.
        unsafe { crate::memory::buri_rt_free(acc.base) };
    }

    /// A block a second value still holds is not one to write into: the count
    /// is above one, so both concatenations copy and the shared string keeps
    /// its own length.
    #[test]
    fn a_shared_concat_copies() {
        let (sp, sl) = borrowed("abcd");
        let mut base = BuriStr::empty();
        // SAFETY: "abcd" is live for the length of the test.
        unsafe {
            buri_rt_str_concat(
                std::ptr::null_mut(),
                sp,
                sl,
                std::ptr::null_mut(),
                sp,
                sl,
                &raw mut base,
            );
            buri_rt_incref(base.base);
        }
        let (op, ol) = borrowed("-one");
        let (tp, tl) = borrowed("-two");
        let mut a = BuriStr::empty();
        let mut b = BuriStr::empty();
        // SAFETY: `base` holds two references, so neither call may append.
        // Each call takes a third, which it gives back once it has copied.
        unsafe {
            buri_rt_incref(base.base);
            buri_rt_str_concat(
                base.base,
                base.ptr,
                base.len,
                std::ptr::null_mut(),
                op,
                ol,
                &raw mut a,
            );
            buri_rt_incref(base.base);
            buri_rt_str_concat(
                base.base,
                base.ptr,
                base.len,
                std::ptr::null_mut(),
                tp,
                tl,
                &raw mut b,
            );
        }
        assert_ne!(a.base, base.base, "a shared block took the in-place path");
        assert_ne!(b.base, base.base, "a shared block took the in-place path");
        // SAFETY: all three describe live blocks.
        unsafe {
            assert_eq!(base.bytes(), b"abcdabcd");
            assert_eq!(a.bytes(), b"abcdabcd-one");
            assert_eq!(b.bytes(), b"abcdabcd-two");
            crate::memory::buri_rt_free(a.base);
            crate::memory::buri_rt_free(b.base);
            crate::memory::buri_rt_decref(base.base, None);
            crate::memory::buri_rt_free(base.base);
        }
    }

    /// The ASCII flag is the conjunction, and a view that starts inside its
    /// block still has to fit the whole result.
    #[test]
    fn the_ascii_flag_is_the_conjunction_of_both_halves() {
        let (ap, al) = borrowed("ab");
        let (wp, wl) = borrowed("\u{1f600}");
        let mut mixed = BuriStr::empty();
        let mut plain = BuriStr::empty();
        // SAFETY: both literals are live for the length of the test.
        unsafe {
            buri_rt_str_concat(
                std::ptr::null_mut(),
                ap,
                al,
                std::ptr::null_mut(),
                wp,
                wl,
                &raw mut mixed,
            );
            buri_rt_str_concat(
                std::ptr::null_mut(),
                ap,
                al,
                std::ptr::null_mut(),
                ap,
                al,
                &raw mut plain,
            );
        }
        assert_eq!(mixed.len & BURI_RT_STR_ASCII, 0);
        assert_eq!(plain.len & BURI_RT_STR_ASCII, BURI_RT_STR_ASCII);
        // SAFETY: both are live blocks this test owns.
        unsafe {
            assert_eq!(mixed.bytes(), "ab\u{1f600}".as_bytes());
            crate::memory::buri_rt_free(mixed.base);
            crate::memory::buri_rt_free(plain.base);
        }
    }

    #[test]
    fn str_chars_handles_empty_ascii_utf8_and_invalid_bytes() {
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // Empty
        let (ep, el) = borrowed("");
        unsafe { buri_rt_str_chars(std::ptr::null_mut(), ep, el, &raw mut out) };
        assert!(out.ptr.is_null());
        assert_eq!(out.len, 0);

        // ASCII fast path (bit 63 set)
        let (ap, al) = borrowed("abc");
        unsafe { buri_rt_str_chars(std::ptr::null_mut(), ap, al, &raw mut out) };
        assert_eq!(out.len, 3);
        let got = unsafe { std::slice::from_raw_parts(out.ptr.cast::<u32>(), 3) };
        assert_eq!(got, &['a' as u32, 'b' as u32, 'c' as u32]);
        unsafe { crate::memory::buri_rt_free(out.ptr) };

        // Multi-byte UTF-8
        let (up, ul) = borrowed("aé漢😀");
        unsafe { buri_rt_str_chars(std::ptr::null_mut(), up, ul, &raw mut out) };
        assert_eq!(out.len, 4);
        let got = unsafe { std::slice::from_raw_parts(out.ptr.cast::<u32>(), 4) };
        assert_eq!(got, &['a' as u32, 'é' as u32, '漢' as u32, '😀' as u32]);
        unsafe { crate::memory::buri_rt_free(out.ptr) };

        // Invalid UTF-8 byte sequence becomes U+FFFD
        let bad = [b'a', 0xFF, b'b'];
        unsafe {
            buri_rt_str_chars(
                std::ptr::null_mut(),
                bad.as_ptr(),
                bad.len() as u64,
                &raw mut out,
            )
        };
        assert_eq!(out.len, 3);
        let got = unsafe { std::slice::from_raw_parts(out.ptr.cast::<u32>(), 3) };
        assert_eq!(
            got,
            &['a' as u32, char::REPLACEMENT_CHARACTER as u32, 'b' as u32]
        );
        unsafe { crate::memory::buri_rt_free(out.ptr) };
    }

    #[test]
    fn str_from_chars_handles_empty_single_ascii_multi_ascii_utf8_and_invalid() {
        let mut out = BuriStr::empty();

        // Empty (0 count & null ptr)
        unsafe { buri_rt_str_from_chars(std::ptr::null(), 0, &raw mut out) };
        assert!(out.base.is_null());
        assert_eq!(unsafe { out.bytes() }, b"");
        assert_eq!(out.len, BURI_RT_STR_ASCII);

        // Null ptr with non-zero count
        unsafe { buri_rt_str_from_chars(std::ptr::null(), 2, &raw mut out) };
        assert!(out.base.is_null());
        assert_eq!(unsafe { out.bytes() }, b"");

        // 1-char ASCII fast path: immortal static view, zero allocation
        let one_ascii = ['Z' as u32];
        unsafe { buri_rt_str_from_chars(one_ascii.as_ptr().cast(), 1, &raw mut out) };
        assert!(out.base.is_null());
        assert!(!out.ptr.is_null());
        assert_eq!(out.len, 1 | BURI_RT_STR_ASCII);
        assert_eq!(unsafe { out.bytes() }, b"Z");

        // 1-char non-ASCII: allocated, ASCII flag clear
        let one_utf8 = ['é' as u32];
        unsafe { buri_rt_str_from_chars(one_utf8.as_ptr().cast(), 1, &raw mut out) };
        assert!(!out.base.is_null());
        assert_eq!(out.len & BURI_RT_STR_ASCII, 0);
        assert_eq!(unsafe { out.bytes() }, "é".as_bytes());
        unsafe { crate::memory::buri_rt_free(out.base) };

        // Multi-char ASCII: single allocation, ASCII flag set
        let multi_ascii = ['h' as u32, 'i' as u32, '!' as u32];
        unsafe { buri_rt_str_from_chars(multi_ascii.as_ptr().cast(), 3, &raw mut out) };
        assert!(!out.base.is_null());
        assert_eq!(out.len, 3 | BURI_RT_STR_ASCII);
        assert_eq!(unsafe { out.bytes() }, b"hi!");
        unsafe { crate::memory::buri_rt_free(out.base) };

        // Multi-char mixed UTF-8 + invalid surrogate scalar
        let mixed = ['a' as u32, '漢' as u32, 0xD800, '😀' as u32];
        unsafe { buri_rt_str_from_chars(mixed.as_ptr().cast(), 4, &raw mut out) };
        assert!(!out.base.is_null());
        assert_eq!(out.len & BURI_RT_STR_ASCII, 0);
        assert_eq!(unsafe { out.bytes() }, "a漢\u{FFFD}😀".as_bytes());
        unsafe { crate::memory::buri_rt_free(out.base) };
    }

    #[test]
    fn words_splits_on_js_whitespace_for_ascii_and_unicode() {
        let run = |input: &str| -> Vec<String> {
            let owned = crate::str_of(input);
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `owned` is a live block, and `out` is writable.
            unsafe { buri_rt_str_words(owned.base, owned.ptr, owned.len, &raw mut out) };
            let mut res = Vec::with_capacity(out.len as usize);
            for i in 0..out.len as usize {
                // SAFETY: `out.ptr` holds `out.len` `BuriStr` elements.
                let el = unsafe { &*out.ptr.add(i * size_of::<BuriStr>()).cast::<BuriStr>() };
                // SAFETY: each element is a live view into `owned.base`.
                res.push(String::from_utf8_lossy(unsafe { el.bytes() }).into_owned());
                // SAFETY: release the element's reference to `owned.base`.
                unsafe { buri_rt_decref(el.base, None) };
            }
            if !out.ptr.is_null() {
                // SAFETY: `out.ptr` is the spine allocated by `buri_rt_str_words`.
                unsafe { crate::memory::buri_rt_free(out.ptr) };
            }
            // SAFETY: release our original reference to `owned.base`.
            unsafe { buri_rt_decref(owned.base, None) };
            res
        };
        assert_eq!(run(""), Vec::<String>::new());
        assert_eq!(run("   \t\n\r\x0b\x0c  "), Vec::<String>::new());
        assert_eq!(
            run("  one  two\tthree\nfour  "),
            vec!["one", "two", "three", "four"]
        );
        assert_eq!(
            run("a\u{3000}b\u{a0}c\u{feff}d\u{85}e\u{200b}f"),
            vec!["a", "b", "c", "d\u{85}e\u{200b}f"]
        );
        let many: String = (0..25).map(|i| format!("w{i} ")).collect();
        let got = run(&many);
        assert_eq!(got.len(), 25);
        assert_eq!(got.first().map(String::as_str), Some("w0"));
        assert_eq!(got.last().map(String::as_str), Some("w24"));
    }
}
