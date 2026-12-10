# Middle once: handoff after phase 3b

**Status:** phases 1 and 2 are on main. Phases 3a and 3b were built and measured, and neither landed. 3b replays
instances from traces other programs recorded. It cut monomorphize plus `middle` by 2.1% on `full` and 6.9% on the
monorepo. It also raised the private workspace by 0.5% and `full`'s peak by 3.7%, over the budget of no rise and +3%.
The design's Plan item 3 has the table and why. The patches are `~/.buri-agent/middle-once/3b-steps/` (three steps
on `21b074f17`, with logs) and `3a.patch`. This line is closed: start new work from the design doc, not from here.

What a next attempt would have to fix, from 3b:
- A program that takes nothing must pay nothing. 3b still spent ~4 M per program on keys, prints and kept traces,
  and ~200 instructions per instance on lookups.
- A hit has to save more than phase 2's restore already does. On the private workspace it saved about 5 M in all.
- Letting a hit through when only other names share its symbol hash gave callers function keys no program stored.
  The cause wasn't found.

## What 3a showed

- A key that hashes each monomorphized body costs 669–997 M a build, as much as everything 3a saved.
- Skipping `run` for hits saved only 11–14% of it, though most functions hit. Hits are small leaves; inlining's work
  is in the large callers that stay misses. The design's −1.9B for 3a was about four times too high.
- So 3b only pays if its key is near free and it skips instantiation itself. Monomorphize is 3,276 / 3,055 / 2,347 M
  (full / monorepo / private).

## Measured before 3b: go

Monomorphize's work does sit in the copies, unlike `run`'s. A hit is a function whose key from its symbol and the
keys of what it requests another program saw first. Release, `BURI_THREADS=1`, at `3507c2643`, M instructions:

| | full | monorepo | private |
| --- | --- | --- | --- |
| monomorphize / `middle` | 3,280 / 7,575 | 3,049 / 6,924 | 2,344 / 9,070 |
| Hits | 83% | 87% | 80% |
| Instantiating hits | 2,132 | 2,092 | 1,423 |
| Less their requests, which a replay makes again | 1,610 | 1,707 | 1,020 |
| Of that, in hits that outlive inlining and need no new code | 577 | 1,043 | 164 |
| Key and memo lookup, measured 71 / 32 / 35, doubled for what it leaves out | 140 | 64 | 70 |
| **Saving, floor** | **~440 (5.8% of `middle`)** | **~980 (14%)** | **~95 (1%)** |
| Saving, ceiling | ~1,470 (19%) | ~1,580 (23%) | ~790 (8.7%) |

- **Floor.** Counts only hits that outlive inlining and sit in a unit restored whole or have code in the memo. It
  leaves out hits inlining pastes away (64% of the hit work on `full`), because pasting one into a miss needs a copy
  of its body, and copying cost about as much as building in the earlier attempt. On the private workspace it also
  leaves out the programs early restore skips today. It counts none of `run`, `derive` and `keys`, which 3a cut by
  460 M on `full`.
- **Ceiling.** Every hit pays, except the ones that would need code the memo hasn't got.
- **Full needs no extra lowering.** Every hit on `full` that outlives inlining is in a unit restored whole. 3a lowered
  12k more bodies only because it restored each hit on its own, even in a whole unit, and kept code for it. 3b must
  not: a hit in a whole unit needs only its function key from the memo.
- **Why the private workspace hit 278 functions.** Of its 49 programs, 12 are the linux build of a program that uses
  networking, which the cross runtime lacks, so they're `refusable`. 5 sit alone on their tables. Of the 32 left, the
  14 largest stop at once: `Early::choose` gives up when two functions share a symbol, and `core_str$Str_compare` is
  both an intrinsic and a body there. Monomorphize's own one-symbol check skips intrinsics; `choose` doesn't. That
  leaves 18 small scripts. Separately, 3a's key matched 46% of functions across programs there, against 80% for a
  key from symbol and requests. Not chased.
- **How.** `mach_absolute_time` around each instantiation and each request, as a share of monomorphize, times its
  instruction count. Counting instructions directly agreed within 10%, but each read costs ~1,500 instructions. The
  patch is `~/.buri-agent/middle-once/probe3b.patch`, on top of 3a's code. Peak memory wasn't measured.

Build 3b in this order, and stop if a step misses its floor:
1. Hits that outlive inlining in units restored whole: `full` should save ~440 M. Fall back to building the program
   without the memo when a unit's object turns out missing.
2. Hits the memo has code for: the monorepo should reach ~980 M.
3. `choose` skips intrinsics when it checks symbols, and works in `refusable` programs: private toward ~790 M.
4. Pasted hits, only if a miss can take the memo's body without copying it.

## Reusable from 3a

In `3a.patch`:
- `keys::early`, with cyclic flags and a single-use bit per callee.
- `inline::run_holding` and `Graph::hold`/`pastable`: inlining that never walks or pastes a hit, demoting to a fixed
  point any hit a miss could paste.
- `dce::run_holding`, `derives::run_holding` and `held_prims`: passes over a program whose hits have no body.
- `lower_unbuilt` with injected keys (`keys::functions_with`), and the debug check against the whole middle end on a
  clone of the monomorphized program (`Full::Mono`).
- Three e2e tests in `codegen_sharing.rs`. The bugs they caught: facts taken after `derive` rewrote a body, and a hit
  that inlining left unreached still counted as fixed.

Avoid what cost 3a: restoring hits in units restored whole, and lowering extra bodies on `full` to keep their code.

## Base figures at 950ad02df

M instructions, second build per `HOME`, `BURI_THREADS=1`. Measured with a temporary per-platform split patch.

| Step | full | monorepo | private |
| --- | --- | --- | --- |
| monomorphize | 3,276 | 3,055 | 2,347 |
| `run` | 1,942 | 1,557 | 1,295 |
| `derive` | 645 | 411 | 221 |
| `keys` | 883 | 658 | 524 |
| `native_except` | 515 | 648 | 1,559 |
| plan | 679 | 843 | 1,410 |
| lower | 2,137 | 1,674 | 3,494 |
| peak memory | 532 MB | 731 MB | 823 MB |

The step split patch for 3a's code is `~/.buri-agent/middle-once/split3.patch` (`BURI_SPLIT=1`).

## Why it might pay

- Monomorphize runs for every copy, though 84–89% of instances are copies of another program's.
- Phases 1 and 2 restored nothing on `full`, which already lowers each function once.

## Where to start

- `cli/src/build/actions.rs`: `UnitMemo`, `Made`, `lower_unbuilt`, `agrees_with_full_making`. The memo keys a function
  by `middle::keys::functions`, which walks the derived body, so it can't answer before `derive`.
- A hit needs a key from its symbol, its requests and its holdings before monomorphize builds it. Phase 2 dropped
  keys from the instance graph on their own: 134 (monorepo) and 352 (private) same-symbol copies lower differently,
  so the key must still cover what makes them differ.

## What to get right

- **Inlining.** A stub still has to give `inline` its facts and finished size, and keep a pastable body (at most 96)
  so a miss can inline it. Inlining must not change, or the runtime instruction rows move.
- **Memory.** The earlier body-copying attempt cost +31% peak. The stub has to skip both building and cloning. Peak must
  stay within +3% of 950ad02df on every bench.
- **Minted children and relocation** work as in phase 1: restored IR names callees by symbol and types by `Ty`.
- The coverage gate compares exact fractions. Refactor away branches a skipped pass leaves unreachable; don't guard.

## Tests

In `cli/tests/build/codegen_sharing.rs`, assert bytes, output and `BURI_PROFILE` counts only: a shared function is
instantiated once across programs, executables match the ones built alone, and an edited library function is made
again in every program.

## Measuring

Cold `buri build //...`, `BURI_THREADS=1 BURI_PROFILE=1 /usr/bin/time -l`, lowest of 3, release `buri` laid out as
`bin/buri` plus `libexec/buri/{ld64.lld,ld64.lld-resident}`. Workspaces: the goals `full` and `monorepo`, and the
private scratch copy (`~/.buri-perf/workspace-copy-patches.md`, needs `RUSTUP_TOOLCHAIN=1.99.0` and
`/opt/homebrew/opt/rustup/bin` on `PATH`).

- Give each binary its own `HOME` and discard the first build in it: a new `HOME` lowers 791 more bodies on the
  monorepo and emits ~1.2% more, for any binary.
- The `BURI_DUMP_MIDDLE` and `BURI_KEYDUMP` patches live in `~/.buri-agent/middle-once/`. Never land them.
