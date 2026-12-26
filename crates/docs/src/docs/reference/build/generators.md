# `generators`

A generator runs a [tool](./tools.md)'s `generate` entry point during the build to produce modules for the declaring rule.

```textproto schema=build
# lib/wire/BUILD.buri
library {
    generators: [{ tool: "//tools/units", inputs: ["units.txt"] }]
}
```

Generated modules stay in memory and never write files to the source tree.

| Field | Meaning |
|---|---|
| `tool` | A `//label` naming a `tool` rule with `generate {}`, or a built-in tool: `json` ([types from JSON](../../guides/json.md#generating-types)), `proto` (`.proto` schemas), or `textproto` ([text format values](../../guides/textproto.md#generating-its-value)). |
| `inputs` | Package-relative input paths passed to the tool (no globs). |

- Write `generators` by hand; `buri gen` leaves the field untouched.
- Inputs in a known language are checked before the generator runs ([`guides/json.md`](../../guides/json.md), [`repo-config.md`](./repo-config.md)).
- Once a package lists a file extension in `inputs`, any unlisted file with that extension triggers [`unused-source`](../errors/unused-source.md).
- Inputs are read as text and may overlap across `generators` entries or with `sources` without triggering [`duplicate-source`](../errors/duplicate-source.md).

## Writing one

```textproto schema=build
# tools/units/BUILD.buri
tool {
    generate {}
}
```

```buri
// tools/units/tool.buri
from "core/buri/ast" import * as ast;
from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };

/// One module named `units`, holding an `export let` per input.
export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {
    let items = request.inputs.map(ctx, fn(input) => width(input.path));
    Generated {
        modules: [("units", ast.Module { items: items, docs: [] })],
        diagnostics: [],
        needs: [],
    }
}

/// The `origin` is where the declaration came from: go-to-definition on the
/// generated `width` lands on those bytes of the input.
fn width(path: Str): ast.Item {
    let int = ast.Name { text: "Int", origin: ast.nowhere() };
    ast.Item {
        kind: .Let(ast.LetDecl {
            name: ast.Name { text: "width", origin: ast.nowhere() },
            ty: ast.Type { kind: .Named(int, []), origin: ast.nowhere() },
            value: ast.Expr { kind: .Int(3), origin: ast.nowhere() },
            exported: true,
            docs: [],
        }),
        origin: ast.origin(path, 0, 5),
    }
}
```

Build modules with `core/buri/ast` nodes so generators cannot emit syntax errors. To parse Buri input with source origins preserved, call `ast.parse(ctx, file, source)`.

Naming a `binary` as a generator fails with [`generator-not-tool`](../errors/generator-not-tool.md). Move the package under `tools/`, rename `main.buri` to `tool.buri`, export `generate`, and declare `generate {}`.

## The modules it produces

A generated module named `N` is importable inside the declaring rule as `<declaring package>/N` (for example `//lib/wire/units`). Re-export public items from `lib.buri`.

- `unused-import` and `dead-code` skip generated modules.
- Duplicate module names or collisions with `.buri` files (including `lib.buri`) fail with [`generator-duplicate-module`](../errors/generator-duplicate-module.md).

In your editor:

- Go-to-definition jumps to the input span recorded in the node's `origin`.
- Hover displays the generated signature and the comment above that input line.
- Rename is refused, naming the tool and input file.
- Find-references lists call sites only, and generated names do not appear in workspace symbols.

## What a generator says

Generators return diagnostics alongside modules. Diagnostics with a known catalogue `code` print under that code; others print under [`tool-diagnostic`](../errors/tool-diagnostic.md). A diagnostic with an `origin` points at that input span; one without points at the `generators` entry.

A tool that crashes or returns invalid output fails once at its `generate {}` block with [`tool-failed`](../errors/tool-failed.md). A tool that depends on the target declaring it fails with [`circular-generator`](../errors/circular-generator.md). Generators have no execution timeout.

## The cache

A `generate` action hashes the tool program and every input's contents:

```
$ buri build //lib/wire --explain
keyed  generate //lib/wire js 4c1f0b8e2a71
keyed  compile //lib/wire js 07d2690d5c30
```

Editing the tool or an input re-runs the generator and rebuilds dependents. `--check-reproducible` covers generators too ([hermeticity](./hermeticity.md)). Tools compile for the build host, and built-in tools like `proto` cache once per machine in `~/.buri/tools`.
