//! Pure IPC wire framing codecs and NUL-delimited field validators extracted
//! to Lean 4 via Hax and called directly by `cli/src/build/{resident,launcher}.rs`.

/// Fixed byte length of a launcher `ASKED` request header (`1 + 8 + 4 + 4 + 4`).
pub const ASKED_LEN: usize = 21;

/// Fixed byte length of a launcher `TOLD` reply frame (`1 + 8 + 4 + 4 + 8 + 8`).
pub const TOLD_LEN: usize = 33;

/// Launcher request tag: start a test runner.
pub const TAG_START: u8 = 1;

/// Launcher request tag: kill a running test runner.
pub const TAG_KILL: u8 = 2;

/// Launcher reply tag: runner was started (or failed to start).
pub const TAG_STARTED: u8 = 1;

/// Launcher reply tag: runner exited.
pub const TAG_EXITED: u8 = 2;

/// Maximum valid 3-stream descriptor mask (`0b111` = stdin, stdout, stderr).
pub const MAX_FD_MASK: u8 = 7;

/// Returns `true` if `bytes` contains any NUL (`0x00`) byte.
#[inline]
pub fn contains_nul(bytes: &[u8]) -> bool {
    let mut found = false;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        found |= byte == 0;
        idx = idx.saturating_add(1);
    }
    found
}

/// Validates a single NUL-delimited field sent to the resident linker
/// (`cli/linker/resident.cpp`): returns `true` iff `bytes` contains no interior
/// NUL byte.
#[inline]
pub fn validate_resident_field(bytes: &[u8]) -> bool {
    !contains_nul(bytes)
}

/// Fixed 21-byte header of a launcher request (`cli/src/build/launcher.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct AskedHeader {
    pub tag: u8,
    pub id: u64,
    pub args: u32,
    pub vars: u32,
    pub fields_len: u32,
}

/// Fixed 33-byte reply frame from the launcher (`cli/src/build/launcher.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct ToldFrame {
    pub tag: u8,
    pub id: u64,
    pub pid: u32,
    pub code: i32,
    pub instructions: u64,
    pub cpu_ns: u64,
}

/// Returns `true` iff `fd_mask` only sets bits within the 3 standard streams
/// (`stdin`, `stdout`, `stderr`), i.e. `fd_mask <= 7`.
#[inline]
pub fn is_valid_fd_mask(fd_mask: u8) -> bool {
    fd_mask <= MAX_FD_MASK
}

/// Maps a received descriptor count (`0..=3`) to its 3-bit stream mask
/// (`0`, `1`, `3`, `7`), rejecting counts above 3.
#[inline]
pub fn fd_mask_from_count(fd_count: usize) -> Option<u8> {
    match fd_count {
        0 => Some(0),
        1 => Some(1),
        2 => Some(3),
        3 => Some(7),
        _ => None,
    }
}

/// Validates an `ASKED` request header and its accompanying stream descriptor
/// mask: `tag` must be `TAG_START` or `TAG_KILL` and `fd_mask <= 7`.
#[inline]
pub fn validate_asked_header(header: AskedHeader, fd_mask: u8) -> bool {
    let valid_tag = (header.tag == TAG_START) | (header.tag == TAG_KILL);
    valid_tag & is_valid_fd_mask(fd_mask)
}

/// Encodes an `ASKED` header into its exact 21-byte little-endian wire layout.
#[inline]
pub fn encode_asked_header(header: AskedHeader) -> [u8; ASKED_LEN] {
    let id = header.id;
    let args = header.args;
    let vars = header.vars;
    let len = header.fields_len;
    [
        header.tag,
        (id & 0xff) as u8,
        ((id >> 8) & 0xff) as u8,
        ((id >> 16) & 0xff) as u8,
        ((id >> 24) & 0xff) as u8,
        ((id >> 32) & 0xff) as u8,
        ((id >> 40) & 0xff) as u8,
        ((id >> 48) & 0xff) as u8,
        ((id >> 56) & 0xff) as u8,
        (args & 0xff) as u8,
        ((args >> 8) & 0xff) as u8,
        ((args >> 16) & 0xff) as u8,
        ((args >> 24) & 0xff) as u8,
        (vars & 0xff) as u8,
        ((vars >> 8) & 0xff) as u8,
        ((vars >> 16) & 0xff) as u8,
        ((vars >> 24) & 0xff) as u8,
        (len & 0xff) as u8,
        ((len >> 8) & 0xff) as u8,
        ((len >> 16) & 0xff) as u8,
        ((len >> 24) & 0xff) as u8,
    ]
}

/// Decodes a 21-byte little-endian `ASKED` wire header.
#[inline]
pub fn decode_asked_header(buf: [u8; ASKED_LEN]) -> AskedHeader {
    let id = (buf[1] as u64)
        | ((buf[2] as u64) << 8)
        | ((buf[3] as u64) << 16)
        | ((buf[4] as u64) << 24)
        | ((buf[5] as u64) << 32)
        | ((buf[6] as u64) << 40)
        | ((buf[7] as u64) << 48)
        | ((buf[8] as u64) << 56);
    let args = (buf[9] as u32)
        | ((buf[10] as u32) << 8)
        | ((buf[11] as u32) << 16)
        | ((buf[12] as u32) << 24);
    let vars = (buf[13] as u32)
        | ((buf[14] as u32) << 8)
        | ((buf[15] as u32) << 16)
        | ((buf[16] as u32) << 24);
    let fields_len = (buf[17] as u32)
        | ((buf[18] as u32) << 8)
        | ((buf[19] as u32) << 16)
        | ((buf[20] as u32) << 24);
    AskedHeader {
        tag: buf[0],
        id,
        args,
        vars,
        fields_len,
    }
}

/// Encodes a `TOLD` reply frame into its exact 33-byte little-endian wire layout.
#[inline]
pub fn encode_told(frame: ToldFrame) -> [u8; TOLD_LEN] {
    let id = frame.id;
    let pid = frame.pid;
    let code = frame.code as u32;
    let insn = frame.instructions;
    let ns = frame.cpu_ns;
    [
        frame.tag,
        (id & 0xff) as u8,
        ((id >> 8) & 0xff) as u8,
        ((id >> 16) & 0xff) as u8,
        ((id >> 24) & 0xff) as u8,
        ((id >> 32) & 0xff) as u8,
        ((id >> 40) & 0xff) as u8,
        ((id >> 48) & 0xff) as u8,
        ((id >> 56) & 0xff) as u8,
        (pid & 0xff) as u8,
        ((pid >> 8) & 0xff) as u8,
        ((pid >> 16) & 0xff) as u8,
        ((pid >> 24) & 0xff) as u8,
        (code & 0xff) as u8,
        ((code >> 8) & 0xff) as u8,
        ((code >> 16) & 0xff) as u8,
        ((code >> 24) & 0xff) as u8,
        (insn & 0xff) as u8,
        ((insn >> 8) & 0xff) as u8,
        ((insn >> 16) & 0xff) as u8,
        ((insn >> 24) & 0xff) as u8,
        ((insn >> 32) & 0xff) as u8,
        ((insn >> 40) & 0xff) as u8,
        ((insn >> 48) & 0xff) as u8,
        ((insn >> 56) & 0xff) as u8,
        (ns & 0xff) as u8,
        ((ns >> 8) & 0xff) as u8,
        ((ns >> 16) & 0xff) as u8,
        ((ns >> 24) & 0xff) as u8,
        ((ns >> 32) & 0xff) as u8,
        ((ns >> 40) & 0xff) as u8,
        ((ns >> 48) & 0xff) as u8,
        ((ns >> 56) & 0xff) as u8,
    ]
}

/// Decodes a 33-byte little-endian `TOLD` reply frame.
#[inline]
pub fn decode_told(buf: [u8; TOLD_LEN]) -> ToldFrame {
    let id = (buf[1] as u64)
        | ((buf[2] as u64) << 8)
        | ((buf[3] as u64) << 16)
        | ((buf[4] as u64) << 24)
        | ((buf[5] as u64) << 32)
        | ((buf[6] as u64) << 40)
        | ((buf[7] as u64) << 48)
        | ((buf[8] as u64) << 56);
    let pid = (buf[9] as u32)
        | ((buf[10] as u32) << 8)
        | ((buf[11] as u32) << 16)
        | ((buf[12] as u32) << 24);
    let code_bits = (buf[13] as u32)
        | ((buf[14] as u32) << 8)
        | ((buf[15] as u32) << 16)
        | ((buf[16] as u32) << 24);
    let instructions = (buf[17] as u64)
        | ((buf[18] as u64) << 8)
        | ((buf[19] as u64) << 16)
        | ((buf[20] as u64) << 24)
        | ((buf[21] as u64) << 32)
        | ((buf[22] as u64) << 40)
        | ((buf[23] as u64) << 48)
        | ((buf[24] as u64) << 56);
    let cpu_ns = (buf[25] as u64)
        | ((buf[26] as u64) << 8)
        | ((buf[27] as u64) << 16)
        | ((buf[28] as u64) << 24)
        | ((buf[29] as u64) << 32)
        | ((buf[30] as u64) << 40)
        | ((buf[31] as u64) << 48)
        | ((buf[32] as u64) << 56);
    ToldFrame {
        tag: buf[0],
        id,
        pid,
        code: code_bits as i32,
        instructions,
        cpu_ns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_field_validation_rejects_nul() {
        assert!(validate_resident_field(b""));
        assert!(validate_resident_field(b"/usr/local/bin/ld64.lld"));
        assert!(!validate_resident_field(b"\0"));
        assert!(!validate_resident_field(b"-o\0evil.o"));
        assert!(!validate_resident_field(b"trailing\0"));
    }

    #[test]
    fn asked_and_told_wire_roundtrip_and_fd_mask() {
        let header = AskedHeader {
            tag: TAG_START,
            id: 0x0123_4567_89ab_cdef,
            args: 12,
            vars: 34,
            fields_len: 5678,
        };
        assert_eq!(decode_asked_header(encode_asked_header(header)), header);
        assert!(validate_asked_header(header, 0));
        assert!(validate_asked_header(header, 7));
        assert!(!validate_asked_header(header, 8));
        assert!(!validate_asked_header(header, 255));
        assert!(!validate_asked_header(AskedHeader { tag: 99, ..header }, 7));
        assert_eq!(fd_mask_from_count(0), Some(0));
        assert_eq!(fd_mask_from_count(3), Some(7));
        assert_eq!(fd_mask_from_count(4), None);

        for code in [0, 1, -1, 22, i32::MIN, i32::MAX] {
            let frame = ToldFrame {
                tag: TAG_EXITED,
                id: 0xfedc_ba98_7654_3210,
                pid: 4242,
                code,
                instructions: 9_876_543_210,
                cpu_ns: 1_234_567_890,
            };
            assert_eq!(decode_told(encode_told(frame)), frame);
        }
    }
}
