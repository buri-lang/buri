## What it does

Serves the language, build system, and CLI reference directly from the `buri` binary. Works outside a repository.

```text
buri docs                          every page, grouped
buri docs language/effects         one topic
buri docs cli build                one command, flags generated from the dispatch table
buri docs error result-discarded   one diagnostic, with a program that provokes it
buri docs core/list                a standard library module, rendered from its source
buri docs core/list.map            one item of one module
buri docs search compare ints      every page at once, by name or by intent
buri docs manifest                 every id and output shape, for an agent
buri docs assemble                 regenerate crates/docs/src/docs/SPEC.md
```

## Searching

`buri docs search <words>` searches names, page prose (including `///` and `//!` comments), and concept aliases such as "compare" (`core/order`) or "pad" (`core/str`):

```text
$ buri docs search compare ints
buri docs core/order.int  fn int
  Compares two Int values.
buri docs core/list.compare  method compare
  Compares two lists lexicographically using T's Ordered order.
…
```

Each result prints the command to open that page. Pass `--format=json` to include a `command` field on each hit.

## For agents

`--format=json` prints one JSON object per line. `--dense` omits prose while keeping headings and examples. `buri docs manifest` lists every fetchable ID.

## Keeping docs accurate

The test suite compiles all fenced examples (including `///` and `//!` doc comments), checks printed output, and enforces `buri format` layout. `buri docs test` reports failures by `.buri` line number, and tests fail if `crates/docs/src/docs/SPEC.md` drifts from the language topics.
