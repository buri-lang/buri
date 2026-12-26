# Check JSON against a schema

List a JSON file in a generator's `inputs` to validate it against its JSON Schema during builds, tests, lints, and editing.

```textproto schema=build
library {
    generators: [{ tool: "//tools/routes", inputs: ["regions.json"] }]
}
```

```json
{
    "$schema": "regions.schema.json",
    "regions": ["eu-west", "us-east"]
}
```

```json
{
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "type": "object",
    "properties": {
        "$schema": { "type": "string" },
        "regions": { "type": "array", "items": { "type": "string" } }
    },
    "required": ["regions"],
    "additionalProperties": false
}
```

Violations stop the generator:

```text
error: expected a string, found an integer [json-schema-violation]
 --> lib/deploy/regions.json:3:28
  |
3 |     "regions": ["eu-west", 7]
  |                            ^
  |
  = note: the schema says so at `lib/deploy/regions.schema.json#/properties/regions/items/type`
  = fix: write a string here
```

The built-in `json` tool checks and formats files. Custom [tools](../reference/build/tools.md) use `//label` names.

## Which files

Buri checks only files listed in `inputs` and ignores unlisted files like `package.json`. Extensions select the dialect:

|                 | `.json`      | `.jsonc` | `.json5`                        |
|---|---|---|---|
| Comments        | syntax error | kept     | kept                            |
| Trailing commas | syntax error | removed  | kept on multi-line lists        |

Add extensions in `REPO.buri`:

```textproto schema=repo
language {
    name: "jsonc"
    extensions: [".code-workspace"]
}
```

## The schema

- Data files require a top-level `"$schema"` with a relative or `//` repo path. Buri rejects URLs except the meta-schema URL.
- Schemas use JSON Schema 2020-12 (`"$schema": "https://json-schema.org/draft/2020-12/schema"`).
- List `"$schema"` in `properties` when `"additionalProperties": false`.
- `$ref` resolves locally, via repo path, or via absolute `$id`.
- Buri enforces core, applicator, unevaluated, and validation keywords. Annotations (`title`, `format`, `contentMediaType`) do not assert.
- JSON5 `Infinity`, `-Infinity`, and `NaN` pass `"number"` and fail `"integer"`, `minimum`, `maximum`, and `multipleOf`.

`pattern` and `patternProperties` use unanchored ECMA-262 regexes (no lookbehind, back-references, or `\p{…}`):

```text
a|b  (x)  (?:x)  (?<name>x)  (?=x)  (?!x)
*  +  ?  {n}  {n,}  {n,m}, each greedy or lazy with a trailing `?`
.  ^  $  \b  \B  [a-z]  [^0-9]  \d \D \w \W \s \S
\t \n \r \v \f \0  \xHH  \uHHHH  \u{H…}  \cX
```

## Formatting

`buri format` uses `.buri` indentation, keeps comments, never inserts `"$schema"`, and skips unparseable files (`--check` reports them):

```json
{ "$schema": "regions.schema.json", "regions": ["eu-west", "us-east"] }
```

## Generating types

The `json` generator emits one module per file:

```textproto schema=build repo=cli/tests/docs/repositories/json-guide file=lib/deploy/BUILD.buri
library {
    generators: [
        { tool: "json", inputs: ["regions.schema.json", "regions.json"] },
    ]
}
```

```buri repo=cli/tests/docs/repositories/json-guide file=lib/deploy/lib.buri
from "//lib/deploy/regions.json" import { regions };
from "//lib/deploy/regions.schema.json" import { Regions };
```

- Schema files export generated types.
- Data files export schema types plus their value (`export let regions: Regions`).
- The root type uses `title` or the file stem.
- Contract [tools](../reference/build/tools.md#input-contracts) also receive `decode`.

### The mapping

| JSON Schema | Buri |
|---|---|
| `"object"` with `properties` | struct with exported fields |
| `required` property / optional property | `T` / `Option<T>` |
| `"array"` with `items` | `[T]` |
| string `"enum"` | enum with one variant per string |
| `$ref` to `$defs` | named type, declared once |
| `oneOf` of objects tagged by required `const` string | enum carrying each branch's struct |
| `"string"`, `"integer"`, `"number"`, `"boolean"` | `Str`, `Int`, `F64`, `Bool` |
| `"null"` beside one type (`type`, `anyOf`, `oneOf`) | `Option<T>` |
| `"null"` alone | `()` |
| `"object"` with only `additionalProperties` | `[(Str, T)]` in document order |
| `{}`, `true`, or unconstrained object | `core/json` `Json` |
| `const` | constant's type |

```json
{
    "title": "Config",
    "type": "object",
    "properties": {
        "name": { "type": "string" },
        "port": { "type": "integer", "minimum": 1 },
        "tier": { "enum": ["free", "pro-plus"] }
    },
    "required": ["name", "tier"]
}
```

```buri
export struct Config {
    export name: Str,
    export port: Option<Int>,
    export tier: ConfigTier,
}

export enum ConfigTier {
    Free,
    ProPlus,
}
```

- Names come from `title`, `$defs`, or enclosing path (`ConfigTier`). Fields and variants use camelCase, with `_` appended to keywords (`type_`).
- Generated types derive `Equal` and `Show`.
- `"$schema"` and `const` properties omit fields (including `oneOf` tags).
- Validation keywords do not change types. JSON5 `Infinity`, `-Infinity`, and `NaN` decode as `F64`.

Unsupported constructs raise [`json-untyped-keyword`](../reference/errors/json-untyped-keyword.md): `if`/`then`/`else`, `allOf`, `anyOf`, untagged `oneOf`, `patternProperties`, `dependentSchemas`, schema `additionalProperties` beside `properties`, schema `unevaluatedProperties`/`unevaluatedItems`, `prefixItems`, `$dynamicRef`, non-string `enum`, and multi-type `type`.
