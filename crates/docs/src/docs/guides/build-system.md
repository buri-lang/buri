# Using the build system

A Buri repository declares every source file, dependency, and visibility boundary in `BUILD.buri` files.

## Packages and layout

`REPO.buri` (created by `buri init`) marks the repository root for `//` paths and holds tag and lint settings ([`repo-config.md`](../reference/build/repo-config.md)). Any directory containing a `BUILD.buri` file is a **package**:

```
REPO.buri
lib/
  money/
    BUILD.buri                # declares //lib/money
    lib.buri                  # public surface
    cents.buri                # internal
    parse.buri                # internal
    test/
      cents.buri              # tests against lib.buri only
      parse.buri
  ledger/
    BUILD.buri
    lib.buri
    entry.buri
    posting/                  # subdirectory, still part of //lib/ledger
      rules.buri
    test/
      ledger.buri
cmd/
  server/
    BUILD.buri                # declares //cmd/server
    main.buri                 # binary entry point
    routes.buri
    test/
      routes.buri
```

Subdirectories without a `BUILD.buri` belong to their parent package (like `posting/rules.buri` in `//lib/ledger`). A package holds at most one `lib.buri` (its public surface) and one `main.buri` (its binary entry point).

## Libraries

`lib/money/BUILD.buri` declares the library and its tests:

```textproto schema=build
library {
    sources: ["cents.buri", "parse.buri"]
    visibility: ["//visibility:public"]

    test {
        sources: ["test/cents.buri", "test/parse.buri"]
    }
}
```

`lib.buri` is implicit, so omit it from `sources`. List every other `.buri` file, or run `buri gen` to update `sources`.

`lib.buri` defines the package's public surface:

```buri repo=cli/tests/example package=//lib/money
//! Public surface of //lib/money. cents.buri also exports `toCents`,
//! which stays internal to this library.

from "//lib/money/cents.buri" export {
    add, Cents, format, fromCents, fromDollars, isZero,
};

from "//lib/money/parse.buri" export { parse, ParseError };
```

Other packages import `//lib/money` and see only what `lib.buri` re-exports. Internal paths like `//lib/money/cents.buri` resolve only inside the library:

```buri
/// Unexported field prevents callers from mixing Cents with I64.
export struct Cents(I64);

export fn fromDollars(d: I64): Cents {
    Cents(d * 100)
}

export fn fromCents(c: I64): Cents {
    Cents(c)
}

impl Cents {
    export fn add(self, other: Cents): Cents {
        Cents(self.0 + other.0)
    }

    /// Available to parse.buri, hidden from other packages by lib.buri.
    export fn toCents(self): I64 {
        self.0
    }
}
```

See [`libraries.md`](../reference/build/libraries.md) for re-export forms and import resolution.

## Binaries

Binaries declare target `outputs` instead of `visibility`:

```textproto schema=build
binary {
    sources: ["routes.buri"]
    dependencies: ["//lib/ledger", "//lib/money", "//lib/store"]
    tags: ["server"]

    outputs: [
        { platform: "native", variant: "linux-x86_64" },
        { platform: "native", variant: "macos-arm64" },
    ]

    test {
        sources: ["test/routes.buri"]
    }
}
```

`main.buri` exports `main` and stays out of `sources`. `buri build //cmd/server` checks each `outputs` entry separately. `tags` classify the target for policy rules in `REPO.buri` ([`tags-policy.md`](./tags-policy.md), [`tags.md`](../reference/build/tags.md)). A package can define both a `library` and a `binary`; the binary imports the library by label.

## Labels and patterns

Labels identify packages and never include target names:

| Written | Means |
|---|---|
| `//lib/money` | In `dependencies`, that package's library. On the command line, every target in it. |
| `//lib/...` | Every target under `lib/`, including `lib` itself |
| `//...` | Every target in the repository |

Patterns work on the command line from any directory, never in build files:

```sh
buri build //...                  every target
buri test //lib/money             one package's suites
buri run //cmd/server             build and run the binary
buri query 'rdeps(//lib/money)'   what would break if this changed
```

## Dependencies and visibility

The compiler checks three rules for every dependency:

1. **Use:** Every listed dependency must be used. Calling a method on a type counts as a use even without an explicit import:

```buri repo=cli/tests/example
# from "platform/effect" import { Allocator };
from "//lib/ledger" import { Entry };

// `amount` is a Cents from //lib/money, so calling `format` depends on //lib/money.
fn line<C: Allocator>(ctx: C, e: Entry): Str {
    e.amount.format(ctx)
}
```

2. **Declaration:** List every used package in `dependencies` (except built-in `core/*` modules), or run `buri gen`:

```
error: cmd/server/routes.buri imports //lib/money, which is not in dependencies
  --> cmd/server/routes.buri:3:6
   |
 3 | from "//lib/money" import { Cents, format };
   |      ^^^^^^^^^^^^^
   |
   = fix: add "//lib/money" to dependencies in cmd/server/BUILD.buri — `buri gen //cmd/server` does this automatically
```

3. **Visibility:** A library without `visibility` is private to its package:

```textproto schema=build
# lib/store/BUILD.buri: private to //cmd/server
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

To grant access, add the caller or a pattern like `//cmd/...` to the library's `visibility`.

## Generating build files

`buri gen` updates `sources`, `dependencies`, `test`, and `testing` fields from files and imports on disk:

```sh
buri gen              # the whole repository, the same as `buri gen //...`
buri gen //lib/money  # one package
buri gen --check      # writes nothing; exits 1 if anything would change
```

Run `buri gen` after adding files or imports, and `buri gen --check` in CI. `buri gen` never creates a new `BUILD.buri` (create one with `library {}` first) and preserves `generators`, `tags`, `platforms`, `visibility`, `outputs`, `timeout_seconds`, and comments.

## Next

- [Testing your code](./testing.md)
- [Tags and policy](./tags-policy.md)
- [Reproducible builds](./reproducibility.md)
- Build reference: [overview](../reference/build/overview.md), [`BUILD.buri`](../reference/build/build-files.md), [libraries](../reference/build/libraries.md), and [`REPO.buri`](../reference/build/repo-config.md)
