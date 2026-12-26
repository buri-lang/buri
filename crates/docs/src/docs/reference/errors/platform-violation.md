---
title: A target is built only for a platform its closure admits
message: '{target} cannot be built for {platform}'
fix: drop the {platform} output, or widen the list the note names
reproduction: none
---
# A target is built only for a platform its closure admits

```text
error: //cmd/app cannot be built for node [platform-violation]
```

Every transitive dependency and tag must allow the target platform via its `backends`, `platforms`, `requires`, or `forbids` settings.
