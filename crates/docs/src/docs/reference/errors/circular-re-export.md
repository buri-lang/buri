---
title: A re-export reaches a declaration
message: 'circular re-export: {cycle}'
note: following these re-exports comes back to where it started, and no module on the way declares `{name}`
fix: 'declare `{name}` in one of these modules, or re-export it from the module that declares it'
reproduction: none
---
# A re-export reaches a declaration

```text
error: circular re-export: `thing` in "//lib/loop/a.buri" -> `thing` in "//lib/loop/b.buri" -> `thing` in "//lib/loop/a.buri" [circular-re-export]
```

The compiler reports the cycle once, so other imports that reach it get no separate error.
