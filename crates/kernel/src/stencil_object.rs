//! Pure Mach-O and ELF64 stencil object encoding and bounds-checking helpers
//! extracted to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/{elf,object,elfobj,machobj}.rs`.

/// Maximum non-negative addend encodable in an `ARM64_RELOC_ADDEND` 24-bit
/// signed `r_symbolnum` field (`2^23 - 1`).
pub const MAX_MACHO_ADDEND: i64 = 0x007f_ffff;

/// Encodes the 32-bit `r_info` word of a Mach-O `relocation_info` entry:
/// - bits `0..23`: `symbol_num` (`< 2^24`)
/// - bit `24`: `pcrel`
/// - bits `25..26`: `length` (`< 4`)
/// - bit `27`: `extern_`
/// - bits `28..31`: `kind` (`< 16`)
///
/// Returns `None` if any field exceeds its bit-width, guaranteeing zero
/// bitfield aliasing.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counters on bitfield bounds"
)]
pub fn encode_macho_reloc_info(
    symbol_num: u32,
    pcrel: bool,
    length: u32,
    extern_: bool,
    kind: u32,
) -> Option<u32> {
    match (symbol_num >= (1u32 << 24)) | (length >= 4) | (kind >= 16) {
        true => None,
        false => {
            let pcrel_bit: u32 = match pcrel {
                true => 1,
                false => 0,
            };
            let extern_bit: u32 = match extern_ {
                true => 1,
                false => 0,
            };
            Some(
                symbol_num | (pcrel_bit << 24) | (length << 25) | (extern_bit << 27) | (kind << 28),
            )
        }
    }
}

/// Returns `true` iff `addend` lies in `0..=MAX_MACHO_ADDEND`, the non-negative
/// range an `ARM64_RELOC_ADDEND` 24-bit signed field carries without sign
/// inversion or truncation.
#[inline]
#[expect(
    clippy::manual_range_contains,
    reason = "bitwise & avoids branch-coverage counters and Hax RangeInclusive extraction"
)]
pub fn fits_macho_addend(addend: i64) -> bool {
    (addend >= 0) & (addend <= MAX_MACHO_ADDEND)
}

/// Encodes the 64-bit `r_info` word of an `Elf64_Rela` entry:
/// upper 32 bits = `sym`, lower 32 bits = `r_type`.
#[inline]
pub fn encode_elf64_rela_info(sym: u32, r_type: u32) -> u64 {
    ((sym as u64) << 32) | (r_type as u64)
}

/// Validates a table span starting at `offset` with `count` entries of
/// `entry_size` bytes against `file_len`, preventing multiplication/addition
/// overflow and guaranteeing `start + size <= file_len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counter on table bounds"
)]
pub fn checked_table_span(
    offset: u64,
    count: u64,
    entry_size: u64,
    file_len: usize,
) -> Option<(usize, usize)> {
    let size = count.checked_mul(entry_size)?;
    let end = offset.checked_add(size)?;
    match end <= (file_len as u64) {
        true => Some((offset as usize, size as usize)),
        false => None,
    }
}

/// Advances a Mach-O load-command cursor from `pos` by `cmdsize` bytes within
/// `end`, enforcing `cmdsize >= 8` (minimum load command header size) and
/// `pos + cmdsize <= end` for strict forward progress without overflow.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counters on Mach-O command step bounds"
)]
pub fn checked_macho_cmd_step(pos: usize, cmdsize: usize, end: usize) -> Option<usize> {
    match cmdsize < 8 {
        true => None,
        false => {
            let next = pos.checked_add(cmdsize)?;
            match next <= end {
                true => Some(next),
                false => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_macho_reloc_info_packs_disjoint_fields_and_rejects_overflow() {
        let word = encode_macho_reloc_info(0x12_3456, true, 3, true, 10).unwrap_or(0);
        assert_eq!(word & 0x00ff_ffff, 0x12_3456);
        assert_eq!((word >> 24) & 1, 1);
        assert_eq!((word >> 25) & 3, 3);
        assert_eq!((word >> 27) & 1, 1);
        assert_eq!((word >> 28) & 0xf, 10);

        let zero_flags = encode_macho_reloc_info(7, false, 2, false, 4).unwrap_or(0);
        assert_eq!(zero_flags & 0x00ff_ffff, 7);
        assert_eq!((zero_flags >> 24) & 1, 0);
        assert_eq!((zero_flags >> 25) & 3, 2);
        assert_eq!((zero_flags >> 27) & 1, 0);
        assert_eq!((zero_flags >> 28) & 0xf, 4);

        assert_eq!(encode_macho_reloc_info(1 << 24, false, 2, true, 2), None);
        assert_eq!(encode_macho_reloc_info(0, false, 4, true, 2), None);
        assert_eq!(encode_macho_reloc_info(0, false, 2, true, 16), None);
    }

    #[test]
    fn fits_macho_addend_checks_exact_24bit_signed_nonneg_bounds() {
        assert!(!fits_macho_addend(-1));
        assert!(fits_macho_addend(0));
        assert!(fits_macho_addend(MAX_MACHO_ADDEND));
        assert!(!fits_macho_addend(MAX_MACHO_ADDEND + 1));
    }

    #[test]
    fn encode_elf64_rela_info_packs_sym_and_type() {
        let info = encode_elf64_rela_info(0x1234_5678, 283);
        assert_eq!((info >> 32) as u32, 0x1234_5678);
        assert_eq!((info & 0xffff_ffff) as u32, 283);
    }

    #[test]
    fn checked_table_span_rejects_overflow_and_out_of_bounds() {
        assert_eq!(checked_table_span(64, 3, 64, 256), Some((64, 192)));
        assert_eq!(checked_table_span(64, 3, 64, 255), None);
        assert_eq!(checked_table_span(u64::MAX, 1, 1, usize::MAX), None);
        assert_eq!(checked_table_span(0, u64::MAX, 2, usize::MAX), None);
    }

    #[test]
    fn checked_macho_cmd_step_enforces_min_size_and_end() {
        assert_eq!(checked_macho_cmd_step(32, 0, 128), None);
        assert_eq!(checked_macho_cmd_step(32, 7, 128), None);
        assert_eq!(checked_macho_cmd_step(32, 8, 128), Some(40));
        assert_eq!(checked_macho_cmd_step(32, 96, 128), Some(128));
        assert_eq!(checked_macho_cmd_step(32, 97, 128), None);
        assert_eq!(checked_macho_cmd_step(usize::MAX - 4, 8, usize::MAX), None);
    }
}
