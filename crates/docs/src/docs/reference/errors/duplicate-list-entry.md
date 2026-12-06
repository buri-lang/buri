---
title: A rule's list names each entry once
message: '`{entry}` is listed twice in `{field}`'
note: a second entry adds nothing, so it reads as a mistake for some other entry
fix: 'delete the second `{entry}`'
reproduction: none
---
# A rule's list names each entry once

```text
error: `JS` is listed twice in `backends` [duplicate-list-entry]
```

A list in a build file is a set written in order. Naming an entry a second
time changes nothing the build does, so it is almost always a slip: a copy
that was meant to be edited, or a different entry misspelled into this one.
Delete the second one, or change it to the entry you meant.

`sources` and `dependencies` have their own codes, `duplicate-source` and
`redundant-dependency`, because each of those lists has one more way to go
wrong.
