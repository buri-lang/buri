# Tags, platforms, and policy

Tags restrict which targets can share a dependency closure, while `backends` and `platforms` restrict where code can build.

## Declaring tags

Build files attach tag names to libraries or binaries, and `REPO.buri` declares what each tag enforces:

```textproto schema=build
# lib/store/BUILD.buri
library {
    tags: ["server"]
}
```

```textproto schema=repo
tag {
    name: "server"
    doc: "runs on infrastructure we operate"

    forbids {
        tags: ["client"]
    }

    requires {
        backends: [NATIVE]
    }
}
```

Tags behave identically on libraries and binaries and live in one flat namespace. Any tag missing from `REPO.buri` fails with `unknown-tag`, and duplicate tag declarations are errors. `forbids` accepts `tags`, `backends`, and `platforms`. `requires` accepts only `backends` and `platforms` because untagged libraries are the default and `forbids { tags }` expresses incompatibility directly.

## `forbids { tags: [...] }`

Two tags that forbid each other cannot appear anywhere in the same dependency closure. The rule is symmetric: declaring `server` forbids `client` is equivalent to declaring `client` forbids `server`.

The check runs on every target's transitive dependency closure, including libraries. It inspects the union of all tags in the closure regardless of dependency direction, so a binary pulling `client` through one branch and `server` through another fails.

## `requires` and `forbids` for platforms

`backends` (`NATIVE`, `JS`) matches every platform built by that backend, including repository platforms. `platforms` matches bundled platforms (`"native"`, `"node"`, `"web"`) or repository platform labels (`"//platform/cloudflare_worker"`, failing with `unknown-platform` if undeclared). Omitting both admits every platform.

Libraries declare platform restrictions directly when the code is platform-specific:

```textproto schema=build
# lib/posix_paths/BUILD.buri
library {
    backends: [NATIVE]
}
```

```textproto schema=build
# lib/edge_cache/BUILD.buri
library {
    platforms: ["//platform/cloudflare_worker"]
}
```

Tags express platform policy across many targets. `requires` is a whitelist that excludes future platforms until added. `forbids` excludes named platforms while admitting future platforms by default:

```textproto schema=repo
tag {
    name: "legacy"
    doc: "wraps the old storage driver, which has no JavaScript port"

    forbids {
        backends: [JS]
    }
}
```

A tag carrying both admits its `requires` set (or all platforms if unset) minus its `forbids` set. Naming the same backend or platform in both fails with `tag-platform-conflict`, and duplicates fail with `tag-duplicate-platform`.

## The platform rule

A target's allowed platforms are the intersection of its own `backends`/`platforms`, its tags' restrictions, and those of every transitive dependency. Each `outputs` entry on a binary must be in that intersection. An empty intersection fails at the target itself.

## Outputs

```textproto schema=build
# cmd/server/BUILD.buri
binary {
    tags: ["server"]
    outputs: [
        { platform: "native", variant: "linux-x86_64" },
        { platform: "native", variant: "macos-arm64" },
    ]
}
```

`buri build` checks the graph for each output separately and runs tag checks once. Select a single output with `--output=native/linux-x86_64`.

Hosts cannot build every output (for example, Linux hosts cannot build macOS binaries, and macOS cross-builds for Linux omit networking and cryptography). Without `--output`, `buri build` skips unsupported outputs with an `output-unavailable` warning; naming one with `--output` fails.

## Failure reports

`tag-conflict` and `platform-violation` report the conflicting tags or platforms, the targets carrying them, the dependency path connecting them, and each tag's `doc`. Unsatisfiable targets report at the library itself before any binary depends on them. See [Enforce policy with tags](../../guides/tags-policy.md).

## Tags and tests

Test suites inherit their target's tags and platform restrictions. By default, a suite runs once natively on the host. Declare `test { backends }` to run on multiple backends (for example, to check `I64` `BigInt` behavior in JavaScript; see [`compile-to-js.md`](../../guides/compile-to-js.md)):

```textproto schema=build
# lib/codec/BUILD.buri
library {
    sources: ["codec.buri"]

    test {
        sources: ["test/codec.buri"]
        backends: [NATIVE, JS]
    }
}
```

Requesting a backend the target forbids is an error. `NATIVE` builds the host variant. `JS` builds the first JavaScript platform in the target's `outputs`, or the first it admits (`node`, then `web`, or a repository platform).

If the toolchain cannot build a native test binary for the host, `buri test` fails with `test-run-unavailable` instead of switching backends silently. Pass `--output=js` or set `test { backends: [JS] }` to run on JavaScript. Missing backend intrinsic implementations report the intrinsic and backend separately.

### One binary for several suites

`buri test` batches suites that omit `test { backends }`, `timeout_seconds`, and `--output` into shared native binaries grouped by tag compatibility (checking both production and `test.dependencies` closures) and a 128 MB code-size cap (overridable with `BURI_TEST_BATCH_BYTES`). Suites that fail to typecheck, abort without reporting every test, or hit backend gaps fall back to standalone runs so diagnostics stay isolated. Each suite keeps its own cache key, verdict, snapshot directory, and isolated test processes.
