---
title: An `impl` or `derive` is not exported
message: '{article} `{keyword}` is never exported'
note: an implementation applies wherever its trait and its type are both visible, so there is nothing to export
fix: delete the `export`
---

```buri fail code=exported-impl
struct Version {
    major: Int,
}

export derive Equal for Version;
```
