## 4. Modules

Each source file is a module named by its path from the repository root. The build system groups modules into **libraries** and **binaries**. Cross-package import rules live in [`crates/docs/src/docs/reference/build/overview.md`](../reference/build/overview.md).

### 4.1 Imports

Imports list the module path before the imported names:

```buri
from "core/fs" import { FileSystemRead, FileSystemWrite };
from "core/list" import * as list;
from "core/list" import { filter, map };
from "core/list" import { map as listMap };
from "platform/effect" import { Allocator, Stdout };
```

Wildcard imports must bind a namespace (`* as <name>`). Bare `import *` is invalid. Every imported identifier or namespace appears explicitly in the importing file.

A namespace alias qualifies types, bounds, `impl` heads, and enum variants in both expressions and patterns:

```buri
from "core/order" import * as order;

export fn flip(o: order.Order): order.Order {
    match (o) {
        order.Order.Less => order.Order.Greater,
        order.Order.Greater => order.Order.Less,
        order.Order.Equal => order.Order.Equal,
    }
}
```

Import declarations end with `;`. Modules may import each other.

#### 4.1.1 Module paths

A module path names a package surface or a file in your own package.

| Form | Example | Target | Allowed callers |
|---|---|---|---|
| Standard library | `"core/list"`, `"ui/signal"` | Bundled module | Anyone |
| Package surface | `"//lib/money"`, `"//lib/money/testing"` | `lib.buri` or `testing/lib.buri` | Permitted dependents and package tests |
| Package file | `"//lib/money/cents.buri"`, `"//cmd/app/main.buri"` | Single file in package | Same package only |

- Dependents and tests both import a library by its surface label (`"//lib/money"`).
- Path shape alone does not distinguish a surface (`"//lib/money/testing"`) from a file missing its extension (`"//lib/money/cents"`). Filesystem layout decides. Omitting `.buri` on a file import produces `import-missing-extension`. Importing another package's internal file produces `internal-import`.
- A package surface like `"//cmd/app"` names `lib.buri`, which binary-only packages lack.
- Only that binary's test sources may import its entry file (`"//cmd/app/main.buri"`). This holds even when the package also declares a library.
- `"//lib/money/lib.buri"` resolves to `"//lib/money"`, though `"//lib/money"` is preferred.
- Standard library roots are reserved: `core/`, `platform/`, `ui/`, and bundled platform names `"native"`, `"node"`, and `"web"`. Repository paths start with `//` and never collide with them.
- Relative module paths (`"./cents"`, `"../money"`) are errors.
- Any path with a `testing` directory segment (`"core/testing/assert"`, `"platform/effect/testing"`, `"//lib/money/testing"`) is restricted to test sources (Section 11.2). A file named `testing.buri` (`"//lib/money/testing.buri"`) is allowed in non-test code.
- `"platform/host"` may only be imported by a platform's `platform.buri` (Section 10.3).
- Visibility rules in [`crates/docs/src/docs/reference/build/libraries.md`](../reference/build/libraries.md) enforce the boundary between `lib.buri` and internal files.

Method calls (`sq.area()`) resolve through the receiver's type rather than module scope (Section 6.7.3). Importing a type makes its methods available automatically.

### 4.2 Exports

Declarations are module-private unless prefixed with `export`.

```buri
fn helper(x: Int): Int {
    x * 2
} // private

export fn double(x: Int): Int {
    helper(x)
} // public
```

Struct fields carry their own `export` modifier:

```buri
export struct UserId(Str); // name public, contents private

export struct Meters(export F64); // both public
```

A struct with any unexported field cannot be constructed, destructured, or exhaustively matched outside its module.

An enum's variants and payload fields are exported whenever the enum is. Variants take no `export` modifier (Section 5.7).

An exported type alias (`export type TenantId = Str;`) is public and re-exportable. It expands transparently in its declaring module (Section 5.9).

`impl` and `derive` declarations are never exported (Section 6.7.1).

### 4.2.1 Re-exports

A module can re-export imported names:

```buri repo=cli/tests/example package=//lib/money
from "//lib/money/cents.buri" export { Cents, fromCents };

from "//lib/money/cents.buri" export { add as addMoney };
```

Buri has no `export *`. Re-exporting a name does not bring it into local scope, so add an `import` declaration if the module also uses it.

A library's `lib.buri` defines its public surface through re-exports. Names omitted from `lib.buri` are unreachable outside the library as functions or methods ([`crates/docs/src/docs/reference/build/libraries.md`](../reference/build/libraries.md)).

### 4.3 Order

Declarations are visible throughout their module regardless of order. Mutual recursion between top-level functions requires no forward declarations.

---
