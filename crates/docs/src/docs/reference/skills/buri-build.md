---
name: buri-build
description: Use when adding or editing REPO.buri and BUILD.buri files, laying out packages and libraries, wiring dependencies, visibility, tags, or build outputs in a Buri repository.
---

# Buri: the build system

Build files use textproto with no expression language, and `buri gen` maintains their source and dependency lists. See `buri docs build/overview`, `build/build-files`, `build/libraries`, `build/tags`, and `build/repo-config` for full details.

## Layout and labels

```
REPO.buri                  # repository root, tag vocabulary, lint policy
lib/money/
  BUILD.buri               # declares //lib/money
  lib.buri                 # library public surface
  cents.buri               # internal module
  testing/lib.buri         # //lib/money/testing, shared test fixtures
  test/cents.buri          # this library's own test suite
cmd/server/
  BUILD.buri               # declares //cmd/server
  main.buri                # exports main
  routes.buri
  test/routes.buri
tools/lines/
  BUILD.buri               # declares //tools/lines (tools live under tools/)
  tool.buri                # exports check, format, or generate
```

- A directory containing `BUILD.buri` defines a package. Subdirectories without one belong to the nearest ancestor package.
- Labels use repository-absolute package paths with no target name (`//lib/money`, `//cmd/server`). A package holds at most one `library`, one `binary`, and one `tool`.
- In `dependencies`, a label names the package's library. On the CLI, it names every target in that package. Recursive patterns (`//lib/...`, `//...`) work on the CLI only.
- Every `.buri` file must appear in exactly one rule. Globs are forbidden (`sources: ["*.buri"]` fails).

## `REPO.buri`

A directory containing `REPO.buri` marks the repository root. It parses as `buri.build.v1.RepoConfig` with four fields: `tag`, `lint`, `language`, and `cache_directory`.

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

tag {
    name: "client"
    doc: "ships to a user's machine or browser"
}

lint {
    check_during_build: true
    fail_on_finding: true
}

language {
    name: "jsonc"
    extensions: [".code-workspace"]
}
```

- `language` adds file extensions to a built-in language (`json`, `jsonc`, `json5`, `proto`, `textproto`).
- `lint.check_during_build` (default `false`) runs lint during `buri build` and `buri test`. `lint.fail_on_finding` (default `false`) fails those commands on findings.
- `lint.rules` accepts `default: ENABLED|DISABLED` and `<lint_code>: bool` (underscored). `buri lint` always exits nonzero on any finding.

## `BUILD.buri`

`BUILD.buri` parses as `buri.build.v1.BuildFile` (`#` starts a comment). Start a new package with an empty rule like `library {}`, then run `buri gen`.

```textproto schema=build
library {
    sources: ["cents.buri", "parse.buri"]
    dependencies: ["//lib/money"]
    tags: ["server"]
    visibility: ["//cmd/...", "//lib/reporting"]

    test {
        sources: ["test/cents.buri"]
        dependencies: ["//lib/testing/fakes"]
    }

    testing {
        sources: ["testing/fixtures.buri"]
    }
}
```

```textproto schema=build
binary {
    sources: ["routes.buri"]
    dependencies: ["//lib/ledger", "//lib/money"]
    tags: ["server"]

    outputs: [
        { platform: "native", variant: "linux-x86_64" },
        { platform: "native", variant: "macos-arm64" },
        { platform: "node" },
    ]

    test {
        sources: ["test/routes.buri"]
    }
}
```

| Field | Meaning |
|---|---|
| `sources` | Package-relative `.buri` files belonging to the rule, excluding `lib.buri`, `main.buri`, and test sources |
| `generators` | Built-in (`json`, `proto`, `textproto`) or `//tools/...` generators with their `inputs` |
| `dependencies` | Direct library dependencies (libraries only) |
| `tags` | Tag names declared in `REPO.buri` |
| `backends` | `NATIVE` or `JS` (unset allows both) |
| `platforms` | `"native"`, `"node"`, `"web"`, or `"//platform/..."` (library only; unset allows all) |
| `visibility` | Who may depend on this library (default private; omitted on binaries) |
| `outputs` | Target platforms for a `binary`; `native` requires `variant` (`linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`); optional `artifact_name` and `entries` |
| `test` / `testing` | Own test suite (`buri-testing`) and shared fixtures rooted at `testing/lib.buri` |

When a package declares both `library` and `binary`, their `sources` must be disjoint. The binary implicitly depends on the co-located library through its surface (`//pkg`), and the library cannot reach the binary.

## Visibility, dependencies, and module paths

Visibility defaults to private and checks direct edges only (a target's own tests and a co-located binary skip the check). Patterns: `//visibility:public`, `//visibility:private`, `//lib/...`, or `//lib/money`.

Declare every library you use directly in `dependencies`. Calling a method on a type from `//lib/money` requires `//lib/money` in `dependencies` even without an explicit import. Never list `core/*` or `ui/*`. Package cycles are errors.

| Import path | Target | Allowed from |
|---|---|---|
| `"core/list"` | Standard library module | Anywhere |
| `"//lib/money"` | Library public surface (`lib.buri`) | Dependent with visibility, or own tests |
| `"//lib/money/testing"` | Testing surface (`testing/lib.buri`) | Test sources only |
| `"//lib/money/cents.buri"` | Internal module | Same package only |
| `"//cmd/server/main.buri"` | Binary entry point | That binary's own test sources only |
| `"//proto/address.proto"` | Generated proto module | Same rules as a package module |

`lib.buri` defines a library's entire public surface via re-exports or declarations:

```buri repo=cli/tests/example package=//lib/money
from "//lib/money/cents.buri" export { add, Cents, format, fromCents };

from "//lib/money/parse.buri" export { parse, ParseError };
```

Exporting a function exposes both free-function and method call syntax. Unexported items fail outside the package with `not-on-surface`.

## Tags, platforms, and caching

- Every tag must appear in `REPO.buri` (`unknown-tag` otherwise).
- `forbids { tags: [...] }` is symmetric across the full dependency closure.
- A tag admits platforms matching `requires` (all if unset) minus `forbids`. A target's valid platforms equal the intersection across its closure (`unsatisfiable-target` if empty).
- Custom platforms live under `//platform/` (`buri docs guides/custom-platforms`). Use `entries: [{ name: "main", function: "mainForNode" }]` when platforms need different entry functions.
- Action cache keys hash the `buri` binary, build mode, platform, and input contents (never tags). Builds run in an empty environment and produce byte-identical output (`buri build --check-reproducible`).

## Keeping build files in sync

```
buri gen //...            # rewrite sorted sources and dependencies
buri gen //... --check    # exit 1 if anything would change; write nothing
buri format               # canonical layout for sources and build files
buri lint //...           # run lint, visibility, and tag checks
```

`buri gen` updates six sorted fields in existing build files (`sources`, `dependencies`, `test.sources`, `test.dependencies`, `testing.sources`, `testing.dependencies`), preserves comments, and never creates new build files.
