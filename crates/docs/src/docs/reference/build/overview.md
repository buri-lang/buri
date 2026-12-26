# The build model

Buri's monorepo build system uses textproto `BUILD.buri` files, hermetic actions, and a content-keyed cache under one CLI.

To learn by writing a repository, start with [using the build system](../../guides/build-system.md).

| Document | What it covers |
|---|---|
| [`build-files.md`](./build-files.md) | Packages, labels, the `library`, `binary`, and `tool` rules, visibility |
| [`libraries.md`](./libraries.md) | `lib.buri` as the public surface, re-exports, import resolution |
| [`tags.md`](./tags.md) | Build outputs, tags, policy rules, platform restrictions |
| [`testing.md`](./testing.md) | The `test` declaration, the test platform, test reachability |
| [`repo-config.md`](./repo-config.md) | `REPO.buri`: tag vocabulary, lint policy, and custom languages |
| [`cli/`](../cli/) | `buri build`, `test`, `run`, `format`, `lint`, `gen`, `query` |
| [`hermeticity.md`](./hermeticity.md) | Hermeticity, action graph, cache keys, incrementality |
| [`schema/build.proto`](../schema/build.proto) | Normative schema for `BUILD.buri` |
| [`schema/repo.proto`](../schema/repo.proto) | Normative schema for `REPO.buri` |
| [`example/`](../../../../../../cli/tests/example/) | Worked monorepo used for the examples in these pages |

## The shape of a repository

- A directory containing a `BUILD.buri` is a package. Subdirectories without one belong to the nearest ancestor package.
- `lib.buri` defines a library's entire public surface. Other targets cannot import names omitted from `lib.buri`.
- `main.buri` defines a binary's entry points. Its rule declares outputs such as Linux binaries, macOS binaries, or JavaScript modules.
- Tests live in `test/` and import their target through its public surface. Shared test fixtures live in `testing/`, which production code cannot import.
- Each directory under `apps/` is an isolated app. Apps cannot depend on each other, and code outside `apps/` cannot depend on an app.
- Every source file, test file, dependency, output, visibility rule, and tag is declared explicitly. Globs do not exist, and unlisted files on disk cause an error.

## What the language buys the build system

| Language property | What the build system gets |
|---|---|
| Mandatory top-level signatures | Builds hash a library's interface without compiling bodies, so private edits skip rechecking dependents. |
| Independent module checking | Compile actions within a package parallelize with no ordering beyond the dependency graph. |
| No macros, reflection, or conditional compilation | Build configuration never changes source semantics, so cache keys exclude tags. |
| Effects as bounds on `ctx` | The type system enforces hermeticity directly. A test without a `Network` bound cannot reach the network. |
| Must-use `Result` | Unchecked `Result` values fail to compile, so tests cannot pass silently. |
| Absolute module paths | Moving files leaves imports intact, so `buri gen` updates build files without editing source. |
| No mutation or global state | Test execution is order-independent, so the runner shards and reorders freely. |
| Acyclic packages | Packages build in dependency order while modules inside a package may import each other. |

## Still open

- External repositories: `@repo//pkg` label syntax is reserved and unimplemented. Builds use only the local repository and `core/*`.
- Remote caching and execution: action keys in [`hermeticity.md`](./hermeticity.md) are already machine-independent, though remote transport is unspecified.
