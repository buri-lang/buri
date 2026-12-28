//! Pure BAM2 CSR archive-index hashing, bucketing, CSR header validation, and
//! checked section-span arithmetic extracted to Lean 4 via Hax and called
//! directly by `cli/src/build/members.rs`.

/// FNV-1a 64-bit offset basis.
pub const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime multiplier.
pub const FNV1A_PRIME: u64 = 0x0100_0000_01b3;

/// Computes the 64-bit FNV-1a hash of `bytes`.
#[inline]
#[expect(
    clippy::while_let_loop,
    reason = "avoid uncovered branch-coverage counters on loop condition"
)]
pub fn fnv_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = FNV1A_OFFSET_BASIS;
    let mut i: usize = 0;
    loop {
        let b = match bytes.get(i) {
            Some(&b) => b,
            None => break,
        };
        h = (h ^ (b as u64)).wrapping_mul(FNV1A_PRIME);
        i = i.saturating_add(1);
    }
    h
}

/// Computes the bucket index for `hash` in a power-of-two bucket table of size
/// `buckets`, taking the top `log2(buckets)` bits of `hash` (preserving sort
/// order on `hash`).
///
/// For any `buckets > 0`, the returned index is guaranteed strictly `< buckets`.
/// Returns `0` when `buckets <= 1` or `buckets` is not a power of two.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn bucket_of(hash: u64, buckets: usize) -> usize {
    match (buckets <= 1) | ((buckets & buckets.wrapping_sub(1)) != 0) {
        true => 0,
        false => {
            let mut b = buckets;
            let mut bits: u32 = 0;
            loop {
                match b > 1 {
                    true => {
                        b >>= 1;
                        bits = bits.wrapping_add(1);
                    }
                    false => break,
                }
            }
            let shift = 64u32.wrapping_sub(bits) & 63;
            ((hash >> shift) as usize) & buckets.wrapping_sub(1)
        }
    }
}

/// Reads a little-endian `u32` at byte offset `at` in `bytes`, returning `None`
/// if `at + 4` overflows or exceeds `bytes.len()`.
#[inline]
pub fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    let b0 = *bytes.get(at)? as u32;
    let b1 = *bytes.get(at.checked_add(1)?)? as u32;
    let b2 = *bytes.get(at.checked_add(2)?)? as u32;
    let b3 = *bytes.get(at.checked_add(3)?)? as u32;
    Some(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24))
}

/// Verifies that a CSR offset table `heads` is valid for an edge table of
/// length `edge_count`:
/// - `heads` is non-empty,
/// - `heads[0] == 0`,
/// - `heads` is monotonically non-decreasing (`heads[i] <= heads[i + 1]`), and
/// - `(heads[heads.len() - 1] as usize) <= edge_count`.
#[inline(never)]
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    reason = "avoid short-circuit/if/while-let branch coverage gaps"
)]
pub fn verify_csr_heads(heads: &[u32], edge_count: usize) -> bool {
    let first = match heads.first() {
        Some(&v) => v,
        None => return false,
    };
    match first != 0 {
        true => return false,
        false => {}
    }
    let mut prev: u32 = 0;
    let mut i: usize = 1;
    loop {
        let curr = match heads.get(i) {
            Some(&curr) => curr,
            None => break,
        };
        match curr < prev {
            true => return false,
            false => {}
        }
        prev = curr;
        i = i.saturating_add(1);
    }
    (prev as usize) <= edge_count
}

/// Verifies that a raw little-endian `u32` byte slice `heads_le` encodes a
/// valid CSR offset table for an edge table of length `edge_count` with zero
/// heap allocations.
#[inline(never)]
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    reason = "avoid short-circuit/if/while-let branch coverage gaps"
)]
pub fn verify_csr_heads_le(heads_le: &[u8], edge_count: usize) -> bool {
    match (heads_le.len() & 3) != 0 {
        true => return false,
        false => {}
    }
    let first = match read_u32_le(heads_le, 0) {
        Some(v) => v,
        None => return false,
    };
    match first != 0 {
        true => return false,
        false => {}
    }
    let mut prev: u32 = 0;
    let mut at: usize = 4;
    loop {
        let curr = match read_u32_le(heads_le, at) {
            Some(curr) => curr,
            None => break,
        };
        match curr < prev {
            true => return false,
            false => {}
        }
        prev = curr;
        at = at.saturating_add(4);
    }
    (prev as usize) <= edge_count
}

/// Computes overflow-free byte slice bounds `(start, end)` for a BAM2 section
/// starting at `offset` with `count` elements of `elem_size` bytes each inside
/// a buffer of length `total_len`.
///
/// Returns `Some((offset, end))` iff `count * elem_size` and
/// `offset + count * elem_size` do not overflow `usize` and `end <= total_len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn checked_bam2_span(
    offset: usize,
    count: usize,
    elem_size: usize,
    total_len: usize,
) -> Option<(usize, usize)> {
    let byte_len = count.checked_mul(elem_size)?;
    let end = offset.checked_add(byte_len)?;
    match end <= total_len {
        true => Some((offset, end)),
        false => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_hash_matches_known_vectors() {
        assert_eq!(fnv_hash(b""), FNV1A_OFFSET_BASIS);
        assert_eq!(fnv_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv_hash(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn bucket_of_stays_in_bounds_and_preserves_order() {
        assert_eq!(bucket_of(u64::MAX, 0), 0);
        assert_eq!(bucket_of(u64::MAX, 1), 0);
        assert_eq!(bucket_of(u64::MAX, 3), 0);
        assert_eq!(bucket_of(0, 4096), 0);
        assert_eq!(bucket_of(u64::MAX, 4096), 4095);
        assert_eq!(bucket_of(1u64 << 52, 4096), 1);
        assert_eq!(bucket_of(0xabcd_0000_0000_0000, 4096), 0xabc);
        for shift in 0..16 {
            let buckets = 1usize << shift;
            for h in [0u64, 1, 0x1234_5678_9abc_def0, u64::MAX] {
                assert!(bucket_of(h, buckets) < buckets);
            }
        }
    }

    #[test]
    fn read_u32_le_checks_bounds_and_overflow() {
        let bytes = [0x78u8, 0x56, 0x34, 0x12];
        assert_eq!(read_u32_le(&bytes, 0), Some(0x1234_5678));
        assert_eq!(read_u32_le(&bytes, 1), None);
        assert_eq!(read_u32_le(&bytes[..2], 0), None);
        assert_eq!(read_u32_le(&bytes[..1], 0), None);
        assert_eq!(read_u32_le(&[], 0), None);
        assert_eq!(read_u32_le(&bytes, usize::MAX), None);
        assert_eq!(read_u32_le(&bytes, usize::MAX - 1), None);
        assert_eq!(read_u32_le(&bytes, usize::MAX - 2), None);
    }

    #[test]
    fn verify_csr_heads_validates_monotone_and_bounds() {
        assert!(!verify_csr_heads(&[], 0));
        assert!(!verify_csr_heads(&[1], 10));
        assert!(verify_csr_heads(&[0], 0));
        assert!(verify_csr_heads(&[0, 0, 3, 3, 5], 5));
        assert!(verify_csr_heads(&[0, 2, 5], 8));
        assert!(!verify_csr_heads(&[0, 3, 2], 10));
        assert!(!verify_csr_heads(&[0, 2, 6], 5));
    }

    #[test]
    fn verify_csr_heads_le_validates_alignment_monotone_and_bounds() {
        assert!(!verify_csr_heads_le(&[], 0));
        assert!(!verify_csr_heads_le(&[0, 0, 0], 0));
        let encode = |xs: &[u32]| -> Vec<u8> {
            let mut out = Vec::new();
            for &x in xs {
                out.extend_from_slice(&x.to_le_bytes());
            }
            out
        };
        assert!(!verify_csr_heads_le(&encode(&[1]), 10));
        assert!(verify_csr_heads_le(&encode(&[0]), 0));
        assert!(verify_csr_heads_le(&encode(&[0, 1, 4, 4]), 4));
        assert!(!verify_csr_heads_le(&encode(&[0, 4, 3]), 10));
        assert!(!verify_csr_heads_le(&encode(&[0, 2, 5]), 4));
    }

    #[test]
    fn checked_bam2_span_checks_overflow_and_total_len() {
        assert_eq!(checked_bam2_span(0, 0, 12, 0), Some((0, 0)));
        assert_eq!(checked_bam2_span(4, 3, 12, 40), Some((4, 40)));
        assert_eq!(checked_bam2_span(4, 3, 12, 39), None);
        assert_eq!(checked_bam2_span(0, usize::MAX, 4, usize::MAX), None);
        assert_eq!(checked_bam2_span(usize::MAX, 1, 1, usize::MAX), None);
    }
}
