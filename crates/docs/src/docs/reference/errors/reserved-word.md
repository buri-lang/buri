---
title: Reserved words are not identifiers
message: `{word}` is a reserved word and may not be used as an identifier
note: '{why}'
fix: pick another name; `{word}` is not available
---
# Reserved words are not identifiers

```text
error: `return` is a reserved word and may not be used as an identifier [reserved-word]
```

```buri fail code=reserved-word
fn return(n: Int): Int { n }
```

A keyword such as `test`, `match` or `context` is reserved the same way, and
gets the same error where a name goes.

You get the error once per word. The body still reads `return` as the name,
so its uses add nothing.

`buri docs grammar` lists every reserved word under `ReservedWord`.
