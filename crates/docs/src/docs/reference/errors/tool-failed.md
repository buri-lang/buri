---
title: A tool answers
message: '`{tool}` did not answer'
note: '{why}'
fix: fix what the note names; `buri test` on the tool runs its own tests
reproduction: none
---
# A tool answers

```text
= the tool exited with 70
  abort: stack exhausted
```

The note reports why the tool failed (exit code, signal, or invalid output) along with the last 4 KB of stderr. A tool that fails to compile reports its own build errors instead.
