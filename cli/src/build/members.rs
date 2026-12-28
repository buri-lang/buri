//! The archive members a link needs, worked out from their symbols.
//!
//! mold reads every member of every archive it is given, whether the link
//! needs it or not. A Linux link is handed the runtime archive, musl's
//! `libc.a`, the baked `libunwind.a` and the host's `libgcc.a`, and a small
//! program needs about a fifth of their members. This file finds that fifth,
//! so that `build::link` can hand mold archives of only those members.
//!
//! * [`index`] reads the archives' symbol tables and lays out which members
//!   each member needs, and which members define each symbol, as [`Index`]
//!   says. `build::link` builds it once per toolchain and keeps it under
//!   `~/.buri`.
//! * [`Index::keep`] runs at link time. Given the symbols the program's own
//!   objects need, it walks that table to every member the linker could load.
//!
//! The answer is a superset of what the linker loads. Every member defining a
//! symbol that something kept needs is kept, so whichever one the linker
//! would pick is there, and the linked bytes are the same.
//!
//! Everything here reads ELF64 little-endian objects in GNU archives, which is
//! what a Linux runtime build writes. Anything else is `None`, and the link
//! hands over the whole archives as before.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and counts in bytes already in memory: every read is \
              bounds-checked by `get` before it is used, and the hash wraps \
              on purpose"
)]

/// The archives the index covers, in the order its member numbers run.
pub const ARCHIVES: usize = 4;

/// The index's first word.
pub const MAGIC: u32 = u32::from_le_bytes(*b"BAM2");

/// How many of a hash's top bits pick its bucket in the index's last table.
pub const BUCKET_BITS: u32 = 12;

/// The bucket of a symbol's [`hash`]: its top [`BUCKET_BITS`] bits.
pub fn bucket(hash: u64) -> usize {
    buri_kernel::archive_index::bucket_of(hash, 1usize << BUCKET_BITS)
}

/// The bytes at `at..at + len`, or `None` past the end.
fn span(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    let (start, end) = buri_kernel::archive_index::checked_bam2_span(at, len, 1, bytes.len())?;
    bytes.get(start..end)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(span(bytes, at, 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    buri_kernel::archive_index::read_u32_le(bytes, at)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(span(bytes, at, 8)?.try_into().ok()?))
}

fn usize_at(bytes: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u64_at(bytes, at)?).ok()
}

/// A symbol's name as the index stores it: FNV-1a, 64 bits.
///
/// Two names with one hash only make [`Index::keep`] keep more members, never
/// fewer, so a collision costs a little speed and never a link.
pub fn hash(name: &[u8]) -> u64 {
    buri_kernel::archive_index::fnv_hash(name)
}

/// A GNU archive's members, each as the offset of its contents in `archive`
/// and the contents. The symbol index and the long-name table are left out.
pub fn members(archive: &[u8]) -> Option<Vec<(usize, &[u8])>> {
    archive.starts_with(b"!<arch>\n").then_some(())?;
    let mut at = 8;
    let mut out = Vec::new();
    while at < archive.len() {
        let header = span(archive, at, 60)?;
        let size: usize = std::str::from_utf8(header.get(48..58)?)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let contents = at + 60;
        let body = span(archive, contents, size)?;
        let special = [&b"/ "[..], b"// ", b"/SYM64/"]
            .iter()
            .any(|name| header.starts_with(name));
        if !special {
            out.push((contents, body));
        }
        // Each member starts on an even offset.
        at = contents + size + (size & 1);
    }
    Some(out)
}

/// Calls `f(name, defined)` for each global and weak symbol of an ELF64
/// little-endian object, or answers `None` when `object` is not one.
pub fn symbols<'a>(object: &'a [u8], mut f: impl FnMut(&'a [u8], bool)) -> Option<()> {
    (object.get(..6)? == b"\x7fELF\x02\x01").then_some(())?;
    let sections = usize_at(object, 0x28)?;
    let size = usize::from(u16_at(object, 0x3a)?);
    let count = usize::from(u16_at(object, 0x3c)?);
    let section = |i: usize| span(object, sections.checked_add(i.checked_mul(size)?)?, 64);
    let contents = |header: &[u8]| span(object, usize_at(header, 0x18)?, usize_at(header, 0x20)?);
    for i in 0..count {
        let header = section(i)?;
        // `SHT_SYMTAB`.
        if u32_at(header, 4)? != 2 {
            continue;
        }
        let names = contents(section(usize::try_from(u32_at(header, 0x28)?).ok()?)?)?;
        for symbol in contents(header)?.as_chunks::<24>().0 {
            // `STB_GLOBAL`, `STB_WEAK` and `STB_GNU_UNIQUE`.
            let binding = symbol.get(4)? / 16;
            if !matches!(binding, 1 | 2 | 10) {
                continue;
            }
            // `SHN_UNDEF` is section 0.
            let defined = u16_at(symbol, 6)? != 0;
            let name = names.get(usize::try_from(u32_at(symbol, 0)?).ok()?..)?;
            let name = name.get(..name.iter().position(|&b| b == 0)?)?;
            f(name, defined);
        }
    }
    Some(())
}

/// Pushes the hash of each symbol `object` needs and doesn't define onto
/// `out`, or answers `None` when `object` is not an ELF64 little-endian
/// object.
pub fn undefined(object: &[u8], out: &mut Vec<u64>) -> Option<()> {
    symbols(object, |name, defined| {
        if !defined {
            out.push(hash(name));
        }
    })
}

/// The index of `archives` that [`Index`] reads, or `None` when one of
/// them is not a GNU archive of ELF objects.
///
/// `roots` are the objects every link names besides the program's own, the
/// crt objects: the members their symbols need are always kept. So is a
/// member whose symbols can't be read.
pub fn index(archives: &[&[u8]], roots: &[&[u8]]) -> Option<Vec<u8>> {
    let mut rows: Vec<[u32; 3]> = Vec::new();
    let mut needs: Vec<Vec<&[u8]>> = Vec::new();
    let mut definers: std::collections::HashMap<&[u8], Vec<u32>> = std::collections::HashMap::new();
    let mut kept: Vec<u32> = Vec::new();
    for (which, archive) in archives.iter().enumerate() {
        for (at, body) in members(archive)? {
            let member = u32::try_from(rows.len()).ok()?;
            rows.push([
                u32::try_from(which).ok()?,
                u32::try_from(at).ok()?,
                u32::try_from(body.len()).ok()?,
            ]);
            let mut needed = Vec::new();
            let read = symbols(body, |name, defined| {
                if defined {
                    definers.entry(name).or_default().push(member);
                } else {
                    needed.push(name);
                }
            });
            kept.extend(read.is_none().then_some(member));
            needs.push(needed);
        }
    }
    let mut starts = vec![0u32];
    let mut flat: Vec<u32> = Vec::new();
    for (member, names) in needs.iter().enumerate() {
        let mut row: Vec<u32> = names
            .iter()
            .flat_map(|name| definers.get(name).into_iter().flatten().copied())
            .filter(|&m| m as usize != member)
            .collect();
        row.sort_unstable();
        row.dedup();
        flat.extend(row);
        starts.push(u32::try_from(flat.len()).ok()?);
    }
    for object in roots {
        let mut needed = Vec::new();
        symbols(object, |name, defined| {
            if !defined {
                needed.push(name);
            }
        })?;
        kept.extend(
            needed
                .iter()
                .flat_map(|n| definers.get(n).into_iter().flatten()),
        );
    }
    kept.sort_unstable();
    kept.dedup();
    let mut defined: Vec<(u64, u32)> = definers
        .iter()
        .flat_map(|(name, members)| members.iter().map(|&m| (hash(name), m)))
        .collect();
    defined.sort_unstable();
    defined.dedup();

    let mut words = vec![MAGIC];
    let mut table = |count: usize, rows: &mut dyn Iterator<Item = u32>| -> Option<()> {
        words.push(u32::try_from(count).ok()?);
        words.extend(rows);
        Some(())
    };
    table(rows.len(), &mut rows.iter().flatten().copied())?;
    table(starts.len(), &mut starts.iter().copied())?;
    table(flat.len(), &mut flat.iter().copied())?;
    table(kept.len(), &mut kept.iter().copied())?;
    table(
        defined.len(),
        &mut defined
            .iter()
            .flat_map(|&(h, m)| [h as u32, (h >> 32) as u32, m]),
    )?;
    let bucket_starts = (0..=1usize << BUCKET_BITS)
        .map(|b| u32::try_from(defined.partition_point(|&(h, _)| bucket(h) < b)).ok())
        .collect::<Option<Vec<u32>>>()?;
    table(bucket_starts.len(), &mut bucket_starts.iter().copied())?;
    Some(words.iter().flat_map(|w| w.to_le_bytes()).collect())
}

/// The index [`index`] writes, read in place.
///
/// Laid out as little-endian `u32`s: [`MAGIC`], then each table as its count
/// and its rows. The members (archive, offset, length); where each member's
/// needs start in the next table, one more row than there are members; the
/// needs, as member numbers; the roots, which every link keeps; the defined
/// symbols (hash low, hash high, member), sorted; and where each [`bucket`]'s
/// rows of the defined symbols start, one more row than there are buckets.
///
/// A lookup searches only its bucket's rows, two or three of them, rather
/// than all nine thousand, which took a link about 85 k instructions.
pub struct Index<'a> {
    members: &'a [u8],
    starts: &'a [u8],
    needs: &'a [u8],
    roots: &'a [u8],
    defined: &'a [u8],
    buckets: &'a [u8],
}

impl<'a> Index<'a> {
    /// `None` for an empty index, which a toolchain with no musl sysroot has,
    /// and for one that isn't this shape.
    pub fn read(bytes: &'a [u8]) -> Option<Index<'a>> {
        (u32_at(bytes, 0)? == MAGIC).then_some(())?;
        let mut at = 4;
        let mut table = |width: usize| -> Option<&'a [u8]> {
            let count = usize::try_from(u32_at(bytes, at)?).ok()?;
            let data_at = at.checked_add(4)?;
            let elem_size = width.checked_mul(4)?;
            let (start, end) = buri_kernel::archive_index::checked_bam2_span(
                data_at,
                count,
                elem_size,
                bytes.len(),
            )?;
            let rows = bytes.get(start..end)?;
            at = end;
            Some(rows)
        };
        let index = Index {
            members: table(3)?,
            starts: table(1)?,
            needs: table(1)?,
            roots: table(1)?,
            defined: table(3)?,
            buckets: table(1)?,
        };
        let starts_ok = (index.starts.len() / 4 == index.members() + 1)
            & buri_kernel::archive_index::verify_csr_heads_le(index.starts, index.needs.len() / 4);
        let buckets_ok = buri_kernel::archive_index::verify_csr_heads_le(
            index.buckets,
            index.defined.len() / 12,
        );
        #[expect(
            clippy::match_bool,
            reason = "avoid short-circuit/if branch coverage gaps"
        )]
        match starts_ok & buckets_ok {
            true => Some(index),
            false => None,
        }
    }

    /// How many members the archives hold between them.
    pub fn members(&self) -> usize {
        self.members.len() / 12
    }

    /// Member `m`'s archive, and the offset and length of its contents there.
    pub fn member(&self, m: usize) -> Option<(usize, usize, usize)> {
        let word = |i: usize| Some(u32_at(self.members, (m * 3 + i) * 4)? as usize);
        Some((word(0)?, word(1)?, word(2)?))
    }

    /// Every member the linker could load for a program whose own objects
    /// need the symbols hashed in `needs`, as one flag per member.
    pub fn keep(&self, needs: impl IntoIterator<Item = u64>) -> Vec<bool> {
        let mut kept = vec![false; self.members()];
        let mut todo: Vec<u32> = self
            .roots
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_le_bytes(*w))
            .collect();
        let start = |b: usize| u32_at(self.buckets, b * 4).map_or(0, |r| r as usize);
        let hash_at = |i: usize| -> Option<u64> {
            let low = u32_at(self.defined, i * 12)?;
            let high = u32_at(self.defined, i * 12 + 4)?;
            Some(u64::from(low) | (u64::from(high) << 32))
        };
        for need in needs {
            // The first row of `need`'s bucket whose hash is not below it.
            let b = bucket(need);
            let (mut low, mut high) = (start(b), start(b + 1));
            while low < high {
                let mid = low + (high - low) / 2;
                if hash_at(mid).is_some_and(|h| h < need) {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            while hash_at(low) == Some(need) {
                todo.extend(u32_at(self.defined, low * 12 + 8));
                low += 1;
            }
        }
        while let Some(m) = todo.pop() {
            // A member already walked. The index names no member past the
            // end, and one would count as walked.
            let walked = kept
                .get_mut(m as usize)
                .is_none_or(|slot| std::mem::replace(slot, true));
            if walked {
                continue;
            }
            let start = u32_at(self.starts, m as usize * 4).unwrap_or(0) as usize;
            let end = u32_at(self.starts, m as usize * 4 + 4).unwrap_or(0) as usize;
            todo.extend((start..end).filter_map(|i| u32_at(self.needs, i * 4)));
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_bam2(
        members: &[[u32; 3]],
        starts: &[u32],
        needs: &[u32],
        roots: &[u32],
        defined: &[(u64, u32)],
        buckets: &[u32],
    ) -> Vec<u8> {
        let mut words = vec![MAGIC];
        words.push(members.len() as u32);
        for row in members {
            words.extend_from_slice(row);
        }
        words.push(starts.len() as u32);
        words.extend_from_slice(starts);
        words.push(needs.len() as u32);
        words.extend_from_slice(needs);
        words.push(roots.len() as u32);
        words.extend_from_slice(roots);
        words.push(defined.len() as u32);
        for &(h, m) in defined {
            words.push(h as u32);
            words.push((h >> 32) as u32);
            words.push(m);
        }
        words.push(buckets.len() as u32);
        words.extend_from_slice(buckets);
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn read_validates_bam2_csr_and_spans() {
        let valid = encode_bam2(&[[0, 8, 64]], &[0, 0], &[], &[], &[], &[0, 0]);
        let idx = Index::read(&valid).expect("valid BAM2 index reads");
        assert_eq!(idx.members(), 1);
        assert_eq!(idx.member(0), Some((0, 8, 64)));
        assert_eq!(
            hash(b"foobar"),
            crate::hash::fnv1a(crate::hash::FNV1A, b"foobar")
        );
        assert!(bucket(u64::MAX) < (1usize << BUCKET_BITS));

        // Non-monotone CSR starts must be rejected.
        let bad_starts = encode_bam2(
            &[[0, 8, 64], [0, 72, 64]],
            &[0, 2, 1],
            &[0, 1],
            &[],
            &[],
            &[0, 0],
        );
        assert!(Index::read(&bad_starts).is_none());

        // Out-of-bounds CSR bucket end must be rejected.
        let bad_buckets = encode_bam2(&[[0, 8, 64]], &[0, 0], &[], &[], &[], &[0, 5]);
        assert!(Index::read(&bad_buckets).is_none());
    }
}
