## What it does

```
buri lsp
```

Runs a Language Server Protocol server over stdin and stdout for `.buri`, `BUILD.buri`, and `REPO.buri` files, using the same analysis as `buri build`. Logs go to stderr.

Serves diagnostics, hover, navigation, references, rename, completion, signature help, formatting, outline, inlay hints, code actions, and code lenses. Generator-listed JSON and custom-language files run their schema or tool checks and formatting as you type, with full analysis on save.

## Setting it up

Follow [set up your editor](../../guides/editor-setup.md). A Zed extension and tree-sitter grammars ship in [`editors/`](../../../../../../editors/).
