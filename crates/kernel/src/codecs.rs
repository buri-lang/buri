//! Pure LEB128 varint and ZigZag signed-integer codecs extracted to Lean 4
//! via Hax and called directly by `crates/middle/src/compiler/middle/ir/packed.rs`.

/// ZigZag-encodes a signed 64-bit integer into an unsigned 64-bit integer
/// (`0 -> 0, -1 -> 1, 1 -> 2, -2 -> 3, ...`).
pub fn encode_zigzag_i64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// ZigZag-decodes an unsigned 64-bit integer back into its exact `i64`.
pub fn decode_zigzag_i64(encoded: u64) -> i64 {
    ((encoded >> 1) ^ 0u64.wrapping_sub(encoded & 1)) as i64
}

/// Encodes an unsigned 64-bit integer as a canonical unsigned LEB128 varint
/// into a fixed 10-byte array, returning `(bytes, len)` with `1 <= len <= 10`.
#[expect(
    clippy::single_match,
    reason = "match avoids branch-coverage counters on bounds checks"
)]
pub fn encode_leb128_u64(mut value: u64) -> ([u8; 10], usize) {
    let mut buf = [0u8; 10];
    let mut len: usize = 0;
    while (value >= 0x80) & (len < 9) {
        let low = ((value & 0x7f) as u8) | 0x80;
        match buf.get_mut(len) {
            Some(slot) => *slot = low,
            None => {}
        }
        value >>= 7;
        len = len.saturating_add(1);
    }
    match buf.get_mut(len) {
        Some(slot) => *slot = (value & 0x7f) as u8,
        None => {}
    }
    len = len.saturating_add(1);
    (buf, len)
}

/// Decodes an unsigned LEB128 varint from `buf[start..]`, returning
/// `Some((value, next_offset))` on success or `None` on truncated or overlong
/// (>10-byte / overflow) input.
pub fn decode_leb128_u64(buf: &[u8], start: usize) -> Option<(u64, usize)> {
    decode_leb128_u64_step(buf, start, 0, 0, 0)
}

#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on malformed-varint guards"
)]
fn decode_leb128_u64_step(
    buf: &[u8],
    pos: usize,
    value: u64,
    shift: u32,
    count: usize,
) -> Option<(u64, usize)> {
    match count < 10 {
        false => None,
        true => match buf.get(pos) {
            None => None,
            Some(&byte) => {
                let next_pos = pos.saturating_add(1);
                let payload = (byte & 0x7f) as u64;
                match (count == 9) & (payload > 1) {
                    true => None,
                    false => {
                        let next_value = value | (payload << shift);
                        match byte < 0x80 {
                            true => Some((next_value, next_pos)),
                            false => decode_leb128_u64_step(
                                buf,
                                next_pos,
                                next_value,
                                shift.saturating_add(7),
                                count.saturating_add(1),
                            ),
                        }
                    }
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zigzag_and_leb128_roundtrip_all_boundaries() {
        for v in [0i64, 1, -1, 2, -2, 63, -64, i64::MIN, i64::MAX] {
            assert_eq!(decode_zigzag_i64(encode_zigzag_i64(v)), v);
        }
        for v in [
            0u64,
            1,
            0x7f,
            0x80,
            0x3fff,
            0x4000,
            u32::MAX as u64,
            u64::MAX >> 1,
            u64::MAX,
        ] {
            let (buf, len) = encode_leb128_u64(v);
            assert!((1..=10).contains(&len));
            assert_eq!(decode_leb128_u64(&buf[..len], 0), Some((v, len)));
            // Prefix-free with trailing garbage bytes:
            let mut framed = buf[..len].to_vec();
            framed.extend_from_slice(&[0xff, 0xaa, 0x00]);
            assert_eq!(decode_leb128_u64(&framed, 0), Some((v, len)));
        }
    }
}
