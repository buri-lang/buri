# Runtime benchmarks

How fast Buri's output runs next to C, Rust, Zig, Go and Roc. Each of the 44 programs here, plus the six kernels in `../instructions/kernels`, does the same work in every language and prints the same answer.

```sh
cd cli/benches/runtime
export BURI=/path/to/release/buri
nix develop ../../..#bench -c $BURI run //harness -- all
```

That builds every version, checks each against `expected.txt`, measures them and rewrites `results/`. [`results/results.md`](results/results.md) has the tables, with C -O3 as 1.00.

The steps also run alone inside the shell, and each takes program names to narrow it:

```sh
buri run //harness -- build nbody json       # compile; records compile time and binary size
buri run //harness -- check nbody json       # run each binary once against expected.txt
buri run //harness -- measure nbody json     # best of 5 under /usr/bin/time -l
buri run //harness -- resume                 # measure only languages with no runs yet
buri run //harness -- report --date=2026-12-10
```

- `--lang=buri,buri_dev` picks columns: `c_o2`, `c_o3`, `rust`, `zig`, `go`, `roc`, `buri` and `buri_dev`.
- `measure` waits for a 1-minute load under 1.5 and redoes a program whose load rose past 2. `--idle-max=off --redo-load=off` measures on a busy machine; instructions retired still compare there.
- `BURI` (or `--buri=`) is the compiler being measured. Build it with `cargo build --release --features backend-llvm` and lay it out like the release archive, so links go through the resident lld.
- Builds go to `/tmp/buri-runtime-bench` (`--work=` moves them). Each one gets a nonce comment, so Go's and Zig's caches never serve it and Buri starts from an empty `.buri/`.
- `results/runs.json` keeps every run and build record, so `report` can rewrite the tables without measuring again.

## Toolchains

`nix develop .#bench` (macOS arm64 only) pins the measured compilers by hash:

- **Rust** 1.100.1 from rust-overlay, run as `rustc -C opt-level=3 -C lto=fat -C codegen-units=1`.
- **Zig** 0.17.1 (`-O ReleaseFast`) and **Go** 1.27.4, from the nixpkgs they were measured with.
- **Roc** nightly-2026-12-08-e7b92d0, the macOS arm64 tarball from roc-lang/nightlies (`--opt=speed`).

C is Apple clang at `/usr/bin/clang` (21.0.0, clang-2100.3.34.2 in the checked-in results), which nix can't pin. The shell puts `/usr/bin` ahead of nix's clang so rustc links with it too.

## A program

```text
nbody/
  BUILD.buri, main.buri          the Buri version
  main.c, main.rs, main.zig, main.go, main.roc
  info.json                      area, what, why and notes
  expected.txt                   what every version prints
  small.txt, small-output.txt    the e2e test's size, and what it prints
```

`main.roc` exists only for the Roc column's 20 programs. `dijkstra_shared` is Buri only; its `info.json` has `"same_as": "dijkstra"` and the other languages use dijkstra's.

`small.txt` holds pairs of lines: a `-` line with text from `main.buri`, then a `+` line to put in its place. `cli/tests/build/runtime_bench.rs` applies them, builds the suite once in dev, and checks each program against `small-output.txt`. Record that file with `BURI_BLESS=1`. Full sizes and the other languages only run in the harness.

## What differs between languages

- Every program is single-threaded and generates its input in-process.
- The kernels keep the workloads of `../instructions/kernels`, so they finish well under 0.3 s in C. Compare them by instructions retired.
- Programs marked "from Roc" port Roc's benchmarks (`crates/cli/tests/benchmarks/`, alpha4-rolling) and keep their algorithms. Several inputs are scaled up so they run long enough to time; each `info.json` gives the original.
- cfold runs n=16 for 200 rounds: at Roc's 17 it outgrows the default 8 MB C stack.
- For the Roc tree programs, C and Zig use a bump arena where trees are shared (deriv, rbtree_ck, cfold) and a free list where they're unique (rbtree, rbtree_del). Rust uses `Box` and `Rc`, Go its GC.
- Rust, Zig and Go use their standard hash maps, heaps and sorts. C has none, so it uses hand-written ones.
- pidigits uses the Rabinowitz–Wagon spigot on int64 arrays, since C, Rust and Zig have no big integers.
- Each Roc program adds `args.len() // 1000` (always 0) to its input, so Roc can't fold the whole program at compile time.

## Licenses

[`LICENSES.txt`](LICENSES.txt) has the notices for code from elsewhere:

- The programs marked "from Roc" are ported from Roc's benchmarks (Universal Permissive License 1.0).
- deriv, nqueens, rbtree and cfold go back to Koka's benchmarks (Apache License 2.0).
- brainfuck runs `bench.b` from kostya/benchmarks (MIT).
