# Lower once: handoff after step 4's check

Step 2 of `.notes/design/lower-once.md` is on main (c6535c778). A function another program in the same `buri build`
made skips the native passes after `derives`, and `rc` takes its answers from the memo.

- `middle::keys` keys each function after `derives`: its own hash names callees by symbol, then folds in the keys of
  what it calls and of the loops that `continue` into it. A cycle is hashed whole. A unit's key is its name and its
  members' keys.
- `middle::native_except(program, fixed)` takes the fixed bodies out, runs fuse through `rc` answers, and puts them
  back. `fuse` names a minted instance `caller$fused{n}`, so it lands in the caller's unit.
- `cli/src/build/actions.rs`: `UnitMemo` holds, by unit key, the hashes and the members' `rc::Summary`s.
  `lower_unbuilt` looks units up. `agrees_with_full_making` (debug only) reruns everything and asserts.
- e2e: `programs_built_together_make_each_function_they_share_once` in `cli/tests/build/codegen_sharing.rs`.

Step 3 has not landed. The first attempt, copying monomorphized bodies between programs, measured no faster.

## Where full's work goes

Release, `BURI_THREADS=1`, origin/main 487454131: 29.2B instructions, 110k per line, peak 548 MB.

| Phase | Instructions |
| --- | --- |
| monomorphize | 3.28B |
| `middle::run` (inline, dce, tail_calls, decision, chunks) | 1.94B |
| `middle::derive` | 0.63B |
| `keys::functions` + `keys::units` | 1.04B |
| `native_except` | 0.47B |
| `lower::units` in the lowering loop | 0.15B |
| `rc` plan | 0.69B |
| `lower::run_with` (built functions only) | 2.11B |

Hits are 78,790 of 302,876 functions, or 41% of the 192k compiled. So stubs that skip monomorphize, `run`, `derive`
and keys for hits save at most about 2.8B (9.5%) on full, before their own costs. The monorepo bench reuses 42,685
functions, about 4% at most. The private copy reuses 1,171, so close to nothing.

## What didn't work: copying bodies

Monomorphize builds 340,483 `Key::Fn` bodies on full, 10k instructions each. 85% are an instance another program
already built. The experiment kept each built body per `Tables`, with the functions and descriptors building it asked
for. Another program asked for those again in order, then cloned the body and renamed the slots. A debug check
rebuilt each copy and compared.

It was correct and byte-identical, and rewrote 112k bodies instead of 340k. But monomorphize fell only 4% (−133M) and
peak memory rose from 548 MB to 717 MB. Cloning a body costs 4.4k instructions, and replaying its requests (a `Key`
clone and hash each) costs most of the rest. A stub has to skip building and cloning both.

## For the next attempt

- A stub needs the hit known before `middle::run`. Key it from monomorphize's own keys: the declaration, its type
  arguments, and its requests' keys, with cycles hashed whole. That walks no bodies, so it may also replace the 1B
  post-derive keys.
- In `buri build`, programs build from `share.restyled`, a layer over the compilation's bodies. A layer with no
  entries of its own shares every body, so key on the layer's base. The erasure memo (`SharedFacts` in `erase.rs`)
  already keys on the body's `Arc`.
- Replaying a stub's requests and descriptors in order keeps numbering identical. Requests made while describing a
  type come back when the descriptor is asked for again.
- A build that reports anything leaves an `Error` node. `Diagnostics::push` dedupes, so its count can't tell.
- `Tables::later` has three slots, all taken.
- Keys are transitive, so a unit hits only when everything it reaches is the same. The private copy restores 266
  units against step 1's 288, which hashed callees shallowly. A shallow fallback for restoring alone would win those
  22 back.
- Names in keys hash by the address of their interned text, so a key means nothing outside the process.

## Step 4: measured, and what landed instead

Step 4 (stubs for hit functions inside partly shared units) doesn't pay on the private copy as keyed today. Its hits
are transitive-key hits, and the private copy has only 1,171 of them. Lowered IR text that is byte-identical across
programs is far larger: up to 76% of built bodies on the private copy (an overcount, taken before the fix below).
So a function-level win needs a shallow key: the function's own post-native body, plus what `lower_one` reads from
elsewhere. That is callee signatures and kinds, callees' `plan.func(..).params`, `lists::Counts`, `loop_entries` of
callees, whether a callee is in the same unit, and `program.sites`. Not tried.

What landed fixes waste found while profiling. On the private copy, 24 of 74 programs lowered twice. A unit stored
by a program that fans out has another codegen key in one that only crosses tasks (an actor program), because
`shares-counts` is in the key but not in `middle::keys`. The program found that out after lowering, then lowered
everything again.

- `lower_unbuilt` now guesses each unit's codegen key before lowering. It uses `runtime_table::fans_out` and
  `rc::reaches_a_crossing`, asked of the monomorphized program. It restores a unit only if the memo lists that key
  among those stored this build, or the cache has it.
- Keys are composed again after lowering, and emit reuses those. Keeping the guessed key when lowering agreed saved
  about 40M on the monorepo, but left two branches no test reaches, so it went.
- New profile count: `function bodies lowered`.
- e2e: `a_program_that_cant_restore_what_an_unlike_program_stored_lowers_once`, and
  `a_damaged_object_an_unlike_program_stored_is_compiled_again` for the restore from an earlier build and the
  second lowering it falls back to.

Cold dev `buri build //...`, best of 3, `BURI_THREADS=1 BURI_PROFILE=1 /usr/bin/time -l`, release `buri`.
Codegen is all phases + child − parse − check − other.

| Bench | Before (48d69d419) | After | Peak RSS before → after (median) |
| --- | --- | --- | --- |
| full | 28.76B, 109.6k/line | 28.75B, 109.6k/line | 550 → 536 MB |
| monorepo | 50.70B, 119.1k/line | 50.82B, 119.4k/line (+0.25%: middle +44M, emit −37M, rest noise) | 700 → 734 MB (spread 688–741 both) |
| private copy | 79.01B, 197.5k/line | 77.94B, 194.8k/line (−1.35%) | 731 → 740 MB |

Outputs are byte-identical on all three (private copy with `BURI_THREADS=1`). With default threads, the private
copy's links abort in lld (`Abort trap: 6`) on both binaries, so its outputs vary run to run. That's not from this
change; it's untriaged.
