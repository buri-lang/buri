## What it does

Compiles the named targets, or the whole repository (`//...`) when no target is given. Binaries write one artifact per output under `.buri/out/<platform>/<package>/`, where `<platform>` is `node`, `web`, `native/<variant>`, or `platform/<name>` (see [Build files](../build/build-files.md#entries)). Libraries and `tool` rules type-check without producing artifacts.

Pass `--output=<selector>` to build a subset of outputs: `node`, `web`, `native`, `native/<variant>`, or a repository platform label like `//platform/cloudflare_worker`.

`buri build`, `buri run`, and `buri test` run only the generators and tools required by the selected targets and their dependencies. Generator JSON inputs are checked against their schemas before generation ([`guides/json.md`](../../guides/json.md)), and custom-language inputs run their tool's `check` ([`build/tools.md`](../build/tools.md)). In a terminal, a live status block tracks active builds like [`buri test`](./test.md#while-it-runs).

## Native release symbols

Native `--release` artifacts strip local symbols to reduce binary size. Keep symbols while profiling:

```sh
BURI_KEEP_SYMBOLS=1 buri build --release
```

## Lint findings

When `REPO.buri` sets `lint { check_during_build: true }`, `buri build` runs [`buri lint`](./lint.md) on built targets alongside compiler diagnostics. Setting `fail_on_finding: true` turns findings into build errors. Rules disabled in [`rules`](../build/repo-config.md#rules) are skipped and listed in the output. See [`repo-config.md`](../build/repo-config.md#lint).

## Caching

Each build action is cached under `.buri/cache` by a content-addressed key covering the `buri` binary, build mode, platform, entry point, and input contents. Unchanged trees reuse cached actions. Cache reads and writes are lock-free, so multiple `buri` processes can run in the same repository concurrently.

## Reproducibility

Two builds of the same commit and configuration produce byte-identical artifacts. Pass `--check-reproducible` to verify this property; it exits `1` and names the first differing byte on mismatch. See [`hermeticity.md`](../build/hermeticity.md#reproducibility).
