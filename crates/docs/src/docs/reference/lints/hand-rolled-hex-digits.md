---
title: The standard library keeps the hex digits
severity: warning
message: this is a table of the sixteen hexadecimal digits
note: "`character.fromDigit(n, 16)` is a digit and `character.toDigit(16)` reads one back, so a table of them is a copy of something the standard library keeps"
fix: delete the table, and reach for `character.fromDigit`, `number.toHex` or `bytes.toHex`
---
`core` also provides `character.toDigit(radix)`, `character.isHexDigit()`, `bytes.fromHex(ctx, s)`, and `str.toRadix(text, radix)`.

Use `toUpper` or `join` to adjust formatting.

This rule matches the sixteen hex digits in order, written as a string or a run of character literals.
