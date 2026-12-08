//! The places a unit's aborts name, as a section the runtime reads.
//!
//! A stencil stops on an integer overflow with a trap, and on a division by
//! zero with a call it makes itself, so neither can pass a place the way LLVM
//! code does: a place per check would be one more hole in every checked
//! stencil. Instead each operation written in the program's own source
//! ([`ir::Site`]) is recorded by the code it was laid out as, and the runtime
//! looks the trap's address, or the call's, up in this section when it aborts
//! (`cli/runtime/abort.rs`). Nothing is read before then.
//!
//! One record per function, eight-aligned and holding no padding between
//! records, so the linker's concatenation of every unit's section is one walk:
//!
//! ```text
//! u64  the function's address
//! u32  the record's size in bytes      u32  its entries
//! per entry: u32 start, u32 end (from the function's address),
//!            u32 place (from the record's start), u32 the place's length
//! the places' bytes, padded with zeros to eight
//! ```
//!
//! A record is dropped with its function: on Mach-O each is a block of a
//! `S_ATTR_LIVE_SUPPORT` section, kept only when the function it names is, and
//! on ELF the section is `SHF_LINK_ORDER` on the unit's code.

use super::{abi, jit, object};
use crate::compiler::middle::ir;

/// Where the definitions of [`section`]'s symbols go: `assemble_unit`'s
/// symbol index, then where, whether global and whether weak.
type Defs = crate::hash::Map<usize, (object::Definition, bool, bool)>;

/// The section holding `placed`, which is section `at` of the object. `want`
/// answers the object's symbol by name.
pub(super) fn section(
    program: &ir::Program,
    target: abi::StencilTarget,
    placed: &[jit::Placed],
    at: usize,
    mut want: impl FnMut(&str) -> usize,
    defs: &mut Defs,
    relocs: &mut Vec<object::Reloc>,
) -> object::Section {
    let mut data: Vec<u8> = Vec::new();
    for (k, run) in placed.chunk_by(|a, b| a.func == b.func).enumerate() {
        let Some(first) = run.first() else { continue };
        let start = data.len();
        let code = program.funcs.get(first.func).code();
        let place = |p: &jit::Placed| code.and_then(|c| c.site_place(p.site)).unwrap_or("");
        let word = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
        let head = run.len().saturating_mul(16).saturating_add(16);
        let text: usize = run.iter().map(|p| place(p).len()).sum();
        let size = head.saturating_add(text).next_multiple_of(8);
        data.extend_from_slice(&[0; 8]);
        data.extend_from_slice(&word(size));
        data.extend_from_slice(&word(run.len()));
        let mut from = head;
        for p in run {
            let len = place(p).len();
            data.extend_from_slice(&p.start.to_le_bytes());
            data.extend_from_slice(&p.end.to_le_bytes());
            data.extend_from_slice(&word(from));
            data.extend_from_slice(&word(len));
            from = from.saturating_add(len);
        }
        for p in run {
            data.extend_from_slice(place(p).as_bytes());
        }
        data.resize(start.saturating_add(size), 0);
        let offset = start as u64;
        relocs.push(object::Reloc {
            section: at,
            offset,
            kind: object::RelKind::Abs64,
            symbol: want(jit::symbol_of(program, first.func)),
            addend: 0,
        });
        // A symbol starts a block Mach-O's dead-stripping can drop alone.
        if !target.is_elf() {
            let sym = want(&format!("buri$sites${k}"));
            defs.insert(
                sym,
                (
                    object::Definition {
                        section: at,
                        offset,
                    },
                    false,
                    false,
                ),
            );
        }
    }
    let (name, segment) = if target.is_elf() {
        ("buri_sites", "")
    } else {
        ("__buri_sites", "__DATA_CONST")
    };
    object::Section {
        name,
        segment,
        align: 3,
        attributes: object::LIVE_SUPPORT,
        zerofill: 0,
        group: None,
        data,
    }
}
