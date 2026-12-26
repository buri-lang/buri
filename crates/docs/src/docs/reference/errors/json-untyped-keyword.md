---
title: A schema that generates types maps to Buri types
message: '`{keyword}` has no Buri type'
note: '{why}'
fix: 'describe the value with a construct that has a type'
reproduction: none
---
# A schema that generates types maps to Buri types

```json
{ "if": { "required": ["port"] }, "then": { "required": ["host"] } }
```

Type-generating schemas accept value checks like `pattern`, `minimum`, and `format`, but reject keywords that change a value's shape:

- `if`, `then`, `else`
- `allOf`, and any `anyOf` other than one type or `null`
- `oneOf` branches without a distinguishing `const` string
- `patternProperties`, `dependentSchemas`
- `additionalProperties` with a schema alongside `properties`
- `unevaluatedProperties`, `unevaluatedItems` with a schema
- `prefixItems`, `$dynamicRef`
- non-string `enum`, and multi-type `type`

See `buri docs guides/json` for the full mapping.
