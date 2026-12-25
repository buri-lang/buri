---
title: A `.proto` file is taken as text
message: '`{tool_entry}` cannot take `proto` inputs typed: a `.proto` file is a schema, not a value'
fix: 'accept `textproto` instead, whose files are values of the message: `{{ language: "textproto", type_schema: "config.proto:Config" }}`'
reproduction: none
---
# A `.proto` file is taken as text

```textproto schema=build
tool {
    generate {
        accepts: [{ language: "proto", type_schema: "config.proto:Config" }]
    }
}
```

Accept `textproto` inputs instead:

```textproto schema=build
tool {
    generate {
        accepts: [{ language: "textproto", type_schema: "config.proto:Config" }]
    }
}
```

To receive the raw `.proto` text, omit `proto` from `accepts`.
