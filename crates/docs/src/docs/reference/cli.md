# The CLI

The `buri` binary builds, runs, tests, formats, lints, generates build files, queries the graph, serves documentation, and hosts the language server.

Configure a repository in [`REPO.buri`](./build/repo-config.md). Run `buri docs cli <command>` for a command's synopsis and flags.

## Naming targets

Commands accept labels and patterns such as `//lib/money`, `//cmd/server`, `//lib/...`, and `//...`. A label selects every target in that package. Omitting targets defaults to `//...` from any working directory. Commands run safely in parallel.

`buri format` also accepts file paths.

## The two global flags

`--color=never` disables ANSI escapes. `--error-format=json` prints one JSON diagnostic per line and implies `--color=never`. Every other flag belongs to a single command.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success. |
| `1` | Input error (compile error, lint finding, failing test, or syntax error). |
| `2` | Invocation error (unknown flag, unmatched target pattern, or stdout write error). |

A closed stdout pipe (such as `buri test | head -1`) ends `buri` with `SIGPIPE` (exit `141`). Compiled Buri programs return `.Err` instead.

## Diagnostics

Diagnostics report the source span, expected and actual types on mismatches, and a `fix`:

```
error: expected `I32`, found `I64`
 --> cmd/report/main.buri:6:7
  |
6 |   a + b
  |       ^ the left operand's type is `I32`
  |
  = expected: `I32`
  = actual: `I64`
  = there is no implicit promotion of any kind
  = fix: convert explicitly with `.toI32()?`, which returns a `Result<I32, RangeError>` because not every `I64` fits
```

Compile errors and lint findings include a bracketed code. Run `buri docs error <code>` for details and reproductions, or `buri docs error` to list all codes.

### `--error-format=json`

Prints one JSON object per diagnostic on stderr:

```
buri build //... --error-format=json
```

```json
{"severity":"error","message":"this `match` does not cover `.Empty`","location":{"file":"cmd/shapes/main.buri","line":8,"column":3,"endLine":11,"endColumn":4,"text":"  match (s) {","label":"not covered"},"fix":"add an arm for `.Empty`, or a `_` arm for everything left","notes":["every `match` must cover its scrutinee's type"],"related":[]}
```

| Field | Description |
|---|---|
| `severity` | `error`, `warning`, or `note`. |
| `message` | One-line summary. |
| `code` | Lint name (lint findings only). |
| `location` | `file`, `line`, `column`, `endLine`, `endColumn`, `text`, and optional `label` (`null` for invocation errors). |
| `expected`, `actual` | Present on type mismatches. |
| `notes` | Ordered background notes. |
| `fix` | Suggested edit (always present). |
| `related` | Additional locations matching `location`. |

Omitted fields do not apply.
