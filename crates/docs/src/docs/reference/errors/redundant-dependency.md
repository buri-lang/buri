---
title: Each dependency is listed once, and never the package itself
message: "{target} {fault}"
fix: delete the entry from `dependencies`
reproduction: none
---
- `dependencies: ["//lib/b", "//lib/b"]` lists `//lib/b` twice.
- `dependencies: ["//lib/b"]` inside `//lib/b` depends on itself.
