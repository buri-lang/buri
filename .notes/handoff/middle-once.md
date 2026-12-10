# Middle once: handoff for phase 3b

**Status:** phases 1 and 2 are on main. Phase 3a was built and measured, and lost: `middle` rose 30% on `full` and
13% on the monorepo. It isn't on main; the code is on branch `middle-once-3a-code` (`607991c08`). The design's Plan
item 3 has the tables and why it lost. Read `design/MIDDLE_ONCE.md` first.

## What 3a showed

- A key that hashes each monomorphized body costs 669–997 M a build, as much as everything 3a saved.
- Skipping `run` for hits saved only 11–14% of it, though most functions hit. Hits are small leaves; inlining's work
  is in the large callers that stay misses. The design's −1.9B for 3a was about four times too high.
- So 3b only pays if its key is near free and it skips instantiation itself. Monomorphize is 3,276 / 3,055 / 2,347 M
  (full / monorepo / private).

## Before writing 3b

Measure first, with a throwaway patch: how many of monomorphize's instructions go to instantiating functions that
3a's key found as hits. If that share is small too, stop and report; 3b's −4.0B estimate rests on the same
assumption that failed in 3a.

## Reusable from 3a

On `middle-once-3a-code`:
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
