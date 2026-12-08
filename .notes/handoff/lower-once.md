# Lower once: handoff for step 3

Step 2 of `.notes/design/lower-once.md` is on main (c6535c778). A function another program in the same `buri build`
made skips the native passes after `derives`, and `rc` takes its answers from the memo.

- `middle::keys` (was `fingerprint`) keys each function after `derives`: its own hash names callees by symbol, then
  folds in the keys of what it calls and of the loops that `continue` into it. A cycle is hashed whole. A unit's key
  is its name and its members' keys.
- `middle::native_except(program, fixed)` takes the fixed bodies out (`take_body`), runs fuse through `rc` answers,
  and puts them back. `rc::answers` seeds ownership, purity and can-abort from `fixed`.
- `fuse` names a minted instance `caller$fused{n}`, so it lands in the caller's unit.
- `cli/src/build/actions.rs`: `UnitMemo` holds, by unit key, the hashes and the members' `rc::Summary`s.
  `lower_unbuilt` looks units up, and a unit whose object is missing redoes only its own members.
  `agrees_with_full_making` (debug only, under `profile::uncounted`) reruns everything and asserts.
- e2e: `programs_built_together_make_each_function_they_share_once` in `cli/tests/build/codegen_sharing.rs`.
  The guard is `bodies walked for calls and effects`. The cross-runtime tests exercise the missing-object path.

## Measured

macOS, release, `BURI_THREADS=1`, dev codegen instructions per line (process + lld, less parse, check, other):

| Workspace | Before | After |
| --- | --- | --- |
| bench full | 113.4k | 108.4k (−4.4%) |
| bench monorepo | 122.6k | 120.2k (−1.9%) |
| private copy | 188.9k | 181.8k (−3.8%) |
| aarch64 ci goals row (VM) | 34,167.6 | 33,488.0 (main had moved up 0.8% meanwhile) |
| aarch64 monorepo-ci goals row (VM) | 15,866.4 | 15,760.2 |

Peak memory is flat within noise (full 536 MB both; private 767 to 774 MB). Runtime kernels build byte-identical.

The design expected −10% on full. The gap:

- Keys cost about 1B instructions on full (3%): 853M for function keys, 144M for unit keys. `lower::units`
  allocates a String per function name.
- `inline`, `dce`, `decision`, `tail_calls` and `derives` still run on hits. Step 3 removes most of this.
- Lowering on full is 4.05B, of which about 1.1B is `cache.get_checked` reading and checksumming the 2,681 restored
  objects.

## For step 3

- Keys are transitive, so a unit hits only when everything it reaches is the same. The private copy restores 266
  units against step 1's 288, which hashed callees shallowly. The `rc` summaries need the transitive key; a shallow
  fallback for restoring alone would win those 22 back.
- Names in keys hash by the address of their interned text, so a key means nothing outside the process. Fine while
  the memo is per build.
- `functions compiled` now counts only pre-cut members of hit units, since lambdas and fused instances aren't minted
  for them.
- `loop_temps::a_loop_keeps_registers_only_from_its_own_arithmetic` reads 5,300.0 to 5,300.5 idle and 5,301.6 to
  5,302.0 under load, over its 5,301 bound. The binaries are byte-identical before and after step 2, so the bound is
  too tight for load, not a regression.
