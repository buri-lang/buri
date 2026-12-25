//! Pure SHA-256 bit-mixing primitives, padding math, length-prefixed framing,
//! and action-key validation extracted to Lean 4 via Hax and called directly
//! by `crates/hash/src/build/{sha256,action_key}.rs`.

/// Whether `byte` is an ASCII hexadecimal digit (`0-9`, `a-f`, or `A-F`).
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
pub fn is_ascii_hex_byte(byte: u8) -> bool {
    ((byte >= b'0') & (byte <= b'9'))
        | ((byte >= b'a') & (byte <= b'f'))
        | ((byte >= b'A') & (byte <= b'F'))
}

/// Validates a 64-byte hex-encoded SHA-256 action key.
pub fn is_valid_action_key(bytes: &[u8]) -> bool {
    let mut ok = bytes.len() == 64;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        ok &= is_ascii_hex_byte(byte);
        idx = idx.saturating_add(1);
    }
    ok
}

/// FIPS 180-4 `Ch(x, y, z) = (x & y) ^ (!x & z)`.
pub fn sha256_ch(x: u32, y: u32, z: u32) -> u32 {
    (x & y) ^ ((!x) & z)
}

/// FIPS 180-4 `Maj(x, y, z) = (x & y) ^ (x & z) ^ (y & z)`.
pub fn sha256_maj(x: u32, y: u32, z: u32) -> u32 {
    (x & y) ^ (x & z) ^ (y & z)
}

/// FIPS 180-4 `Sigma0(x) = ROTR^2(x) ^ ROTR^13(x) ^ ROTR^22(x)`.
pub fn sha256_big_sigma0(x: u32) -> u32 {
    x.rotate_right(2) ^ x.rotate_right(13) ^ x.rotate_right(22)
}

/// FIPS 180-4 `Sigma1(x) = ROTR^6(x) ^ ROTR^11(x) ^ ROTR^25(x)`.
pub fn sha256_big_sigma1(x: u32) -> u32 {
    x.rotate_right(6) ^ x.rotate_right(11) ^ x.rotate_right(25)
}

/// FIPS 180-4 `sigma0(x) = ROTR^7(x) ^ ROTR^18(x) ^ SHR^3(x)`.
pub fn sha256_small_sigma0(x: u32) -> u32 {
    x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3)
}

/// FIPS 180-4 `sigma1(x) = ROTR^17(x) ^ ROTR^19(x) ^ SHR^10(x)`.
pub fn sha256_small_sigma1(x: u32) -> u32 {
    x.rotate_right(17) ^ x.rotate_right(19) ^ (x >> 10)
}

/// Number of zero padding bytes needed after appending `0x80` so the buffer
/// sits at offset `56 mod 64` before the 8-byte big-endian bit length.
///
/// Precondition: `buffered_after_0x80 < 64`.
pub fn sha256_pad_zero_count(buffered_after_0x80: usize) -> usize {
    let rem = buffered_after_0x80 & 63;
    120usize.wrapping_sub(rem) & 63
}

/// Encodes a 64-bit length as 8 little-endian bytes (matches `Sha256::field`).
pub fn encode_u64_le(value: u64) -> [u8; 8] {
    [
        (value & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        ((value >> 16) & 0xff) as u8,
        ((value >> 24) & 0xff) as u8,
        ((value >> 32) & 0xff) as u8,
        ((value >> 40) & 0xff) as u8,
        ((value >> 48) & 0xff) as u8,
        ((value >> 56) & 0xff) as u8,
    ]
}

/// Decodes 8 little-endian bytes back into a `u64`.
pub fn decode_u64_le(bytes: [u8; 8]) -> u64 {
    (bytes[0] as u64)
        | ((bytes[1] as u64) << 8)
        | ((bytes[2] as u64) << 16)
        | ((bytes[3] as u64) << 24)
        | ((bytes[4] as u64) << 32)
        | ((bytes[5] as u64) << 40)
        | ((bytes[6] as u64) << 48)
        | ((bytes[7] as u64) << 56)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_key_and_sha256_primitives_work() {
        assert!(is_valid_action_key(&[b'a'; 64]));
        assert!(!is_valid_action_key(&[b'a'; 63]));
        assert!(!is_valid_action_key(&[b'g'; 64]));

        for buffered in 0..64 {
            let zeros = sha256_pad_zero_count(buffered);
            assert!(zeros < 64);
            assert_eq!((buffered + zeros) % 64, 56);
        }

        let sample = 0x0123_4567_89ab_cdefu64;
        assert_eq!(decode_u64_le(encode_u64_le(sample)), sample);
    }
}
