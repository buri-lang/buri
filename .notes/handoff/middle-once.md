# Middle once: handoff for phase 1

**Status:** phase 1 is built: second-sight keep, packed IR, restore by symbol. See the design's Plan item 1 for the
measured table. Phase 2 (keys from the instance graph) is next. Notes for it:

- A restored parent re-mints its `$fusedN`/`$fnN` children in place through `middle::Minting`'s replay. A function
  inside a unit restored whole mints nothing, so its children's `FuncIdx` differ from a full making's.
  `agrees_with_full_making` matches functions by symbol for that reason.
- `cache_get` costs ~1.2B of `middle` on `full` and is untouched.

Read `design/MIDDLE_ONCE.md` first. Phase 1 is **function-level restore after `derive`**: a function whose
`middle::keys::functions` key another program over the same `Tables` already made skips `native_except`, the `rc` plan
and `lower`, and takes its `rc` summary and lowered IR from the memo.

## Why it pays

- The private workspace lowers 69,299 bodies for 17,861 distinct outputs, because `UnitMemo` restores whole units
  only. 29,405 of its copies already share a key with an earlier program. The monorepo lowers 23,780 for 10,901.
- `full` already lowers each function once, so it must not move.

## Where to start

- `cli/src/build/actions.rs`: `UnitMemo`, `Made`, `MadeUnit`, `lower_unbuilt`, `agrees_with_full_making`.
- `middle::native_except(program, fixed)` already skips functions in `fixed` and takes their `rc` answers from it.
- `lower::run_with(.., built)` lowers unbuilt functions to stubs. A restored function needs its memoized `ir::Func`
  in that slot instead.

## What to get right

- **Minted children.** `closures` names a lifted lambda `{parent}$fn{n}` and `fuse` names `caller$fused{n}`, both in
  the parent's unit. A restored parent brings its children. They need slots in this program's table.
- **Relocation.** IR names functions by `FuncIdx` and types by `ir::TypeId` (interned per `ir::Program`). Store them
  as symbols and `Ty`s, and map them back on restore.
- **Unit keys.** Units still render each member's IR for their codegen key (`unit_hashes`), so restored IR must render
  byte for byte as built. `agrees_with_full_making` should compare per function too.
- **Memory.** Measure peak RSS (`/usr/bin/time -l`). Stop and report if it rises over 5% on any bench and dropping IR
  after the last program that can use it doesn't fix it.
- The coverage gate compares exact fractions. A skipped pass can lose a covered branch far away.

## Tests

In `cli/tests/build/codegen_sharing.rs`, assert bytes, output and `BURI_PROFILE` counts only:

- Two programs reach different subsets of one library module, so their units differ. Each shared function is lowered
  once (`function bodies lowered`), and a new count, `functions restored from another program`, says how many came
  back. Executables match the ones built alone.
- A shared function with a lifted closure and a fused chain restores both, and the program runs right.
- A library function edited between builds is lowered again in every program.

## Measuring

Cold `buri build //...`, `BURI_THREADS=1 BURI_PROFILE=1 /usr/bin/time -l`, lowest of 3, release `buri` laid out as
`bin/buri` plus `libexec/buri/{ld64.lld,ld64.lld-resident}` from the flake's `lld-with-resident`. Workspaces: the
goals `full` and `monorepo`, and the private scratch copy (`~/.buri-perf/workspace-copy-patches.md`, needs
`RUSTUP_TOOLCHAIN=1.99.0` and `/opt/homebrew/opt/rustup/bin` on `PATH`). Dev codegen is monomorphize + middle + emit
+ link + link's children.

Before (`c9ae699fe`), M instructions:

| | full | monorepo | private |
| --- | --- | --- | --- |
| Dev codegen | 22,705 | 32,846 | 35,959 |
| `native_except` + plan + `lower` | 3,337 | 3,477 | 10,437 |
| Peak RSS | 530 MB | 719 MB | 753–779 MB |

The measurement patch and its analyzer are in `~/.buri-agent/middle-once/` (`measure.patch`, `analyze.py`,
`run.sh`). `BURI_DUMP_MIDDLE=<dir>` writes each program's per-stage hashes, and `BURI_SPLIT=1` prints each middle
step's instructions. Never land them.
