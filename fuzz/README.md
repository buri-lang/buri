# Buri Coverage-Guided Fuzzing (`cargo-fuzz`)

This standalone crate is excluded from the root Cargo workspace so the compiler's
zero-dependency build never resolves `libfuzzer-sys` or `arbitrary`.

## Targets

- `fuzz_frontend`: Arbitrary UTF-8 bytes through lexing, parsing, type checking
  (including the always-on `semantics::cert` checker), and formatter
  idempotence.
- `fuzz_pipeline`: Arbitrary UTF-8 bytes through the full front-end,
  monomorphization, middle-end (`middle::cert` + verified `decision` pass),
  JavaScript emission, and native SSA IR lowering (`ir::verify` +
  `verify_rc_borrows`).
- `fuzz_structured`: `arbitrary::Arbitrary`-generated structured Buri programs
  exercising structs, enums, generics, closures, pattern matches, optional
  omitted annotations, and recursion through the full JS + native lowering
  pipeline.
- `fuzz_verify_differential`: `arbitrary::Arbitrary`-generated well-typed Buri
  programs exercising signed/unsigned arithmetic and bitwise ops, control flow,
  enums, tuple destructuring, structs with derived vs custom `Equal`, keyword
  field names, `ret` parameters, `Str`/`Char`/`Float` literals, `requires`/
  `ensures` contracts, invariants, and `refinement` blocks through the native
  verifier (fresh vs cached JSON parity + concrete witness soundness) and Lean 4
  exporter.

## Running locally

```sh
cargo +nightly fuzz run --fuzz-dir fuzz fuzz_frontend -- -max_total_time=60
cargo +nightly fuzz run --fuzz-dir fuzz fuzz_pipeline -- -max_total_time=60
cargo +nightly fuzz run --fuzz-dir fuzz fuzz_structured -- -max_total_time=60
cargo +nightly fuzz run --fuzz-dir fuzz fuzz_verify_differential -- -max_total_time=60
```

For in-tree zero-dependency differential & EMI fuzzing across JS, Stencil, and
LLVM with heap auditing, run:

```sh
BURI_FUZZ_SECONDS=120 cargo test -p buri --test fuzz
```
