---
title: A tool needs files in this repository
message: `{path}` is not in this repository
note: a tool is handed files from this repository alone, so every machine runs it on the same bytes
fix: check the file in, and have the tool ask for it by its repository path
reproduction: none
---
# A tool needs files in this repository

```text
error: `/etc/hosts` is not in this repository [needs-outside-repository]
 --> lib/wire/BUILD.buri:3:9
```

List only repository paths in `needs`; absolute paths, URLs, and paths escaping the repository are rejected:

```text
needs: ["//schemas/regions.json", "lib/wire/extra.txt"]
```
