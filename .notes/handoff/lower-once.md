# Lower once: handoff after step 1

Step 1 of `.notes/design/lower-once.md` is done: `middle::inline` counts single-use once and walks callees first.

- `Graph` (in `inline.rs`) is fixed before anything is pasted: the bottom-up order, recursion, each single-use
  callee's holder, and each function's size as built.
- A callee is inlinable into `caller` when it's trivial as it ended up, or when it was trivial as built or its holder
  is `caller`, and its finished size is at most 96.
- A function's result depends only on its own body and its callees' results. The unit test
  `a_function_ends_up_the_same_however_the_table_is_ordered` checks this.
- e2e: `cli/tests/build/codegen_sharing.rs`, the two `//lib/wrapped` tests.

## Measured

Arm64 goals count (VM), main 4cf197896 against step 1 on top of the two JS cleanup commits (47dce2731, c096979ec):

| Row | Before | After |
| --- | --- | --- |
| full dev codegen, instructions per line | 40,231.8 | 34,381.6 (−14.5%) |
| monorepo dev codegen | 16,791.7 | 15,889.7 (−5.4%) |
| monorepo test-build dev codegen | 17,998.9 | 17,856.7 |
| run-dev/kvstore | 775,965,124 | 782,324,172 (+0.8%, within its gate) |
| build/mixed-10k, arm64 cachegrind | 239.5M | 235.2M (−1.8%) |

The x86_64 `build/mixed-10k` row (291,193,236) was left alone when the cleanup landed, at 270.6M in CI, so step 1
had room under it. Lower the goals and instruction rows to CI's figures once step 1 is on main.

Variants tried:

- Trivial by finished size only: kvstore +2.6% over its gate. Wrappers that took a single-use body stopped being
  inlined.
- Single-use by size as built: full dev codegen +16% over its gate. Bodies that grew past 96 got pasted.
- Trivial as built with no cap on the finished size: a chain of thousands of wrappers pasted ever-growing bodies, and
  the compiler passed its 6 GiB test cap.

## For step 2

- **Units are ordered by function index**, and the index follows monomorphization order (`lower::Units::assign`).
  Two programs that reach a module's functions in a different order build different unit objects, even when every
  function is the same. Step 2's member-key memo has to order members by key or symbol, or the alone-versus-together
  tests will miss sharing.
- The single-use bit for `key(f)` is `Graph::single[g] == Some(f)`. The other inputs to the decision are the
  callee's size as built (from its symbol) and its finished size (from its key).
- The JS goldens changed once with this step: 18 files under `cli/tests/golden_javascript/`.

## JS cleanup

Step 1's bigger bodies made `javascript.rs`'s local cleanup the cost on mixed-10k: up to 4 rounds over each body
(2.8 on average, by size), each a fold, a facts walk and a substitution. The two cleanup commits keep the emitted
JavaScript byte for byte and:

- read the shared constants through inside the fold, and drop dead bindings inside the substitution;
- fold a function's body in its first cleanup round only, not also at the top level;
- refold only the statements the last substitution rewrote, and substitute only the statements that mention a
  binding that goes (`NameFacts::first_top`/`last_top`).

That only holds while `Fold` is idempotent: folding its own output again must change nothing. If a new fold rule
breaks that, the skipped statements miss it.

Guards: `javascript_cleanup_is_linear_in_a_functions_length` (`cli/tests/build/profile.rs`, the
`javascript cleanup nodes` count) and the `repositories/javascript/long_body` case.
