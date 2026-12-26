---
title: A tool declares every entry point it exports
message: '`{entry}` is exported, and the `tool` rule has no `{entry}` block'
note: the blocks in `BUILD.buri` are what a reader of the build sees, so each entry point is declared there too
fix: 'add `{entry} {{}}` to the `tool` rule, or stop exporting `{entry}`'
reproduction: none
---
# A tool declares every entry point it exports

Declare a matching `check`, `format`, or `generate` block in `BUILD.buri` for each entry point the tool exports.
