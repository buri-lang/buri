# Libraries: `lib.buri` and the public surface

A library is a package rooted at `lib.buri`, which defines the library's entire public surface.

## Two levels of export

`export` ([`language/modules.md` §4.2](../../language/modules.md)) exposes a declaration within its package. Re-exporting it in `lib.buri` ([`language/modules.md` §4.2.1](../../language/modules.md)) exposes it to other packages:

| Level | Written | Visible to |
|---|---|---|
| Module | `export fn toCents(...)` in `cents.buri` | Files inside this library importing `//lib/money/cents.buri` |
| Library | `from "//lib/money/cents.buri" export { Cents };` in `lib.buri` | Any target declaring this library in `dependencies` |

```buri repo=cli/tests/example package=//lib/money
// lib/money/lib.buri
from "//lib/money/cents.buri" export {
    add, Cents, format, fromCents, fromDollars, isZero,
};

from "//lib/money/parse.buri" export { parse, ParseError };
```

```buri
// lib/money/cents.buri
export struct Cents(I64); // name exported, field module-private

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

    // Exported for sibling modules; omitted from lib.buri so external targets cannot reach it.
    export fn toCents(self): I64 {
        self.0
    }
}
```

From `//cmd/server`:

```buri repo=cli/tests/example package=//cmd/server
from "//lib/money" import { Cents, format }; // fine
from "//lib/money" import { toCents }; // ERROR: "//lib/money" does not export `toCents`
from "//lib/money/cents.buri" import { toCents }; // ERROR: internal to //lib/money
```

## Module paths

Every module path is repository-absolute ([`language/modules.md` §4.1.1](../../language/modules.md)):

| Path | Resolves to | Allowed from |
|---|---|---|
| `"core/list"` | Standard library module | Anywhere |
| `"//lib/money"` | Library surface (`lib.buri`) | Targets declaring `//lib/money` with visibility, and its own tests |
| `"//lib/money/testing"` | Library test utilities | Test sources anywhere |
| `"core/testing/assert"` | Test platform | Test sources anywhere |
| `"//lib/money/cents.buri"` | Internal module | Only inside `//lib/money` |
| `"//cmd/server/main.buri"` | Binary entry point | Only that binary's own test sources |

Omitting `.buri` on an internal file fails with `import-missing-extension`. Importing another package's internal file fails with `internal-import`:

```
error: //lib/money/cents.buri is internal to //lib/money [internal-import]
  --> lib/ledger/entry.buri:4:6
   |
 4 | from "//lib/money/cents.buri" import { Cents };
   |      ^^^^^^^^^^^^^^^^^^^^^^^^
   |
   = only names re-exported by lib/money/lib.buri are available
   = fix: import the library instead: from "//lib/money" import { ... }
```

- `//pkg` imports require a matching `dependencies` entry and visibility.
- A file (`//lib/money/cents.buri`) and a subpackage (`//lib/money/cents`) are distinct modules.
- Co-located binaries import their library through `//pkg`, never an internal file. Libraries cannot import `main.buri`.
- Paths containing a `testing` segment are importable only from test sources.
- Modules inside a package may import each other, but packages cannot form dependency cycles.

## The `testing/` surface

Any module path containing a `testing` segment may be imported only from a test source:

| Path | Purpose |
|---|---|
| `//lib/ledger/testing` | Library's own test utilities |
| `//lib/testing/fakes` | Standalone package of shared test helpers |
| `core/testing/assert` | Test platform |

Importing a `testing` path from production code fails:

```
error: lib/store/file_store.buri imports a test-only module
  --> lib/store/file_store.buri:6:6
   |
 6 | from "//lib/ledger/testing" import { sample };
   |      ^^^^^^^^^^^^^^^^^^^^^^^
   |
   = a path containing `testing` may be imported only from a test source
   = lib/store/file_store.buri is in //lib/store's library sources
```

### A library's own `testing/`

```
lib/ledger/
  BUILD.buri
  lib.buri              <- //lib/ledger
  entry.buri
  testing/
    lib.buri            <- //lib/ledger/testing
    fixtures.buri
  test/
    ledger.buri
```

```textproto schema=build
library {
    sources: ["entry.buri", "posting/rules.buri"]
    dependencies: ["//lib/money"]

    test {
        sources: ["test/ledger.buri"]
    }

    testing {
        sources: ["testing/fixtures.buri"]
    }
}
```

`testing/lib.buri` defines the public surface of `//lib/ledger/testing`:

```buri repo=cli/tests/example package=//lib/ledger role=test
// lib/ledger/testing/lib.buri
from "//lib/ledger/testing/fixtures.buri" export { oneOff, sample };
```

- `testing/` modules may import the library's internal files (such as `//lib/ledger/entry.buri`).
- The `testing` block has its own `dependencies` and never links into production binaries.
- It inherits the library's `visibility` and `tags`.
- `testing` is reserved; packages cannot use it for production code.

Consumers declare it in `test.dependencies`:

```textproto schema=build
# tools/report/BUILD.buri
library {
    sources: ["render.buri"]
    dependencies: ["//lib/ledger", "//lib/money"]

    test {
        sources: ["test/render.buri"]
        dependencies: ["//lib/ledger/testing"]
    }
}
```

## The re-export declaration

```buri repo=cli/tests/example package=//lib/money
from "//lib/money/cents.buri" export { Cents, fromCents };
from "//lib/money/cents.buri" export { add as addMoney };   // renaming is allowed
from "//lib/money/cents.buri" export *;                     // ERROR: expected `{`, found `*`
```

Wildcard re-exports (`export *`) do not exist, so every public name appears explicitly in `lib.buri`. `lib.buri` is also a regular module and may define exports directly:

```buri repo=cli/tests/example package=//lib/money
from "//lib/money/cents.buri" export { Cents, fromCents };

from "//lib/money/cents.buri" import { Cents, toCents };

// Free function declared directly in lib.buri; methods stay in the type's defining module.
export fn isRound(c: Cents): Bool {
    c.toCents() % 100 == 0
}
```

- External method calls resolve only to methods exported by `lib.buri` ([`language/expressions.md` §6.7](../../language/expressions.md)). Internal modules still see all module-exported methods on imported types.
- Unexported fields stay private to their defining module even within the same library.
- Methods on unexported types trigger the `dead-code` lint.
- Methods live in their type's defining module, while free functions over that type or `[T]` can live in any module:

```
lib/money/
  cents.buri     Cents type and its methods
  parse.buri     free functions producing Cents
  batch.buri     free functions over [Cents]
```

## Subdirectories

Subdirectories without a `BUILD.buri` remain part of the parent package. Files inside the package import each other by absolute path without visibility checks, and `lib.buri` re-exports from any subdirectory:

```buri repo=cli/tests/example package=//lib/ledger
// lib/ledger/lib.buri
from "//lib/ledger/entry.buri" export { Entry, entry, total };

from "//lib/ledger/posting/rules.buri" export { apply, Rule };
```

Split a subdirectory into its own package only when you need separate visibility, tags, tests, or cache boundaries.

## The `test/` directory

`test/` is reserved for `test.sources` and cannot appear in `sources`. No file, including another test file, may import a module under `test/`. See [`testing.md`](./testing.md).
