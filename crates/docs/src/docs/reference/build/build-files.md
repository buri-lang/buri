# `BUILD.buri`

`BUILD.buri` files declare packages, rules, dependencies, and outputs using the `buri.build.v1.BuildFile` textproto schema ([`schema/build.proto`](../schema/build.proto)).

## The file

```textproto schema=build
# lib/money/BUILD.buri
library {
    sources: ["cents.buri", "parse.buri"]
    visibility: ["//visibility:public"]

    test {
        sources: ["test/cents.buri", "test/parse.buri"]
    }
}
```

`BUILD.buri` is plain textproto with no variables, conditionals, globs, or custom rules. `sources: ["*.buri"]` fails validation because globs depend on filesystem state. `#` starts a comment. Format build files with [`buri format`](../cli/format.md) and update managed source and dependency lists with [`buri gen`](../cli/gen.md).

## Packages

A directory containing a `BUILD.buri` is a package. Files in subdirectories without their own `BUILD.buri` belong to the nearest ancestor package.

```
lib/ledger/
  BUILD.buri         <- package boundary; everything below is //lib/ledger
  lib.buri
  entry.buri
  posting/
    rules.buri       <- source is "posting/rules.buri", still //lib/ledger
```

A package declares at most one `library`, one `binary`, one `tool`, and one `platform`. Fixed entry-point filenames (`lib.buri`, `main.buri`, `tool.buri`, `platform.buri`) enforce that limit and allow bare package labels.

### Apps

Each directory directly under `apps/` is an app containing every package below it:

```
apps/
  shop/
    web/      <- //apps/shop/web, app shop
    cart/     <- //apps/shop/cart, app shop
  admin/      <- //apps/admin, app admin
libs/
  money/      <- shared
tools/
  gen/        <- shared
```

Packages inside an app may depend on each other and on shared packages outside `apps/`, but never on another app ([`cross-app-dependency`](../errors/cross-app-dependency.md)). Shared packages outside `apps/` cannot depend on any app ([`shared-depends-on-app`](../errors/shared-depends-on-app.md)). Both rules apply to `dependencies`, `test.dependencies`, platform dependencies, and imports regardless of `visibility`.

## Labels

A label is a repository-absolute package path with no `:name` suffix:

```
//lib/money        the library in package lib/money
//cmd/server       the package cmd/server
//lib              the package lib, if it has a BUILD.buri
```

In `dependencies`, a label names the package's library. On the CLI, it names every target in that package. Rules have no `name` field. Binary artifacts default to the package's directory name unless `artifact_name` overrides it:

```textproto schema=build
binary {
    outputs: [
        {
            platform: "native"
            variant: "linux-x86_64"
            artifact_name: "report-cli"
        },
    ]
}
```

The CLI also accepts package patterns, which build files forbid:

```
//lib/...              every target in that package and its subpackages
//...                  every target in the repository
```

Imports also use package labels to reference a library's public surface. See [`libraries.md`](./libraries.md#module-paths).

## `library`

```textproto schema=build
library {
    sources: ["entry.buri", "posting/rules.buri"]
    dependencies: ["//lib/money"]
    tags: ["server"]
    visibility: ["//cmd/...", "//lib/reporting"]

    test {
        sources: ["test/ledger.buri"]
        dependencies: ["//lib/testing/fakes"]
    }
}
```

| Field | Meaning |
|---|---|
| `sources` | Package-relative `.buri` files for this library, excluding `lib.buri` and test files. |
| `generators` | Generator invocations (`tool` and `inputs`) that emit modules for this library. Hand-authored; `buri gen` leaves it untouched. See [`generators.md`](./generators.md). |
| `dependencies` | Labels of libraries this target uses. |
| `tags` | Tag names declared in `REPO.buri`. See [`tags.md`](./tags.md). |
| `backends` | Allowed backends (`NATIVE` or `JS`). Omit to allow both. |
| `platforms` | Allowed platforms (`"native"`, `"node"`, `"web"`, or a repository platform label like `"//platform/cloudflare_worker"`). Omit to allow all. |
| `visibility` | Packages allowed to depend on this library. Defaults to `//visibility:private`. |
| `test` | Test suite for this library. See [`testing.md`](./testing.md). |
| `testing` | Test utilities for other packages, rooted at `testing/lib.buri`. |

`lib.buri` is required and omitted from `sources`. Every other `.buri` file in the package must appear in exactly one of `sources`, `test.sources`, or `testing.sources`. Unlisted or duplicated files fail the build:

```
error: lib/ledger/posting/interest.buri is not declared by any rule
  --> lib/ledger/BUILD.buri
   |
   = add it to the library's sources, or delete it
   = run `buri gen //lib/ledger` to do this automatically
```

### The `testing` block

```textproto schema=build
library {
    sources: ["entry.buri", "posting/rules.buri"]
    dependencies: ["//lib/money"]
    visibility: ["//cmd/...", "//lib/store", "//tools/report"]

    test {
        sources: ["test/ledger.buri"]
    }

    testing {
        sources: ["testing/fixtures.buri"]
    }
}
```

A `testing` block publishes test utilities for other packages from `testing/lib.buri`. Omit `testing/lib.buri` from `testing.sources`, and write `testing {}` when `testing/lib.buri` is the only file. See [`libraries.md`](./libraries.md#the-testing-surface).

## `binary`

```textproto schema=build
binary {
    sources: ["routes.buri"]
    dependencies: ["//lib/ledger", "//lib/money", "//lib/store"]
    tags: ["server"]

    outputs: [
        { platform: "native", variant: "linux-x86_64" },
        { platform: "native", variant: "linux-arm64" },
        { platform: "native", variant: "macos-arm64" },
    ]

    test {
        sources: ["test/routes.buri"]
    }
}
```

`main.buri` is required and omitted from `sources`. A `binary` has no `visibility` or `platforms` field because nothing depends on a binary and `outputs` declares its platforms.

### Outputs

Every output targets a bundled platform or a [repository platform](./platforms.md) by label:

| Platform | What it builds |
|---|---|
| `"native"` | One executable. `variant` is `linux-arm64`, `linux-x86_64`, `macos-arm64`, or `macos-x86_64` (defaults to the host variant). |
| `"node"` | One `.mjs` module for Node or Bun. |
| `"web"` | A web bundle: `main.mjs`, `index.html`, and `main.css` when styled. |
| `"//platform/<name>"` | One file per entry plus the platform's `assets`. |

A binary with no `outputs` builds `node`. Outputs write to `.buri/out/<output>/<package>`:

| Output | Directory |
|---|---|
| `{ platform: "native", variant: "linux-arm64" }` | `.buri/out/native/linux-arm64/` |
| `{ platform: "node" }` | `.buri/out/node/` |
| `{ platform: "web" }` | `.buri/out/web/` |
| `{ platform: "//platform/cloudflare_worker" }` | `.buri/out/platform/cloudflare_worker/` |

Filter outputs on the CLI with `--output=native/linux-arm64` or `--output=native`. A [repository platform](./platforms.md) can require a `variant` (`missing-platform-variant`) and rejects undeclared variants (`unknown-platform-variant`).

### Entries

Bundled platforms expose a `main` entry, while a [repository platform](./platforms.md) defines its own entries (such as `fetch`). By default, `main.buri` fills each entry with an exported function of the same name. Use `entries` to map an entry to a different function:

```textproto schema=build
binary {
    outputs: [
        { platform: "web" },
        {
            platform: "node"
            entries: [{ name: "main", function: "mainForNode" }]
        },
    ]
}
```

Artifacts entered through a non-`main` function use the function name (`mainForNode.mjs` above) unless `artifact_name` overrides it. `web` and repository platform entries use the platform's entry name (`main.mjs`, `fetch.mjs`). Colliding paths fail with `duplicate-artifact-path`, and setting `artifact_name` on a platform with assets fails with `misplaced-artifact-name`.

Each platform's `platform.buri` fixes its entry signature (`entry-missing-host`, `entry-host-mismatch`, `entry-signature-mismatch`):

| Platform | Entry signature |
|---|---|
| `native` | `fn <entry>(host: NativeHost): Result<(), Str>` |
| `node` | `fn <entry>(host: NodeHost): Result<(), Str>` |
| `web` | `fn <entry>(host: WebHost): Result<(), Str>` |
| `//platform/<name>` | Signature declared in its `platform.buri` |

Each entry constructs its context from its own host and acts as an independent dead-code root. Missing exports, unknown entry names, duplicates, and missing fields report `unknown-entry-function`, `unknown-entry`, `duplicate-entry`, and `entry-missing-field`.

### The page's head

`web` outputs ship the platform's `index.html`, which loads `/main.mjs` and `/main.css` from the site root. Set document titles in code with `web.title(ctx, text)` or `web.shell` ([Build a website](../../guides/websites.md)). Serve the output directory at the site root.

### Platforms and effects

A platform's host type defines its available effects. Binding a missing host field fails typechecking with `unknown-field` ([The effects chapter](../../language/effects.md)). The compiler checks the dependency graph against each `outputs` entry separately and runs tag checks once.

Any host can cross-build static-PIE musl Linux executables once the matching Rust musl target is installed (`rustup target add x86_64-unknown-linux-musl`). Only macOS hosts build macOS executables (`native-artifact-unavailable` on Linux). `buri test` executes native suites on the current host only.

## `tool`

```textproto schema=build
# tools/lines/BUILD.buri
tool {
    sources: ["words.buri"]
    dependencies: ["//lib/text"]

    check {}
    format {}
}
```

A `tool` rule lives under `tools/` ([`misplaced-rule`](../errors/misplaced-rule.md)) and roots at `tool.buri`. It implicitly depends on a co-located library and has no `main` or `outputs`. See [`tools.md`](./tools.md).

## A package with both

A package can combine a library and a CLI binary:

```
tools/report/
  BUILD.buri
  lib.buri            <- the library
  render.buri
  main.buri           <- the binary
  flags.buri
  test/
    render.buri       <- tests //tools/report
    flags.buri        <- tests //tools/report/main.buri
```

```textproto schema=build
# tools/report/BUILD.buri
library {
    sources: ["render.buri"]
    visibility: ["//visibility:public"]

    test {
        sources: ["test/render.buri"]
    }
}

binary {
    sources: ["flags.buri"]
    tags: ["server"]
    outputs: [{ platform: "native", variant: "linux-x86_64" }]

    test {
        sources: ["test/flags.buri"]
    }
}
```

- `sources` lists must be disjoint.
- The binary implicitly depends on the co-located library without listing it in `dependencies`.
- `main.buri` imports the library only through `//tools/report`, never `//tools/report/render.buri`.
- The library cannot import `//tools/report/main.buri`.

## Visibility

A dependency edge is valid when the depending package matches at least one `visibility` pattern:

| Pattern | Matches |
|---|---|
| `//visibility:public` | Any package. |
| `//visibility:private` | Only targets in the same package. |
| `//lib/...` | Any package under `lib/`, including `lib` itself. |
| `//lib/money` | That package only. |

Omitting `visibility` defaults to `//visibility:private`.

```textproto schema=build
# lib/store/BUILD.buri
library {
    sources: ["codec.buri", "file_store.buri"]
    dependencies: ["//lib/ledger", "//lib/money"]
    tags: ["server"]
    visibility: ["//cmd/server"]
}
```

```
error: //cmd/web depends on //lib/store, which is not visible to it
  --> cmd/web/BUILD.buri:6:5
   |
 6 |     "//lib/store",
   |     ^^^^^^^^^^^^^
   |
   = //lib/store is visible to: //cmd/server
   = to allow this, add "//cmd/web" to visibility in lib/store/BUILD.buri
```

A target's own test suite and a co-located binary bypass visibility checks. Everything else, including `test.dependencies`, is checked. Visibility checks direct edges only; use [`tags.md`](./tags.md) to restrict transitive closures.

## Dependencies

- `dependencies` accepts libraries, `testing` surfaces, and repository platforms (`unknown-dependency` otherwise).
- Declare every library you use directly, including libraries reached only through a method call:

  ```buri repo=cli/tests/example
  # from "platform/effect" import { Allocator };
  from "//lib/ledger" import { Entry };

  // `amount` is a Cents from //lib/money, so this target depends on //lib/money.
  fn line<C: Allocator>(ctx: C, e: Entry): Str {
      e.amount.format(ctx)
  }
  ```

- Never list `core/*`; every target can import standard library modules subject to the purity tiers in [`language/programs.md` §11.1](../../language/programs.md).
- Respect [app isolation](#apps) and keep package dependencies acyclic.
- Every used library must appear in `dependencies`, and every listed dependency must be used. `buri gen` fixes both:

```
error: cmd/server/routes.buri imports //lib/money, which is not in dependencies
  --> cmd/server/routes.buri:3:6
   |
 3 | from "//lib/money" import { Cents, format };
   |      ^^^^^^^^^^^^^
   |
   = fix: add "//lib/money" to dependencies in cmd/server/BUILD.buri — `buri gen //cmd/server` does this automatically
```

## Generated build files

`buri gen` updates source and dependency lists while preserving `tags`, `backends`, `platforms`, `timeout_seconds`, `visibility`, `outputs`, and comments (reformatted like `buri format`). See [`buri docs cli gen`](../cli/gen.md).

`BUILD.buri` must already exist with at least an empty rule block before `buri gen` will populate it:

```textproto schema=build
library {}
```
