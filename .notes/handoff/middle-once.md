# Middle once: handoff for phase 3

**Status:** phases 1 and 2 are on main. See the design's Plan items 1 and 2 for the measured tables. Phase 3 is next:
restore functions as early as monomorphize, so a hit skips instantiation, `middle::run` and `derive` as well as
`lower`.

Read `design/MIDDLE_ONCE.md` first, then Design 1's "Stubs from monomorphize".

Phase 3 splits in two. The first phase-3 agent spent its turns on reading and measuring and wrote no code; its plan
for **3a** follows. 3a keeps monomorphize but skips `run`, `derive` and `keys` for hits. It's worth about −1.9B on
full (~8%). Full phase 3 (3a plus 3b) re-estimates at −4.0B full (~17–19%), −3.2B monorepo (~9%), −2.4B private
(~6%), which matches the design.

## Phase 3a plan

- **Early key** in `keys.rs`, over the monomorphized program. It works like `functions()`, plus:
  - a structural intrinsic's trailing descriptor `Int`, and `Func.desc`, hash as the descriptor's content: names,
    shape, `Members` functions by symbol, back-references by path for cycles;
  - one bit per callee: single-use (`calls == 1 && refs == 0` program-wide);
  - callee keys folded over SCCs, plus the phase-1 seed.
  It also returns mono sizes and which functions sit in a multi-member SCC. Those are never early hits, because
  `tail_calls` names merged groups `$tc{n}` by program order.
- **Memo.** `memo.early: key3 -> Early` and `memo.early_seen`. `Early` holds the K1, `min_size` and `try_always`
  as `inline` saw them across rounds, the post-derive return type, post-`run` callee names as symbol hashes (for
  `dce`), and derive's `collect` facts as `(Op, Ty)` wants, `(Prim, Ty)` prims and `(Op, Ty)` results. Record only
  functions whose K1 is in `memo.funcs`, and capture facts only on a key's second sighting.
- **Choosing hits.** Candidates have their key3 in `memo.early` and K1 in `memo.funcs`. Demote, to a fixed point,
  any candidate a non-candidate caller could paste: `!recursive && !try_always && (min_size <= 6 || (built <= 6 &&
  min_size <= 96) || (single && min_size <= 96))`. Drop each hit's body, set its `ret` from the record, and put its
  facts in a new `Program` field mapped to this program's `FuncIdx` and descriptors. A symbol-hash collision turns
  early restore off for that program.
- **Passes.** `inline` takes the hit set: it computes sizes from all mono bodies before dropping, never walks hits,
  never pastes one, and treats `Live::last(h)` as false for any `h` a hit names, so a miss copies instead of moves.
  `dce::reach` follows held names for bodyless hits. `derives::collect` replays held facts at the hit's index.
  `tail_calls`, `decision` and `chunks` already skip bodyless functions.
- **`lower_unbuilt`.** `keys::functions` takes injected K1s for hits. Its body-is-none skip must let hits through to
  the phase-1 replay path. On the missing-unit redo, hits stay fixed and restore from memo IR, and their minted
  children replay in the second `native_except`.
- **Checks.** In debug, clone the mono program, run the full pipeline without hits, and compare lowered unit hashes.
  Add a `BURI_PROFILE` count such as "functions restored before inlining" and test it first.

**3b** skips instantiation itself: replay per-`Key` logs of the Monomorphizer's side effects (requests, descriptors,
engine, `js_implemented`, `cell_equal`), with key3 taken from the instance identity.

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

The release base build sits in `/private/tmp/mo3/base` with `run.sh` beside it, if that still exists.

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
