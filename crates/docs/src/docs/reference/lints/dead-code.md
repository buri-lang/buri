---
title: Every declaration is reachable
severity: warning
message: nothing reaches `{name}`
note: production code is reached from a library's surface or from a binary's `main`, and a declaration nothing reaches is a declaration nothing runs
fix: delete it, or re-export it from {library_file} to put it on the library's surface
---
Modules under `testing/` use `testing/lib.buri` as their surface.

Tests do not count as uses. Test private code through the library's published functions, or publish the module if it needs its own tests.

This rule checks module-level declarations only. Fields and variants belong to `unused-field` and `unused-variant`. It stays quiet for:

- binaries, which have no surface
- modules imported with `import * as`
- packages with a file that failed to parse
