//! Pure open-addressing table capacity and bounded linear-probing kernel
//! extracted to Lean 4 via Hax and called directly by
//! `cli/src/commands/lint.rs::Spellings`.

/// A single slot in an open-addressed identifier table keyed by `(start, end)`
/// byte offsets into a source buffer. An empty slot has `end == 0`.
#[cfg_attr(not(hax), derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SpanSlot {
    pub start: u32,
    pub end: u32,
    pub used: bool,
    pub seen: bool,
}

impl SpanSlot {
    pub const EMPTY: SpanSlot = SpanSlot {
        start: 0,
        end: 0,
        used: false,
        seen: false,
    };
}

/// Returns a power-of-two capacity strictly greater than `names` whenever
/// `names < 1 << (usize::BITS - 1)`, guaranteeing at least one empty slot so
/// open-addressing linear probing always terminates.
#[inline]
pub fn table_capacity(names: usize) -> usize {
    let min_slots = names.saturating_add(1);
    let mut cap: usize = 1;
    let mut growing = true;
    while growing && cap < min_slots {
        match cap.checked_add(cap) {
            Some(next) => cap = next,
            None => growing = false,
        }
    }
    cap
}

/// Maps a 64-bit hash key to an initial slot index in `0..cap` for a
/// power-of-two capacity `cap > 0`.
#[inline]
pub fn initial_slot(key: u64, cap: usize) -> usize {
    let mask = cap.saturating_sub(1);
    ((key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize) & mask
}

#[inline]
fn byte_eq_at(source: &[u8], start_idx: usize, name: &[u8], i: usize) -> bool {
    match name.get(i) {
        Some(&expected) => match source.get(start_idx.wrapping_add(i)) {
            Some(&actual) => actual == expected,
            None => false,
        },
        None => false,
    }
}

#[inline]
fn span_equals(source: &[u8], start: u32, end: u32, name: &[u8]) -> bool {
    let start_idx = start as usize;
    let end_idx = end as usize;
    if end_idx < start_idx {
        return false;
    }
    if end_idx.wrapping_sub(start_idx) != name.len() {
        return false;
    }
    let mut i: usize = 0;
    let mut eq = true;
    while eq && i < name.len() {
        eq = byte_eq_at(source, start_idx, name, i);
        i = i.saturating_add(1);
    }
    eq
}

/// Bounded linear probe for `name` starting from `start_slot` in `slots`.
///
/// Terminates in at most `slots.len()` steps and, when returning `Some(idx)`,
/// guarantees `idx < slots.len()`. Returns `None` if `slots` is empty or every
/// probed slot is occupied by a non-matching entry.
#[inline]
pub fn probe_slot(
    source: &[u8],
    slots: &[SpanSlot],
    name: &[u8],
    start_slot: usize,
) -> Option<usize> {
    let cap = slots.len();
    if cap == 0 {
        return None;
    }
    let mask = cap.saturating_sub(1);
    let mut at = start_slot & mask;
    let mut steps: usize = 0;
    let mut found: Option<usize> = None;
    let mut active = true;
    while active && steps < cap {
        match slots.get(at) {
            None => active = false,
            Some(slot) => {
                if slot.end == 0 || span_equals(source, slot.start, slot.end, name) {
                    found = Some(at);
                    active = false;
                } else {
                    at = at.wrapping_add(1) & mask;
                    steps = steps.saturating_add(1);
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_capacity_always_leaves_a_spare_slot() {
        for n in [0usize, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 64, 1024] {
            let cap = table_capacity(n);
            assert!(cap.is_power_of_two(), "cap={cap} for n={n}");
            assert!(cap > n, "cap={cap} must be strictly greater than n={n}");
        }
    }

    #[test]
    fn probe_slot_terminates_on_full_table_and_finds_existing_or_empty() {
        let source = b"alpha beta gamma delta";
        let full = [
            SpanSlot {
                start: 0,
                end: 5,
                used: true,
                seen: false,
            },
            SpanSlot {
                start: 6,
                end: 10,
                used: false,
                seen: false,
            },
            SpanSlot {
                start: 11,
                end: 16,
                used: true,
                seen: false,
            },
            SpanSlot {
                start: 17,
                end: 22,
                used: false,
                seen: false,
            },
        ];
        assert_eq!(probe_slot(source, &full, b"gamma", 0), Some(2));
        assert_eq!(probe_slot(source, &full, b"missing", 0), None);
        assert_eq!(probe_slot(source, &[], b"alpha", 0), None);
    }
}
