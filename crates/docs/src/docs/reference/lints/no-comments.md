---
title: Only doc comments are written
severity: warning
message: this is a comment
note: this repository turned on `no-comments`, which allows only `///` and `//!` doc comments
fix: say it in a name, a type or a test, or make it a doc comment if it documents an API
---
Enable this rule in `REPO.buri`:

```textproto schema=repo
lint {
    rules {
        no_comments: true
    }
}
```

It reports every `//` and `/* */` comment:

```buri lint code=no-comments
// Cents, because floats round.
export fn cents(dollars: I64): I64 {
    dollars * 100
}
```

Doc comments stay allowed:

```buri
/// `dollars` in cents, because floats round.
export fn cents(dollars: I64): I64 {
    dollars * 100
}
```

There is no `--fix` because deleting a comment loses its information.
