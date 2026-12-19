# JS backend

## Stack depth (js-cfold-stack, 2026-12-19)

cfold aborted with `stack exhausted` on node: its folded chain recurses 65,536 deep, which needs 8 to 16 MB of JS stack, and both engines default to about 1 MB. The JS codegen is fine; tail calls were already loops.

- `cli/src/build/js_stack.rs` gives the engine a native `main`'s stack: 64 MiB usable plus a 1 MiB guard (`BURI_RT_STACK_USABLE`).
  - It raises the soft `RLIMIT_STACK` (the main thread's size) up to the hard limit. macOS caps that at 65,520 KB, so node gets about 63 MiB there.
  - node gets `--stack-size`, bun gets `BUN_JSC_maxPerThreadStackUsage`.
  - bun on macOS gets 17 MiB at most. Its executable fixes its main stack at 18 MiB (`LC_MAIN`), whatever the rlimit, and JSC sizes itself from the rlimit, so more would segfault instead of aborting.
- Wired into `buri run`, `buri test` (the launcher raises its own limit at start, and each JS runner gets the flag) and doc-example runs.
- Started directly (`node out.mjs`), a program still gets the engine default. The runtime-bench measurement ran node directly, so it needs `ulimit -s 65520; node --stack-size=64000` or `buri run`.
- Known differences: a JS program's children inherit the raised soft limit, where a native program's don't. Engine frames are bigger than native ones, so depth at the limit differs.
- A `node:worker_threads` Worker with `resourceLimits.stackSizeMb` would also work for a direct `node out.mjs` run. It wasn't used: bun ignores it, and stdin, `beforeExit` and exit codes behave differently in a worker.
- Tests: `cli/tests/native/js_stack.rs` (`buri run` and `buri test` on node and bun against native, plus a runaway recursion that still aborts cleanly).
