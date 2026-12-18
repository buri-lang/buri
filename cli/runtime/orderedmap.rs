//! `core/orderedmap`'s scan of one node's keys, at `Int` keys, at `Str` keys
//! and at struct keys of `Int`s alone or `Str`s alone: where a key belongs
//! among keys in order, and whether it is there.
//!
//! The scan is `seek`'s in `orderedmap.buri`, answered the same way: from
//! `at`, the first key the sought one isn't above. A native build calls these
//! for those instances of `seek` (`middle::use_runtime_seeks`),
//! because a node's scan is most of a lookup, and a debug build would run the
//! body a step at a time through the frame.

use crate::text::buri_rt_str_compare;
use crate::value::BuriStr;
use std::cmp::Ordering;

/// `seek`'s answer, `(Int, Bool)` laid out as `middle::layout` lays a tuple
/// out: in declaration order with C's alignment.
#[repr(C)]
pub struct Sought {
    at: i64,
    found: bool,
}

/// The first place from `at` among `len` keys whose key `before` doesn't put
/// the sought one above, and whether that key is the sought one. An `at`
/// outside the keys is the answer, as `seek` reads no key there.
fn sought(len: usize, at: i64, before: impl Fn(usize) -> Ordering) -> Sought {
    let from = usize::try_from(at).unwrap_or(usize::MAX);
    let first = (from..len).find_map(|i| match before(i) {
        Ordering::Greater => None,
        order => Some((i, order)),
    });
    match first {
        Some((i, order)) => Sought {
            at: i as i64,
            found: order == Ordering::Equal,
        },
        None => Sought {
            at: if from < len { len as i64 } else { at },
            found: false,
        },
    }
}

/// `Str.compare`'s answer for `a` against `b`.
///
/// # Safety
/// Both are live `Str`s.
// Inlined into each scan, where the loop around it is most of a lookup.
#[inline(always)]
unsafe fn str_order(a: &BuriStr, b: &BuriStr) -> Ordering {
    // SAFETY: the caller promises both.
    match unsafe { buri_rt_str_compare(a.base, a.ptr, a.len, b.base, b.ptr, b.len) } {
        0 => Ordering::Less,
        1 => Ordering::Equal,
        _ => Ordering::Greater,
    }
}

/// The scan of `len` keys of `width` fields each at `ptr` for the key at
/// `key`, fields compared by `order` a field after a field. The widths keys
/// most often have get a loop of their own, so a key of one field scans as a
/// plain list does.
///
/// # Safety
/// `ptr` holds `len` keys of `width` fields, and `key` points at one.
unsafe fn by_width<T>(
    width: usize,
    ptr: *const T,
    len: u64,
    key: *const T,
    at: i64,
    order: impl Fn(&T, &T) -> Ordering,
) -> Sought {
    // SAFETY: forwarded.
    unsafe {
        match width {
            1 => fixed::<T, 1>(ptr, len, key, at, order),
            2 => fixed::<T, 2>(ptr, len, key, at, order),
            _ => sought(len as usize, at, |i| {
                fields(ptr.add(i.wrapping_mul(width)), key, width, &order)
            }),
        }
    }
}

/// [`by_width`] at a width known here.
///
/// # Safety
/// As [`by_width`]'s.
unsafe fn fixed<T, const W: usize>(
    ptr: *const T,
    len: u64,
    key: *const T,
    at: i64,
    order: impl Fn(&T, &T) -> Ordering,
) -> Sought {
    // SAFETY: forwarded.
    sought(len as usize, at, |i| unsafe {
        fields(ptr.add(i.wrapping_mul(W)), key, W, &order)
    })
}

/// The order of the `width` fields at `key` against those at `other`: the
/// first that differ, as a derived `compare` answers.
///
/// # Safety
/// Both point at `width` fields.
#[inline(always)]
unsafe fn fields<T>(
    other: *const T,
    key: *const T,
    width: usize,
    order: &impl Fn(&T, &T) -> Ordering,
) -> Ordering {
    for f in 0..width {
        // SAFETY: the caller promises `width` fields at each.
        match unsafe { order(&*key.add(f), &*other.add(f)) } {
            Ordering::Equal => {}
            o => return o,
        }
    }
    Ordering::Equal
}

/// `seek` at `Int` keys: `(keys: [Int], key: Int, at: Int): (Int, Bool)`.
///
/// # Safety
/// `ptr` holds `len` `Int`s and `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_orderedmap_seek_int(
    ptr: *const i64,
    len: u64,
    key: i64,
    at: i64,
    out: *mut Sought,
) {
    // SAFETY: the caller promises `len` keys, and `sought` reads below it.
    let answer = sought(len as usize, at, |i| key.cmp(unsafe { &*ptr.add(i) }));
    // SAFETY: the caller promises `out`.
    unsafe { out.write(answer) };
}

/// `seek` at `Str` keys: `(keys: [Str], key: Str, at: Int): (Int, Bool)`,
/// each comparison `Str.compare`'s own.
///
/// # Safety
/// `ptr` holds `len` `Str`s, the key's words are a `Str`, and `out` is
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_orderedmap_seek_str(
    ptr: *const BuriStr,
    len: u64,
    base: *mut u8,
    key: *const u8,
    key_len: u64,
    at: i64,
    out: *mut Sought,
) {
    let key = BuriStr {
        base,
        ptr: key,
        len: key_len,
    };
    // SAFETY: the caller promises `len` live `Str`s, and `sought` reads
    // below it.
    let answer = sought(len as usize, at, |i| unsafe {
        str_order(&key, &*ptr.add(i))
    });
    // SAFETY: the caller promises `out`.
    unsafe { out.write(answer) };
}

/// `seek` at a struct key of `Int`s alone: `(keys: [K], key: K, at: Int):
/// (Int, Bool)`, the key read through its address and compared a field after
/// a field, as a derived `compare` compares them. `stride` is `K`'s, eight
/// bytes a field.
///
/// # Safety
/// `ptr` holds `len` keys of `stride` bytes, `key` points at one, and `out`
/// is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_orderedmap_seek_ints(
    ptr: *const i64,
    len: u64,
    key: *const i64,
    at: i64,
    stride: u64,
    _retain: *const u8,
    out: *mut Sought,
) {
    // SAFETY: forwarded.
    let answer = unsafe { by_width((stride / 8) as usize, ptr, len, key, at, |a, b| a.cmp(b)) };
    // SAFETY: the caller promises `out`.
    unsafe { out.write(answer) };
}

/// `seek` at a struct key of `Str`s alone, as [`buri_rt_orderedmap_seek_ints`]
/// is at `Int`s: each field compared as `Str.compare` compares it.
///
/// # Safety
/// `ptr` holds `len` keys of `stride` bytes, `key` points at one, and `out`
/// is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_orderedmap_seek_strs(
    ptr: *const BuriStr,
    len: u64,
    key: *const BuriStr,
    at: i64,
    stride: u64,
    _retain: *const u8,
    out: *mut Sought,
) {
    const STR: u64 = std::mem::size_of::<BuriStr>() as u64;
    let width = (stride / STR) as usize;
    // SAFETY: forwarded, and every field is a live `Str`.
    let answer = unsafe { by_width(width, ptr, len, key, at, |a, b| str_order(a, b)) };
    // SAFETY: the caller promises `out`.
    unsafe { out.write(answer) };
}
