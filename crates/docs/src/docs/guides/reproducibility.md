# Reproducible builds

Two builds of the same commit and configuration produce byte-identical artifacts.

## Verify it

```text
$ buri build //apps/hello --check-reproducible
$ echo $?
0
```

`--check-reproducible` builds each binary twice in uncached directories and compares bytes. It exits `0` on match, or `1` with the first differing byte.

## Debug a cache miss

`--explain` prints each action's outcome, target, platform, and key:

```text
$ buri build //apps/hello --explain
keyed  compile //apps/hello js 07d2690d5c30
keyed  compile //libs/greeting js f291f47ffcc5
run    link //apps/hello js 8ff7ca2c1024
.buri/out/node/apps/hello/hello.mjs (2889 bytes)
run    lint //apps/hello - 3d291ec80592
```

`run` executed the action, `cached` hit the cache, and `keyed` has no standalone entry (one `link` entry caches the whole binary closure).

A second build hits the cache:

```text
keyed  compile //apps/hello js 07d2690d5c30
keyed  compile //libs/greeting js f291f47ffcc5
cached link //apps/hello js 8ff7ca2c1024
.buri/out/node/apps/hello/hello.mjs (2889 bytes, cached)
cached lint //apps/hello - 3d291ec80592
```

Edit a function body in `//libs/greeting` and rebuild:

```text
keyed  compile //apps/hello js 07d2690d5c30
keyed  compile //libs/greeting js 8ab4448448e8
run    link //apps/hello js 7dddd9ecc705
```

`//libs/greeting` and `link` changed keys; `//apps/hello` stayed cached because bodies stay outside the interface. Diff two `--explain` runs to find the first key that moved. Unchanged sources mean the `buri` binary hash, build mode, or platform changed.

## When the cache is the suspect

```text
$ buri build //apps/hello --force
$ buri clean
dropped .buri/out and .buri/cache
```

`--force` ignores cache entries (`buri test --force` reruns tests using cached builds). `buri clean` deletes `.buri/out` and `.buri/cache`. Keys hash input content, so needing either flag indicates a bug.

## Rebuilding the compiler

A rebuilt `buri` binary has a new toolchain hash and drops old cache entries automatically on first run.

See [`hermeticity.md`](../reference/build/hermeticity.md) for action kinds, key inputs, and the cache model.
