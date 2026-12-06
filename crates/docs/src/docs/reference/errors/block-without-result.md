---
title: A block ends in its result
message: this block has no result expression
note: a block is `let`s followed by the expression it answers, and a `let` can't come last
fix: end the block with the value it answers
---
# A block ends in its result

```text
error: this block has no result expression [block-without-result]
```

```buri fail code=block-without-result wrap=body
let total = {
    let a = 1;
    let b = a + 1;
};
```

End the block with the value it answers:

```buri wrap=body
let total = {
    let a = 1;
    a + 1
};
```

A `test` body is the one exception: it's a run of statements, not a value.
