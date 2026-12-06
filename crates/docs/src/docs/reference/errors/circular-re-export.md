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

`from "//lib/loop/b.buri" export { thing };` passes along what `b.buri`
exports under that name. When `b.buri` passes it back, neither module ever has a `thing` to
give. The cycle is one mistake, so the re-exports and imports that reach it
get no error of their own.
