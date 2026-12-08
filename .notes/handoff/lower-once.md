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

Arm64 goals count (VM), base 05da8a444 against the step 1 commit:

| Row | Before | After |
| --- | --- | --- |
| full dev codegen, instructions per line | 39,525.6 | 34,678.6 (−12.3%) |
| monorepo dev codegen | 16,531.7 | 16,474.7 (−0.3%) |
| monorepo test-build dev codegen | 17,951.0 | 17,809.6 (−0.8%) |
| run-dev/kvstore | 774,965,305 | 781,367,779 (+0.8%, within its gate) |

The `--kernels` release and dev counts moved by less than 0.3%, which is noise.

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
