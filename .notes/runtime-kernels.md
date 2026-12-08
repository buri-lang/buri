# Runtime kernels: first figures

```text
cargo bench -p buri --features backend-llvm --bench instructions -- --kernels --runs=9
```

Measured 2026-12-06 on an M3 Pro, macOS 26.6, at 412f9fc8a. Counts are the lowest of 9 runs, less 11 k per preemption. Load was 9 to 17, so recount in a quiet window; two runs half an hour apart agreed within 0.5%. matmul was recounted on 2026-12-07 with a phi per struct leaf (one run, load about 18).

| kernel | C | Rust | release | ×C | ×Rust | dev | dev ×C |
|---|---|---|---|---|---|---|---|
| concat | 34.5 M | 43.7 M | 151 M | 4.38 | 3.45 | 379 M | 11.0 |
| matmul | 90.4 M | 102 M | 210 M | 2.32 | 2.05 | 969 M | 10.7 |
| pipeline | 64.2 M | 103 M | 93.5 M | 1.46 | 0.91 | 409 M | 6.37 |
| primes | 728 M | 731 M | 730 M | 1.00 | 1.00 | 1.02 B | 1.40 |
| queens | 773 M | 502 M | 621 M | 0.80 | 1.24 | 2.60 B | 3.37 |
| concat_int | 765 M | 261 M | 248 M | 0.32 | 0.95 | 284 M | 0.37 |

`BURI_RT_COUNTS=1`, the same for release and dev:

- concat: 20 allocations, no copies. Its 4.4× is per-append work, not memory.
- matmul: 5 allocations, no copies. Its 2.3× is likely `list.get`'s bounds tests in the inner loop.
- pipeline: 502 allocations, one per `map` and `filter` result.
- queens: 428,709 allocations and 428,707 copies (26 MB), half its 856k pushes. A push onto a list only the caller holds writes in place and shares the block; the child's push then finds it shared and copies. C and Rust undo in place.
- concat_int: 990,020 allocations, one per `fromInt`. C loses here because it formats with `snprintf`.

Retains and releases, from a release build by a toolchain built with `--features rc-counts` and run with `BURI_RC_COUNTS=1` (2026-12-06):

```text
cargo bench -p buri --features rc-counts --bench instructions -- --kernels --runs=1
```

| kernel | retains | releases |
|---|---|---|
| concat | 2,999,981 | 3,000,001 |
| matmul | 0 | 5 |
| pipeline | 0 | 502 |
| primes | 0 | 1 |
| queens | 0 | 856,189 |
| concat_int | 999,981 | 1,990,001 |

- concat does 3 M appends, so that's one retain and one release per append.
- These count the program's own code. The runtime's retains and a dev build's aren't counted.
- A default toolchain compiles none of it. Its six kernel binaries at fbf4f5b8e have the same machine code as at 60ea01f5f (`otool -tv`, no diff), and run the same instructions within noise (concat 153.08 M before, 153.07 M after; matmul 335.74 M, 335.73 M).

Counters off cost nothing. The gate programs built by `--release` at ac8c0b6fe and here, lowest of 9 interleaved, run equal or fewer instructions (tree 1,211 M before, 1,206 M after). A first try cost one instruction per allocation: an arm64 `tst` can't take 0b1011 as an immediate. The gate bits are now ordered so both masks are one run of ones.

Not counted yet:

- Retains and releases in dev builds: stencils open-code them too.
- Shared-string copies in release builds. LLVM open-codes `str.concat`; only dev builds count them.

## After `str.concat` took its left side (2026-12-07)

`str.concat` now takes its receiver's count, and a template's first join takes its first hole's (design/native/MEMORY.md §5.3).

| kernel | release | ×C | dev | dev ×C | retains | releases |
|---|---|---|---|---|---|---|
| concat | 101.0 M | 2.90 | 338 M | 9.71 | 0 | 20 |
| concat_int | 234.0 M | 0.31 | 272 M | 0.35 | 0 | 990,020 |

Queens is unchanged.
