## What it does

```
buri format                        # the whole repository
buri format libs/greeting          # a path
buri format //libs/greeting/...    # a label
```

Formats `.buri` sources, `BUILD.buri`, `REPO.buri`, generator-listed data files, ```` ```buri ```` markdown fences, and `///`/`//!` doc examples in place. Markdown prose stays untouched, and the formatter takes no configuration options.

Paths resolve from the working directory and format everything beneath them, including markdown. Labels resolve from the repository root and format declared sources plus `BUILD.buri`. You can mix paths and labels in one run. Invalid paths or unmatched labels exit `2`.

Formatting is idempotent, so `buri gen` and `buri format` never conflict. Leading imports sort `core/*` before `//*`, then by path and clause, with one blank line between groups. Imports after a declaration stay in place.

`--check` writes nothing and exits `1` if any file would change or has a syntax error. An unreadable build file exits `2`.

## Layout rules

Struct and enum declarations place each field or variant on its own line with a trailing comma:

```buri
export enum Hello {
    World,
    Now(Bool),
}
```

Empty bodies (`struct S {}`, `enum E {}`) and tuple structs (`struct Meters(F64);`) stay on one line. Struct literals and match arms wrap on line width. Single-expression match arms drop braces when they fit after `=>`.

Trailing comments stay one space after code. All other comments sit on their own line above their target. Comments never affect line wrapping and are never rewrapped.

## Syntax errors

Declarations that fail to parse return byte-for-byte while the rest of the file formats normally. Two broken declarations on one line stay on that line. A `//!` comment written below a declaration moves to the top of the file after existing `//!` lines.

`buri format` reports partially parsed files, unreadable files, and unreadable directories, then exits `1`.

## Data and build files

- JSON (`.json`, `.jsonc`, `.json5`): Formats only files listed in a rule's `inputs`, using `.buri` width and indentation while preserving comments and scalar spelling. Adds trailing commas only to multi-line `.json5` lists, and never adds `"$schema"`.

```json
{ "$schema": "regions.schema.json", "regions": ["eu-west", "us-east"] }
```

- Textproto (`.txtpb`, `.textproto`): Formats only files listed in a rule's `inputs` with one field per line, `:` for scalars, `{ }` for messages (converting `< >`), and no trailing `;` or `,`.

```textproto repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server
name: "api"
ports: [80, 443]
limits {
    cpu: 0.5
}
```

- Custom languages: Formats files listed in a rule's `inputs` via the language tool's `format` entry point ([`build/tools.md`](../build/tools.md)). Unparseable JSON or custom files stay untouched and fail `--check` with exit `1`.
- Build files (`BUILD.buri`, `REPO.buri`): Orders fields by schema (`library` before `binary`, `sources` before `dependencies` before `test`), keeps unknown fields at the end, and preserves repeated-field order. Uses four-space indentation, wraps lists and messages at 80 columns, always breaks commented lists, and matches `buri gen`'s output.
