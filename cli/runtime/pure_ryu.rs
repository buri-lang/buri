//! Pure Ryū exponent and table-index arithmetic shared directly between
//! `cli/runtime/ryu.rs` and `crates/kernel` (extracted to Lean 4 via Hax).

/// Length of Ryū's inverse power-of-5 table (`POW5_INV_SPLIT`).
pub const POW5_INV_TABLE_LEN: usize = 291;

/// Length of Ryū's forward power-of-5 table (`POW5_SPLIT`).
pub const POW5_FWD_TABLE_LEN: usize = 326;

/// `floor(log10(2^e))` for `0 <= e <= 1650`.
#[inline]
pub fn log10_pow2(e: i32) -> u32 {
    (e as u32).wrapping_mul(78_913) >> 18
}

/// `floor(log10(5^e))` for `0 <= e <= 2620`.
#[inline]
pub fn log10_pow5(e: i32) -> u32 {
    (e as u32).wrapping_mul(732_923) >> 20
}

/// `ceil(log2(5^e))`, or 1 at `e == 0`: the bit length of `5^e`.
#[inline]
pub fn pow5_bits(e: i32) -> i32 {
    (((e as u32).wrapping_mul(1_217_359) >> 19).wrapping_add(1)) as i32
}

/// Computes `e2` from an IEEE-754 `f64` biased exponent (`0 <= ieee_exponent <= 2046`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on subnormal exponent check"
)]
pub fn ieee_e2(ieee_exponent: i32) -> i32 {
    let base = match ieee_exponent == 0 {
        true => 1,
        false => ieee_exponent,
    };
    base.wrapping_sub(1077)
}

/// Inverse-table index `q` for `e2 >= 0` (`q = log10_pow2(e2) - (e2 > 3)`).
/// Proven `< POW5_INV_TABLE_LEN` (291) for every finite `f64` exponent (`0 <= e2 <= 970`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on Ryū index adjustment"
)]
pub fn ryu_inv_index(e2: i32) -> usize {
    let adj: u32 = match e2 > 3 {
        true => 1,
        false => 0,
    };
    log10_pow2(e2).wrapping_sub(adj) as usize
}

/// Forward-table index `i` for `e2 < 0` (`i = -e2 - (log10_pow5(-e2) - (-e2 > 1))`).
/// Proven `< POW5_FWD_TABLE_LEN` (326) for every finite `f64` exponent (`-1076 <= e2 <= -1`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on Ryū index adjustment"
)]
pub fn ryu_fwd_index(e2: i32) -> usize {
    let neg_e2 = e2.wrapping_neg();
    let adj: u32 = match neg_e2 > 1 {
        true => 1,
        false => 0,
    };
    let q = log10_pow5(neg_e2).wrapping_sub(adj) as i32;
    neg_e2.wrapping_sub(q) as usize
}

/// Safe lookup into a `[u64; 2]` Ryū power-of-5 table without `unsafe`.
#[inline]
pub fn ryu_table_lookup(table: &[[u64; 2]], idx: usize) -> [u64; 2] {
    match table.get(idx) {
        Some(&entry) => entry,
        None => [0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ryu_indices_cover_all_finite_f64_exponents_in_bounds() {
        let mut max_inv = 0usize;
        let mut max_fwd = 0usize;
        for ieee_exp in 0..0x7ff {
            let e2 = ieee_e2(ieee_exp);
            if e2 >= 0 {
                let idx = ryu_inv_index(e2);
                assert!(idx < POW5_INV_TABLE_LEN, "e2={e2}, idx={idx}");
                max_inv = max_inv.max(idx);
            } else {
                let idx = ryu_fwd_index(e2);
                assert!(idx < POW5_FWD_TABLE_LEN, "e2={e2}, idx={idx}");
                max_fwd = max_fwd.max(idx);
            }
        }
        assert_eq!(max_inv, POW5_INV_TABLE_LEN - 1);
        assert_eq!(max_fwd, POW5_FWD_TABLE_LEN - 1);
        assert_eq!(pow5_bits(0), 1);
        assert_eq!(ryu_table_lookup(&[[1, 2]], 0), [1, 2]);
        assert_eq!(ryu_table_lookup(&[[1, 2]], 1), [0, 0]);
    }
}
