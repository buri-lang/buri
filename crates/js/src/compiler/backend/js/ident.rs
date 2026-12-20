//! How a byte reads in a JavaScript identifier, for the printer and for
//! `runtime_text`, which `build.rs` includes too.

/// What `b` is to an identifier: [`IDENT_START`] for a byte that can begin
/// one, `1` for a digit, which can only continue it, and `0` for anything else.
#[inline]
pub fn ident_byte(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => 1,
        b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => IDENT_START,
        _ => 0,
    }
}

pub const IDENT_START: u8 = 2;
