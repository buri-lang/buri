## What it does

```
buri lint //...
```

Runs static hygiene, visibility, tag, and build-graph checks (missing or duplicate sources, undeclared or duplicate dependencies, and package cycles). Each finding prints a stable code: run `buri docs lint <code>` or `buri docs error <code>` for details, or `buri docs lint` to list all rules.

Configure `check_during_build`, `fail_on_finding`, and rule overrides in `REPO.buri`'s [`lint` block](../build/repo-config.md#lint). [`no-comments`](../lints/no-comments.md) stays off until enabled in [`rules`](../build/repo-config.md#rules). Disabled rules drop out of the report and print in the header:

```
REPO.buri turns off 2 of 24 lint rules: hand-rolled-hex-digits, ignored-result
no findings
```

`buri format` handles import sorting.

## What it reads

Reads all declared `sources`, `test { sources }`, and `testing { sources }`. `--fix` rewrites all three.

Test sources skip two rules:

- `dead-code`, because the test runner reaches every `test` declaration.
- `ctx-rebinding`, because test sources build their own contexts.

For `testing/` modules, `testing/lib.buri` defines the public surface. `dead-code` flags exports omitted from `testing/lib.buri`, while `unused-type`, `unused-field`, and `unused-variant` skip exported items.

Generator JSON inputs run schema checks, and custom-language inputs run their tool's `check`. Failures there are errors and fail the run regardless of `REPO.buri`.

## Exit status

Exits `0` with no findings, `1` on any warning or error, and `2` if the run cannot start (unmatched target pattern or unreadable build file).

## When the code does not compile

Reports compiler errors across the full closure (including tests) plus unaffected lint findings. Body-level rules stay quiet inside declarations with errors so missing uses never trigger false positives. Source-level rules (parameter counts, nesting depth, function length, warning comments, test titles, and import checks) still run. An unparseable `BUILD.buri` or `REPO.buri` stops the run immediately.

## `--fix`

```
buri lint //... --fix
```

Applies every unambiguous mechanical fix, then re-runs from disk and reports remaining findings:

- Build-file fixes delegate to `buri gen`, preserving `tags`, `visibility`, `outputs`, and comments.
- Source fixes patch exact byte ranges without reformatting (run `buri format` afterward).
- Ambiguous issues such as cycles stay untouched.

If two edits overlap in one file, `buri lint` skips all edits to that file and reports the findings instead. An unwritable file prints `error: found 1 fix but couldn't write it` and exits `2`.

## What a second run costs

Each target caches its read files, their hashes, and full-catalogue findings under `.buri/cache`. Unchanged targets replay the cached report, applying `REPO.buri` `rules` afterward so disabled rules stay hidden. Edits re-analyse only affected targets, and concurrent runs update cache entries atomically.

```
buri lint //... --explain
```

```
cached lint //lib/money - 8b2e77c1904a
run    lint //cmd/web - 5fda356eb977
```

The fourth column prints `-` because lints cover a target's whole closure across all platforms. `buri clean` clears lint records along with the rest of `.buri/cache`.
