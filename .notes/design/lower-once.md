# Lower once: monomorphize, middle and lower once per build

On bench `full`, a dev build compiles 203,950 functions, but only 63,313 are distinct (3.2×). Monomorphize, the
middle passes and lowering run again for every program that reaches a function. That's ~11.5k of dev codegen's
36.7k cycles/line gap (`~/.buri-perf/compile-speed-gap-2026-12-07.md`).

**Chosen: a memo per function instance, keyed before monomorphize builds the body.** Not a whole-build union pass.

## The key

```text
key(f) = H(symbol(f), shares, [(key(g), single(f, g)) for each callee g of f])
```

- `symbol(f)` already names the generic and its type arguments' hash. With one shared `Tables`, it fixes the
  monomorphized body: the 2026-11-07 dumps found no difference from monomorphization context, layouts or ordering.
- `single(f, g)` is one bit: `g` is single-use here, and `f` holds its one call site (see step 1).
- `shares` is the program's `runtime_table::shares_counts` answer. One bit, so each function has at most two keys.
- Callees come first. A strongly connected component gets one key over all its members, as `tail_calls` and the `rc`
  fixpoints already treat it.
- Hashing needs no body walk, only the call graph, so it's cheaper than today's `middle::fingerprint`, which it
  replaces.

The memo lives on `Tables::later`, like `UnitMemo`, for one process's build. A program compiles each function by key:

- **Hit:** the function is a stub. It has its signature, callee list, `rc` answers (ownership row, purity,
  can-abort) and inliner facts, all from the memo. It has no body, and no pass walks it.
- **Miss:** it's built and run through every pass as today. Its summary goes into the memo afterwards.

Lowering and emission still work per unit. A unit is restored when every member is a hit and the cache holds its
object, so `UnitMemo` keys on the members' keys instead of the post-middle fingerprint.

Programs built side by side claim units. A program first waits for any of its units another program claimed for the
same output, then claims every unit nobody has made, and gives its claims up once its objects are stored. It never waits
while holding claims, so two programs can't wait on each other. On `full`, bodies lowered stay at 20,432 at 1, 4 and 12
threads (before: 49k at 4, 106k–118k at 12).

## Why not a whole-build union pass

A union pass would monomorphize every program's roots into one `Program`, run the middle once, and let each link pick
its units.

- **Output would depend on the build.** Single-use counts and `crosses_tasks` would be build-wide, so
  `buri build //a` and `buri build //...` would write different bytes for `//a`. Fixing that means computing
  per-program facts inside the union, which is the memo's key with more machinery around it.
- **Memory.** One `Program` holds all 63,313 trees at once, about 3.7× the average program's 17k functions. Today a
  worker holds one program at a time. emit-once found +9–23% peak RSS from holding code bytes alone.
- **Parallelism.** Programs compile side by side today. A union is one middle-end run, so a multi-core build loses
  its spread.
- **Partial builds.** A build of one target gains nothing, and the union pays for every target it holds.

The memo keeps today's pipeline and per-program `Program`. It can only skip work, never change what's built.

## The objections to one program

"Compile every program in one program" was rejected because `shares-counts`, task crossing and single-use inlining
become build-wide, and each link reads every program's code. Under the memo:

- **Single-use inlining** stays per program. Today `inline` recounts call sites each round, and copies made by
  inlining count, so a body's result hangs on program-wide counts mid-pass. Step 1 freezes the count: a callee is
  single-use when the monomorphized program has one call site and no other reference to it, and it's inlined only
  into the function holding that site. Then a function's inlined body depends only on its callees and their bits,
  and the bits are in the key. Output changes slightly from today, the same way in every program (see step 1).
- **Share counts** stay per program. `shares` is in every key, as it's already in every unit's `codegen` key.
- **Task crossing** is `rc`'s `crosses_tasks`: is a crossing intrinsic reachable? It's computed per program from the
  function set, which hits keep in full as stubs. Only `shares_counts` reads it, and that's in the key.
- **Per-target independence** holds by construction. A key covers every input to a function's output, so a hit
  equals what the program would build alone. Debug builds build every hit too and assert the summary and IR match,
  as `agrees_with_full_lowering` does now.
- **Links read only their own program's objects.** Units stay per program and module.
- **Dead bodies** ("never built" stubs) and units' membership stay per program. Reachability and `lower::units`
  run on the stub-filled program as today.
- **The test entry** unit is never memoized. Its key already folds in the test set.
- **Closure symbols** are numbered within their parent, so lifted lambdas have the same symbol in every program.
- **Derived functions** are named by type and operation, and their bodies follow from the type, so they key like
  instances.

What stays out of scope:

- **Coverage builds.** Counter indices are numbered per program, so the memo is off with coverage, like `--force`.
- **Release (LLVM).** It needs every body for whole-module `default<O2>`, and its key depends on which functions
  other units name. The memo is stencil-only, as `UnitMemo` is today. Step 1's inlining change reaches release too.
- **Pages (JS).** They need every body, so the memo is off. Step 1 changes their inlining too.
- **A lone program.** Nobody to share with, so no keys, as today.

## Effect

Cycles per line of dev codegen, from the gap report's stage figures. Hit rate is the share of compiled functions
that are copies: 69% on full (1 − 63,313 / 203,950).

| Step | Full | Private |
| --- | --- | --- |
| Today | 43.7k (92k lines/s) | 51.9k (78k lines/s) |
| Monomorphize | 5.2k | 2.8k |
| Middle passes | 11.5k | 8.2k |
| Lowering | 4.8k | 10.8k |
| Saved, steps 1–3 | ~10.5k (24%, to ~121k lines/s) | ~2k (4%) |
| Saved, with step 4 | ~12–14k (27–32%) | ~9–12k (17–23%) |

- **Full:** (5.2k + 11.5k) × 69% ≈ 11.5k, the gap report's own figure. That's minus ~1k for key hashing, stub
  building, and forcing small callees of misses (step 3). Restored units already skip most lowering today (77% of
  units), so steps 1–3 save little there.
- **Private:** only 15% of units are shared, and a function in an unshared unit needs its full body for lowering.
  So steps 1–3 help little. The gap report's 27% needs step 4's function-level lowering. Duplicate functions are 35%
  by count and 67% by bytes, which gives the range.
- **Memory:** a summary is about 150 B: key, callee list, ownership row, purity, can-abort and inliner facts. 63k
  of them make ~10 MB, about 2% of full's 544 MB. Hits drop their bodies, so each in-flight `Program` shrinks with
  the hit rate. I expect peak RSS flat to lower through step 3. Step 4 holds code, which is where emit-once's
  +9–23% came from. It keeps an entry only for a key a second program asks for, and drops it after the last.
- **Risk: high for correctness, low for output stability.** A key that misses an input gives a silent miscompile.
  The debug-build check, build-alone versus build-together byte tests, and the conformance suite on debug builds
  catch that. Step 1 also risks runtime speed, which the -O1 gates and instruction-count goals hold.

## Steps

Each lands alone with e2e tests in `cli/tests/build/codegen_sharing.rs`. The tests assert executable bytes, program
output and `BURI_PROFILE` counts, never compiler internals.

1. **Single-use inlining from a frozen count.** `inline` counts call sites once, on the monomorphized program, and
   inlines a single-use callee only at that site. Copies made by trivial inlining no longer change the count.
   - Saves ~0–1% (no recount per round). It's the enabler.
   - Tests: a trivial wrapper that copies a single-use call into two callers still runs right and stays inlined as
     the counts say. Two programs that disagree on a callee's single-use status each build the same bytes alone
     and together.
   - Gates: -O1 runtime speed and instruction-count goals hold. Release objects change once, the same way
     everywhere.
2. **Instance keys and summaries; hits skip the native passes.** Compute `key(f)` after monomorphize. Functions whose
   unit is restorable skip `tail_calls`, `decision`, `derives`, `fuse`, `closures`, `known_calls`, `forward`,
   `name_discards` and the `rc` fixpoints, taking `rc` answers from the memo. The unit memo moves to member keys,
   and `middle::fingerprint` goes.
   - Saves ~4.5k on full (~10%): 62% of the middle (all but `inline` and `dce`) × 69%.
   - Tests: a profile count of functions reused, from two programs sharing a library. A lib edited between builds
     rebuilds its callers. Alone-versus-together executables are identical.
3. **Monomorphize builds hits as stubs.** A memo by instance symbol gives each instance's callee requests, so the
   worklist goes on without instantiating a hit. Inline reads stubs' facts from the memo. A miss forces its
   inlinable callees (by the smallest size the memo saw) to be built, so pasting stays exact.
   - Saves ~6k on full (~13%): monomorphize, `inline` and `dce` for hits.
   - Tests: a profile count of instances not built. A generic instance shared by two programs with different type
     arguments elsewhere, and a single-use callee that one program inlines and the other doesn't, both stay
     byte-identical alone and together.
4. **Function-level lowering for partly shared units** (conditional). Lower hit functions to stubs inside units that
   miss, and assemble each unit from memoized per-function code. This is emit-once with lowering skipped, which is
   where emit-once said the saving is. It follows that note's rules: force-lower same-unit callees, keep per-function
   IR hashes, and keep code only for keys a second program asks for.
   - Saves ~7–10k on private and ~1.5–3k on full.
   - Land it only if step 3's profile shows lowering in missed units still above ~5k cycles/line on private.
   - Tests: a stdlib module reached by different subsets in two programs lowers each shared function once.
     Executables are identical.

Steps 2 and 3 are the core. Step 4 is what the private workspace needs.
