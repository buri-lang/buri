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

The note says what went wrong: the tool exited non-zero, was killed by a
signal, wrote nothing, or wrote something that isn't an answer.

It shows up once, at the tool's block in its `BUILD.buri`, however many files
or `generators` entries the tool failed on. A tool that fails in more than one
way gets a note for each.

A tool whose own source doesn't build isn't this error. Its errors show up
once, where its source is wrong.

A killed tool names its signal: `SIGSEGV` for a crash, `SIGKILL` for a
machine out of memory. The last four kilobytes of its standard
error come with the note.

A slow tool isn't this error. The build waits for a tool as long as it runs,
the way it waits for a compiler.
