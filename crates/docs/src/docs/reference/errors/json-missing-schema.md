---
title: A JSON file names its schema
message: this file has no `"$schema"`
note: a JSON file a build reads is checked against its schema before any generator reads it
fix: 'add `"$schema": "<schema path>"` as its first key: a path relative to this file, or a `//` path'
reproduction: none
---
# A JSON file names its schema

```text
error: this file has no `"$schema"` [json-missing-schema]
 --> lib/deploy/regions.json:1:1
```

```json
{
    "$schema": "regions.schema.json",
    "regions": ["eu-west", "us-east"]
}
```
