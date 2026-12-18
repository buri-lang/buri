//! `core/orderedmap`'s scan of one node's keys, at `Int` keys and at `Str`
//! keys: where a key belongs among keys in order, and whether it is there.
//!
//! The scan is `seek`'s in `orderedmap.buri`, answered the same way: from
//! `at`, the first key the sought one isn't above. A native build calls these
//! for `seek`'s `Int` and `Str` instances (`middle::use_runtime_seeks`),
//! because a node's scan is most of a lookup, and a debug build would run the
//! body a step at a time through the frame.

use crate::text::buri_rt_str_compare;
use crate::value::BuriStr;

/// `seek`'s answer, `(Int, Bool)` laid out as `middle::layout` lays a tuple
/// out: in declaration order with C's alignment.
#[repr(C)]
pub struct Sought {
    at: i64,
    found: bool,
}

/// The keys as a slice, from the list's two words.
///
/// # Safety
/// `ptr` holds `len` elements of `T`.
unsafe fn keys<'a, T>(ptr: *const T, len: u64) -> &'a [T] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller promises `len` elements at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, len as usize) }
}

/// The first place from `at` whose key `before` doesn't put the sought one
/// above, and whether that key is the sought one. An `at` outside the keys is
/// the answer, as `seek` reads no key there.
fn sought<T>(keys: &[T], at: i64, before: impl Fn(&T) -> std::cmp::Ordering) -> Sought {
    let from = usize::try_from(at).unwrap_or(usize::MAX);
    let first = keys
        .iter()
        .enumerate()
        .skip(from)
        .find_map(|(i, k)| match before(k) {
            std::cmp::Ordering::Greater => None,
            order => Some((i, order)),
        });
    match first {
        Some((i, order)) => Sought {
            at: i as i64,
            found: order == std::cmp::Ordering::Equal,
        },
        None => Sought {
            at: if from < keys.len() {
                keys.len() as i64
            } else {
                at
            },
            found: false,
        },
    }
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
    // SAFETY: forwarded.
    let keys = unsafe { keys(ptr, len) };
    let answer = sought(keys, at, |k| key.cmp(k));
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
    // SAFETY: forwarded.
    let keys = unsafe { keys(ptr, len) };
    let answer = sought(keys, at, |k| {
        // SAFETY: both are live `Str`s.
        match unsafe { buri_rt_str_compare(base, key, key_len, k.base, k.ptr, k.len) } {
            0 => std::cmp::Ordering::Less,
            1 => std::cmp::Ordering::Equal,
            _ => std::cmp::Ordering::Greater,
        }
    });
    // SAFETY: the caller promises `out`.
    unsafe { out.write(answer) };
}
