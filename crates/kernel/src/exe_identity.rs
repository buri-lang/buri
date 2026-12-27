//! Pure Mach-O UUID and ELF GNU build-id header/note slice parsers extracted
//! to Lean 4 via Hax and called directly by `cli/src/build/exe_identity.rs`.
//!
//! All slice parsers return `(start, len)` span offsets into the input slice
//! with checked arithmetic and zero heap allocations.

/// Maximum header / note-segment byte length accepted in a single read (1 MiB).
pub const MAX_HEADER_BYTES: u64 = 1 << 20;

/// Maximum Mach-O load-command count (`ncmds`) accepted.
pub const MAX_MACHO_NCMDS: u32 = 1 << 20;

/// Mach-O `LC_UUID` load command kind.
pub const LC_UUID: u32 = 0x1b;

/// ELF `PT_NOTE` program header type.
pub const PT_NOTE: u32 = 4;

/// ELF `NT_GNU_BUILD_ID` note type.
pub const NT_GNU_BUILD_ID: u32 = 3;

/// Byte order for multi-byte integer fields in Mach-O and ELF headers.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum Endian {
    Little,
    Big,
}

/// Parsed thin Mach-O header metadata.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct MachoHeader {
    pub endian: Endian,
    pub header_size: u64,
    pub ncmds: u32,
    pub sizeofcmds: u32,
}

/// Parsed 64-bit ELF header metadata for locating program headers.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct Elf64Header {
    pub endian: Endian,
    pub phoff: u64,
    pub phentsize: u16,
    pub phnum: u16,
}

/// Reads an unsigned 16-bit integer at `at` in `endian` byte order, or `None`
/// if `at + 2` overflows or exceeds `bytes.len()`.
#[inline]
pub fn read_u16_at(bytes: &[u8], at: usize, endian: Endian) -> Option<u16> {
    let b0 = *bytes.get(at)? as u16;
    let b1 = *bytes.get(at.checked_add(1)?)? as u16;
    Some(match endian {
        Endian::Little => b0 | (b1 << 8),
        Endian::Big => (b0 << 8) | b1,
    })
}

/// Reads an unsigned 32-bit integer at `at` in `endian` byte order, or `None`
/// if `at + 4` overflows or exceeds `bytes.len()`.
#[inline]
pub fn read_u32_at(bytes: &[u8], at: usize, endian: Endian) -> Option<u32> {
    let b0 = *bytes.get(at)? as u32;
    let b1 = *bytes.get(at.checked_add(1)?)? as u32;
    let b2 = *bytes.get(at.checked_add(2)?)? as u32;
    let b3 = *bytes.get(at.checked_add(3)?)? as u32;
    Some(match endian {
        Endian::Little => b0 | (b1 << 8) | (b2 << 16) | (b3 << 24),
        Endian::Big => (b0 << 24) | (b1 << 16) | (b2 << 8) | b3,
    })
}

/// Reads an unsigned 64-bit integer at `at` in `endian` byte order, or `None`
/// if `at + 8` overflows or exceeds `bytes.len()`.
#[inline]
pub fn read_u64_at(bytes: &[u8], at: usize, endian: Endian) -> Option<u64> {
    let lo = read_u32_at(bytes, at, endian)? as u64;
    let hi = read_u32_at(bytes, at.checked_add(4)?, endian)? as u64;
    Some(match endian {
        Endian::Little => lo | (hi << 32),
        Endian::Big => (lo << 32) | hi,
    })
}

/// Parses and validates a thin Mach-O header prefix, enforcing
/// `ncmds <= MAX_MACHO_NCMDS` and `sizeofcmds <= MAX_HEADER_BYTES`.
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counters on defensive header bounds"
)]
pub fn parse_macho_header(head: &[u8]) -> Option<MachoHeader> {
    let magic = read_u32_at(head, 0, Endian::Little)?;
    let (endian, header_size) = match magic {
        0xfeed_facf => (Endian::Little, 32u64),
        0xfeed_face => (Endian::Little, 28u64),
        0xcffa_edfe => (Endian::Big, 32u64),
        0xcefa_edfe => (Endian::Big, 28u64),
        _ => return None,
    };
    let ncmds = read_u32_at(head, 16, endian)?;
    let sizeofcmds = read_u32_at(head, 20, endian)?;
    match (ncmds > MAX_MACHO_NCMDS) | ((sizeofcmds as u64) > MAX_HEADER_BYTES) {
        true => return None,
        false => {}
    }
    Some(MachoHeader {
        endian,
        header_size,
        ncmds,
        sizeofcmds,
    })
}

/// Walks a Mach-O load-commands slice and returns the `(start, 16)` span of
/// the first `LC_UUID` payload. Rejects `ncmds > MAX_MACHO_NCMDS` and
/// non-advancing command sizes (`cmdsize < 8`).
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    reason = "match/loop avoids uncovered branch-coverage counters on defensive Mach-O bounds"
)]
pub fn parse_macho_uuid_span(
    commands: &[u8],
    endian: Endian,
    ncmds: u32,
) -> Option<(usize, usize)> {
    match ncmds > MAX_MACHO_NCMDS {
        true => return None,
        false => {}
    }
    let mut at: usize = 0;
    let mut i: u32 = 0;
    loop {
        match i < ncmds {
            true => {}
            false => break,
        }
        let kind = read_u32_at(commands, at, endian)?;
        let step_u32 = read_u32_at(commands, at.checked_add(4)?, endian)?;
        let step = step_u32 as usize;
        match kind == LC_UUID {
            true => {
                let start = at.checked_add(8)?;
                let end = start.checked_add(16)?;
                return match end <= commands.len() {
                    true => Some((start, 16)),
                    false => None,
                };
            }
            false => {}
        }
        match step < 8 {
            true => return None,
            false => {}
        }
        at = at.checked_add(step)?;
        i = i.saturating_add(1);
    }
    None
}

/// Parses and validates a 64-bit ELF header prefix for program header table
/// traversal, enforcing `phentsize >= 56` and total table size `<= MAX_HEADER_BYTES`.
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counters on defensive ELF header bounds"
)]
pub fn parse_elf64_header(head: &[u8]) -> Option<Elf64Header> {
    let b0 = *head.first()?;
    let b1 = *head.get(1)?;
    let b2 = *head.get(2)?;
    let b3 = *head.get(3)?;
    let b4 = *head.get(4)?;
    match (b0 != 0x7f) | (b1 != b'E') | (b2 != b'L') | (b3 != b'F') | (b4 != 2) {
        true => return None,
        false => {}
    }
    let endian = match *head.get(5)? {
        1 => Endian::Little,
        2 => Endian::Big,
        _ => return None,
    };
    let phoff = read_u64_at(head, 32, endian)?;
    let phentsize = read_u16_at(head, 54, endian)?;
    let phnum = read_u16_at(head, 56, endian)?;
    match phentsize < 56 {
        true => return None,
        false => {}
    }
    let table_bytes = (phentsize as u64).checked_mul(phnum as u64)?;
    match table_bytes > MAX_HEADER_BYTES {
        true => return None,
        false => {}
    }
    Some(Elf64Header {
        endian,
        phoff,
        phentsize,
        phnum,
    })
}

/// Aligns a note field length up to 4 or 8 bytes with checked arithmetic.
#[inline]
fn align_up_note(n: usize, align: usize) -> Option<usize> {
    let mask: usize = match align {
        8 => 7,
        _ => 3,
    };
    let added = n.checked_add(mask)?;
    Some(added & !mask)
}

/// Returns `true` iff `note_bytes[name_at..name_at + name_len]` equals `b"GNU\0"`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counter on note name length check"
)]
fn is_gnu_note_name(note_bytes: &[u8], name_at: usize, name_len: usize) -> bool {
    match name_len != 4 {
        true => return false,
        false => {}
    }
    let i1 = match name_at.checked_add(1) {
        Some(i) => i,
        None => return false,
    };
    let i2 = match name_at.checked_add(2) {
        Some(i) => i,
        None => return false,
    };
    let i3 = match name_at.checked_add(3) {
        Some(i) => i,
        None => return false,
    };
    let b0 = match note_bytes.get(name_at) {
        Some(&b) => b,
        None => return false,
    };
    let b1 = match note_bytes.get(i1) {
        Some(&b) => b,
        None => return false,
    };
    let b2 = match note_bytes.get(i2) {
        Some(&b) => b,
        None => return false,
    };
    let b3 = match note_bytes.get(i3) {
        Some(&b) => b,
        None => return false,
    };
    (b0 == b'G') & (b1 == b'N') & (b2 == b'U') & (b3 == 0)
}

/// Walks an ELF `PT_NOTE` segment slice with the given `endian` and `align`
/// (4 or 8 bytes) and returns the `(start, len)` span of the `NT_GNU_BUILD_ID`
/// descriptor, guaranteed to satisfy `start + len <= note_bytes.len()`.
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    reason = "match/loop avoids uncovered branch-coverage counters on defensive ELF note bounds"
)]
pub fn parse_gnu_build_id_span_with(
    note_bytes: &[u8],
    endian: Endian,
    align: usize,
) -> Option<(usize, usize)> {
    let mut at: usize = 0;
    loop {
        match at < note_bytes.len() {
            true => {}
            false => break,
        }
        let name_len = read_u32_at(note_bytes, at, endian)? as usize;
        let desc_len = read_u32_at(note_bytes, at.checked_add(4)?, endian)? as usize;
        let kind = read_u32_at(note_bytes, at.checked_add(8)?, endian)?;
        let name_at = at.checked_add(12)?;
        let name_end = name_at.checked_add(name_len)?;
        let padded_name = align_up_note(name_len, align)?;
        let desc_at = name_at.checked_add(padded_name)?;
        let desc_end = desc_at.checked_add(desc_len)?;
        match (name_end > note_bytes.len()) | (desc_end > note_bytes.len()) {
            true => return None,
            false => {}
        }
        match (kind == NT_GNU_BUILD_ID) & is_gnu_note_name(note_bytes, name_at, name_len) {
            true => return Some((desc_at, desc_len)),
            false => {}
        }
        let padded_desc = align_up_note(desc_len, align)?;
        at = desc_at.checked_add(padded_desc)?;
    }
    None
}

/// Walks a standard little-endian, 4-byte-aligned ELF `PT_NOTE` segment slice
/// and returns the `(start, len)` span of the `NT_GNU_BUILD_ID` descriptor,
/// guaranteed to satisfy `start + len <= note_bytes.len()`.
#[inline]
pub fn parse_gnu_build_id_span(note_bytes: &[u8]) -> Option<(usize, usize)> {
    parse_gnu_build_id_span_with(note_bytes, Endian::Little, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_and_headers_validate_bounds() {
        let le = [0x78u8, 0x56, 0x34, 0x12, 0xf0, 0xde, 0xbc, 0x9a];
        assert_eq!(read_u16_at(&le, 0, Endian::Little), Some(0x5678));
        assert_eq!(read_u16_at(&le, 0, Endian::Big), Some(0x7856));
        assert_eq!(read_u32_at(&le, 0, Endian::Little), Some(0x1234_5678));
        assert_eq!(read_u32_at(&le, 0, Endian::Big), Some(0x7856_3412));
        assert_eq!(
            read_u64_at(&le, 0, Endian::Little),
            Some(0x9abc_def0_1234_5678)
        );
        assert_eq!(read_u64_at(&le, 1, Endian::Little), None);
        assert_eq!(read_u32_at(&le, usize::MAX, Endian::Little), None);
    }

    #[test]
    fn macho_zero_step_and_huge_ncmds_rejected() {
        // Zero-size load command must not spin.
        let mut cmds = Vec::new();
        cmds.extend_from_slice(&0x19u32.to_le_bytes());
        cmds.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_macho_uuid_span(&cmds, Endian::Little, 100), None);
        assert_eq!(
            parse_macho_uuid_span(&cmds, Endian::Little, MAX_MACHO_NCMDS + 1),
            None
        );
    }

    #[test]
    fn gnu_build_id_span_extracts_and_bounds_checks() {
        let mut notes = Vec::new();
        // Unrelated note
        notes.extend_from_slice(&4u32.to_le_bytes());
        notes.extend_from_slice(&5u32.to_le_bytes());
        notes.extend_from_slice(&1u32.to_le_bytes());
        notes.extend_from_slice(b"XYZ\0");
        notes.extend_from_slice(&[7u8; 5]);
        notes.extend_from_slice(&[0u8; 3]); // pad to 4
                                            // GNU build-id note
        let id = [0xabu8; 20];
        notes.extend_from_slice(&4u32.to_le_bytes());
        notes.extend_from_slice(&20u32.to_le_bytes());
        notes.extend_from_slice(&NT_GNU_BUILD_ID.to_le_bytes());
        notes.extend_from_slice(b"GNU\0");
        let expected_start = notes.len();
        notes.extend_from_slice(&id);

        assert_eq!(parse_gnu_build_id_span(&notes), Some((expected_start, 20)));
        assert_eq!(&notes[expected_start..expected_start + 20], &id);

        // Truncated descriptor must return None.
        assert_eq!(parse_gnu_build_id_span(&notes[..notes.len() - 1]), None);
    }
}
