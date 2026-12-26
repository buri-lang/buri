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

Run `buri docs grammar` to see the full `ReservedWord` list.
