# Thread determinism: handoff

Threaded dev builds of a large private workspace wrote different macOS programs run to run. `BURI_THREADS=1` builds
were identical. Fixed in `rc::Syntactic`.

## Cause

`Syntactic::answer` (Counted mode) memoised by type alone, but a walk that hits the depth bound answers `Yes`. A record
of numbers reached one level above the bound inside a recursive type was memoised `Yes`. Asked first at full depth, it
was `No`. So the answer depended on which question came first.

- Each `rc` plan worker clones the classifier, and `lower`'s list loops share one, so the order is thread timing.
- Across programs, the lower-once memo hands one program's units and `rc` answers to another. A program that asked
  about the tree first changed the code of a shared function in every program that restored it. That's the visible
  run-to-run difference.
- Lists mode memoised only top-level answers, but read them at any depth, so it had the same flaw in principle.

The memo now keeps only answers the depth bound didn't cut short, each with the depth its walk needed. Asked with
less, a counted `No` answers `Yes`, as a fresh walk would, and a lists answer is walked again. A type the counted walk
is already inside answers `Yes`, since it's recursive. Lists answers are still kept only at the top, but read at any
depth, as before. So every answer is the one an empty memo would give.

Two cheaper-looking versions cost the monorepo-ci test-build dev-codegen goal about 1.4%: keying by `(Ty, depth)`, and
reading lists answers only at the top (about 5x the walks).

## Safety

A wrong answer was only ever `Yes` for a type with no count. The backends lay out counts from `backend::counts`, so an
operation on such a value emits no code. A decision about a counted value that hangs on one (`takes_apart`,
`inline_read`, `takes`) is made once by one classifier inside one function's scan, so each variant stays balanced.
Built programs differed in strategy, not in balance.

## Test

`programs_built_together_build_alike_whichever_asks_about_a_recursive_type_first` in
`cli/tests/build/codegen_sharing.rs`. One program walks a tree holding a `Pair` and the other doesn't. It runs with the
tree in each program, so both orders are covered. Before the fix, the debug build asserted that a key matched but `rc`
answers didn't, and release builds differed alone versus together.

## Not fixed

A debug build of the private workspace asserts in `js/generate.rs` (`is not printed async, but an await landed`) for a
platform method, with one thread too. That's a separate, deterministic bug.
