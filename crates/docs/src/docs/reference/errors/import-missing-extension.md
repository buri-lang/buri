---
title: A non-surface module is imported by file name
message: "{path}" names no file
note: a surface is named as a module and everything else is a file, so this path is that file's name — the one you would type into an editor, extension and all
fix: 'write the file name: `"{path}.buri"`'
reproduction: none
---
# A non-surface module is imported by file name

```text
error: "//lib/money/cents" names no file [import-missing-extension]
 --> lib/money/parse.buri:5:6
  |
5 | from "//lib/money/cents" import { Cents };
  |      ^^^^^^^^^^^^^^^^^^^
  |
  = a surface is named as a module and everything else is a file, so this path
    is that file's name — the one you would type into an editor, extension and
    all
  = fix: write "//lib/money/cents.buri"
```

Module surfaces (`lib.buri` and `testing/lib.buri`) omit `.buri`, while other files in the same package require `.buri`. `buri lint --fix` and the editor quick fix add the extension.
