//! How a byte reads in a JavaScript identifier, for the printer and for
//! `runtime_text`, which `build.rs` includes too.

/// What `b` is to an identifier: [`IDENT_START`] for a byte that can begin
/// one, `1` for a digit, which can only continue it, and `0` for anything else.
#[inline]
pub fn ident_byte(b: u8) -> u8 {
    buri_kernel::js_mangle::ident_byte(b)
}

/// Whether `b` is any valid ASCII JavaScript identifier byte (`[A-Za-z0-9_$]`).
#[inline]
pub fn is_js_ident_byte(b: u8) -> bool {
    buri_kernel::js_escape::is_js_ident_byte(b)
}

pub const IDENT_START: u8 = buri_kernel::js_mangle::IDENT_START;
