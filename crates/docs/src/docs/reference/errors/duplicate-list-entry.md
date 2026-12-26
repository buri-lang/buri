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

`sources` and `dependencies` report `duplicate-source` and `redundant-dependency` instead.
