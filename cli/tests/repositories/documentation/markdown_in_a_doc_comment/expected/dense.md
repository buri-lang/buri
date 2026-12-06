# //lib/bakery/lib.buri

The bakery's oven.

It has run at version 2. 3 settings since spring.

<!-- a note for whoever edits this page -->

####### Seven hashes is not a heading

Escapes: 1 \* 2 \_ 3 \q, a `code \* span`, and [a \] and \d key](keys.md).

A bracket that never closes stays: press [Enter to bake.

Emphasis: *soft*, _crisp_ and **dark**, but 2 * 3 * 4 and snake_case_name are text.

Nested: *x **y** z*, *c\*d* and a *loose * star.

| name | |
| ---- | |

A delimiter row with an empty column makes no table.

See [the \] key](keys.md) and [the dial](dial.md that never closes.

|---|---|

- a list item

A paragraph after a list is not part of its last item.

A lone backslash ends this paragraph \

``` text
```buri
let quoted = 1;
```

## Why the oven is hot

## History

## Use

Bake.

## Functions

*Pure* means the function takes no context parameter, so it cannot allocate, read, write, or observe anything — the guarantee is the absence of an argument rather than an annotation.

### heat

```buri sig
fn heat(): I64
```

Pure.

How hot the oven runs.
