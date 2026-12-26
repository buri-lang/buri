---
title: A dependency names a library
message: '`{dependency}` names no library'
label: no library
fix: name a package whose BUILD.buri declares a `library` rule, or drop it
reproduction: none
---
# A dependency names a library

```text
error: `//lib/mony` names no library [unknown-dependency]
```

```textproto schema=build
binary {
    dependencies: ["//lib/money"]
}
```

`dependencies` accepts a library (`//lib/money`), its testing surface (`//lib/money/testing`), or a repository platform under `//platform/`. Move shared code from a binary or tool into a library.
