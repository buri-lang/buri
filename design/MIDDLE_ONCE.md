# Middle once

**Every program in a `buri build` monomorphizes and runs the middle end on its own, and 76–89% of the functions it
compiles are copies of another program's, 99–100% of them identical once lowered.** This note measures where that
work goes, weighs three ways to do it once, and picks a per-instance memo, landed in three phases.

Measured 2026-12-09 at `c9ae699fe` on an M3 Pro: cold `buri build //...`, `BURI_THREADS=1 BURI_PROFILE=1`, release
`buri` laid out as the archive (`bin/buri`, `libexec/buri/`), lowest of 3. Three workspaces: the goals `full` (262,352
lines, 12 native programs), the goals `monorepo` (425,819 lines, 32) and a private workspace (400,100 lines, 50). A
throwaway patch hashed every function at each stage, the way `middle::keys` hashes a body: callees by symbol, types by
identity. It turned off the unit memo, so every program built everything.

## What's shared

Compiled counts bodies summed over programs. A copy is an instance whose symbol an earlier program over the same
`Tables` already compiled. An identical copy also hashes the same.

| Stage | Compiled | Distinct | Copies | Identical copies |
| --- | --- | --- | --- | --- |
| **full** | | | | |
| monomorphize | 271,982 | 43,284 | 84.1% | 96.4% |
| `middle::run` (inline … chunks) | 82,728 | 13,151 | 84.1% | 88.1% |
| `derive` | 93,572 | 14,836 | 84.1% | 100% |
| lowered IR | 129,291 | 20,432 | 84.2% | 100% |
| **monorepo** | | | | |
| monomorphize | 107,998 | 11,607 | 89.3% | 95.1% |
| `middle::run` | 51,569 | 5,836 | 88.7% | 92.5% |
| `derive` | 58,024 | 6,485 | 88.8% | 99.7% |
| lowered IR | 98,815 | 10,761 | 89.1% | 99.8% |
| **private** | | | | |
| monomorphize | 89,415 | 17,362 | 80.6% | 97.8% |
| `middle::run` | 39,609 | 8,572 | 78.4% | 95.3% |
| `derive` | 41,663 | 8,890 | 78.7% | 98.7% |
| lowered IR | 71,821 | 17,318 | 75.9% | 99.0% |

- **The key is good.** `middle::keys::functions` gives the same key to 100%, 97.4% and 89.7% of copies after
  `derive`. No key ever maps to two lowered outputs.
- **Units hide it.** Reuse goes unit by unit, and a unit is one program's slice of one module. So `full` lowers each
  function once (20,432 bodies), the monorepo lowers 23,780 bodies for 10,901 distinct outputs, and the private
  workspace lowers 69,299 for 17,861. Its stdlib units hold a different subset in each program, so only 1,171
  functions come back.
- The earlier reading that the private workspace has only 1,171 key hits (`.notes/handoff/lower-once.md`) counted
  unit restores. It has 29,405.

## Why copies differ

Symbols whose lowered output differs between programs: 0 on `full`, 140 on the monorepo, 506 on the private workspace.
By the first stage where they differ:

| Fact | full | monorepo | private |
| --- | --- | --- | --- |
| Single-use holdings: the function holds a callee's one call in some programs | 0 | 69 | 169 |
| A pasted callee differs, for the reason above | 0 | 65 | 45 |
| Program seed: aborts name their places, values cross tasks | 0 | 0 | 87 |
| Lifted closures and fused instances of a parent that differs | 0 | 6 | 117 |
| Derived names: a derived function takes the name of the first alias of its type to reach it | 0 | 0 | 20 |
| Monomorphize output, not traced | 0 | 0 | 68 |

- **Descriptor numbering** splits a further 1,332, 85 and 226 symbols at monomorphize, and they agree again after
  `derive`. Structural intrinsics take the program's descriptor index as an integer argument, and `derives` replaces
  them.
- **Share counts** change objects, not IR. They're in each unit's codegen key already.

## Where the instructions go

One instrumented run. Dev codegen is monomorphize, middle, emit, link and the link's children, lowest of 3.

| Step (M instructions) | full | monorepo | private |
| --- | --- | --- | --- |
| monomorphize, JavaScript programs included | 3,296 | 3,062 | 2,353 |
| `middle::run`, native | 1,950 | 1,559 | 1,300 |
| `derive` | 645 | 413 | 222 |
| `keys::functions` | 885 | 658 | 524 |
| `native_except` | 524 | 777 | 3,115 |
| `rc` plan | 682 | 1,015 | 2,872 |
| `lower::run_with` | 2,131 | 1,685 | 4,450 |
| rest of middle (JavaScript's `middle::run`, units, key guesses) | 2,050 | 2,884 | 760 |
| **Dev codegen** | 22,705 (86.5k/line) | 32,846 (77.1k/line) | 35,959 (89.9k/line) |
| Peak RSS | 530 MB | 719 MB | 753–779 MB |

Native programs are 80%, 66% and 85% of the instances monomorphize builds. JavaScript needs every body, so nothing
below reaches its share.

## Per-program state that matters

- **Single-use inlining.** `inline` fixes each callee's holder from the program's own call counts (ab1d08913), so a
  function's body after `middle::run` depends on which of its callees it holds. The bit is cheap to key and rarely
  differs: 0, 86 and 178 symbols.
- **`rc` share counts.** `fans_out` and `crosses_tasks` are program-wide. Crossing is in every key's seed. Share counts
  only touch objects.
- **Per target.** Keys and the memo are per `Tables`, and a build has one per compilation: one for `full` and three
  each for the others. Two targets of one compilation share a key only when every input agrees.
- **Determinism.** Today's memo is exact: a hit is what the program would make alone, and debug builds check that
  (`agrees_with_full_making`). Names in keys hash by interned address, so keys never leave the process. Anything
  below has to keep both.

## Design 1: a per-instance memo keyed by the facts

Extend step 2's memo (`.notes/design/lower-once.md`) from units to functions, then to the front of the pipeline.

```text
key(f) = H(seed, symbol(f), [(symbol(g), key(g)) for g f names], holds(f))
```

- **Function-level restore.** A function whose key another program made skips `native_except`, the `rc` plan and
  `lower`. It takes its `rc` summary and its lowered `ir::Func`, with its lifted closures and fused instances, from
  the memo. IR names functions by `FuncIdx` and types by `ir::TypeId`, so a restore maps both through symbols and
  `Ty`s. Units still render and emit as today.
- **Keys from the instance graph.** Hash each instance from its symbol and its requests, before monomorphize builds
  it. Number descriptors by type and name derived functions by type first, so a body is a function of its symbol.
- **Stubs from monomorphize.** A hit is never instantiated. The memo replays its requests, gives `inline` its facts
  and finished size, and keeps the post-`middle::run` body of each instance small enough to paste (at most 96), so a
  miss still inlines it.

Savings, in dev codegen instructions per line:

| Phase | full | monorepo | private |
| --- | --- | --- | --- |
| Function-level restore | 0 | ~3.2k (4%) | ~16.3k (18%) |
| Keys from the instance graph | ~3.0k (3.5%) | ~1.4k (2%) | ~1.2k (1%) |
| Stubs from monomorphize | ~14.3k (17%) | ~6.9k (9%) | ~5.3k (6%) |
| **Total** | **~17.3k (20%)** | **~11.5k (15%)** | **~22.8k (25%)** |

Each row is the hit share of the steps it skips, less a guessed overhead: 10% for relocating IR, 15% for replaying
requests. On `full` the first row is 0, because `full` already lowers each function once.

- **Memory.** Restore holds the IR of every function made: 24, 17 and 30 MB as rendered text, perhaps twice that in
  memory, so up to +8% peak on the private workspace. Summaries are ~150 B each, under 7 MB. Pastable bodies are a
  fraction of the +169 MB that keeping every body cost when step 3 was tried. Hits drop their bodies, so each
  in-flight program shrinks by its hit share. Peak RSS should stay flat through phase 2, and phase 3 has to show it.
- **Determinism.** By construction: a key covers every input, so which program fills the memo first never changes a
  byte. Debug builds rebuild every hit and compare, as today.
- **Risks.** A key that misses an input is a silent miscompile, and the IR relocation is new code. Keying single-use
  holdings costs a few hits and changes no output.
- **Gates.** `cli/tests/build/codegen_sharing.rs` (alone and together build the same bytes, and profile counts),
  `agrees_with_full_making` across every debug e2e test and the conformance suite, the goals count rows, and the
  coverage gate. Inlining doesn't change, so the runtime instruction rows hold as they are.

## Design 2: a union-of-programs pass

Monomorphize every program's roots into one `Program`, run the middle end once over the union, and let each program
pick its units.

| | full | monorepo | private |
| --- | --- | --- | --- |
| Saving, upper bound | ~20.2k (23%) | ~14.3k (19%) | ~27.6k (31%) |
| Union over the largest program | 1.3× the bodies | 2.3× | 2.5× |

- **Determinism breaks** unless every per-program fact goes first. Single-use counts, descriptor numbers, derived
  names and unit order (by function index, in monomorphization order) would all follow the build set, so
  `buri build //a` and `buri build //...` would write different bytes for `//a`.
- **Memory** grows with the build, not with the largest program.
- **Parallelism** drops: one middle-end run instead of one per program.
- **Partial builds** gain nothing, and a large build pays for every target it holds.
- **Gates.** The same tests, but the alone-versus-together tests would fail until the middle end has no per-program
  facts left.

Its extra 3–6 points over design 1 come from skipping keys and stub overheads. They aren't worth those four problems.

## Design 3: a context-free middle end, keyed by symbol

Make every pass a function of the instance alone, then key the memo by `(seed, symbol)`, with no hashing.

- Count single-use call sites over the compilation, not the program, so a function's holder is the same everywhere.
- Number descriptors and name derived functions by type.

| | full | monorepo | private |
| --- | --- | --- | --- |
| Saving | ~18.5k (21%) | ~13.4k (17%) | ~25k (28%) |
| Memory | as design 1 | | |

- **Determinism.** By construction, but only if no per-program fact is left. A missed one gives a silent miscompile
  that no key can catch.
- **Risks.** A compilation-wide single-use count stops inlining a callee that's single-use only in some programs. The
  -O1 runtime rows and the run-dev instruction rows would have to absorb that. The gain over design 1 is 1–3 points,
  because design 1's keys already catch 90–100% of copies.

## Plan

Design 1, with design 3's naming fixes as part of phase 2. Each phase lands alone, with e2e tests in
`codegen_sharing.rs` that check bytes, output and `BURI_PROFILE` counts.

1. **Function-level restore after `derive`.** Make the memo per function and restore lowered IR, keyed by today's
   `keys::functions`.
   - Expect: the private workspace `function bodies lowered` 69,299 → ~21k and dev codegen −15–18%; monorepo −4%;
     `full` unchanged.
   - New count: `functions restored from another program`.
   - Stop if peak RSS rises over 5% and dropping IR after the last program that can use it doesn't fix it.
   - Built: a program keeps a function's lowered IR only when its key is the second sighting, so keys that never
     repeat cost nothing. Kept IR is packed as varints into 1 MiB chunks, naming callees by symbol and types by
     `Ty`. Debug builds unpack each packed function and check it packs back to the same bytes. The unit partition
     also stopped building a string per function, which pays for the memo's bookkeeping on `full`.
   - Measured (release, `BURI_THREADS=1`, lowest of 3), `middle` M instructions, peak memory and bodies lowered:

     | | full | monorepo | private |
     | --- | --- | --- | --- |
     | `middle` | 8,741 → 8,591 (−1.7%) | 8,796 → 8,403 (−4.5%) | 13,081 → 10,657 (−18.5%) |
     | Peak memory | 534 → 530 MB | 716 → 726 MB (+1.4%) | 795 → 816 MB (+2.6%) |
     | Bodies lowered | 20,432 | 23,780 → 18,152 | 69,299 → 46,810 |
     | Restored | 0 | 6,419 | 23,280 |

2. **Cheaper reuse, not new keys.** Keys from the instance graph were dropped. A dump of every lowered function showed
   that a program-independent key could reuse 1,195 more bodies on the monorepo and 2,943 on the private workspace,
   about 6% of those lowered, while 134 and 352 same-symbol copies lower differently and still need today's context.
   Reading the cache was the bigger cost, so phase 2 went there:
   - The cache holds open each entry this process stored or checked, for the round. Programs built together read each
     unit they share once per program, and opening an entry and reading its tag cost more than reading its bytes. An
     entry is written once and never again once its bytes match its tag, so an open one keeps the bytes it was checked
     to have.
     It holds at most a quarter of the process's open-file limit, capped at 4096, so a low `ulimit -n` still leaves
     room for the linker and tests. New count: `cache entries opened`.
   - A function in a unit another program lowered under another key is kept the first time it's made, not the second.
     A library unit each program reaches a different part of is one later programs are likely to make again.
   - The partition names a unit once a module, not once a function. New count: `unit names built`.
   - Measured (release, `BURI_THREADS=1`, lowest of 3, against `e2e9e9e03`), `middle` M instructions and peak memory:

     | | full | monorepo | private |
     | --- | --- | --- | --- |
     | `middle` | 8,610 → 7,580 (−12.0%) | 8,423 → 6,927 (−17.8%) | 10,648 → 9,079 (−14.7%) |
     | Peak memory | 532 → 533 MB | 721 → 732 MB (+1.5%) | 809 → 822 MB (+1.6%) |
     | Bodies lowered | 20,432 | 17,361 → 17,019 | 46,019 → 33,438 |
     | Restored | 0 | 6,419 → 6,761 | 23,280 → 35,861 |

     The first build under a new `HOME` lowers 791 more bodies and emits about 1.2% more, before and after alike, so
     compare builds whose `HOME` has built once.
     The goals rows, counted by callgrind on Linux, fell under 1%. Callgrind counts no kernel work, and most of what
     an entry held open saves is the kernel's.
3. **Stubs from monomorphize.** Hits skip instantiation, `middle::run` and `derive`. Expect `full` −17%, monorepo
   −9%, private −6%. The earlier body-copying attempt (−4% of monomorphize, +31% memory) shows the stub has to skip
   both building and cloning.
   - Tried, not landed (3a): keep monomorphize, and skip `run`, `derive` and `keys` for a function whose key over its
     monomorphized body two programs made before. Its diff is kept as `~/.buri-agent/middle-once/3a.patch`. It was
     byte-identical and passed the debug check that reruns the whole middle end.
   - Measured (release, `BURI_THREADS=1`, lowest of 3, against `950ad02df`), `middle` M instructions and peak memory:

     | | full | monorepo | private |
     | --- | --- | --- | --- |
     | `middle` | 7,571 → 9,843 (+30%) | 6,924 → 7,818 (+13%) | 9,068 → 9,136 (+0.7%) |
     | Peak memory | 525 → 560 MB (+7%) | 720 → 725 MB | 816 → 814 MB |
     | Hits | 34,592 | 31,608 | 278 |

   - Per step, full and monorepo, M instructions:

     | Step | full | monorepo |
     | --- | --- | --- |
     | early key | 0 → 997 | 0 → 669 |
     | `run` | 1,942 → 1,731 | 1,557 → 1,344 |
     | `derive` | 645 → 596 | 411 → 349 |
     | `keys` | 883 → 683 | 658 → 461 |
     | `native_except` | 515 → 701 | 648 → 709 |
     | plan | 679 → 997 | 843 → 919 |
     | lower | 2,137 → 3,200 | 1,674 → 2,143 |

   - Why it lost:
     - Hashing every monomorphized body costs as much as the whole saving.
     - Hits are mostly small leaves. `run` fell 11–14%, though most functions hit, because inlining's work is in
       the large callers, which stay misses.
     - A hit needs lowered code in the memo. On `full` units restore whole, so no function's code is kept. Keeping
       the code of each function a third program sees lowered 12k more bodies.
     - Each hit is restored from the memo even in a unit restored whole, which `plan` and `lower` pay for.
     - The private workspace hit little, for reasons not found. Early restore is off in a program a backend might
       refuse for a missing operation, and it looked for hits in only 32 of 49 programs.
   - Tried, not landed (3b): monomorphize replays an instance's requests from a trace another program recorded, and
     leaves out the body of a hit that outlives inlining and sits in a unit restored whole or has code in the memo.
     Its three steps are `~/.buri-agent/middle-once/3b-steps/000{1,2,3}-*.patch` on `21b074f17`, with their logs.
     It was byte-identical and passed the debug check that rebuilds the program without the memo.
   - The third step cut what the first two cost: a trace is kept only the second time its key is built, traces are
     packed into a few long lists, early keys and unit prints go only to what a program can take or remember, and
     `inline` starts from the graph monomorphize already built.
   - Measured (release, `BURI_THREADS=1`, lowest of 3, interleaved with `21b074f17`), monomorphize plus `middle` in
     M instructions, and peak memory:

     | | full | monorepo | private |
     | --- | --- | --- | --- |
     | Base | 10,851 / 531 MB | 9,975 / 732 MB | 11,422 / 825 MB |
     | Steps 1–2 | 10,725 / 581 MB | 9,369 / 758 MB | 11,590 / 843 MB |
     | Step 3 | 10,627 (−2.1%) / 551 MB (+3.7%) | 9,282 (−6.9%) / 737 MB (+0.7%) | 11,480 (+0.5%) / 825 MB |
     | Hits | 39,562 | 28,993 | 370 |

   - Why it stopped: the budget was peak memory within +3% and no bench rising, and step 3 misses both.
     - The private workspace pays for every program and gains little. Of 1,523 replays, 370 became hits.
       Monomorphize rose 65 M: 35 M of keys, prints and kept traces after the build, and about 30 M of per-instance
       lookups and recording during it. `middle` saved about 5 M.
     - A hit saves little in `middle` there, because phase 2 already restores most of its lowering.
     - On `full`, peak stayed 20 MB over base.
     - Letting a hit through when only other names share a symbol hash raised hits to 574. It made `middle` rise
       further, though. Callers of some hits got function keys other programs hadn't stored, and 244 more bodies were
       lowered. Not chased.

Out of scope: JavaScript programs, coverage builds, release (LLVM needs every body), and a lone program, as in
`lower-once.md`. Emitting each function once (the gap report's change 2) stacks on phase 1 and is the next lever
for stencil bytes.
