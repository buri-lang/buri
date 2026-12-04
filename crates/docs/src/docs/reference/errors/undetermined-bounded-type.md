---
title: A type with a bound is determined
message: nothing determines a type that must satisfy `{trait}`
label: nothing here says which type this is
note: a type nothing determines is `()`, and `{type}` doesn't satisfy `{trait}`
fix: write the type arguments out, as in `f<Int>(x)`, or annotate the value that should say it
---
# A type with a bound is determined

```buri fail code=undetermined-bounded-type
trait Size {
    fn size(self): Int;
}

fn sized<T: Size>(x: Option<T>): Int {
    match (x) {
        .Some(v) => v.size(),
        .None => 0,
    }
}

fn none(): Int {
    sized(.None)
}
```

`.None` says nothing about `T`, so `T` is `()`, and `()` isn't a `Size`. Name
the type:

```buri
# trait Size {
#     fn size(self): Int;
# }
#
# fn sized<T: Size>(x: Option<T>): Int {
#     match (x) {
#         .Some(v) => v.size(),
#         .None => 0,
#     }
# }
#
struct Box(Int);

impl Size for Box {
    fn size(self): Int {
        self.0
    }
}

fn none(): Int {
    sized<Box>(.None)
}
```

A bound `()` satisfies needs no type named. `()` is `Equal`, `Ordered`, `Show`,
`Hash`, `ToJson` and `FromJson`.
