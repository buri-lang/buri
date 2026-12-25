//! Pure value-layout and RC-header bit-packing algorithms extracted to Lean 4
//! via Hax and called directly by `middle::layout`.
//!
//! Keeping these functions total and loop-simple lets Hax translate them
//! verbatim into Lean 4 without certificates or fallback checkers.

/// Bit 63 of a heap block's `cap` word: shared across threads (atomic RC).
pub const CAP_SHARED_FLAG: u64 = 1u64 << 63;

/// Bit 62 of `cap`: block allocated inside a scoped arena.
pub const CAP_ARENA_FLAG: u64 = 1u64 << 62;

/// Bit 61 of `cap`: block is settled (out of every arena, recursively).
pub const CAP_SETTLED_FLAG: u64 = 1u64 << 61;

/// Mask isolating the usable payload byte count in the low 61 bits of `cap`.
pub const CAP_MASK: u64 = !(CAP_SHARED_FLAG | CAP_ARENA_FLAG | CAP_SETTLED_FLAG);

/// Sentinel reference count for immortal literals and interned constants.
pub const IMMORTAL: u64 = u64::MAX;

/// Rounds `offset` up to the next multiple of `align` (assuming `align` is a
/// power of two; returns `offset` unchanged when `align == 0`).
#[inline]
pub fn align_up(offset: u32, align: u32) -> u32 {
    match align.checked_sub(1) {
        Some(mask) => offset.saturating_add(mask) & !mask,
        None => offset,
    }
}

/// Output of laying out a record (struct, tuple, or context) in declaration
/// order using natural C alignment rules.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct RecordLayout {
    pub size: u32,
    pub align: u32,
    pub offsets: Vec<u32>,
}

/// Computes `(size, align, field_offsets)` for a slice of `(field_size, field_align)`
/// pairs in declaration order, with zero reordering.
#[inline(never)]
pub fn record_layout(fields: &[(u32, u32)]) -> RecordLayout {
    let mut end: u32 = 0;
    let mut align: u32 = 1;
    let mut offsets: Vec<u32> = Vec::with_capacity(fields.len());
    let mut idx: usize = 0;
    while let Some(&(field_size, field_align)) = fields.get(idx) {
        let placed = align_up(end, field_align);
        offsets.push(placed);
        end = placed.saturating_add(field_size);
        if field_align > align {
            align = field_align;
        }
        idx = idx.saturating_add(1);
    }
    let size = align_up(end, align);
    RecordLayout {
        size,
        align,
        offsets,
    }
}

/// Output of laying out a standard tagged enum (`tag ++ padding ++ payload`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct TaggedEnumLayout {
    pub size: u32,
    pub align: u32,
    pub payload_offset: u32,
}

/// Computes the overall size, alignment, and payload start offset for a tagged
/// enum given its tag `(tag_size, tag_align)` and max payload `(payload_size, payload_align)`.
#[inline(never)]
pub fn tagged_enum_layout(
    tag_size: u32,
    tag_align: u32,
    payload_size: u32,
    payload_align: u32,
) -> TaggedEnumLayout {
    let align = if tag_align >= payload_align {
        tag_align
    } else {
        payload_align
    };
    let payload_offset = align_up(tag_size, payload_align);
    let size = align_up(payload_offset.saturating_add(payload_size), align);
    TaggedEnumLayout {
        size,
        align,
        payload_offset,
    }
}

/// Packs a payload capacity (in the low 61 bits) and the three runtime flag
/// bits into a single 64-bit header `cap` word.
#[inline]
pub fn cap_pack(payload: u64, shared: bool, arena: bool, settled: bool) -> u64 {
    let mut word = payload & CAP_MASK;
    if shared {
        word |= CAP_SHARED_FLAG;
    }
    if arena {
        word |= CAP_ARENA_FLAG;
    }
    if settled {
        word |= CAP_SETTLED_FLAG;
    }
    word
}

/// Extracts the usable payload byte count from a header `cap` word.
#[inline]
pub fn cap_payload(word: u64) -> u64 {
    word & CAP_MASK
}

/// Tests whether a header `cap` word carries the multi-threaded shared mark.
#[inline]
pub fn cap_is_shared(word: u64) -> bool {
    (word & CAP_SHARED_FLAG) != 0
}

/// Tests whether a header `cap` word belongs to a scoped arena.
#[inline]
pub fn cap_is_arena(word: u64) -> bool {
    (word & CAP_ARENA_FLAG) != 0
}

/// Tests whether a header `cap` word is marked settled.
#[inline]
pub fn cap_is_settled(word: u64) -> bool {
    (word & CAP_SETTLED_FLAG) != 0
}

/// Saturating reference-count increment: `IMMORTAL` (`u64::MAX`) is a branchless
/// fixed point so static literals never wrap around to zero.
#[inline]
pub fn rc_saturating_inc(rc: u64) -> u64 {
    rc.saturating_add(1)
}

/// Reference-count decrement step returning `(new_rc, should_free)`.
/// `IMMORTAL` (`u64::MAX`) stays `IMMORTAL` and never triggers a free.
#[inline]
pub fn rc_dec_step(rc: u64) -> (u64, bool) {
    match rc == IMMORTAL {
        true => (IMMORTAL, false),
        false => match rc <= 1 {
            true => (0, rc == 1),
            false => (rc.wrapping_sub(1), false),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_layout_aligns_and_packs_in_order() {
        let layout = record_layout(&[(1, 1), (8, 8), (1, 1)]);
        assert_eq!(layout.align, 8);
        assert_eq!(layout.offsets, vec![0, 8, 16]);
        assert_eq!(layout.size, 24);
    }

    #[test]
    fn cap_pack_roundtrips_all_flags_and_payload() {
        let word = cap_pack(123_456, true, false, true);
        assert_eq!(cap_payload(word), 123_456);
        assert!(cap_is_shared(word));
        assert!(!cap_is_arena(word));
        assert!(cap_is_settled(word));
    }

    #[test]
    fn rc_immortal_never_wraps_or_frees() {
        assert_eq!(rc_saturating_inc(IMMORTAL), IMMORTAL);
        assert_eq!(rc_dec_step(IMMORTAL), (IMMORTAL, false));
        assert_eq!(rc_dec_step(1), (0, true));
        assert_eq!(rc_dec_step(2), (1, false));
    }
}
