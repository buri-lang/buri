---
title: A JSON file parses
message: '{problem}'
fix: '{remedy}'
reproduction: none
---
# A JSON file parses

```text
error: JSON has no comments [json-syntax]
 --> lib/deploy/regions.json:1:1
```

The file extension sets the allowed syntax:

|                 | `.json` | `.jsonc` | `.json5` |
|---|---|---|---|
| Comments        | no      | yes      | yes      |
| Trailing commas | no      | yes      | yes      |
| JSON5 syntax    | no      | no       | yes      |

Duplicate keys in an object are an error in all three formats. Files that fail to parse skip checking, formatting, and code generation.
