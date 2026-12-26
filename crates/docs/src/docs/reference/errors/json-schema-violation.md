---
title: A JSON file follows its schema
message: '{problem}'
note: 'the schema says so at `{location}`'
fix: '{remedy}'
reproduction: none
---
# A JSON file follows its schema

```text
error: expected an integer, found a string [json-schema-violation]
 --> lib/deploy/regions.json:3:13
```

If your schema sets `"additionalProperties": false`, include `"$schema"` in `properties`.
