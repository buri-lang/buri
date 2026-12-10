# A linker of our own

**Which linker to build in place of lld for dev builds, what each kind costs, and the order to prototype them in.**
Since 2026-12-09 `buri` writes macOS arm64 dev builds itself, by direct-write (below). `BURI_LINKER=lld` asks for lld.

Measured 2026-12-09 at `bfca16dee` on an M3 Pro, load 4–5. The input is the `full` goals workspace: 262,352 lines, 12
native programs. Every build is a cold `buri build //...` with `BURI_THREADS=1 BURI_PROFILE=1` on a plain release
`buri`, with the flake's resident `ld64.lld` on `PATH`. Cycles assume 4.05 GHz, as the 2026-12-07 gap report did.

## What a link is today

```text
buri ──▶ ld64.lld-resident ──fork──▶ child: ld64.lld -dynamic -arch arm64 -platform_version macos 14.0 …
                                        -o artifact  <315 cached unit objects>  libburi_rt.a
                                        -dead_strip -no_exported_symbols -oso_prefix . -lSystem libclang_rt.osx.a
```

- **The inputs.** Each program's codegen units, read in place from `.buri/cache` (172–381 of them on `full`), the
  embedded 19.5 MB runtime archive, and the SDK's `libSystem.tbd`. On Linux the same objects go to mold or `ld.lld`
  with the baked musl `libc.a`, `libunwind.a` and crt objects, as a static PIE.
- **The unit objects are simple.** `stencil/object.rs` and `stencil/elf.rs` write four relocation kinds: a call, a page
  and page-offset pair into the unit's own constant pool, and an absolute word. Stencil code uses no machine stack, so
  it has no unwind info, no TLS and no GOT.
- **The runtime is not.** It's a Rust staticlib, LTO'd into one unit, with thread-locals, unwind tables, an exception
  table and libSystem imports. Only the runtime needs a real linker.
- **buri already links stencil code itself.** `build/image.rs` lays out a test suite's objects, patches the four kinds
  and leaves fixups for the test host, which holds all of `libburi_rt.a` (`design/PERFORMANCE.md` §6.85). That's
  half of a surgical linker, on macOS arm64.

## What it costs now

```text
bench full, cold, best of 3 runs (6,063–6,220 M child instructions)
links                                          12
lld children, instructions                     6,063 M     505 M a link    23.1 k a line
lld children, CPU                              0.588 s                     9.1 k cycles a line
link work inside buri, instructions            377 M                       1.4 k a line
dev codegen, instructions a line               104.6 k     link is 23% of it
executables written                            155.5 MB                    593 B a line
peak RSS: build / biggest lld child            576 MB / 118 MB
```

The biggest link, `p4`, has 381 units, 22.9 MB of objects, 13.9 MB of `__text` and an 18.3 MB output. Linked alone with
one thread, it retires 949 M instructions, 146 M of them lld's start. Its `--time-trace`:

```text
load input files       56%    objects, the archive's members, libSystem.tbd
write output sections  20%
code signature          5%    38 M instructions for 18 MB
__LINKEDIT              2%
everything else        17%    relocation scan, markLive, addresses
```

- **`libSystem.tbd` alone costs 178 M instructions a link.** A `main` linked with `-lSystem` retires 330 M, and without
  it 152 M. That's 35% of an average resident link. The resident pays it again in every child.
- **Dead stripping removes almost nothing from Buri code.** `p4`'s objects hold 13.97 MB of `__text` and its output
  13.90 MB, of which about 0.3 MB is the runtime. The units hold only reachable functions already. `-dead_strip` earns
  its keep on the runtime: all of it is 5.6 MB of `__text` and a 9.6 MB executable (the test host).
- **Apple's `ld` (ld-27037.1) is no cheaper.** On `p4` it retires 1.43 B instructions on several threads, against
  lld's 0.95 B, for 0.05 s wall against 0.07 s.

## The candidates

| | Link cost, cycles a line | Build | Applies to |
|---|---:|---|---|
| Resident lld, today | 9.6 k | done | everything |
| Resident lld, libSystem parsed once | ~6.4 k | an lld patch, ~200 lines | everything lld links |
| Surgical, Roc-style | ~1.7 k macOS, ~0.8 k Linux | ~2.5 k lines | dev, then Linux tests |
| Direct-write, Go/Zig-style | ~1.8 k macOS, ~0.9 k Linux | ~10 k lines | dev; release only with much more |
| mold, wild, Apple `ld` | no gain on macOS; mold is already Linux's | none | Linux |
| Incremental, in place | cold as its base; an edit in proportion to it | +~1.5 k lines on top of surgical | dev edit loops |

The 9.6 k is the 9.1 k of lld children plus the 0.5 k buri spends around them, and matches the gap report's figure. The
gap report's floor for the link was 1,500 cycles a line.

### Surgical, Roc-style

Link the runtime once per toolchain into a host executable. At each build, copy the host and splice the program's code
into it.

```text
once per toolchain   $BURI_HOME/host/<key>/host    libburi_rt.a + libSystem + a main that jumps to the app,
                                    /host.meta     its symbols, segment layout, fixup chains, page hashes
each link            clone host ──▶ append __BURI_TEXT, __BURI_CONST, __BURI_DATA before __LINKEDIT
                                ──▶ patch calls into the runtime by the host's symbol offsets
                                ──▶ add the program's pointers to the fixup chains, its symbols to the table
                                ──▶ point LC_MAIN at the app's main, rewrite LC_UUID, sign again
```

- **macOS.** The host is the test host's link with `-headerpad` for the new load commands. `image.rs` already lays out
  and patches the app half. New code:
  - the segment and load-command writer;
  - rebase entries for the app's absolute words, added to the host's `LC_DYLD_CHAINED_FIXUPS`;
  - merging the symbol table;
  - a content-hash `LC_UUID`, which macOS 26's dyld requires;
  - the ad-hoc signer.

  Go's signer (`cmd/internal/codesign`) is about 270 lines: one SHA-256 per 4 KiB page in a CodeDirectory, and
  `buri-hash` already has the accelerated SHA-256.
- **Linux.** The host is a static PIE linked by lld once per target, including cross targets. Surgery appends `PT_LOAD`
  segments, moves the program header table into one of them, and appends the app's `R_*_RELATIVE` entries to a new
  `.rela.dyn`, so that `rcrt1.o` relocates them at start. Two architectures, each with four or five relocation kinds
  that `elf.rs` already names.
- **Cost a line.** The work is writing and signing about 580 B a line of app bytes. An APFS `clonefile` of the host is
  free, and its page hashes are cached in `host.meta`.
  - SHA-256 with ARMv8 instructions: ~1,000 cycles.
  - Copy and page faults: ~180.
  - Relocations, about 16 a line (`p4`'s objects carry 504,692) at ~20 cycles each: ~330.
  - Symbol names: ~150.
  - A per-link fixed cost of about 2 M cycles: ~90.

  That's ~1.7 k on macOS. Linux has no signature but copies the host, unless the filesystem reflinks it, so ~0.8 k.
- **Runtime effects.**
  - Every program carries the whole runtime, 5.6 MB of `__text` where it carries 0.3 MB now, so `p4` goes from
    18.3 MB to about 25 MB. A clone shares those blocks on disk.
  - macOS checks a new executable at about 0.2 s plus 10 ms per MB (§6.39), so a first launch waits about 70 ms more.
  - dyld applies about 10 k more fixups at start, well under 1% of the smallest `kernel-dev/*` row (301 M).
  - Code layout puts the runtime first and the app after it. Kernel instruction counts don't move, since every call
    into the runtime is still a direct `bl` and no veneer is needed below 128 MB of code.
  - Risk: a force-loaded member's initializer that dead stripping used to drop would run at start, and could change
    a `:allocations` row, which must stay exact.
  - No ICF today, so nothing is lost there.
- **Debug info, signing, risks.**
  - Buri code carries no DWARF, so only the symbol table matters, and surgery keeps it. `sample`, `lldb` and crash
    reports still name Buri functions, unlike the test host's images.
  - The runtime's `N_OSO` stabs are the host's, so they name the host's own archive.
  - Apple tightening what dyld accepts is the standing risk. The LC_UUID episode is the example. The defence is the
    image's: start each new host once, and fall back to lld with a `--verbose` reason when anything fails.
  - Programs above 128 MB of code need branch islands. Refuse them and fall back to lld.
- **Build modes.** Dev `buri build` and `buri run` on all three stencil targets. Linux debug `buri test` runners, which
  still link per suite at 40–100 ms each. Release stays on lld: LLVM objects use GOT, TLV and more relocation kinds,
  and size matters there.

### Direct-write, Go/Zig-style

buri writes the whole executable from the unit objects, the runtime archive's members and libSystem's export list, with
no host and no lld.

- **macOS and Linux.** It needs everything surgical needs, plus a linker for Rust's LTO output:
  - GOT and TLV relocations;
  - `__compact_unwind` turned into `__unwind_info`, and `__eh_frame` with its subtractor pairs;
  - `__gcc_except_tab`, the dyld stub and binding machinery, and libSystem's `.tbd` parsed once per toolchain;
  - on Linux, `.eh_frame_hdr`, TLS and musl's crt order, which `link.rs` deliberately leaves to the C driver today.

  The repository's dependency bar rules out the `object` crate, so all of it is ours. Zig's Mach-O linker alone is over
  10 k lines.
- **Cost a line.** It writes the same bytes as surgical, less the dead runtime, and adds a member walk and relocation of
  the 0.3 MB of runtime each program reaches. That's ~1.8 k on macOS and ~0.9 k on Linux, about surgical's.
- **Runtime effects.** It strips the runtime like lld does today, so binaries keep today's size and the launch check its
  time. Layout is ours to choose, so we could order hot functions, but nothing measures that today.
- **Signing and risks.** It needs the same signer and UUID as surgical, and it carries all of the Mach-O format, not just
  the parts surgery touches. Go shipped binaries without `LC_UUID` until 1.24, and Zig's output wasn't reproducible
  because it wrote mtimes into `N_OSO`. Both are cautionary for `--check-reproducible`.
- **Build modes.** Dev, the same targets as surgical. It could reach release only by handling everything LLVM emits,
  which turns it into a general linker.

### A fast general-purpose linker

- **macOS has no candidate.** mold is ELF only, and its Mach-O fork `sold` was archived in 2024. wild's Mach-O port is
  under way (0.9.0, May 2026) but unlisted as supported. Apple's `ld` costs more CPU than lld, as measured above.
- **Linux already prefers mold.** wild ties mold on small links and parses 4–8× faster than lld (MaskRay, April 2026).
  On Linux the gap to surgical is smaller anyway, since lld's start was most of the per-link overhead the resident
  removed.
- **The cheap step: parse `libSystem.tbd` in the resident before it forks.** That saves 178 M of a 505 M link, about
  35%, bringing the link to ~6.4 k cycles a line. lld resets its globals at the start of each link, so it needs a patch
  to keep the parsed dylib. Release links and every fallback benefit too, which no custom linker does. The release
  archives build lld from source already (`.github/linker.sh`); the flake would need the same patch.
- **Runtime effects.** None. The output is byte for byte what lld writes now.

### Incremental, in place

Keep the last executable, leave slack after each unit, and on an edit rewrite only the units that changed, re-signing
only their pages.

- **It sits on top of surgical or direct-write**, which supply the writer and the signer.
- **Cold builds gain nothing**, and cold builds are what the goals measure. An edit costs in proportion to the changed
  bytes plus the hashes of the pages they touch.
- **The output depends on history**: slack, and where a grown unit moved. That breaks `--check-reproducible`, which is
  mold's own reason for refusing incremental linking (`design/native/CODEGEN-STENCIL.md` §12.1). It also adds a thunk
  or a reserved gap for every unit that outgrows its slack. MSVC's `/INCREMENTAL` gives up whenever an object is added,
  and monomorphization adds them constantly. Zig's in-place Mach-O linker still isn't done.
- **Build modes.** Dev edit loops only (`buri run --watch`), and only if reproducibility can be kept, for example by
  writing a canonical layout when the loop ends.

## Prototype plan

1. **Surgical, dev, macOS arm64 first.** It has the lowest cost a line within reach, reuses `image.rs` and the test
   host, and touches only the format parts Roc's planned macOS version names: header padding, chained fixups and
   re-signing. Then Linux arm64 and x86-64 in the `buri-goals` VM, where it also covers Linux test runners.
2. **Resident lld with libSystem parsed once.** A small lld patch that also speeds release links and the surgical
   linker's fallback. Prototype it beside (1), since the two don't overlap.
3. **Direct-write**, only if (1) misses the bar on binary size, the launch check or an exact kernel row. Its one
   advantage is the stripped runtime, and that is what it would be measured on.
4. **Incremental**, after (1) lands, for edit loops, and only with a way to keep `--check-reproducible`.
5. **mold, wild and Apple `ld`** take no build work, just a benchmark on the relink harness below, on Linux and macOS.
   Revisit wild once its Mach-O port is listed as supported.

### Benchmark protocol

Use the same `buri` for both sides, with one switch between linkers, so that nothing else moves.

```text
BURI_GOALS_DIR=<dir> cargo bench -p buri --bench compiler -- --goals=time --size=full   # writes and warms the workspace
cd <dir>/full && buri clean && BURI_HOME=$PWD/.home BURI_THREADS=1 BURI_PROFILE=1 /usr/bin/time -l buri build //...
cargo bench -p buri --features backend-llvm --bench instructions -- --kernels           # kernel-dev/* and kernel/*
```

- **Link time.** The `link` row's own and child instructions over lines, and over links. Best of 5, with the load
  recorded. Then the same for `p4`'s link alone, relinked from its `.buri/link/<key>/manifest` and the replay record.
- **Build CPU.** Dev codegen instructions a line from the goals harness, for `full` and `monorepo`, which has 32 links.
- **Runtime.** Every `kernel-dev/*` row within the 2% gate, and every `:allocations` and `:copies` row exact. The
  `kernel/*` release rows must not move at all, since release keeps lld.
- **Binary size.** Logical bytes, blocks newly allocated on disk (`du` after the build), and `__TEXT` and `__DATA` per
  program. On macOS also the first-launch wall of a new executable, median of 10.
- **Peak memory.** `/usr/bin/time -l` maximum RSS of the build, against today's 576 MB.
- **Correctness.** The native conformance suite and `cli/tests/native` through the new linker, `--check-reproducible`,
  `codesign -v`, and `sample` naming a Buri function.

### Success bar

- Link cost at most 2,000 cycles a line on `full`, a 4.8× cut. At lld's IPC that takes dev codegen from 104.6 k to
  about 86 k instructions a line.
- No `kernel-dev/*` row up by more than 2%, and every exact row unchanged.
- Peak RSS up by no more than 5%.
- New disk blocks no more than today's, and logical size up by no more than the whole runtime, 9.6 MB a program.
- Every program the conformance suite builds runs as it does linked by lld, with output, exit status and signal
  compared.

Plan dev builds first. Release stays on lld unless a later measurement shows otherwise.

## Prototype results

```text
BURI_SURGICAL_LINK=1 buri build //...   # dev, macOS arm64; anything else ignores it
```

The switch splices each dev program into a copy of an app host: all of `libburi_rt.a`, linked once per toolchain. The
program's code and data go into `__BURI_TEXT`, `__BURI_CONST` and `__BURI_DATA` before `__LINKEDIT`, its pointers join
the host's chained fixups in the host's pointer format, and an ad-hoc signature is written from the host's page hashes
plus the new pages. It lived in `cli/src/build/surgical.rs` until direct replaced it. Any refusal fell back to lld and `--verbose` said why.

Measured on 2026-12-09 against resident lld, same `buri`, best of 5, load 2.5 to 3.1, at 4.05 GHz:

| | lld | surgical | bar |
|---|---|---|---|
| link, `full` (12 programs) | 24.7 k instructions, 8.85 k cycles a line | 9.1 k instructions, 3.27 k cycles a line | 2.0 k cycles: missed |
| link, `monorepo` (31 programs) | 22.3 k instructions, 8.53 k cycles a line | 7.8 k instructions, 2.91 k cycles a line | |
| whole build CPU, `full` | 3.10 s, 134.5 k instructions a line | 2.72 s, 118.6 k a line | |
| whole build CPU, `monorepo` | 5.99 s, 174.0 k a line | 5.45 s, 159.5 k a line | |
| peak RSS, median, `full` / `monorepo` | 576 / 767 MB | 573 / 764 MB | +5%: met |
| logical size a program | | +9.56 MB on `full`, +9.09 MB on `monorepo` | 9.6 MB: met |
| new disk blocks, `full` | 162.8 MB | 171.9 MB | no more than lld: missed by 5.6% |
| `kernel-dev/*` rows | | within 0.02%, `:allocations` and `:copies` unchanged | met |
| first launch of a new program, median of 10 | 123 ms | 235 ms | |
| later launches, median of 40 | 2.1 ms | 2.6 ms | |

- **Correctness.** Program output and exit status match lld's on all 12 `full` programs and on every conformance file,
  every heap comes back empty, `codesign -v --strict` passes, `--check-reproducible` holds, and `atos` names Buri
  functions. `cli/tests/native/surgical.rs` checks these against both lld and the system linker's host.
- **Where the link time goes.** About a third is SHA-256 for the signature, already at the hardware's rate. Most of the
  rest is relocation in `image::lay_out`, writing the file, cloning the host, and sorting the fixups.
- **Why disk and launch lose.** Every program carries the whole runtime. The host's 1.4 MB `__LINKEDIT` is rewritten per
  program, and dyld applies 12,850 fixups rather than lld's 561. The first-launch check reads the whole 9.6 MB file
  rather than lld's 0.6 MB.
- **Tests that fail with the switch on** all count lld's own work, so they're expected: fake or failing linkers, archive
  staging, libSystem symbol counts, `--version` probes of the C driver, the one extra link for the app host in a fresh
  home, and the native tests' "no new executable" counts, since the harness splices rather than loads.

### Direct-write

```text
BURI_DIRECT_LINK=1 buri build //...   # dev, macOS arm64; wins over BURI_SURGICAL_LINK
```

buri writes a small host itself from only the runtime atoms the program reaches, then splices the program in with
surgical's code. Walking starts at the program's undefined symbols and cuts `libburi_rt.a`'s members at their symbols.
Unwind, exception and debug sections are dropped, since the runtime is built with `panic = "abort"`. Calls into
libSystem go through stubs and chained-fixup binds. `cli/src/build/direct.rs` holds it, and it shares the fallback
and its `--verbose` reason with surgical.

Measured on 2026-12-09, all three with the same `buri`, best of 5, load 2.3 to 2.9 (7.7 to 12.1 for `buri test`), at
4.05 GHz:

| | lld | surgical | direct |
|---|---|---|---|
| link, `full`, a line | 29.3 k instructions, 10.0 k cycles | 8.8 k, 3.09 k cycles | 9.4 k, 3.26 k cycles |
| link, `monorepo`, a line | 31.5 k, 11.7 k cycles | 7.5 k, 2.85 k cycles | 8.2 k, 2.97 k cycles |
| whole build, `full` | 3.09 s CPU, 138.2 k instructions a line | 2.63 s, 117.8 k | 2.68 s, 118.4 k |
| whole build, `monorepo` | 5.85 s, 166.5 k | 4.90 s, 142.5 k | 4.93 s, 143.2 k |
| peak RSS, median, `full` / `monorepo` | 576 / 730 MB | 573 / 756 MB | 596 / 767 MB |
| logical size a program, `full` | 12.96 MB | 22.51 MB | 13.39 MB |
| new disk blocks, `full` / `monorepo` | 372 / 592 MB | +5.6% over lld (above) | 363 / 591 MB |
| dyld fixups, `full`'s `p0` | 33,040 | | 33,225 |
| `kernel-dev/*` rows | | within 0.03% | within 0.015% |
| first launch of a new hello, median of 10 | 128 ms | 233 ms | 128 ms |
| later launches, median of 40 | 6.9 ms | 7.7 ms | 7.1 ms |
| cold `buri test //...`, `monorepo` | 150.3 s CPU, 24.3 s wall | 150.4 s, 23.9 s | 151.2 s, 24.1 s |

- **Correctness.** Output and exit status match lld's on all 12 `full` and 30 `monorepo` programs (`monorepo` prints
  timings, so digits are masked). With the switch on, the native suite passes every conformance file with every heap
  empty. Its 13 failures are the kinds surgical's list above names, plus surgical's own fallback test, since direct
  wins. `cli/tests/native/direct.rs` checks output, a 6 MB program, fixup count, codesign, `--check-reproducible`,
  abort places and `atos`.
- **What it fixes.** Disk, fixups and first launch return to lld's, at surgical's link cost. Direct's link is 6% to 10%
  dearer than surgical's because it walks and lays out the runtime each time. RSS is 3.4% over lld, inside the 5% bar.
- **Where the link time goes.** `image::lay_out` is about 39%, the SHA-256 of program pages 30%, writing 9%. The runtime
  walk and its layout, symbols and sort are about 15%. Programs average 13 MB, so the program, not the runtime,
  dominates the hashing.
- **`buri test` doesn't move.** Its links take 0.05 s of 150 s CPU. Running the tests takes the rest.
- **No unwind tables, and nothing misses them.** Nothing in a program walks its own stack: the runtime's panic hook
  prints one line and no backtrace, and aborts exit. Checked on 2026-12-10 against lld's link of the same programs:
  - Output, exit status and `RUST_BACKTRACE=1` runs match.
  - `lldb` reads code to find a caller only in a binary that has unwind tables or lists its functions in
    `LC_FUNCTION_STARTS`. With neither, a backtrace from a crash in the program showed one frame and then `start`.
    `splice.rs` now writes the list, and backtraces match lld's. That costs about 1% of the link and 0.2% of size.
  - Crash reports show the same frames.
- **The program's code is in `__TEXT`.** Crash reports and `sample` count only `__TEXT` as the executable, so they put
  any frame past it under `???`. Programs used to keep their code in a `__BURI_TEXT` segment after the runtime's
  `__DATA`. Now the host leaves room for it at the end of `__TEXT` and moves `__DATA` up, and the program's constants
  and data follow `__DATA`. `a_sample_places_a_written_programs_frames_in_it` checks it.
- **A bug surgical shared.** dyld maps from the file every page a segment's chained-fixup starts cover, so that count
  must follow the file size, not the memory size. Counting memory pages filled the runtime's zeroed data with
  whatever bytes followed `__DATA` in the file.


#### Faster and smaller, still opt-in

Measured on 2026-12-09, same `buri`, lld and direct run alternately, load 2.3 to 4.2, at 4.05 GHz:

| | lld (own + child) | direct |
|---|---|---|
| link CPU, `full` | 0.66 to 0.85 s, 10 to 13 k cycles a line | 0.143 to 0.163 s, 2.2 to 2.5 k cycles a line |
| link CPU, `monorepo` | 1.74 to 1.91 s | 0.223 to 0.235 s, 2.1 to 2.2 k cycles a line |
| whole build CPU, `full` / `monorepo` | 3.2 to 3.4 s / 6.3 to 6.5 s | 2.6 to 2.8 s / 4.8 to 5.0 s |
| peak RSS, `full` | 514 to 550 MB, footprint 509 to 521 | 541 to 555 MB, footprint 536 to 538 |
| peak RSS, `monorepo` | 690 to 733 MB, footprint 702 | 704 to 706 MB, footprint 702 to 711 |
| `full`'s `p4` | 18.29 MB | 18.46 MB, +0.9% |
| `cli/tests/native/direct.rs`'s program | 723 KB | 690 KB |

- **What made it faster.** The image's relocations look each symbol up once per object, not once per relocation.
  Names stay bytes and are read only when a symbol is kept. Four pages hash at a time, about 4 GB/s under load.
- **What made it smaller.** Each symbol name is written once, which halves the string table. Merging shared tails as
  well saves nothing more here. The code of a weak definition that another object's definition replaced is left out.
- **Why it wasn't the default yet.** `full`'s peak footprint was 3% over lld's. `p4` is still 0.9% larger, since lld's
  `-dead_strip` drops every atom `main` doesn't reach. Switching would also mean rewriting the tests that count lld's
  own work.
- **Guard.** `a_written_link_hashes_each_page_once` holds "pages hashed for signatures" to the signature's page count,
  so the link's cost follows the bytes it writes.

#### The default

Measured on 2026-12-09 on `full`, same `buri`, lld (`BURI_LINKER=lld`) and direct run alternately, five each, load 8.0
to 10.6, at 4.05 GHz:

| | lld (own + child) | direct |
|---|---|---|
| link CPU, a line | 0.75 to 0.88 s, 11.6 to 13.6 k cycles | 0.167 to 0.191 s, 2.6 to 3.0 k cycles |
| whole build CPU | 3.47 to 3.82 s | 2.90 to 3.11 s |
| peak footprint | 521 to 524 MB | 507 to 513 MB |
| `p4` | 18,286,896 B | 18,193,188 B |
| all 12 programs, logical / on disk | 155.5 MB / 159.0 MB | 154.4 MB / 158.0 MB |
| first launch of a new hello, median of 10 | 132 ms | 125 ms |

- **Smaller.** The program's atoms are stripped from `main`, as `-dead_strip` does, in the same pass that reads its
  relocations. `a_written_program_leaves_out_what_nothing_reaches` holds a program of 200 struct instances under
  lld's size.
- **Less memory.** The program is laid out straight into the output file through a shared mapping. Its dirty pages
  belong to the file, so macOS doesn't count them in `buri`'s footprint.
- **Surgical is gone.** Direct does everything it did without linking an app host per toolchain, and its programs are
  9 MB smaller. `cli/src/build/splice.rs` keeps the half both used: the segments, fixups and signature.
- **Escape hatch.** Any `BURI_LINKER` value links with a linker. The tests that count a linker's own work (fake C
  drivers, archive staging, libSystem symbol counts, driver probes) set `BURI_LINKER=lld`.
- **Fall-back.** Anything the direct link can't write goes to lld, and `--verbose` says why. No program a test can
  build reaches it: only one past 128 MB of code, out of a `bl`'s reach. `build/fell_back.rs` keeps that reason and the
  test host's, so one tested path prints both.
- **Constants past 8 MB.** `ARM64_RELOC_ADDEND` holds 24 bits and every reader sign-extends them, so stencil starts a
  new pool anchor every 8 MB, not every 16. Before that, a reference past 8 MB wrapped negative and crashed under any
  linker. ELF's `r_addend` is 64 bits and has no such limit.

#### Linux

`buri` writes Linux dev builds too, as static PIEs, in `cli/src/build/direct_elf.rs`. It walks the baked or
cross musl toolchain's archives (`libburi_rt.a`, `libunwind.a`, `libc.a`) from the program's undefined symbols, as on macOS. The
output has `R_*_RELATIVE` entries for `rcrt1.o` to apply, a `PT_TLS` segment, and no signature. aarch64 and x86_64
both work, including x86_64's TLS relaxations.

Measured on 2026-12-09 in a native aarch64 Lima VM (6 CPUs), mold (`BURI_LINKER=mold`) and direct run alternately,
five each after a warm-up, load 1.2 to 1.4. mold's link CPU is the link phase's own plus the build's child CPU:

| | mold (own + child) | direct |
|---|---|---|
| link CPU, `full` | 0.74 to 1.32 s | 0.21 to 0.39 s |
| whole build CPU, `full`, best | 3.32 s | 2.73 s |
| whole build CPU, `monorepo`, best | 7.05 s | 5.78 s |
| peak RSS, `full` / `monorepo` | 514 / 681 MB | 501 / 667 MB |
| all programs, `full` (12) / `monorepo` (31) | 165.5 / 255.1 MB | 162.7 / 249.7 MB |
| `.buri` on disk, `full` / `monorepo` | 412 / 653 MB | 373 / 608 MB |

- **It's the default.** It is better on CPU and no worse on memory, size or disk. The full suite passes in the VM
  with every conformance file's heap empty. `cli/tests/native/direct.rs` checks output, `--check-reproducible`, abort
  places, `nm` names, `strip`, the relocation count against mold's link, and that a build starts no linker.
- **A gcc `cc` doesn't matter.** gcc can't be pointed at the baked musl, so a linker's link goes through a musl
  driver on `PATH`: Debian's `musl-gcc`, or Alpine's own `cc`. That is the default on most distributions, and it
  used to fall back. A written link needs no driver, so it takes the baked musl there too. On `full` in an Ubuntu
  24.04 VM with gcc, `musl-gcc` and lld, ten cold builds each, load 3 to 4:

  | | before (lld through `musl-gcc`) | written |
  |---|---|---|
  | link CPU, own + linker child | 0.86 to 1.59 s | 0.24 to 0.45 s |
  | whole build CPU, median / best | 7.33 / 5.56 s | 6.21 / 4.91 s |
  | peak RSS, median | 1629 MB | 1610 MB |
  | link processes | 12 | 0 |
- **No musl driver doesn't matter either.** A gcc `cc` with no `musl-gcc` or `musl-clang`, as on a stock Ubuntu,
  builds, runs and tests dev builds: the written link needs no driver. `link::select` takes the profile and asks
  `direct::wanted`, so only a link a driver must run is refused, with the fix to install `musl-tools`: any
  `BURI_LINKER`, `BURI_MUSL=system`, release builds, and a written link that falls back. That last one is refused
  when it falls back, not before the build.
- **Fall-backs to the linker.** `--verbose` says why.
  - `BURI_MUSL=system`, which asks for the machine's musl.
  - `BURI_MUSL=off` (glibc). Only a toolchain built without the musl Rust target reaches it. Release, Nix and
    Homebrew builds refuse it.
  - A system musl on a toolchain that baked none, such as one built from source on Alpine.
  - A relocation type it doesn't handle, a PC-relative reference to an undefined weak symbol, or `__start_` of a
    read-only section.
- **glibc isn't written, on purpose.** It's a dynamic link: `PT_INTERP`, `PT_DYNAMIC`, `DT_NEEDED` for `libc.so.6`
  and `libm.so.6`, `.dynsym` with a hash table, PLT stubs and GOT slots, copy relocations for data such as
  `environ`, and `.gnu.version_r` entries matching the versions in each library's `.gnu.version_d`. It also reads
  shared objects and `libc.so`'s linker script, and finds `Scrt1.o`, `crtbeginS.o`, `libc_nonshared.a` and libgcc
  through the driver. That's a second linker about the size of `direct_elf.rs`, for builds almost nobody makes.
- **No unwind tables, as on macOS.** `gdb` backtraces match mold's link, at a crash, a breakpoint or on every thread.
  `eu-stack`, which `systemd-coredump` uses, walks the runtime by frame pointers instead, so a core's stacks can repeat
  a frame or stop before musl's thread entry. With mold's tables they repeat a program frame instead. Neither loses a
  frame of the program.
- **Escape hatch.** Any `BURI_LINKER` value. The Linux tests that count a linker's own work set it.

## Sources

- Roc's surgical linker, `crates/linker` at tag `0.0.0-alpha2-rolling`: ELF and PE were full, Mach-O arm64 was
  unfinished. The Zig rewrite links with an embedded LLD and plans a macOS host prelink with re-signing
  (roc-lang/roc#12577, #12822).
- Go's `cmd/internal/codesign`, and Go's missing `LC_UUID` before 1.24 (ebitengine/purego#482).
- Zig 0.16 and 0.17 release notes. Incremental linking on Mach-O is not done.
- mold's README, wild's 0.9.0 post, MaskRay's 2026-04-12 post on lld, and int3/macho-linker-bench for Apple `ld`
  against `ld64.lld`.
