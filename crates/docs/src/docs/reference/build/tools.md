# Tools

A `tool` rule defines a Buri program that checks, formats, or generates code from language input files during a build.

```textproto schema=build
# tools/lines/BUILD.buri
tool {
    sources: ["words.buri"]

    check {}
    format {}
}
```

Declare `tool` rules under `tools/` at any depth (`//tools/db/schema`); placing one elsewhere fails with [`misplaced-rule`](../errors/misplaced-rule.md). Libraries and binaries may also live under `tools/`.

A tool's root file is `tool.buri`, exporting one function per declared block:

```buri
from "core/format" import { Doc };
from "core/tool" import { Checked, CheckRequest, Diagnostic, FormatRequest };

// tools/lines/tool.buri
from "platform/effect" import { Allocator };

export fn check<C: Allocator>(ctx: C, request: CheckRequest<Str>): Checked {
    Checked { diagnostics: [], needs: [] }
}

export fn format<C: Allocator>(
    ctx: C,
    request: FormatRequest,
): Result<Doc, [Diagnostic]> {
    .Ok(.Text(request.input.value.trim()))
}
```

Add `generate {}` to export a generator entry point:

```buri
from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };

export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {
    Generated { modules: [], diagnostics: [], needs: [] }
}
```

- Every declared block requires a matching export ([`tool-entry-point-not-exported`](../errors/tool-entry-point-not-exported.md)), and every exported `check`, `format`, or `generate` requires a block ([`tool-missing-block`](../errors/tool-missing-block.md)).
- `ctx` may require only `Allocator` ([`tool-effect-unavailable`](../errors/tool-effect-unavailable.md)).
- The toolchain generates `main` automatically to read requests and write responses.
- `sources`, `dependencies`, and `test` behave like a `binary`. Only the tool's own tests may import `tool.buri` ([`tool-source-import`](../errors/tool-source-import.md)).
- `buri gen` leaves packages with a `tool` rule untouched.

## Who calls which entry point

| Entry point | Called for |
| --- | --- |
| `check` | Each file in a rule's `inputs` whose language assigns this tool to `check`, before generators run. |
| `format` | The same files when `buri format` or your editor formats them. |
| `generate` | Each `generators` entry naming the tool ([`generators.md`](./generators.md)). |

Assign tools to languages in [`REPO.buri`](./repo-config.md). Naming a missing tool fails with [`unknown-tool`](../errors/unknown-tool.md), and naming a tool without the required entry point fails with [`tool-missing-entry-point`](../errors/tool-missing-entry-point.md).

The toolchain ships three built-in tools, each supporting `check`, `format`, and `generate`: `json` (for `json`, `jsonc`, `json5`), `proto` (for `.proto`), and `textproto` ([text format files](../../guides/textproto.md)). Built-in tools use bare names while repository tools use `//label`s.

## What an entry point is handed

Run `buri docs core/tool` for exact types. Each input arrives as `Input<Str>` (with `path`, `language`, and text `value`), or `Input<Root>` under an [input contract](#input-contracts).

- `check` returns `Checked` with diagnostics and repository paths it `needs`. Requested files arrive in `files` on the next call. Paths outside the repository fail with [`needs-outside-repository`](../errors/needs-outside-repository.md).
- `format` returns a `core/format` `Doc` rendered with Buri's margin and indent rules, or diagnostics leaving the file unchanged.
- `generate` returns modules, diagnostics, and `needs` ([`generators.md`](./generators.md)).

Diagnostics print under their catalogue `code` when one exists, or under [`tool-diagnostic`](../errors/tool-diagnostic.md). Build errors report once in the tool's source, and runtime crashes report [`tool-failed`](../errors/tool-failed.md).

## Input contracts

Declare `accepts` when a tool's inputs conform to a fixed schema:

```textproto schema=build repo=cli/tests/docs/repositories/tool-contract file=tools/database_schema_codegen/BUILD.buri
# tools/database_schema_codegen/BUILD.buri
tool {
    sources: ["emit.buri"]

    generate {
        accepts: [{ language: "json", type_schema: "config.schema.json" }]
    }
}
```

Consumers list their input files without needing a `"$schema"` property:

```textproto schema=build repo=cli/tests/docs/repositories/tool-contract file=lib/orders/BUILD.buri
# lib/orders/BUILD.buri
library {
    generators: [
        { tool: "//tools/database_schema_codegen", inputs: ["schema.json"] },
    ]
}
```

The build generates typed definitions into `<tool label>/<language>`, which `generate` or `check` imports:

```buri repo=cli/tests/docs/repositories/tool-contract file=tools/database_schema_codegen/tool.buri
// tools/database_schema_codegen/tool.buri

from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };
from "//tools/database_schema_codegen/json" import { Config };

export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Config>): Generated {
    // request.inputs[i].value is a Config
    Generated { modules: [], diagnostics: [], needs: [] }
}
```

- Inputs are checked against the contract's schema. An explicit `"$schema"` (or textproto header) must match it, and two tools reading one file must agree ([`schema-mismatch`](../errors/schema-mismatch.md)).
- `type_schema` for `json`/`jsonc`/`json5` is a package-relative or `//` JSON Schema path ([type mapping](../../guides/json.md#generating-types)). For `textproto`, it is `<schema.proto>:<Message>`. `proto` does not support contracts ([`proto-contract-unsupported`](../errors/proto-contract-unsupported.md)).
- Declare at most one `accepts` entry per language. Inputs in unlisted languages fail with [`input-not-accepted`](../errors/input-not-accepted.md).
- `generate` and `check` must accept `GenerateRequest<Root>` or `CheckRequest<Root>` ([`tool-request-mismatch`](../errors/tool-request-mismatch.md)). `format` never takes a contract because typed decoding drops comments.
- Consumers do not receive the generated contract types.

The generated contract module exports `decode<C: Allocator>(ctx: C, text: Str): Result<Root, Str>`, which decodes each input before invoking the tool (strict JSON for JSON dialects, raw text for `textproto`). Custom languages support contracts by handling `generate` requests with `typesOf` set.

Example `textproto` contract (importing the message from `<tool label>/textproto`):

```textproto schema=build
# tools/routes/BUILD.buri
tool {
    generate {
        accepts: [{ language: "textproto", type_schema: "routes.proto:Routes" }]
    }
}
```

## The cache

Each tool invocation keys on:

- The tool's sources and transitive imports
- The input file and every file requested via `needs`
- Under a contract, the schema and any files it references

Editing any of those reruns the tool. Compiled host executables live under `.buri/out/tools`.
