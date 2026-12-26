---
title: A schema path names a file
message: there is no schema at `{path}`
fix: create the schema, or correct the path
reproduction: none
---
# A schema path names a file

```text
error: there is no schema at `lib/deploy/regions.schema.json` [unknown-schema]
 --> lib/deploy/regions.json:2:16
```

Relative paths resolve from the current file's directory. Paths starting with `//` resolve from the repository root.
