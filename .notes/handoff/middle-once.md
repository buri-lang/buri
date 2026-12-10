# Middle once: handoff for phase 3

**Status:** phases 1 and 2 are on main. See the design's Plan items 1 and 2 for the measured tables. Phase 3 is next:
restore functions as early as monomorphize, so a hit skips instantiation, `middle::run` and `derive` as well as
`lower`.

Read `design/MIDDLE_ONCE.md` first, then Design 1's "Stubs from monomorphize".

## Why it pays

- Phase 2 left `middle` at 7,580 / 6,927 / 9,079 M instructions (full / monorepo / private), and monomorphize at
  3,283 / 3,048 / 2,340 M. Both run for every copy, though 84–89% of instances are copies of another program's.
- `full` gains most (design: −17%), because phases 1 and 2 restored nothing there: it already lowers each function
  once.

## Where to start

- `cli/src/build/actions.rs`: `UnitMemo`, `Made`, `lower_unbuilt`, `agrees_with_full_making`. The memo keys a function
  by `middle::keys::functions`, which walks the derived body, so it can't answer before `derive`.
- A hit needs a key from its symbol, its requests and its holdings before monomorphize builds it. Phase 2 dropped
  keys from the instance graph on their own: 134 (monorepo) and 352 (private) same-symbol copies lower differently,
  so the key must still cover what makes them differ.

## What to get right

- **Inlining.** A stub still has to give `inline` its facts and finished size, and keep a pastable body (at most 96)
  so a miss can inline it. Inlining must not change, or the runtime instruction rows move.
- **Memory.** The earlier body-copying attempt cost +31% peak. The stub has to skip both building and cloning. Stop
  and report if peak rises over 5% on any bench.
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
