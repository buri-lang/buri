---
title: A doc comment sits above what it documents
severity: warning
message: this `///` documents nothing here
note: only a declaration, a field or a variant takes a doc comment, and `buri format` prints this one as a `//` comment
fix: make it a `//` comment, or move it above what it documents
---
A `///` line documents the declaration, field or variant written right
below it. Written anywhere else, such as inside an import's braces or a
generic parameter list, it documents nothing:

```buri lint code=stranded-doc-comment
fn same<
    /// any type at all
    T,
>(x: T): T {
    x
}
```

`buri lint --fix` turns it into a `//` comment where it is.
